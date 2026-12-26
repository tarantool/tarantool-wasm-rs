use super::*;

pub(crate) type CallChain = Vec<ThreadId>;

thread_local! {
    static ACTIVE_CALL_CHAINS: std::cell::RefCell<HashMap<fiber::FiberId, CallChain>> =
        std::cell::RefCell::default();
}

pub(super) fn current_call_chain() -> CallChain {
    debug_assert_tx_thread();
    if !tx_host_call_active() {
        return Vec::new();
    }
    let fiber_id = fiber::id();
    ACTIVE_CALL_CHAINS.with_borrow(|active| active.get(&fiber_id).cloned().unwrap_or_default())
}

pub(super) fn tx_host_call_active() -> bool {
    ACTIVE_CALL_CHAINS.with_borrow(|active| !active.is_empty())
}

fn waiting_for_callback(target: ThreadId) -> bool {
    ACTIVE_CALL_CHAINS
        .with_borrow(|active| active.values().any(|other| other.last() == Some(&target)))
}

// Two independent callbacks can wait on each other even if neither local
// chain contains a cycle.
pub(super) fn target_is_active(chain: &[ThreadId], target: ThreadId) -> bool {
    !chain.is_empty() && (chain.contains(&target) || waiting_for_callback(target))
}

pub(super) fn ensure_target_not_active(target: ThreadId, description: &str) -> Result<CallChain> {
    let chain = current_call_chain();
    check_target(&chain, target, description)?;
    Ok(chain)
}

pub(super) fn check_worker_wait(
    worker: &Mutex<Option<JoinHandle<Result<()>>>>,
    description: &str,
) -> Result<()> {
    let chain = current_call_chain();
    if !chain.is_empty() {
        if let Some(handle) = worker.lock().unwrap().as_ref() {
            check_target(&chain, handle.thread().id(), description)?;
        }
    }
    Ok(())
}

pub(super) fn check_target(chain: &[ThreadId], target: ThreadId, description: &str) -> Result<()> {
    if target_is_active(chain, target) {
        let mut cycle = chain.iter().map(|id| format!("{id:?}")).collect::<Vec<_>>();
        cycle.push(format!("{target:?}"));
        return Err(anyhow!(
            "reentrant WASM call rejected for {description}: {}",
            cycle.join(" -> ")
        ));
    }
    Ok(())
}

pub(crate) struct ActiveCallChainGuard {
    fiber_id: fiber::FiberId,
    previous: Option<CallChain>,
}

impl Drop for ActiveCallChainGuard {
    fn drop(&mut self) {
        ACTIVE_CALL_CHAINS.with_borrow_mut(|active| {
            if let Some(previous) = self.previous.take() {
                active.insert(self.fiber_id, previous);
            } else {
                active.remove(&self.fiber_id);
            }
        });
    }
}

pub(crate) fn install_call_chain(chain: CallChain) -> ActiveCallChainGuard {
    debug_assert_tx_thread();
    install_for_fiber(fiber::id(), chain)
}

pub(super) fn install_for_fiber(
    fiber_id: fiber::FiberId,
    chain: CallChain,
) -> ActiveCallChainGuard {
    let previous = ACTIVE_CALL_CHAINS.with_borrow_mut(|active| active.insert(fiber_id, chain));
    ActiveCallChainGuard { fiber_id, previous }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_waiting_for_current_worker_or_ancestor() {
        let parent = thread::current().id();
        let child = thread::spawn(|| thread::current().id()).join().unwrap();
        let chain = [parent, child];
        for worker in chain {
            let err = check_target(&chain, worker, "session").unwrap_err();
            assert!(err.to_string().contains("reentrant WASM call rejected"));
        }
    }

    #[test]
    fn only_nested_waiters_skip_a_parallel_callback() {
        let caller = thread::current().id();
        let target = thread::spawn(|| thread::current().id()).join().unwrap();
        let guard = install_for_fiber(1, vec![target]);
        assert!(target_is_active(&[caller], target));
        assert!(!target_is_active(&[], target));
        drop(guard);
        assert!(!target_is_active(&[caller], target));
    }

    #[test]
    fn allows_waiting_for_an_unrelated_worker() {
        let worker = thread::spawn(|| thread::current().id()).join().unwrap();
        check_target(&[thread::current().id()], worker, "session").unwrap();
    }
}
