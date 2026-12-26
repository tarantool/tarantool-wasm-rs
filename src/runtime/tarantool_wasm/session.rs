mod worker;

use super::*;
use resources::SessionBatchResult;

pub(super) enum SessionCommand {
    Call(CallJob, WorkerResultSender<SessionCallResult>),
    Batch(Vec<CallJob>, WorkerResultSender<SessionBatchResult>),
    DropResource(u64, Option<WorkerResultSender<bool>>),
    Close(WorkerResultSender<()>),
}

pub(super) struct WasmSession {
    pub(super) module_uid: String,
    pub(super) cmd_tx: std_mpsc::Sender<SessionCommand>,
    pub(super) join_handle: Mutex<Option<JoinHandle<Result<()>>>>,
}

type DetachedSessionWorker = (String, JoinHandle<Result<()>>);

static DETACHED_SESSION_WORKERS: Mutex<Vec<DetachedSessionWorker>> = Mutex::new(Vec::new());

pub(super) fn take_detached_session_workers() -> Vec<DetachedSessionWorker> {
    std::mem::take(&mut *DETACHED_SESSION_WORKERS.lock().unwrap())
}

impl WasmSession {
    pub(super) fn check_wait(&self, chain: &[ThreadId], handle: &str) -> Result<()> {
        if !chain.is_empty() {
            reentrancy::check_target(
                chain,
                self.worker_thread_id()?,
                &format!("session `{handle}`"),
            )?;
        }
        Ok(())
    }

    fn worker_thread_id(&self) -> Result<ThreadId> {
        self.join_handle
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|handle| handle.thread().id())
            .ok_or_else(|| anyhow!("WASM session worker is no longer available"))
    }
}

#[derive(Clone)]
pub(crate) enum WasmInstanceTarget {
    Session(String),
    Interpreter(Arc<SharedInterpreterEntry>),
}

