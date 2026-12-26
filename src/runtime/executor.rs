//! Execution helpers bridging the async Wasmtime runtime with Tarantool's
//! cooperative multitasking environment.

use std::sync::Arc;
use std::time::Instant;

use crate::bindings::handles::NativeHandles;
use crate::runtime::{
    metrics,
    tarantool_wasm::{install_call_chain, CallChain},
    tx::{tx_push, TxCtx},
    tx_fiber::TxFiber,
};
use tokio::sync::oneshot;

/// An executor carrying the guest call chain to the fiber that runs the host call.
pub(crate) struct ChainedExecutor {
    pub(crate) inner: Executor,
    pub(crate) call_chain: CallChain,
    pub(crate) handles: Arc<NativeHandles>,
}

impl ChainedExecutor {
    pub(crate) async fn execute<F, R>(self, task: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let Self {
            inner,
            call_chain,
            handles,
        } = self;
        let (tx, rx) = oneshot::channel();
        let job = move || {
            // A synchronous trigger runs on this fiber while the guest waits.
            let result = {
                let _guard = install_call_chain(call_chain);
                task()
            };
            // Cancellation may already have destroyed the store. Keep all borrowed
            // native pointers alive through the call, then allow table mutation again.
            drop(handles);
            let _ = tx.send(result);
        };
        match &inner {
            Executor::TxPush => {
                let queued_at = Instant::now();
                tx_push(Box::new(TxCtx {
                    cb: Box::new(move || {
                        metrics::observe_tx_wait(queued_at.elapsed());
                        job();
                    }),
                }))
                .expect("TX submission rejected while a WASM worker is active");
            }
            Executor::TxFiber(fiber) => fiber
                .submit(Box::new(job))
                .unwrap_or_else(|_| panic!("transaction fiber is no longer available")),
        }
        // During shutdown an active worker's jobs run on TX before its lifecycle
        // guard is released.
        rx.await.expect("TX callback dropped without replying")
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Executor {
    /// Push tasks to TX independently while no transaction is open.
    TxPush,
    /// Execute every task on the same fiber to preserve fiber-local transaction state.
    TxFiber(Arc<TxFiber>),
}
