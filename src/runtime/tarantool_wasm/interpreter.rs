mod worker;

pub(super) use worker::run_interpreter_worker;

use super::*;

pub(crate) struct SharedInterpreterEntry {
    // Aliases share a lock, but a reload can run while the old worker closes.
    pub(super) lock_id: u64,
    pub(super) path_key: String,
    pub(super) execution: ModuleExecution,
    pub(super) cmd_tx: std_mpsc::Sender<InterpreterCommand>,
    pub(super) join_handle: Mutex<Option<JoinHandle<Result<()>>>>,
    pub(super) refcount: AtomicU64,
    pub(super) state: Arc<InterpreterState>,
}

// The worker cannot own SharedInterpreterEntry: its sender would keep
// the command channel alive after an aborted startup.
pub(super) struct InterpreterState {
    pub(super) first_resource_id: AtomicU64,
    recovery: Mutex<Option<execution::CancelStartup>>,
}

impl InterpreterState {
    pub(super) fn new(engine: &Engine) -> Self {
        Self {
            first_resource_id: AtomicU64::new(1),
            recovery: Mutex::new(Some(execution::CancelStartup::new(engine))),
        }
    }

    fn begin_recovery(&self) -> Option<Arc<AtomicBool>> {
        self.recovery
            .lock()
            .unwrap()
            .as_mut()
            .map(execution::CancelStartup::arm)
    }

    pub(super) fn close(&self) {
        // Taking the guard both interrupts recovery and prevents a later
        // trap from starting another instance after the last alias is gone.
        let guard = self.recovery.lock().unwrap().take();
        drop(guard);
    }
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
        // The final drop unregisters this instance before waiting for its sessions.
        if self.refcount.load(Ordering::Relaxed) == 0 {
            return Err(anyhow!("shared interpreter worker is no longer available"));
        }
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
    Close,
}

pub(super) async fn close_interpreter_impl(
    path_key: &str,
    entry: Arc<SharedInterpreterEntry>,
) -> Result<()> {
    let _ = entry.cmd_tx.send(InterpreterCommand::Close);
    execution::join_closing_worker(&entry.join_handle)
        .await
        .map_err(|err| anyhow!("interpreter `{path_key}` worker failed: {err}"))
}

fn interpreter_entry_for_module(module_uid: &str) -> Result<Arc<SharedInterpreterEntry>> {
    match LoadedModule::get(module_uid)? {
        LoadedModule::Interpreter(entry) => Ok(entry),
        LoadedModule::Regular(_) => Err(anyhow!(
            "module `{module_uid}` is not loaded in interpreter mode"
        )),
    }
}

pub fn tt_wasm_interpreter_key(module_uid: String) -> Result<u64> {
    lifecycle::ensure_running()?;
    let entry = interpreter_entry_for_module(&module_uid)?;
    entry.ensure_not_reentrant()?;
    Ok(entry.lock_id)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_drop_interrupts_recovery_and_prevents_another_start() -> Result<()> {
        let engine = Engine::new(wasmtime::Config::new().epoch_interruption(true))?;
        let module = wasmtime::Module::new(&engine, r#"(module (func (export "run")))"#)?;
        let mut store = Store::new(&engine, ());
        store.set_epoch_deadline(1);
        let instance = wasmtime::Instance::new(&mut store, &module, &[])?;
        let run = instance.get_typed_func::<(), ()>(&mut store, "run")?;
        run.call(&mut store, ())?;

        let state = InterpreterState::new(&engine);
        let cancelled = state.begin_recovery().unwrap();
        state.close();
        assert!(cancelled.load(Ordering::Acquire));
        assert!(state.begin_recovery().is_none());
        // A CPU-bound start cannot poll the flag without an epoch tick.
        let trap = run.call(&mut store, ()).unwrap_err();
        assert_eq!(
            trap.downcast_ref::<wasmtime::Trap>(),
            Some(&wasmtime::Trap::Interrupt)
        );
        Ok(())
    }
}
