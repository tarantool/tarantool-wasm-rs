use super::*;

pub(super) fn run_session_worker(
    module_uid: String,
    prepared: PreparedComponent,
    config: WasmConfig,
    with_fuel: bool,
    export_cache: Arc<ExportCache>,
    startup: WorkerStartup,
    cmd_rx: std_mpsc::Receiver<SessionCommand>,
) -> Result<()> {
    let WorkerStartup {
        caller_chain,
        ready_tx,
    } = startup;
    let PreparedComponent {
        component,
        instance_pre,
    } = prepared;
    let engine = if with_fuel {
        &runtime_state.fuel_engine
    } else {
        &runtime_state.engine
    };
    let mut store = match init_store(
        engine,
        &config,
        with_fuel,
        store::StoreIo::Files(&|| ready_tx.is_closed()),
    ) {
        Ok(store) => store,
        Err(err) => {
            let init_error =
                anyhow!("failed to initialize session for module `{module_uid}`: {err:#}");
            let _ = ready_tx.send(Err(anyhow!("{init_error:#}")));
            return Err(init_error);
        }
    };

    let runtime_started = std::time::Instant::now();
    let rt = Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .unwrap();
    metrics::observe_runtime_setup(runtime_started.elapsed());

    let instantiation_started = std::time::Instant::now();
    let instance = match rt.block_on(instantiate_with_call_chain(
        &mut store,
        &instance_pre,
        caller_chain,
    )) {
        Ok(instance) => instance,
        Err(err) => {
            let init_error =
                anyhow!("failed to instantiate session for module `{module_uid}`: {err}");
            let _ = ready_tx.send(Err(anyhow!("{init_error}")));
            return Err(init_error);
        }
    };
    metrics::observe_instantiation(instantiation_started.elapsed());
    let mut resources = SessionResources::new(engine, &component, &instance, &mut store);
    let mut scratch = CallScratch::default();

    let _ = ready_tx.send(Ok(()));

    loop {
        let command = match cmd_rx.recv() {
            Ok(command) => command,
            Err(_) => break,
        };
        match command {
            SessionCommand::Call(job, result_tx) => {
                reset_store_fuel(&mut store, with_fuel, &config);
                let result = rt.block_on(async {
                    execute_session_call_job_on_instance(
                        &mut store,
                        &instance,
                        &component,
                        export_cache.as_ref(),
                        &mut resources,
                        &job,
                        &mut scratch,
                    )
                    .await
                });
                let _ = result_tx.send(Ok(result));
            }
            SessionCommand::Batch(jobs, result_tx) => {
                let first_output = resources.next_id();
                let mut consumed = Vec::new();
                let values = jobs
                    .iter()
                    .map(|job| {
                        reset_store_fuel(&mut store, with_fuel, &config);
                        rt.block_on(execute_call_job_on_instance(
                            &mut store,
                            &instance,
                            &component,
                            export_cache.as_ref(),
                            calls::CallMode::Session {
                                resources: &mut resources,
                                consumed: &mut consumed,
                            },
                            job,
                            &mut scratch,
                        ))
                    })
                    .collect::<Result<Vec<_>>>();
                if values.is_err() {
                    rt.block_on(resources.discard_outputs(&mut store, first_output));
                }
                let _ = result_tx.send(Ok(SessionBatchResult { values, consumed }));
            }
            SessionCommand::DropResource(id, result_tx) => {
                let result = rt.block_on(resources.drop_resource(&mut store, id));
                if let Some(result_tx) = result_tx {
                    let _ = result_tx.send(result);
                }
            }
            SessionCommand::Close(done_tx) => {
                let result = rt.block_on(resources.drop_all(&mut store));
                let _ = done_tx.send(result);
                break;
            }
        }
    }

    Ok(())
}
