use super::*;

pub(crate) struct WasmRunHandle {
    run_id: u64,
    entry: Arc<WasmRunEntry>,
}

impl WasmRunHandle {
    fn new(run_id: u64, entry: Arc<WasmRunEntry>) -> Self {
        Self { run_id, entry }
    }

    pub(crate) fn cancel(&self) -> Result<()> {
        self.entry.cancel_tx.request();
        Ok(())
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.entry
            .join_handle
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    pub(crate) fn join(&mut self) -> Result<()> {
        let handle = self.take_join_handle()?;
        handle
            .join()
            .unwrap_or_else(|_| Err(anyhow!("thread panicked")))
    }

    pub(crate) fn take_join_handle(&mut self) -> Result<JoinHandle<Result<()>>> {
        runtime_state.runs.write().unwrap().remove(&self.run_id);
        self.entry
            .join_handle
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow!("join handle already taken"))
    }
}

pub(super) struct WorkerResultSender<T> {
    sender: Option<std_mpsc::Sender<Result<T>>>,
    finished: Arc<AtomicBool>,
}

impl<T> WorkerResultSender<T> {
    pub(super) fn send(
        mut self,
        result: Result<T>,
    ) -> std::result::Result<(), std_mpsc::SendError<Result<T>>> {
        self.sender
            .take()
            .expect("worker result sender must be available")
            .send(result)
    }
}

impl<T> Drop for WorkerResultSender<T> {
    fn drop(&mut self) {
        drop(self.sender.take());
        // Lua polls this flag. A queued wakeup could interrupt the fiber's next wait.
        self.finished.store(true, Ordering::Release);
    }
}

pub(crate) struct WorkerResultReceiver<T> {
    receiver: std_mpsc::Receiver<Result<T>>,
    finished: Arc<AtomicBool>,
    started: std::time::Instant,
}

impl<T> WorkerResultReceiver<T> {
    pub(super) fn recv(self) -> Result<T>
    where
        T: Send + 'static,
    {
        debug_assert_tx_thread();
        let mut result: Result<T> = Err(anyhow!("failed to receive worker response"));
        coio_call(
            &mut |receiver: Box<std_mpsc::Receiver<Result<T>>>| {
                result = receiver
                    .recv()
                    .unwrap_or_else(|_| Err(anyhow!("worker stopped unexpectedly")));
                0
            },
            self.receiver,
        );
        metrics::observe_worker_wait(self.started.elapsed());
        result
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub(crate) fn recv_ready(self) -> Result<T> {
        debug_assert_tx_thread();
        let ready = if self.is_ready() {
            Ok(())
        } else {
            Err(anyhow!("worker response is not ready"))
        };
        let result = ready.and_then(|()| {
            self.receiver
                .recv()
                .unwrap_or_else(|_| Err(anyhow!("worker stopped unexpectedly")))
        });
        metrics::observe_worker_wait(self.started.elapsed());
        result
    }
}

pub(super) fn worker_result_channel<T>() -> (WorkerResultSender<T>, WorkerResultReceiver<T>) {
    let (sender, receiver) = std_mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    (
        WorkerResultSender {
            sender: Some(sender),
            finished: Arc::clone(&finished),
        },
        WorkerResultReceiver {
            receiver,
            finished,
            started: std::time::Instant::now(),
        },
    )
}

pub(super) struct WorkerStartup {
    pub(super) caller_chain: CallChain,
    pub(super) ready_tx: WorkerResultSender<()>,
}

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub(super) struct ExportCacheKey {
    pub(super) interface: Option<String>,
    pub(super) func: String,
}

#[derive(Clone, Debug)]
pub(super) struct CallJob {
    pub(super) interface: Option<String>,
    pub(super) func: String,
    pub(super) args: Vec<RmpvValue>,
    pub(super) caller_session_id: Option<u64>,
    pub(super) call_chain: CallChain,
}

impl CallJob {
    pub(super) fn new(interface: Option<String>, func: String, args: Vec<RmpvValue>) -> Self {
        Self {
            interface,
            func,
            args,
            caller_session_id: None,
            call_chain: Vec::new(),
        }
    }
    pub(super) fn with_caller_session_id(mut self, session_id: u64) -> Self {
        self.caller_session_id = Some(session_id);
        self
    }

    pub(super) fn with_call_chain(mut self, call_chain: CallChain) -> Self {
        self.call_chain = call_chain;
        self
    }

    pub(super) fn cache_key(&self) -> ExportCacheKey {
        ExportCacheKey {
            interface: self.interface.clone(),
            func: self.func.clone(),
        }
    }
}
pub(super) fn current_session_id() -> u64 {
    debug_assert_tx_thread();
    unsafe { ffi::session::box_session_id() }
}

impl From<(Option<String>, String, Vec<RmpvValue>)> for CallJob {
    fn from(value: (Option<String>, String, Vec<RmpvValue>)) -> Self {
        let (interface, func, args) = value;
        Self::new(interface, func, args)
    }
}

pub(super) struct WasmRunEntry {
    pub(super) cancel_tx: WasmFiberCanceler,
    pub(super) join_handle: Mutex<Option<JoinHandle<Result<()>>>>,
}

pub(super) fn join_handle_via_coio<T: Send + 'static>(handle: JoinHandle<Result<T>>) -> Result<T> {
    debug_assert_tx_thread();
    let mut result: Result<T> = Err(anyhow!("failed to join worker thread"));
    coio_call(
        &mut |h: Box<JoinHandle<Result<T>>>| {
            result = h.join().unwrap_or_else(|_| Err(anyhow!("thread panicked")));
            0
        },
        handle,
    );
    result
}

