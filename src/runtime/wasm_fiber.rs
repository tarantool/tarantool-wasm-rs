use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use anyhow::{anyhow, Result};
use tokio::{
    runtime::Builder,
    task::{AbortHandle, JoinHandle},
};
use wasmtime::{component::InstancePre, Engine, Store, UpdateDeadline};
use wasmtime_wasi::p2::bindings::CommandPre;
use wasmtime_wasi::I32Exit;

use crate::runtime::{
    lifecycle::{self, RuntimeLifecycle},
    metrics,
    tarantool_wasm::SyncWasmStates,
};

fn handle_command_result(result: wasmtime::Result<Result<(), ()>>) -> Result<()> {
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(())) => Err(anyhow!("WASI command returned failure")),
        Err(err) => match err.downcast_ref::<I32Exit>() {
            Some(I32Exit(0)) => Ok(()),
            Some(I32Exit(status)) => Err(anyhow!("WASI command exited with status {status}")),
            None => {
                metrics::observe_trap(&err);
                Err(err.into())
            }
        },
    }
}

const EXECUTION_RUNNING: u8 = 0;
const EXECUTION_CANCELED: u8 = 1;
const EXECUTION_COMPLETED: u8 = 2;

/// Every store sharing an engine must extend its deadline on a pipe tick.
/// Shutdown remains global and takes precedence over local cancellation.
pub(crate) fn configure_epoch_deadline(
    store: &mut Store<SyncWasmStates>,
    canceled: impl Fn() -> bool + Send + Sync + 'static,
) {
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |_| {
        if lifecycle::state() != RuntimeLifecycle::Running {
            return Err(wasmtime::Error::msg("WASM runtime is stopping"));
        }
        if canceled() {
            return Err(wasmtime::Error::msg("WASM execution canceled"));
        }
        Ok(UpdateDeadline::Continue(1))
    });
}

// Tick immediately even if the OS refuses a helper thread. A concurrent
// deadline renewal can miss the first tick, so repeat until the guest exits.
pub(crate) fn interrupt_until(engine: &Engine, finished: impl Fn() -> bool + Send + 'static) {
    engine.increment_epoch();
    if finished() {
        return;
    }
    let engine = engine.clone();
    let _ = thread::Builder::new()
        .name("wasm-epoch-cancel".into())
        .spawn(move || loop {
            thread::sleep(Duration::from_millis(2));
            if finished() {
                break;
            }
            engine.increment_epoch();
        });
}

struct CompletionGuard(Arc<AtomicU8>);

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        // A completion and a cancellation request compete for one decision.
        let _ = self.0.compare_exchange(
            EXECUTION_RUNNING,
            EXECUTION_COMPLETED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

pub(crate) enum WasmFiberStatus {
    Finished,
    Canceled,
}

#[derive(Clone)]
pub(crate) struct WasmFiberCanceler {
    task: AbortHandle,
    state: Arc<AtomicU8>,
    engine: Engine,
}

impl WasmFiberCanceler {
    pub(crate) fn request(&self) {
        // The CAS linearizes cancel against task completion. A completed guest
        // keeps its original outcome, even when the two happen concurrently.
        let first = match self.state.compare_exchange(
            EXECUTION_RUNNING,
            EXECUTION_CANCELED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => true,
            Err(EXECUTION_CANCELED) => false,
            Err(_) => return,
        };
        self.task.abort();
        if first {
            let task = self.task.clone();
            interrupt_until(&self.engine, move || task.is_finished());
        } else {
            self.engine.increment_epoch();
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(task: AbortHandle) -> Self {
        Self {
            task,
            state: Arc::new(AtomicU8::new(EXECUTION_RUNNING)),
            engine: Engine::default(),
        }
    }
}

pub(crate) struct WasmFiber {
    rt: tokio::runtime::Runtime,
    handle: JoinHandle<Result<()>>,
    canceler: WasmFiberCanceler,
}

impl WasmFiber {
    pub fn new(
        mut store: Store<SyncWasmStates>,
        instance_pre: InstancePre<SyncWasmStates>,
    ) -> Result<Self> {
        // Timers are needed for clocks to work properly in WASI.
        let rt = Builder::new_current_thread()
            .enable_time()
            .enable_io()
            .build()
            .unwrap();
        let cancel_state = Arc::new(AtomicU8::new(EXECUTION_RUNNING));
        let completion = CompletionGuard(Arc::clone(&cancel_state));
        let engine = store.engine().clone();
        let state = Arc::clone(&cancel_state);
        configure_epoch_deadline(&mut store, move || {
            state.load(Ordering::Acquire) == EXECUTION_CANCELED
        });
        store.data_mut().transactions_allowed = true;
        let command_pre = CommandPre::new(instance_pre)?;

        let handle = rt.spawn(async move {
            let _completion = completion;
            let started = std::time::Instant::now();
            let command_result = command_pre.instantiate_async(&mut store).await;
            metrics::observe_instantiation(started.elapsed());
            let command = command_result?;

            let fuel_before = store.get_fuel().ok();
            let started = std::time::Instant::now();
            let run_result = command.wasi_cli_run().call_run(&mut store).await;
            metrics::observe_guest_execution(started.elapsed());
            metrics::observe_fuel(fuel_before, store.get_fuel().ok());
            handle_command_result(run_result)
        });
        let canceler = WasmFiberCanceler {
            task: handle.abort_handle(),
            state: cancel_state,
            engine,
        };
        Ok(WasmFiber {
            rt,
            handle,
            canceler,
        })
    }

    pub(crate) fn canceler(&self) -> WasmFiberCanceler {
        self.canceler.clone()
    }

    pub(crate) fn block_on(self) -> Result<()> {
        self.block_on_status().map(|_| ())
    }

    pub(crate) fn block_on_status(self) -> Result<WasmFiberStatus> {
        let result = self.rt.block_on(self.handle);
        // The task guard and request() decide the winner before join completes.
        if self.canceler.state.load(Ordering::Acquire) == EXECUTION_CANCELED {
            return Ok(WasmFiberStatus::Canceled);
        }
        result??;
        Ok(WasmFiberStatus::Finished)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_and_completion_have_one_winner() {
        use std::sync::Barrier;

        let rt = Builder::new_current_thread().build().unwrap();
        for _ in 0..100 {
            let barrier = Arc::new(Barrier::new(2));
            let finish = Arc::clone(&barrier);
            let state = Arc::new(AtomicU8::new(EXECUTION_RUNNING));
            let guard = CompletionGuard(Arc::clone(&state));
            let task = rt.spawn(async move {
                finish.wait();
                drop(guard);
            });
            let canceler = WasmFiberCanceler {
                task: task.abort_handle(),
                state: Arc::clone(&state),
                engine: Engine::default(),
            };
            let cancel_thread = thread::spawn(move || {
                barrier.wait();
                canceler.request();
            });
            rt.block_on(task).unwrap();
            cancel_thread.join().unwrap();
            assert!(matches!(
                state.load(Ordering::Acquire),
                EXECUTION_CANCELED | EXECUTION_COMPLETED
            ));
        }
    }

    #[test]
    fn cancel_wakes_a_parked_command_and_is_idempotent() {
        let rt = Builder::new_current_thread().enable_time().build().unwrap();
        let task = rt.spawn(std::future::pending::<()>());
        let canceler = WasmFiberCanceler::for_test(task.abort_handle());
        rt.block_on(async {
            tokio::task::yield_now().await;
            canceler.request();
            canceler.request();
            let result = tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap();
            assert!(result.unwrap_err().is_cancelled());
        });
    }
}
