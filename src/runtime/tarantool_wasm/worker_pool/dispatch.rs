use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{SyncSender, TrySendError},
        Arc,
    },
    thread::ThreadId,
};

use super::super::reentrancy::tx_host_call_active;
use anyhow::{anyhow, Result};

pub(super) const QUEUE_CAPACITY: usize = 32;

pub(super) struct WorkerState {
    pub(super) online: AtomicBool,
    pending: AtomicUsize,
}

impl WorkerState {
    pub(super) fn new() -> Self {
        Self {
            online: AtomicBool::new(true),
            pending: AtomicUsize::new(0),
        }
    }

    pub(super) fn complete(&self) {
        self.pending.fetch_sub(1, Ordering::Release);
    }
}

struct Worker<T> {
    id: ThreadId,
    sender: SyncSender<T>,
    state: Arc<WorkerState>,
}

pub(super) struct Dispatcher<T> {
    workers: Vec<Worker<T>>,
    next_worker: usize,
    pub(super) accepting: Arc<AtomicBool>,
}

impl<T> Dispatcher<T> {
    pub(super) fn new(worker_count: usize) -> Self {
        Self {
            workers: Vec::with_capacity(worker_count),
            next_worker: 0,
            accepting: Arc::new(AtomicBool::new(true)),
        }
    }

    pub(super) fn register(
        &mut self,
        id: ThreadId,
        sender: SyncSender<T>,
        state: Arc<WorkerState>,
    ) {
        self.workers.push(Worker { id, sender, state });
    }

