use super::*;

// The registry must keep an unjoined command cancellable at shutdown, even
// after Lua collects its handle. The last of the worker and handle removes it.
struct RunRegistration(u64);

impl Drop for RunRegistration {
    fn drop(&mut self) {
        runtime_state.runs.write().unwrap().remove(&self.0);
    }
}

pub(crate) struct WasmRunHandle {
    _registration: Arc<RunRegistration>,
    entry: Arc<WasmRunEntry>,
}

impl WasmRunHandle {
    pub(crate) fn prepare_join(&self, cancel: bool) -> Result<()> {
        reentrancy::check_worker_wait(&self.entry.join_handle, "background run")?;
        if cancel {
            self.entry.cancel_tx.request();
        }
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

    pub(crate) fn join(self) -> Result<()> {
        let handle = self
            .entry
            .join_handle
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow!("join handle already taken"))?;
        handle
            .join()
            .unwrap_or_else(|_| Err(anyhow!("thread panicked")))
    }
}

pub(super) type WorkerResultSender<T> = tokio::sync::oneshot::Sender<Result<T>>;

pub(crate) struct WorkerResultReceiver<T> {
    receiver: tokio::sync::oneshot::Receiver<Result<T>>,
    started: std::time::Instant,
}

impl<T> WorkerResultReceiver<T> {
    pub(crate) async fn recv(self) -> Result<T> {
        let result = self.receiver.await;
        metrics::observe_worker_wait(self.started.elapsed());
        result.map_err(|_| anyhow!("worker stopped unexpectedly"))?
    }

    // Even a fast startup must allow cancellation before publication.
    pub(super) async fn wait_for_startup(self) -> Result<T> {
        tokio::task::yield_now().await;
        self.recv().await
    }
}

pub(super) fn worker_result_channel<T>() -> (WorkerResultSender<T>, WorkerResultReceiver<T>) {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    (
        sender,
        WorkerResultReceiver {
            receiver,
            started: std::time::Instant::now(),
        },
    )
}

pub(super) struct WorkerStartup {
    pub(super) caller_chain: CallChain,
    pub(super) ready_tx: WorkerResultSender<()>,
    pub(super) cancelled: Arc<AtomicBool>,
}

pub(super) struct CancelStartup {
    engine: Engine,
    flag: std::sync::Weak<AtomicBool>,
}

impl CancelStartup {
    pub(super) fn new(engine: &Engine) -> Self {
        Self {
            engine: engine.clone(),
            flag: std::sync::Weak::new(),
        }
    }

    pub(super) fn arm(&mut self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.flag = Arc::downgrade(&flag);
        flag
    }
}

impl Drop for CancelStartup {
    fn drop(&mut self) {
        if let Some(flag) = self.flag.upgrade() {
            flag.store(true, Ordering::Release);
            drop(flag); // Only the worker should keep the epoch ticker alive.
            let worker = self.flag.clone();
            crate::runtime::wasm_fiber::interrupt_until(&self.engine, move || {
                worker.strong_count() == 0
            });
        }
    }
}

impl WorkerStartup {
    pub(super) fn channel(
        engine: &Engine,
    ) -> (Self, impl std::future::Future<Output = Result<()>>) {
        let (ready_tx, ready_rx) = worker_result_channel();
        let mut guard = CancelStartup::new(engine);
        let cancelled = guard.arm();
        let startup = Self {
            caller_chain: current_call_chain(),
            ready_tx,
            cancelled,
        };
        let ready = async move {
            // The store releases its flag before publication. An earlier
            // drop of this future interrupts even a CPU-bound start function.
            let _guard = guard;
            ready_rx.wait_for_startup().await
        };
        (startup, ready)
    }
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

