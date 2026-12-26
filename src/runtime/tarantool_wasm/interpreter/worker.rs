use super::*;

fn decode_exec_response(value: RmpvValue) -> Result<()> {
    if matches!(value, RmpvValue::Nil | RmpvValue::Boolean(true)) {
        return Ok(());
    }
    match value.as_array().map(Vec::as_slice) {
        Some([RmpvValue::Boolean(true), _]) => Ok(()),
        Some([RmpvValue::Boolean(false), err]) => match err.as_str() {
            Some(message) => Err(anyhow!("interpreter `exec` failed: {message}")),
            None => Err(anyhow!(
                "interpreter `exec` failed with non-string error: {err:?}"
            )),
        },
        _ => Err(anyhow!(
            "unexpected `exec` return type: expected unit or result<unit, string>, got {value:?}"
        )),
    }
}

struct InterpreterInstanceCtx<'a> {
    path_key: &'a str,
    first_resource_id: &'a AtomicU64,
    engine: &'a Engine,
    export_cache: &'a ExportCache,
    component: &'a Component,
    instance_pre: &'a InstancePre<SyncWasmStates>,
    config: &'a WasmConfig,
    with_fuel: bool,
    rt: &'a tokio::runtime::Runtime,
}

struct InterpreterInstance {
    store: Store<SyncWasmStates>,
    instance: Instance,
    resources: SessionResources,
}

fn instantiate_interpreter_instance(
    ctx: &InterpreterInstanceCtx<'_>,
    next_resource_id: u64,
    caller_chain: CallChain,
    cancelled: &dyn Fn() -> bool,
) -> Result<InterpreterInstance> {
    let mut store = init_store(
        ctx.engine,
        ctx.config,
        ctx.with_fuel,
        store::StoreIo::Files(cancelled),
    )?;
    let started = std::time::Instant::now();
    let instance = ctx
        .rt
        .block_on(instantiate_with_call_chain(
            &mut store,
            ctx.instance_pre,
            caller_chain,
        ))
        .map_err(|err| {
            anyhow!(
                "failed to instantiate interpreter `{}`: {err}",
                ctx.path_key
            )
        })?;
    metrics::observe_instantiation(started.elapsed());
    let resources = SessionResources::new_with_next_id(
        ctx.engine,
        ctx.component,
        &instance,
        &mut store,
        next_resource_id,
    );
    Ok(InterpreterInstance {
        store,
        instance,
        resources,
    })
}

impl InterpreterInstance {
    fn call(
        &mut self,
        ctx: &InterpreterInstanceCtx<'_>,
        func: String,
        args_msgpack: Vec<u8>,
        caller_session_id: u64,
        call_chain: CallChain,
    ) -> Result<Vec<u8>> {
        let job = CallJob::new(None, "call".to_string(), Vec::new());
        let index = resolve_call_export_index(ctx.component, ctx.export_cache, &job)?;
        let call = self
            .instance
            .get_typed_func::<(String, Vec<u8>), (Result<Vec<u8>, String>,)>(
                &mut self.store,
                index,
            )?;
        let state = self.store.data_mut();
        state.set_caller_session_id(Some(caller_session_id));
        state.enter_call(call_chain)?;
        let response = ctx
            .rt
            .block_on(calls::invoke_guest(&mut self.store, async |store| {
                call.call_async(store, (func, args_msgpack)).await
            }));
        self.store.data_mut().leave_call();
        let (result,) = response?;
        result.map_err(|err| anyhow!("interpreter `call` failed: {err}"))
    }

    // Only traps invalidate the instance. Lookup, conversion and guest-reported
    // errors must leave its globals and outstanding resource handles intact.
    fn recover_after_trap<T>(
        &mut self,
        ctx: &InterpreterInstanceCtx<'_>,
        chain: CallChain,
        result: &mut Result<T>,
    ) -> bool {
        let Err(err) = result else { return true };
        // Host imports such as WASI proc_exit can unwind the guest with a
        // Wasm backtrace but without a Wasmtime trap code.
        if !err.is::<wasmtime::Trap>() && !err.is::<wasmtime::WasmBacktrace>() {
            return true;
        }
        // Old Lua handles can outlive the store. Never recycle their IDs.
        let next_id = self.resources.next_id();
        ctx.first_resource_id.store(next_id, Ordering::Release);
        match instantiate_interpreter_instance(ctx, next_id, chain, &|| false) {
            Ok(replacement) => {
                *self = replacement;
                true
            }
            Err(recover_err) => {
                *err = anyhow!(
                    "{err}; interpreter `{}` entered unrecoverable state: {recover_err}",
                    ctx.path_key
                );
                false
            }
        }
    }
}

