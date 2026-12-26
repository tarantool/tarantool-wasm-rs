use super::*;

pub(super) fn shutdown_runtime() -> Result<()> {
    debug_assert_tx_thread();
    if !begin_shutdown() {
        return Ok(());
    }

    let loader = runtime_state
        .loader
        .lock()
        .unwrap()
        .take()
        .map(|loader| loader.stop());
    let mut pool = runtime_state.stateless_workers.lock().unwrap().take();
    if let Some(pool) = pool.as_mut() {
        pool.shutdown();
    }
    runtime_state.increment_epochs();
    let sessions = loop {
        if let Ok(mut sessions) = runtime_state.sessions.try_write() {
            break sessions.drain().collect::<Vec<_>>();
        }
        drain_stopping_queue();
        fiber::sleep(Duration::from_millis(1));
    };
    let interpreters = loop {
        if let Ok(mut interpreters) = runtime_state.shared_interpreters.try_write() {
            break interpreters.drain().collect::<Vec<_>>();
        }
        drain_stopping_queue();
        fiber::sleep(Duration::from_millis(1));
    };
    let runs = loop {
        if let Ok(mut runs) = runtime_state.runs.try_write() {
            break runs.drain().collect::<Vec<_>>();
        }
        drain_stopping_queue();
        fiber::sleep(Duration::from_millis(1));
    };
    let pipes = loop {
        if let Ok(pipes) = runtime_state.pipes.try_read() {
            break pipes.values().cloned().collect::<Vec<_>>();
        }
        drain_stopping_queue();
        fiber::sleep(Duration::from_millis(1));
    };

    for (_, session) in &sessions {
        let _ = session.cmd_tx.send(SessionCommand::Close);
    }
    for (_, interpreter) in &interpreters {
        let _ = interpreter.cmd_tx.send(InterpreterCommand::Close);
    }
    for (_, run) in &runs {
        run.cancel_tx.request();
    }
    for pipe in &pipes {
        pipe.cancel();
    }
    while lifecycle::active_workers() != 0 {
        // A stateless worker can cross its stopping check just before shutdown
        // starts and create a store after the first epoch increment. Keep
        // advancing both epochs until every worker has exited so that this
        // narrow race cannot leave shutdown waiting on an uninterruptible job.
        runtime_state.increment_epochs();
        drain_stopping_queue();
        fiber::sleep(Duration::from_millis(1));
    }
    drain_stopping_queue();

    let mut errors = Vec::new();
    join_worker_at_shutdown("component loader", loader, &mut errors);
    for (name, session) in sessions {
        let handle = session.join_handle.lock().unwrap().take();
        join_worker_at_shutdown(&format!("session `{name}`"), handle, &mut errors);
    }
    for (name, interpreter) in interpreters {
        let handle = interpreter.join_handle.lock().unwrap().take();
        join_worker_at_shutdown(&format!("interpreter `{name}`"), handle, &mut errors);
    }
    for (id, run) in runs {
        let handle = run.join_handle.lock().unwrap().take();
        join_worker_at_shutdown(&format!("background run #{id}"), handle, &mut errors);
    }
    session::join_all_detached_workers();
    for pipe in pipes {
        if let Err(err) = pipe.wait_join_for_cleanup() {
            errors.push(format!("pipe process failed: {err}"));
        }
    }
    if let Some(pool) = pool {
        pool.join(&mut errors);
    }
    runtime_state.pipes.write().unwrap().clear();

    runtime_state.modules.write().unwrap().clear();
    lifecycle::finish_stopping();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(errors.join("; ")))
    }
}

fn join_worker_at_shutdown(
    name: &str,
    handle: Option<JoinHandle<Result<()>>>,
    errors: &mut Vec<String>,
) {
    let Some(handle) = handle else {
        return;
    };
    match handle.join() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => errors.push(format!("{name} failed: {err}")),
        Err(_) => errors.push(format!("{name} panicked")),
    }
}