    pub(super) fn batch(
        calls: Vec<(Option<String>, String, Vec<RmpvValue>)>,
        chain: &[ThreadId],
    ) -> Vec<Self> {
        let caller = current_session_id();
        calls
            .into_iter()
            .map(|call| {
                Self::from(call)
                    .with_caller_session_id(caller)
                    .with_call_chain(chain.to_vec())
            })
            .collect()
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

pub(super) async fn join_worker(handle: JoinHandle<Result<()>>) -> Result<()> {
    while !handle.is_finished() {
        tokio::task::yield_now().await;
    }
    handle
        .join()
        .unwrap_or_else(|_| Err(anyhow!("thread panicked")))
}

pub(super) async fn join_closing_worker(
    slot: &Mutex<Option<JoinHandle<Result<()>>>>,
) -> Result<()> {
    // Saved proxies check the worker ID while the join yields TX.
    let handle = slot.lock().unwrap().take();
    let Some(handle) = handle else { return Ok(()) };
    let started = std::time::Instant::now();
    let result = join_worker(handle).await;
    metrics::observe_worker_wait(started.elapsed());
    result
}

// If the starting fiber is cancelled after the worker sends its canceler
// but before TX registers the run, the channel drops this guard.
struct PendingRun(Option<WasmFiberCanceler>);

impl Drop for PendingRun {
    fn drop(&mut self) {
        if let Some(canceler) = self.0.take() {
            canceler.request();
        }
    }
}

pub(super) async fn start_command(
    name: &str,
    execution: ModuleExecution,
    streams: Option<pipe::PipeWasiStreams>,
    run: impl FnOnce(WasmFiber) -> Result<()> + Send + 'static,
) -> Result<(JoinHandle<Result<()>>, WasmFiberCanceler)> {
    let (canceler_tx, canceler_rx) = worker_result_channel();
    let handle = spawn_tt_thread(name.to_string(), move || {
        let cancelled = || canceler_tx.is_closed();
        let store = execution.init_store(match streams {
            Some(streams) => store::StoreIo::Pipe(streams),
            None => store::StoreIo::Files(&cancelled),
        })?;
        let fiber = WasmFiber::new(store, execution.instance_pre)?;
        if canceler_tx
            .send(Ok(PendingRun(Some(fiber.canceler()))))
            .is_err()
        {
            return Ok(());
        }
        run(fiber)
    })?;
    let mut pending = match canceler_rx.wait_for_startup().await {
        Ok(pending) => pending,
        Err(err) => {
            // Initialization failures are returned by the worker itself.
            join_worker(handle).await?;
            return Err(err);
        }
    };
    lifecycle::ensure_running()?;
    let cancel_tx = pending.0.take().expect("new run has a canceler");
    Ok((handle, cancel_tx))
}

/// Run a loaded module in a background thread, returning a join handle.
pub async fn tt_wasm_run_module(
    module_uid: String,
    config: Option<WasmConfig>,
) -> Result<WasmRunHandle> {
    lifecycle::ensure_running()?;
    let execution = ModuleExecution::get(&module_uid, config)?;
    let run_id = runtime_state.next_run_uid.fetch_add(1, Ordering::Relaxed);
    let registration = Arc::new(RunRegistration(run_id));
    let worker_registration = Arc::clone(&registration);
    let (handle, cancel_tx) = start_command("wasm", execution, None, move |fiber| {
        let _registration = worker_registration;
        fiber.block_on()
    })
    .await?;
    let entry = Arc::new(WasmRunEntry {
        cancel_tx,
        join_handle: Mutex::new(Some(handle)),
    });
    runtime_state
        .runs
        .write()
        .unwrap()
        .insert(run_id, Arc::clone(&entry));
    Ok(WasmRunHandle {
        _registration: registration,
        entry,
    })
}

fn submit_stateless<T>(
    module_uid: &str,
    submit: impl FnOnce(&mut StatelessWorkerPool, ModuleExecution, WorkerResultSender<T>) -> Result<()>,
) -> Result<WorkerResultReceiver<T>> {
    lifecycle::ensure_running()?;
    let execution = ModuleExecution::get(module_uid, None)?;
    let (tx, rx) = worker_result_channel();
    let mut pool = runtime_state.stateless_workers.lock().unwrap();
    let pool = match pool.as_mut() {
        Some(pool) => pool,
        None => pool.insert(StatelessWorkerPool::new()?),
    };
    submit(pool, execution, tx)?;
    Ok(rx)
}

pub(crate) fn start_wasm_call_function(
    module_uid: String,
    interface: Option<String>,
    func: String,
    args: Vec<RmpvValue>,
) -> Result<WorkerResultReceiver<RmpvValue>> {
    let job = CallJob::new(interface, func, args)
        .with_caller_session_id(current_session_id())
        .with_call_chain(current_call_chain());
    submit_stateless(&module_uid, |pool, execution, tx| {
        pool.submit_call(execution, job, tx)
    })
}

pub(crate) fn start_wasm_call_functions(
    module_uid: String,
    calls: Vec<(Option<String>, String, Vec<RmpvValue>)>,
) -> Result<WorkerResultReceiver<Vec<RmpvValue>>> {
    let chain = current_call_chain();
    let jobs = CallJob::batch(calls, &chain);
    submit_stateless(&module_uid, |pool, execution, tx| {
        pool.submit_batch(execution, jobs, &chain, tx)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_result_distinguishes_success_failure_and_disconnect() {
        let rt = Builder::new_current_thread().build().unwrap();
        let (tx, rx) = worker_result_channel();
        tx.send(Ok(42)).unwrap();
        assert_eq!(rt.block_on(rx.recv()).unwrap(), 42);
        let (tx, rx) = worker_result_channel::<()>();
        tx.send(Err(anyhow!("guest error"))).unwrap();
        assert_eq!(
            rt.block_on(rx.recv()).unwrap_err().to_string(),
            "guest error"
        );
        let (tx, rx) = worker_result_channel::<()>();
        drop(tx);
        assert_eq!(
            rt.block_on(rx.recv()).unwrap_err().to_string(),
            "worker stopped unexpectedly"
        );
    }

    #[test]
    fn cancelling_a_waiter_closes_its_queued_command() {
        let (tx, rx) = worker_result_channel::<()>();
        assert!(!tx.is_closed());
        drop(rx.recv());
        assert!(tx.is_closed());
    }

    #[test]
    fn closing_worker_releases_the_lock_before_yielding_and_preserves_its_error() {
        use std::future::Future;
        use std::task::{Context, Waker};

        let (tx, rx) = std_mpsc::channel();
        let handle = thread::spawn(move || {
            rx.recv_timeout(Duration::from_secs(5))?;
            Err(anyhow!("worker failed"))
        });
        let slot = Mutex::new(Some(handle));
        let mut join = std::pin::pin!(join_closing_worker(&slot));
        assert!(join
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        assert!(slot.try_lock().unwrap().is_none());
        tx.send(()).unwrap();
        let rt = Builder::new_current_thread().build().unwrap();
        assert_eq!(rt.block_on(join).unwrap_err().to_string(), "worker failed");
    }
}
