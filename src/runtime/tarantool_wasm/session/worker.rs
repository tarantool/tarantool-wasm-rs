use super::*;

pub(super) fn run_session_worker(
    module_uid: String,
    execution: ModuleExecution,
    startup: WorkerStartup,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCommand>,
) -> Result<()> {
    let WorkerStartup {
        caller_chain,
        ready_tx,
        cancelled,
    } = startup;
    let instance_pre = &execution.instance_pre;
    let mut store = match execution.init_worker_store(cancelled) {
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
        instance_pre,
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
    crate::runtime::wasm_fiber::configure_epoch_deadline(&mut store, || false);
    metrics::observe_instantiation(instantiation_started.elapsed());
    let mut resources = SessionResources::new(&execution, &instance, &mut store, 1);
    let mut scratch = CallScratch::default();

    let _ = ready_tx.send(Ok(()));

    let mut trapped = false;
    while let Some(command) = cmd_rx.blocking_recv() {
        // close() rejects new sends but leaves queued commands in the channel.
        if trapped {
            reject_after_trap(command);
            continue;
        }
        // A trap invalidates every resource before TX sees the result.
        let mut invalidate = || {
            cmd_rx.close();
            trapped = true;
        };
        match command {
            SessionCommand::Call(job, result_tx) => {
                execution.reset_store_fuel(&mut store);
                let result = rt.block_on(execution.execute_session_call(
                    &mut store,
                    &instance,
                    &mut resources,
                    &job,
                    &mut scratch,
                ));
                if result.value.as_ref().is_err_and(calls::guest_trapped) {
                    invalidate();
                }
                let _ = result_tx.send(Ok(result));
            }
            SessionCommand::Batch(jobs, result_tx) => {
                let first_output = resources.next_id();
                let mut consumed = Vec::new();
                let mut values = rt.block_on(async {
                    let mut values = Vec::with_capacity(jobs.len());
                    for job in jobs {
                        execution.reset_store_fuel(&mut store);
                        let value = execution
                            .execute_on_instance(
                                &mut store,
                                &instance,
                                calls::CallMode::Session {
                                    resources: &mut resources,
                                    consumed: &mut consumed,
                                },
                                &job,
                                &mut scratch,
                            )
                            .await?;
                        values.push(value);
                    }
                    Ok(values)
                });
                if let Err(err) = &values {
                    if calls::guest_trapped(err) {
                        invalidate();
                    } else if let Err(cleanup) =
                        rt.block_on(resources.discard_outputs(&mut store, first_output))
                    {
                        invalidate();
                        values = Err(anyhow!("{err:#} (batch cleanup failed: {cleanup:#})"));
                    }
                }
                let _ = result_tx.send(Ok(SessionBatchResult::new(values, consumed)));
            }
            SessionCommand::DropResource(id, result_tx) => {
                let result = rt.block_on(resources.drop_resource(&mut store, id));
                if result.as_ref().is_err_and(calls::guest_trapped) {
                    invalidate();
                }
                if let Some(result_tx) = result_tx {
                    let _ = result_tx.send(result);
                }
            }
            SessionCommand::Close => return rt.block_on(resources.drop_all(&mut store)),
        }
    }

    Ok(())
}

fn reject_after_trap(command: SessionCommand) {
    let err = anyhow!("session is closed after a guest trap");
    match command {
        SessionCommand::Call(_, tx) => {
            let _ = tx.send(Err(err));
        }
        SessionCommand::Batch(_, tx) => {
            let _ = tx.send(Err(err));
        }
        SessionCommand::DropResource(_, Some(tx)) => {
            let _ = tx.send(Err(err));
        }
        SessionCommand::DropResource(_, None) | SessionCommand::Close => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[test]
    fn queued_commands_report_a_closed_session_after_a_trap() {
        let (call, mut call_rx) = oneshot::channel();
        let (batch, mut batch_rx) = oneshot::channel();
        let (drop_tx, mut drop_rx) = oneshot::channel();
        let job = CallJob::new(None, "read".into(), vec![]);
        for command in [
            SessionCommand::Call(job, call),
            SessionCommand::Batch(vec![], batch),
            SessionCommand::DropResource(1, Some(drop_tx)),
        ] {
            reject_after_trap(command);
        }
        for error in [
            call_rx.try_recv().unwrap().err(),
            batch_rx.try_recv().unwrap().err(),
            drop_rx.try_recv().unwrap().err(),
        ] {
            assert!(error.unwrap().to_string().contains("session is closed"));
        }
    }
}