impl WasmInstanceTarget {
    pub(crate) fn resource_is_current(&self, id: u64) -> bool {
        match self {
            Self::Session(_) => true,
            Self::Interpreter(entry) => id >= entry.first_resource_id.load(Ordering::Acquire),
        }
    }

    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Session(left), Self::Session(right)) => left == right,
            (Self::Interpreter(left), Self::Interpreter(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

pub(super) async fn close_session_impl(
    session_handle: &str,
    session: Arc<WasmSession>,
) -> Result<()> {
    let (close_tx, close_rx) = worker_result_channel();
    if session.cmd_tx.send(SessionCommand::Close(close_tx)).is_ok() {
        close_rx.recv().await?;
    }

    // Release the mutex before the join yields TX.
    let handle = session.join_handle.lock().unwrap().take();
    if let Some(handle) = handle {
        join_worker(handle)
            .await
            .map_err(|err| anyhow!("session `{session_handle}` worker failed: {err}"))?;
    }
    Ok(())
}

pub async fn tt_wasm_open_session(
    module_uid: String,
    config: Option<WasmConfig>,
) -> Result<String> {
    lifecycle::ensure_running()?;
    let loaded = runtime_state
        .modules
        .read()
        .unwrap()
        .get(&module_uid)
        .ok_or_else(|| anyhow::anyhow!("module `{}` not found", module_uid))?
        .clone();

    let mut cfg = loaded.config;
    if let Some(over) = config {
        cfg = over;
    }
    if cfg.max_instructions.is_some() && !loaded.fuel {
        return Err(anyhow::anyhow!(
            "module `{}` was loaded without fuel support",
            module_uid
        ));
    }

    let component = loaded.component;
    let instance_pre = loaded.instance_pre;
    let fuel = loaded.fuel;
    let export_cache = loaded.export_cache;

    let (cmd_tx, cmd_rx) = std_mpsc::channel();
    let (ready_tx, ready_rx) = worker_result_channel();
    let startup = WorkerStartup {
        caller_chain: current_call_chain(),
        ready_tx,
    };

    let module_uid_for_thread = module_uid.clone();
    let worker = spawn_tt_thread("wasm-session".to_string(), move || {
        worker::run_session_worker(
            module_uid_for_thread,
            PreparedComponent {
                component,
                instance_pre,
            },
            cfg,
            fuel,
            export_cache,
            startup,
            cmd_rx,
        )
    })?;

    if let Err(err) = ready_rx.wait_for_startup().await {
        let _ = join_worker(worker).await;
        return Err(err);
    }
    // Waiting for startup yields TX. Keep the module registered until the
    // session is visible to drop, using the same lock order as drop.
    let error = {
        let modules = runtime_state.modules.read().unwrap();
        match lifecycle::ensure_running() {
            Err(err) => err,
            Ok(()) if !modules.contains_key(&module_uid) => {
                anyhow!("module `{module_uid}` not found")
            }
            Ok(()) => {
                let session_handle = format!(
                    "{}::session#{}",
                    module_uid,
                    runtime_state
                        .next_session_uid
                        .fetch_add(1, Ordering::Relaxed)
                );

                runtime_state.sessions.write().unwrap().insert(
                    session_handle.clone(),
                    Arc::new(WasmSession {
                        module_uid,
                        cmd_tx,
                        join_handle: Mutex::new(Some(worker)),
                    }),
                );

                return Ok(session_handle);
            }
        }
    };
    let (done_tx, _done_rx) = worker_result_channel();
    let _ = cmd_tx.send(SessionCommand::Close(done_tx));
    let _ = join_worker(worker).await;
    Err(error)
}

pub(crate) async fn tt_wasm_bind_instance(module_uid: String) -> Result<WasmInstanceTarget> {
    lifecycle::ensure_running()?;
    let mode = runtime_state
        .modules
        .read()
        .unwrap()
        .get(&module_uid)
        .ok_or_else(|| anyhow!("module `{module_uid}` not found"))?
        .mode
        .clone();
    match mode {
        ModuleMode::Regular => Ok(WasmInstanceTarget::Session(
            tt_wasm_open_session(module_uid, None).await?,
        )),
        ModuleMode::Interpreter(entry) => Ok(WasmInstanceTarget::Interpreter(entry)),
    }
}

fn session_for_call(handle: &str) -> Result<(Arc<WasmSession>, CallChain)> {
    lifecycle::ensure_running()?;
    let session = runtime_state
        .sessions
        .read()
        .unwrap()
        .get(handle)
        .cloned()
        .ok_or_else(|| anyhow!("session `{handle}` not found"))?;
    let chain = current_call_chain();
    session.check_wait(&chain, handle)?;
    Ok((session, chain))
}

pub(crate) fn start_wasm_instance_call(
    target: &WasmInstanceTarget,
    interface: Option<String>,
    func: String,
    args: Vec<RmpvValue>,
) -> Result<WorkerResultReceiver<SessionCallResult>> {
    match target {
        WasmInstanceTarget::Session(handle) => {
            let (session, chain) = session_for_call(handle)?;
            let job = CallJob::new(interface, func, args)
                .with_caller_session_id(current_session_id())
                .with_call_chain(chain);
            let (tx, rx) = worker_result_channel();
            session
                .cmd_tx
                .send(SessionCommand::Call(job, tx))
                .map_err(|_| anyhow!("session `{handle}` is closed"))?;
            Ok(rx)
        }
        WasmInstanceTarget::Interpreter(entry) => {
            start_wasm_interpreter_export_call(entry, interface, func, args)
        }
    }
}

pub(crate) fn start_wasm_session_batch(
    handle: &str,
    calls: Vec<(Option<String>, String, Vec<RmpvValue>)>,
) -> Result<WorkerResultReceiver<SessionBatchResult>> {
    let (session, chain) = session_for_call(handle)?;
    let jobs = CallJob::batch(calls, &chain);
    let (tx, rx) = worker_result_channel();
    session
        .cmd_tx
        .send(SessionCommand::Batch(jobs, tx))
        .map_err(|_| anyhow!("session `{handle}` is closed"))?;
    Ok(rx)
}

pub(crate) fn start_wasm_instance_drop_resource(
    target: &WasmInstanceTarget,
    id: u64,
) -> Result<WorkerResultReceiver<bool>> {
    match target {
        WasmInstanceTarget::Session(handle) => {
            let (session, _) = session_for_call(handle)?;
            let (tx, rx) = worker_result_channel();
            session
                .cmd_tx
                .send(SessionCommand::DropResource(id, Some(tx)))
                .map_err(|_| anyhow!("session `{handle}` is closed"))?;
            Ok(rx)
        }
        WasmInstanceTarget::Interpreter(entry) => start_wasm_interpreter_drop_resource(entry, id),
    }
}

pub(crate) fn tt_wasm_instance_drop_resource_detached(target: &WasmInstanceTarget, id: u64) {
    match target {
        WasmInstanceTarget::Session(session_handle) => {
            tt_wasm_session_drop_resource_detached(session_handle, id);
        }
        WasmInstanceTarget::Interpreter(entry) => {
            tt_wasm_interpreter_drop_resource_detached(entry, id);
        }
    }
}

pub(crate) fn tt_wasm_close_instance_detached(target: &WasmInstanceTarget) {
    if let WasmInstanceTarget::Session(session_handle) = target {
        tt_wasm_close_session_detached(session_handle);
    }
}

pub fn tt_wasm_session_drop_resource_detached(session_handle: &str, id: u64) {
    let session = runtime_state
        .sessions
        .read()
        .unwrap()
        .get(session_handle)
        .cloned();
    if let Some(session) = session {
        let _ = session.cmd_tx.send(SessionCommand::DropResource(id, None));
    }
}

/// Close a long-lived session and release its worker thread and instance.
pub async fn tt_wasm_close_session(session_handle: String) -> Result<()> {
    lifecycle::ensure_running()?;
    let chain = current_call_chain();
    let session = {
        let mut sessions = runtime_state.sessions.write().unwrap();
        let std::collections::hash_map::Entry::Occupied(entry) =
            sessions.entry(session_handle.clone())
        else {
            return Err(anyhow!("session `{session_handle}` not found"));
        };
        entry.get().check_wait(&chain, &session_handle)?;
        entry.remove()
    };

    close_session_impl(&session_handle, session).await
}

pub fn tt_wasm_close_session_detached(session_handle: &str) {
    let session = runtime_state
        .sessions
        .write()
        .unwrap()
        .remove(session_handle);
    if let Some(session) = session {
        let (done_tx, _done_rx) = worker_result_channel();
        let _ = session.cmd_tx.send(SessionCommand::Close(done_tx));
        if let Some(handle) = session.join_handle.lock().unwrap().take() {
            let mut workers = DETACHED_SESSION_WORKERS.lock().unwrap();
            let mut pending = Vec::with_capacity(workers.len() + 1);
            for worker in workers.drain(..) {
                if worker.1.is_finished() {
                    let _ = worker.1.join();
                } else {
                    pending.push(worker);
                }
            }
            pending.push((session_handle.to_string(), handle));
            *workers = pending;
        }
    }
}
