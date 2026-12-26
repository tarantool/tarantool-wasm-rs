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
    state: &'a InterpreterState,
    execution: &'a ModuleExecution,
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
    cancelled: Arc<AtomicBool>,
) -> Result<InterpreterInstance> {
    let instance_pre = &ctx.execution.instance_pre;
    let mut store = ctx.execution.init_worker_store(cancelled)?;
    let started = std::time::Instant::now();
    let instance = ctx
        .rt
        .block_on(instantiate_with_call_chain(
            &mut store,
            instance_pre,
            caller_chain,
        ))
        .map_err(|err| {
            anyhow!(
                "failed to instantiate interpreter `{}`: {err}",
                ctx.path_key
            )
        })?;
    crate::runtime::wasm_fiber::configure_epoch_deadline(&mut store, || false);
    metrics::observe_instantiation(started.elapsed());
    let resources = SessionResources::new(ctx.execution, &instance, &mut store, next_resource_id);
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
        let index = ctx.execution.resolve_call_export_index(&job)?;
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
        if !calls::guest_trapped(err) {
            return true;
        }
        // Old Lua handles can outlive the store. Never recycle their IDs.
        let next_id = self.resources.next_id();
        ctx.state
            .first_resource_id
            .store(next_id, Ordering::Release);
        let Some(cancelled) = ctx.state.begin_recovery() else {
            return false;
        };
        match instantiate_interpreter_instance(ctx, next_id, chain, cancelled) {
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
    execution: ModuleExecution,
    shared: &InterpreterState,
    startup: WorkerStartup,
    cmd_rx: std_mpsc::Receiver<InterpreterCommand>,
) -> Result<()> {
    let WorkerStartup {
        caller_chain,
        ready_tx,
        cancelled,
    } = startup;
    let runtime_started = std::time::Instant::now();
    let rt = Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .unwrap();
    metrics::observe_runtime_setup(runtime_started.elapsed());

    let instance_ctx = InterpreterInstanceCtx {
        path_key: &path_key,
        state: shared,
        execution: &execution,
        rt: &rt,
    };
    let mut state =
        match instantiate_interpreter_instance(&instance_ctx, 1, caller_chain, cancelled) {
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
            InterpreterCommand::DropResource(..) | InterpreterCommand::Close
        ) {
            execution.reset_store_fuel(&mut state.store);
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
                    .block_on(execution.execute_on_instance(
                        &mut state.store,
                        &state.instance,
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
                let mut result = rt.block_on(execution.execute_session_call(
                    &mut state.store,
                    &state.instance,
                    &mut state.resources,
                    &job,
                    &mut scratch,
                ));
                keep_running =
                    state.recover_after_trap(&instance_ctx, job.call_chain, &mut result.value);
                let _ = result_tx.send(Ok(result));
            }
            InterpreterCommand::DropResource(id, result_tx) => {
                let mut result = rt.block_on(state.resources.drop_resource(&mut state.store, id));
                keep_running = state.recover_after_trap(&instance_ctx, Vec::new(), &mut result);
                if let Some(result_tx) = result_tx {
                    let _ = result_tx.send(result);
                }
            }
            InterpreterCommand::Close => {
                return rt.block_on(state.resources.drop_all(&mut state.store))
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
