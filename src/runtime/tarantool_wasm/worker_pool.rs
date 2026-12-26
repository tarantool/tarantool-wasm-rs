mod dispatch;

use dispatch::{Dispatcher, QUEUE_CAPACITY};
use std::{
    any::Any,
    cell::RefCell,
    mem::MaybeUninit,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
};

use tokio::runtime::Runtime;

use crate::runtime::signal_stack::install_signal_stack;

use super::{registry::LoadedModule, *};

const MIN_STATELESS_WORKERS: usize = 2;
const MAX_STATELESS_WORKERS: usize = 32;

struct TarantoolSignalStack(libc::stack_t);

impl Drop for TarantoolSignalStack {
    fn drop(&mut self) {
        // Rust has already torn down its signal stack by the time thread-local
        // destructors run. Reinstall Tarantool's stack so CordOnDemand frees
        // the allocation it created, rather than Rust's former mmap.
        let _ = install_signal_stack(&self.0);
    }
}

thread_local! {
    static TARANTOOL_SIGNAL_STACK: RefCell<Option<TarantoolSignalStack>> =
        const { RefCell::new(None) };
}

pub(super) struct StatelessExecution {
    engine: Engine,
    component: Component,
    instance_pre: InstancePre<SyncWasmStates>,
    config: WasmConfig,
    fuel: bool,
    export_cache: Arc<ExportCache>,
}

impl StatelessExecution {
    pub(super) fn new(loaded: LoadedModule) -> Self {
        let engine = if loaded.fuel {
            runtime_state.fuel_engine.clone()
        } else {
            runtime_state.engine.clone()
        };
        Self {
            engine,
            component: loaded.component,
            instance_pre: loaded.instance_pre,
            config: loaded.config,
            fuel: loaded.fuel,
            export_cache: loaded.export_cache,
        }
    }
}

enum StatelessCommand {
    Call {
        execution: StatelessExecution,
        job: CallJob,
        result_tx: WorkerResultSender<RmpvValue>,
        submitted_at: std::time::Instant,
    },
    Batch {
        execution: StatelessExecution,
        jobs: Vec<CallJob>,
        result_tx: WorkerResultSender<Vec<RmpvValue>>,
        submitted_at: std::time::Instant,
    },
}

pub(super) struct StatelessWorkerPool {
    dispatcher: Dispatcher<StatelessCommand>,
    handles: Vec<JoinHandle<Result<()>>>,
}