    pub(super) fn submit(&mut self, call_chain: &[ThreadId], mut command: T) -> Result<()> {
        if !self.accepting.load(Ordering::Acquire) {
            return Err(anyhow!("stateless WASM worker pool is stopping"));
        }

        let worker_count = self.workers.len();
        let start = self.next_worker % worker_count.max(1);
        self.next_worker = self.next_worker.wrapping_add(1);
        let mut eligible = false;
        let mut saturated = false;
        let (before, after) = self.workers.split_at(start);
        // A callback can wait on a child with an empty call chain. A busy
        // worker may still be about to enter its own callback on TX.
        let idle_only = tx_host_call_active();
        for worker in after.iter().chain(before) {
            if call_chain.contains(&worker.id)
                || (idle_only && worker.state.pending.load(Ordering::Acquire) != 0)
            {
                continue;
            }
            eligible = true;
            if !worker.state.online.load(Ordering::Acquire) {
                continue;
            }
            worker.state.pending.fetch_add(1, Ordering::Relaxed);
            match worker.sender.try_send(command) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(returned)) => {
                    worker.state.complete();
                    command = returned;
                    saturated = true;
                }
                Err(TrySendError::Disconnected(returned)) => {
                    worker.state.online.store(false, Ordering::Release);
                    worker.state.complete();
                    command = returned;
                }
            }
        }

        if !eligible && worker_count != 0 {
            if call_chain.is_empty() {
                return Err(anyhow!(
                    "no idle stateless WASM worker is available during a TX host call"
                ));
            }
            return Err(anyhow!(
                "no stateless WASM worker is available outside the active call chain (pool size {worker_count})"
            ));
        }
        if saturated {
            return Err(anyhow!(
                "stateless WASM worker pool is saturated ({worker_count} workers, queue capacity {QUEUE_CAPACITY} per worker)"
            ));
        }
        Err(anyhow!("stateless WASM worker pool has no live workers"))
    }

    pub(super) fn shutdown(&mut self) {
        self.accepting.store(false, Ordering::Release);
        self.workers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
    use std::thread;

    fn pool(count: usize) -> (Dispatcher<usize>, Vec<Receiver<usize>>) {
        let mut pool = Dispatcher::new(count);
        let mut receivers = Vec::new();
        for _ in 0..count {
            let (tx, rx) = sync_channel(QUEUE_CAPACITY);
            let id = thread::spawn(|| thread::current().id()).join().unwrap();
            pool.register(id, tx, Arc::new(WorkerState::new()));
            receivers.push(rx);
        }
        (pool, receivers)
    }

    #[test]
    fn round_robin_wraps_across_workers() {
        let (mut pool, receivers) = pool(3);
        for i in 0..6 {
            pool.submit(&[], i).unwrap();
        }
        for (i, rx) in receivers.iter().enumerate() {
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), [i, i + 3]);
        }
    }

    #[test]
    fn wrapping_cursor_still_visits_each_worker() {
        let (mut pool, receivers) = pool(3);
        pool.next_worker = usize::MAX;
        pool.submit(&[pool.workers[0].id, pool.workers[1].id], 42)
            .unwrap();
        assert_eq!(receivers[2].try_recv(), Ok(42));
        pool.submit(&[], 7).unwrap();
        assert_eq!(receivers[0].try_recv(), Ok(7));
    }

    #[test]
    fn skips_every_worker_in_the_call_chain() {
        let (mut pool, receivers) = pool(3);
        let chain = [pool.workers[0].id, pool.workers[1].id];
        pool.submit(&chain, 42).unwrap();
        assert_eq!(receivers[2].try_recv(), Ok(42));
        let err = pool
            .submit(&[chain[0], chain[1], pool.workers[2].id], 7)
            .unwrap_err();
        assert!(err.to_string().contains("outside the active call chain"));
        assert!(receivers
            .iter()
            .all(|rx| rx.try_recv() == Err(TryRecvError::Empty)));
    }

    #[test]
    fn child_fiber_never_queues_behind_a_callback() {
        use super::super::super::reentrancy::install_for_fiber;

        let (mut pool, receivers) = pool(2);
        pool.submit(&[], 1).unwrap();
        pool.submit(&[], 2).unwrap();
        // Only one callback has reached TX. The other job is still queued.
        let _first = install_for_fiber(1, vec![pool.workers[0].id]);
        let err = pool.submit(&[], 3).unwrap_err();
        assert!(err.to_string().contains("no idle stateless"));
        assert_eq!(receivers[1].try_recv(), Ok(2));
        pool.workers[1].state.complete();
        pool.submit(&[], 4).unwrap();
        assert_eq!(receivers[0].try_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(receivers[1].try_recv(), Ok(4));
    }

    #[test]
    fn full_queue_falls_back_without_losing_the_command() {
        let (mut pool, receivers) = pool(2);
        for i in 0..QUEUE_CAPACITY {
            pool.submit(&[pool.workers[1].id], i).unwrap();
        }
        pool.submit(&[], 42).unwrap();
        assert_eq!(receivers[1].try_recv(), Ok(42));
        assert_eq!(receivers[0].try_iter().count(), QUEUE_CAPACITY);
    }

    #[test]
    fn saturation_ends_as_soon_as_a_slot_is_free() {
        let (mut pool, receivers) = pool(2);
        for i in 0..2 * QUEUE_CAPACITY {
            pool.submit(&[], i).unwrap();
        }
        assert!(pool
            .submit(&[], 99)
            .unwrap_err()
            .to_string()
            .contains("saturated"));
        assert_eq!(receivers[0].try_recv(), Ok(0));
        pool.submit(&[], 100).unwrap();
        assert_eq!(receivers[0].try_iter().last(), Some(100));
    }

    #[test]
    fn disconnected_worker_is_marked_offline_and_skipped() {
        let (mut pool, mut receivers) = pool(2);
        drop(receivers.remove(0));
        pool.submit(&[], 42).unwrap();
        assert!(!pool.workers[0].state.online.load(Ordering::Acquire));
        assert_eq!(receivers[0].try_recv(), Ok(42));
        drop(receivers);
        assert!(pool
            .submit(&[], 7)
            .unwrap_err()
            .to_string()
            .contains("no live workers"));
    }

    #[test]
    fn offline_workers_never_receive_commands() {
        let (mut pool, receivers) = pool(1);
        pool.workers[0].state.online.store(false, Ordering::Release);
        assert!(pool
            .submit(&[], 7)
            .unwrap_err()
            .to_string()
            .contains("no live workers"));
        assert_eq!(receivers[0].try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn shutdown_rejects_submissions_and_disconnects_all_queues() {
        let (mut pool, receivers) = pool(2);
        pool.submit(&[], 7).unwrap();
        pool.shutdown();
        pool.shutdown();
        assert!(!pool.accepting.load(Ordering::Acquire));
        assert!(pool
            .submit(&[], 8)
            .unwrap_err()
            .to_string()
            .contains("stopping"));
        assert_eq!(receivers[0].try_recv(), Ok(7));
        for rx in receivers {
            assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
        }
    }
}