/// Run a loaded module in a background thread, returning a join handle.
pub fn tt_wasm_run_module(module_uid: String, config: Option<WasmConfig>) -> Result<WasmRunHandle> {
    lifecycle::ensure_running()?;
    let loaded = runtime_state
        .modules
        .read()
        .unwrap()
        .get(&module_uid)
        .ok_or_else(|| anyhow::anyhow!("module `{}` not found", module_uid))?
        .clone();
    let instance_pre = loaded.instance_pre;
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
    let fuel = loaded.fuel;
    let (canceler_tx, canceler_rx) = std_mpsc::channel();
    let handle = spawn_tt_thread("wasm".to_string(), move || {
        let engine = if fuel {
            &runtime_state.fuel_engine
        } else {
            &runtime_state.engine
        };
        let wasi_view = match SyncWasmStates::new(cfg.clone()) {
            Ok(wasi_view) => wasi_view,
            Err(err) => {
                let message = format!("{err:#}");
                let _ = canceler_tx.send(Err(anyhow!("{message}")));
                return Err(anyhow!(message));
            }
        };
        let mut store = Store::new(engine, wasi_view);
        store.limiter(|state| &mut state.limits);
        if fuel {
            let limit = cfg.max_instructions.unwrap_or(u64::MAX);
            let _ = store.set_fuel(limit);
        }

        crate::runtime::wasm_fiber::configure_epoch_deadline(&mut store, None);

        let fiber = WasmFiber::new(store, instance_pre)?;
        let _ = canceler_tx.send(Ok(fiber.canceler()));
        fiber.block_on()?;
        Ok::<(), anyhow::Error>(())
    })?;
    let cancel_tx = match canceler_rx.recv() {
        Ok(Ok(cancel_tx)) => cancel_tx,
        Ok(Err(err)) => {
            let _ = join_handle_via_coio(handle);
            return Err(err);
        }
        Err(_) => {
            return match join_handle_via_coio(handle) {
                Err(err) => Err(err),
                Ok(()) => Err(anyhow!("failed to receive fiber cancel handle")),
            };
        }
    };
    if let Err(err) = lifecycle::ensure_running() {
        cancel_tx.request();
        let _ = join_handle_via_coio(handle);
        return Err(err);
    }
    let run_id = runtime_state.next_run_uid.fetch_add(1, Ordering::Relaxed);
    let entry = Arc::new(WasmRunEntry {
        cancel_tx,
        join_handle: Mutex::new(Some(handle)),
    });
    runtime_state
        .runs
        .write()
        .unwrap()
        .insert(run_id, Arc::clone(&entry));
    Ok(WasmRunHandle::new(run_id, entry))
}

/// Start a single exported function call without waiting on the Tarantool thread.
pub(crate) fn start_wasm_call_function(
    module_uid: String,
    interface: Option<String>,
    func: String,
    args: Vec<RmpvValue>,
) -> Result<WorkerResultReceiver<RmpvValue>> {
    lifecycle::ensure_running()?;
    let caller_session_id = current_session_id();
    let call_chain = current_call_chain();
    let loaded = runtime_state
        .modules
        .read()
        .unwrap()
        .get(&module_uid)
        .ok_or_else(|| anyhow::anyhow!("module `{}` not found", module_uid))?
        .clone();

    let job = CallJob::new(interface, func, args)
        .with_caller_session_id(caller_session_id)
        .with_call_chain(call_chain);
    let (result_tx, result_rx) = worker_result_channel();
    let mut pool = runtime_state.stateless_workers.lock().unwrap();
    let pool = match pool.as_mut() {
        Some(pool) => pool,
        None => pool.insert(StatelessWorkerPool::new()?),
    };
    pool.submit_call(StatelessExecution::new(loaded), job, result_tx)?;

    Ok(result_rx)
}

/// Start a batch of exported calls on one persistent worker.
pub(crate) fn start_wasm_call_functions(
    module_uid: String,
    calls: Vec<(Option<String>, String, Vec<RmpvValue>)>,
) -> Result<WorkerResultReceiver<Vec<RmpvValue>>> {
    lifecycle::ensure_running()?;
    let caller_session_id = current_session_id();
    let call_chain = current_call_chain();
    let loaded = runtime_state
        .modules
        .read()
        .unwrap()
        .get(&module_uid)
        .ok_or_else(|| anyhow::anyhow!("module `{}` not found", module_uid))?
        .clone();

    let jobs = calls
        .into_iter()
        .map(|call| CallJob::from(call).with_caller_session_id(caller_session_id))
        .map(|job| job.with_call_chain(call_chain.clone()))
        .collect::<Vec<_>>();

    let (result_tx, result_rx) = worker_result_channel();
    let mut pool = runtime_state.stateless_workers.lock().unwrap();
    let pool = match pool.as_mut() {
        Some(pool) => pool,
        None => pool.insert(StatelessWorkerPool::new()?),
    };
    pool.submit_batch(StatelessExecution::new(loaded), jobs, result_tx)?;

    Ok(result_rx)
}