impl StatelessWorkerPool {
    pub(super) fn new() -> Result<Self> {
        let worker_count = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(MIN_STATELESS_WORKERS)
            .clamp(MIN_STATELESS_WORKERS, MAX_STATELESS_WORKERS);
        let mut dispatcher = Dispatcher::new(worker_count);
        let mut handles = Vec::with_capacity(worker_count);
        let mut pending = Vec::with_capacity(worker_count);

        for index in 0..worker_count {
            let (command_tx, command_rx) = std_mpsc::sync_channel(QUEUE_CAPACITY);
            let (ready_tx, ready_rx) = std_mpsc::sync_channel(1);
            let online = Arc::new(AtomicBool::new(true));
            let worker_online = Arc::clone(&online);
            let worker_accepting = Arc::clone(&dispatcher.accepting);
            let name = format!("wasm-executor-{index}");
            let join_handle = match spawn_tt_thread(name.clone(), move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    run_worker(command_rx, ready_tx, worker_accepting)
                }));
                worker_online.store(false, Ordering::Release);
                result.unwrap_or_else(|panic| {
                    Err(anyhow!(
                        "stateless WASM worker panicked: {}",
                        panic_message(panic.as_ref())
                    ))
                })
            }) {
                Ok(join_handle) => join_handle,
                Err(err) => {
                    stop_started_workers(&mut dispatcher, handles);
                    return Err(err).with_context(|| {
                        format!("failed to start stateless WASM worker `{name}`")
                    });
                }
            };

            dispatcher.register(join_handle.thread().id(), command_tx, online);
            handles.push(join_handle);
            pending.push(ready_rx);
        }
        // Prepare the cords and runtimes concurrently. Nothing can submit
        // work until every worker has reported successful initialization.
        for (index, ready) in pending.into_iter().enumerate() {
            if ready.recv().is_err() {
                let failed = handles.swap_remove(index);
                stop_started_workers(&mut dispatcher, handles);
                return Err(match failed.join() {
                    Ok(Err(err)) => err,
                    Ok(Ok(())) => anyhow!("stateless WASM worker {index} stopped during startup"),
                    Err(panic) => anyhow!(
                        "stateless WASM worker {index} panicked during startup: {}",
                        panic_message(panic.as_ref())
                    ),
                });
            }
        }

        Ok(Self {
            dispatcher,
            handles,
        })
    }

    pub(super) fn submit_call(
        &mut self,
        execution: StatelessExecution,
        job: CallJob,
        result_tx: WorkerResultSender<RmpvValue>,
    ) -> Result<()> {
        let call_chain = job.call_chain.clone();
        self.dispatcher.submit(
            &call_chain,
            StatelessCommand::Call {
                execution,
                job,
                result_tx,
                submitted_at: std::time::Instant::now(),
            },
        )
    }

    pub(super) fn submit_batch(
        &mut self,
        execution: StatelessExecution,
        jobs: Vec<CallJob>,
        call_chain: &[ThreadId],
        result_tx: WorkerResultSender<Vec<RmpvValue>>,
    ) -> Result<()> {
        // An empty batch still has a caller and must skip that worker.
        self.dispatcher.submit(
            call_chain,
            StatelessCommand::Batch {
                execution,
                jobs,
                result_tx,
                submitted_at: std::time::Instant::now(),
            },
        )
    }

    pub(super) fn shutdown(&mut self) {
        self.dispatcher.shutdown();
    }

    pub(super) fn join(self, errors: &mut Vec<String>) {
        for join_handle in self.handles {
            let thread_id = join_handle.thread().id();
            match join_handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(err)) => errors.push(format!(
                    "stateless WASM worker {:?} failed: {err}",
                    thread_id
                )),
                Err(panic) => errors.push(format!(
                    "stateless WASM worker {:?} panicked: {}",
                    thread_id,
                    panic_message(panic.as_ref())
                )),
            }
        }
    }
}

fn run_worker(
    command_rx: std_mpsc::Receiver<StatelessCommand>,
    ready_tx: std_mpsc::SyncSender<()>,
    accepting: Arc<AtomicBool>,
) -> Result<()> {
    prepare_tarantool_worker_thread()?;

    let mut runtime =
        build_worker_runtime().context("failed to initialize stateless WASM worker runtime")?;
    ready_tx
        .send(())
        .map_err(|_| anyhow!("stateless WASM worker startup receiver was dropped"))?;
    let mut scratch = CallScratch::default();

    while let Ok(command) = command_rx.recv() {
        if !accepting.load(Ordering::Acquire) {
            reject_queued_command(command);
            continue;
        }
        let panicked = match command {
            StatelessCommand::Call {
                execution,
                job,
                result_tx,
                submitted_at,
            } => {
                metrics::observe_worker_start(submitted_at.elapsed());
                let (result, panicked) = catch_job_panic(|| {
                    execute_stateless_call(&runtime, execution, job, &mut scratch, &|| {
                        result_tx.is_closed()
                    })
                });
                let _ = result_tx.send(result);
                panicked
            }
            StatelessCommand::Batch {
                execution,
                jobs,
                result_tx,
                submitted_at,
            } => {
                metrics::observe_worker_start(submitted_at.elapsed());
                let (result, panicked) = catch_job_panic(|| {
                    execute_stateless_batch(&runtime, execution, jobs, &mut scratch, &|| {
                        result_tx.is_closed()
                    })
                });
                let _ = result_tx.send(result);
                panicked
            }
        };
        if panicked {
            scratch = CallScratch::default();
            runtime = build_worker_runtime()
                .context("failed to rebuild stateless WASM worker runtime after panic")?;
        }
    }
    Ok(())
}

