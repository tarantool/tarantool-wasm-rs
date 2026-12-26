mod worker;

pub(super) use worker::run_interpreter_worker;

use super::*;

pub(crate) struct SharedInterpreterEntry {
    pub(super) path_key: String,
    pub(super) component: Component,
    pub(super) instance_pre: InstancePre<SyncWasmStates>,
    pub(super) config: WasmConfig,
    pub(super) fuel: bool,
    pub(super) export_cache: Arc<ExportCache>,
    pub(super) cmd_tx: std_mpsc::Sender<InterpreterCommand>,
    pub(super) join_handle: Mutex<Option<JoinHandle<Result<()>>>>,
    pub(super) refcount: AtomicU64,
    pub(super) first_resource_id: Arc<AtomicU64>,
}

impl SharedInterpreterEntry {
    pub(super) fn worker_thread_id(&self) -> Result<ThreadId> {
        self.join_handle
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|handle| handle.thread().id())
            .ok_or_else(|| anyhow!("shared interpreter worker is no longer available"))
    }

    fn ensure_not_reentrant(&self) -> Result<CallChain> {
        ensure_target_not_active(
            self.worker_thread_id()?,
            &format!("interpreter `{}`", self.path_key),
        )
    }
}

pub(super) enum InterpreterCommand {
    Exec {
        code: String,
        caller_session_id: u64,
        call_chain: CallChain,
        result_tx: WorkerResultSender<()>,
    },
    Call {
        func: String,
        args_msgpack: Vec<u8>,
        caller_session_id: u64,
        call_chain: CallChain,
        result_tx: WorkerResultSender<Vec<u8>>,
    },
    ExportCall(CallJob, WorkerResultSender<SessionCallResult>),
    DropResource(u64, Option<WorkerResultSender<bool>>),
    Close(WorkerResultSender<()>),
}

pub(super) async fn close_interpreter_impl(
    path_key: &str,
    entry: Arc<SharedInterpreterEntry>,
) -> Result<()> {
    let (close_tx, close_rx) = worker_result_channel();
    if entry
        .cmd_tx
        .send(InterpreterCommand::Close(close_tx))
        .is_ok()
    {
        close_rx.recv().await?;
    }

    // Joining yields TX. A saved proxy can then lock this mutex to check the worker ID.
    let handle = entry.join_handle.lock().unwrap().take();
    if let Some(handle) = handle {
        join_worker(handle)
            .await
            .map_err(|err| anyhow!("interpreter `{path_key}` worker failed: {err}"))?;
    }

    Ok(())
}

fn interpreter_entry_for_module(module_uid: &str) -> Result<Arc<SharedInterpreterEntry>> {
    let modules = runtime_state.modules.read().unwrap();
    let loaded = modules
        .get(module_uid)
        .ok_or_else(|| anyhow!("module `{module_uid}` not found"))?;

    match &loaded.mode {
        ModuleMode::Interpreter(entry) => Ok(Arc::clone(entry)),
        ModuleMode::Regular => Err(anyhow!(
            "module `{module_uid}` is not loaded in interpreter mode"
        )),
    }
}

/// Return the canonical path used to identify a shared interpreter.
pub fn tt_wasm_interpreter_key(module_uid: String) -> Result<String> {
    lifecycle::ensure_running()?;
    let entry = interpreter_entry_for_module(&module_uid)?;
    entry.ensure_not_reentrant()?;
    Ok(entry.path_key.clone())
}

/// Execute source code in a shared interpreter instance.
pub async fn tt_wasm_interpreter_exec(module_uid: String, code: String) -> Result<()> {
    lifecycle::ensure_running()?;
    let caller_session_id = current_session_id();
    let entry = interpreter_entry_for_module(&module_uid)?;
    let call_chain = entry.ensure_not_reentrant()?;
    let (result_tx, result_rx) = worker_result_channel();
    entry
        .cmd_tx
        .send(InterpreterCommand::Exec {
            code,
            caller_session_id,
            call_chain,
            result_tx,
        })
        .map_err(|_| anyhow!("interpreter for module `{module_uid}` is closed"))?;

    result_rx.recv().await
}

/// Call a function in a shared interpreter instance.
pub async fn tt_wasm_interpreter_call(
    module_uid: String,
    func: String,
    args_msgpack: Vec<u8>,
) -> Result<Vec<u8>> {
    lifecycle::ensure_running()?;
    let caller_session_id = current_session_id();
    let entry = interpreter_entry_for_module(&module_uid)?;
    let call_chain = entry.ensure_not_reentrant()?;
    let (result_tx, result_rx) = worker_result_channel();

    entry
        .cmd_tx
        .send(InterpreterCommand::Call {
            func,
            args_msgpack,
            caller_session_id,
            call_chain,
            result_tx,
        })
        .map_err(|_| anyhow!("interpreter for module `{module_uid}` is closed"))?;

    result_rx.recv().await
}

pub(super) fn start_wasm_interpreter_export_call(
    entry: &Arc<SharedInterpreterEntry>,
    interface: Option<String>,
    func: String,
    args: Vec<RmpvValue>,
) -> Result<WorkerResultReceiver<SessionCallResult>> {
    lifecycle::ensure_running()?;
    let caller_session_id = current_session_id();
    let call_chain = entry.ensure_not_reentrant()?;
    let (result_tx, result_rx) = worker_result_channel();
    entry
        .cmd_tx
        .send(InterpreterCommand::ExportCall(
            CallJob::new(interface, func, args)
                .with_caller_session_id(caller_session_id)
                .with_call_chain(call_chain),
            result_tx,
        ))
        .map_err(|_| anyhow!("interpreter `{}` is closed", entry.path_key))?;
    Ok(result_rx)
}

pub(super) fn start_wasm_interpreter_drop_resource(
    entry: &Arc<SharedInterpreterEntry>,
    id: u64,
) -> Result<WorkerResultReceiver<bool>> {
    lifecycle::ensure_running()?;
    entry.ensure_not_reentrant()?;
    let (result_tx, result_rx) = worker_result_channel();
    entry
        .cmd_tx
        .send(InterpreterCommand::DropResource(id, Some(result_tx)))
        .map_err(|_| anyhow!("interpreter `{}` is closed", entry.path_key))?;
    Ok(result_rx)
}

pub(crate) fn tt_wasm_interpreter_drop_resource_detached(
    entry: &Arc<SharedInterpreterEntry>,
    id: u64,
) {
    let _ = entry
        .cmd_tx
        .send(InterpreterCommand::DropResource(id, None));
}