pub(in crate::runtime::tarantool_wasm) fn run_interpreter_worker(
    path_key: String,
    prepared: PreparedComponent,
    config: WasmConfig,
    export_cache: Arc<ExportCache>,
    first_resource_id: &AtomicU64,
    startup: WorkerStartup,
    cmd_rx: std_mpsc::Receiver<InterpreterCommand>,
) -> Result<()> {
    let WorkerStartup {
        caller_chain,
        ready_tx,
    } = startup;
    let PreparedComponent {
        component,
        instance_pre,
    } = prepared;
    let with_fuel = config.max_instructions.is_some();
    let engine = if with_fuel {
        &runtime_state.fuel_engine
    } else {
        &runtime_state.engine
    };
    let runtime_started = std::time::Instant::now();
    let rt = Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .unwrap();
    metrics::observe_runtime_setup(runtime_started.elapsed());

    let instance_ctx = InterpreterInstanceCtx {
        path_key: &path_key,
        first_resource_id,
        engine,
        export_cache: &export_cache,
        component: &component,
        instance_pre: &instance_pre,
        config: &config,
        with_fuel,
        rt: &rt,
    };
    let mut state = match instantiate_interpreter_instance(&instance_ctx, 1, caller_chain, &|| {
        ready_tx.is_closed()
    }) {
        Ok(v) => v,
        Err(init_error) => {
            let _ = ready_tx.send(Err(anyhow!("{init_error}")));
            return Err(init_error);
        }
    };
    let mut scratch = CallScratch::default();

    let _ = ready_tx.send(Ok(()));

    while let Ok(command) = cmd_rx.recv() {
        if !matches!(
            command,
            InterpreterCommand::DropResource(..) | InterpreterCommand::Close(_)
        ) {
            reset_store_fuel(&mut state.store, with_fuel, &config);
        }

        let keep_running;
        match command {
            InterpreterCommand::Exec {
                code,
                caller_session_id,
                call_chain,
                result_tx,
            } => {
                if result_tx.is_closed() {
                    continue;
                }
                let job = CallJob::new(None, "exec".to_string(), vec![RmpvValue::from(code)])
                    .with_caller_session_id(caller_session_id)
                    .with_call_chain(call_chain);
                let mut result = rt
                    .block_on(execute_call_job_on_instance(
                        &mut state.store,
                        &state.instance,
                        &component,
                        &export_cache,
                        calls::CallMode::Plain,
                        &job,
                        &mut scratch,
                    ))
                    .and_then(decode_exec_response);
                keep_running = state.recover_after_trap(&instance_ctx, job.call_chain, &mut result);
                let _ = result_tx.send(result);
            }
            InterpreterCommand::Call {
                func,
                args_msgpack,
                caller_session_id,
                call_chain,
                result_tx,
            } => {
                if result_tx.is_closed() {
                    continue;
                }
                let mut result = state.call(
                    &instance_ctx,
                    func,
                    args_msgpack,
                    caller_session_id,
                    call_chain.clone(),
                );
                keep_running = state.recover_after_trap(&instance_ctx, call_chain, &mut result);
                let _ = result_tx.send(result);
            }
            InterpreterCommand::ExportCall(job, result_tx) => {
                let mut result = rt.block_on(execute_session_call_job_on_instance(
                    &mut state.store,
                    &state.instance,
                    &component,
                    &export_cache,
                    &mut state.resources,
                    &job,
                    &mut scratch,
                ));
                keep_running =
                    state.recover_after_trap(&instance_ctx, job.call_chain, &mut result.value);
                let _ = result_tx.send(Ok(result));
            }
            InterpreterCommand::DropResource(id, result_tx) => {
                let result = rt.block_on(state.resources.drop_resource(&mut state.store, id));
                if let Some(result_tx) = result_tx {
                    let _ = result_tx.send(result);
                }
                continue;
            }
            InterpreterCommand::Close(done_tx) => {
                let result = rt.block_on(state.resources.drop_all(&mut state.store));
                let _ = done_tx.send(result);
                break;
            }
        }
        if !keep_running {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_accepts_unit_true_and_successful_result() {
        for value in [
            RmpvValue::Nil,
            true.into(),
            RmpvValue::Array(vec![true.into(), RmpvValue::Nil]),
        ] {
            decode_exec_response(value).unwrap();
        }
    }

    #[test]
    fn exec_distinguishes_guest_errors_from_malformed_responses() {
        let failure = RmpvValue::Array(vec![false.into(), "syntax error".into()]);
        let err = decode_exec_response(failure).unwrap_err();
        assert_eq!(err.to_string(), "interpreter `exec` failed: syntax error");
        let failure = RmpvValue::Array(vec![false.into(), 42.into()]);
        let err = decode_exec_response(failure).unwrap_err();
        assert!(err.to_string().contains("non-string error"));

        for value in [
            false.into(),
            RmpvValue::Array(vec![true.into()]),
            RmpvValue::Array(vec![1.into(), RmpvValue::Nil]),
        ] {
            let err = decode_exec_response(value).unwrap_err();
            assert!(err.to_string().contains("unexpected `exec` return type"));
        }
    }
}