fn prepare_tarantool_worker_thread() -> Result<()> {
    let rust_signal_stack = current_signal_stack()?;

    // Initialize Tarantool's on-demand cord before its thread-local txpipe so
    // cpipe_destroy() can safely log during TLS teardown. CordOnDemand replaces
    // Rust's signal stack, so preserve both stacks and restore each one for its
    // respective owner.
    let _ = fiber::id();
    let tarantool_signal_stack = current_signal_stack()?;
    TARANTOOL_SIGNAL_STACK.with(|slot| {
        let previous = slot
            .borrow_mut()
            .replace(TarantoolSignalStack(tarantool_signal_stack));
        debug_assert!(previous.is_none());
    });
    install_signal_stack(&rust_signal_stack)
        .context("failed to restore Rust signal stack on stateless WASM worker")
}

fn current_signal_stack() -> Result<libc::stack_t> {
    let mut stack = MaybeUninit::<libc::stack_t>::uninit();
    if unsafe { libc::sigaltstack(ptr::null(), stack.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error())
            .context("failed to query signal stack on stateless WASM worker");
    }
    Ok(unsafe { stack.assume_init() })
}

fn reject_queued_command(command: StatelessCommand) {
    match command {
        StatelessCommand::Call { result_tx, .. } => {
            let _ = result_tx.send(Err(anyhow!("WASM runtime is stopping")));
        }
        StatelessCommand::Batch { result_tx, .. } => {
            let _ = result_tx.send(Err(anyhow!("WASM runtime is stopping")));
        }
    }
}

fn stop_started_workers(
    dispatcher: &mut Dispatcher<StatelessCommand>,
    handles: Vec<JoinHandle<Result<()>>>,
) {
    dispatcher.shutdown();
    for handle in handles {
        let _ = handle.join();
    }
}

fn build_worker_runtime() -> Result<Runtime> {
    let started = std::time::Instant::now();
    let runtime = Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .context("failed to build stateless WASM worker runtime");
    metrics::observe_runtime_setup(started.elapsed());
    runtime
}

fn execute_stateless_call(
    runtime: &Runtime,
    execution: StatelessExecution,
    job: CallJob,
    scratch: &mut CallScratch,
    cancelled: &dyn Fn() -> bool,
) -> Result<RmpvValue> {
    let StatelessExecution {
        engine,
        component,
        instance_pre,
        config,
        fuel,
        export_cache,
    } = execution;
    runtime.block_on(async move {
        let mut store = init_store(&engine, &config, fuel, store::StoreIo::Files(cancelled))?;
        execute_call_job(
            &mut store,
            &instance_pre,
            &component,
            export_cache.as_ref(),
            &job,
            scratch,
        )
        .await
    })
}

fn execute_stateless_batch(
    runtime: &Runtime,
    execution: StatelessExecution,
    jobs: Vec<CallJob>,
    scratch: &mut CallScratch,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<RmpvValue>> {
    let StatelessExecution {
        engine,
        component,
        instance_pre,
        config,
        fuel,
        export_cache,
    } = execution;
    runtime.block_on(async move {
        let mut results = Vec::with_capacity(jobs.len());
        for job in jobs {
            let mut store = init_store(&engine, &config, fuel, store::StoreIo::Files(cancelled))?;
            results.push(
                execute_call_job(
                    &mut store,
                    &instance_pre,
                    &component,
                    export_cache.as_ref(),
                    &job,
                    scratch,
                )
                .await?,
            );
        }
        Ok(results)
    })
}

fn catch_job_panic<T>(f: impl FnOnce() -> Result<T>) -> (Result<T>, bool) {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => (result, false),
        Err(panic) => (
            Err(anyhow!(
                "stateless WASM worker job panicked: {}",
                panic_message(panic.as_ref())
            )),
            true,
        ),
    }
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|message| (*message).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic payload".to_string())
}
