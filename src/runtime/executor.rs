//! Execution helpers bridging the async Wasmtime runtime with Tarantool's
//! cooperative multitasking environment.

use std::sync::Arc;
use std::thread::ThreadId;
use std::time::Instant;

use crate::runtime::{
    metrics,
    tarantool_wasm::install_call_chain,
    tx::{tx_push, TxCtx},
    tx_fiber::{Job, TxFiber},
};
use tokio::sync::oneshot;
use wasmtime_wasi::async_trait;

/// Mode of transactional execution inside Tarantool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxMode {
    /// No transaction is active.
    None,
    /// Transaction has been started.
    Started,
}

/// An abstraction over different executor strategies.
#[async_trait]
pub trait ExecutorImpl: Send + Sync {
    /// Execute the provided task and return its result.
    async fn execute<F, R>(&self, task: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static;
}

/// Executor that schedules tasks to be executed inside Tarantool's transaction
/// thread.
#[derive(Debug)]
pub struct TxPushExecutor;

#[async_trait]
impl ExecutorImpl for TxPushExecutor {
    async fn execute<F, R>(&self, task: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let queued_at = Instant::now();

        let closure = move || {
            metrics::observe_tx_wait(queued_at.elapsed());
            let res = task();
            let _ = tx.send(res);
        };

        tx_push(Box::new(TxCtx {
            cb: Box::new(closure),
        }))
        .expect("TX submission rejected while a WASM worker is active");

        // Every active worker owns a lifecycle guard. During Stopping its
        // TxCtx is moved to the shutdown queue and executed on TX before the
        // guard can be released, so shutdown cannot drop the sender.
        rx.await
            .expect("TX callback dropped despite an active worker lifecycle guard")
    }
}

/// Executor that runs tasks on the dedicated fiber owning the current
/// transaction (see [`crate::runtime::tx_fiber`]).
///
/// Unlike [`TxPushExecutor`], every task is dispatched to the *same* fiber, so
/// fiber-local `box` transaction state is preserved across calls without
/// keeping the guest itself resident on the TX thread.
#[derive(Debug)]
pub struct TxFiberExecutor {
    fiber: Arc<TxFiber>,
}

#[async_trait]
impl ExecutorImpl for TxFiberExecutor {
    async fn execute<F, R>(&self, task: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: Job = Box::new(move || {
            let _ = reply_tx.send(task());
        });

        self.fiber
            .submit(job)
            .unwrap_or_else(|_| panic!("transaction fiber is no longer available"));

        reply_rx
            .await
            .expect("transaction fiber dropped a job without replying")
    }
}

/// An [`Executor`] bound to the call chain of the component instance that owns
/// it.
///
/// Host calls run their task on the TX thread (or on the transaction's
/// dedicated fiber), *not* on the fiber that entered the guest. Anything such a
/// task triggers synchronously (an `on_replace` trigger, a Lua callback, a
/// `wasm.call`) therefore runs on a fiber that has no active call chain, so
/// the re-entrancy check in `reentrancy.rs` would see an empty chain, let the
/// call through, and queue work for a guest thread that is blocked waiting for
/// this very task: a deadlock instead of a clean error. Installing the chain
/// around every task makes that check see the real chain and reject the call.
#[derive(Debug, Clone)]
pub struct ChainedExecutor {
    inner: Executor,
    call_chain: Vec<ThreadId>,
}

impl ChainedExecutor {
    pub(crate) fn new(inner: Executor, call_chain: Vec<ThreadId>) -> Self {
        Self { inner, call_chain }
    }

    /// Execute a closure with the owning instance's call chain installed on
    /// the fiber that runs it.
    pub async fn execute<F, R>(&self, task: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let call_chain = self.call_chain.clone();
        self.inner
            .execute(move || {
                // An empty chain means no guest call is active (e.g. instance
                // setup); there is nothing to protect, so skip the bookkeeping.
                let _guard = (!call_chain.is_empty()).then(|| install_call_chain(call_chain));
                task()
            })
            .await
    }
}

/// Public enum selecting between available executor implementations.
#[derive(Debug, Clone)]
pub enum Executor {
    /// Push each task to the transaction thread independently. Used whenever no
    /// Tarantool transaction is open.
    TxPush,
    /// Run each task on the dedicated fiber that owns the open transaction.
    TxFiber(Arc<TxFiber>),
}

impl Executor {
    /// Execute a closure using the selected strategy.
    pub async fn execute<F, R>(&self, task: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        match self {
            Executor::TxPush => TxPushExecutor.execute(task).await,
            Executor::TxFiber(fiber) => {
                TxFiberExecutor {
                    fiber: Arc::clone(fiber),
                }
                .execute(task)
                .await
            }
        }
    }
}
