mod queue;
mod stdio;

use std::sync::mpsc as std_mpsc;

use anyhow::{anyhow, Result};
use bytes::Bytes;

use super::*;
pub(crate) use stdio::PipeWasiStreams;
use stdio::{bounded_stdio, PipeEndpoints};

pub const DEFAULT_PIPE_CAPACITY: usize = 64 * 1024;
pub const MAX_PIPE_CAPACITY: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PipeStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug)]
pub(crate) enum PipeTerminalResult {
    Success,
    GuestError(String),
    Canceled,
    RuntimeError(String),
}

impl PipeTerminalResult {
    pub(crate) fn into_result(self) -> Result<()> {
        match self {
            Self::Success => Ok(()),
            Self::GuestError(message) | Self::RuntimeError(message) => Err(anyhow!(message)),
            Self::Canceled => Err(anyhow!("canceled")),
        }
    }
}

pub(crate) struct PipeControlBlock {
    pipe_id: u64,
    join: Mutex<Option<JoinHandle<Result<()>>>>,
    cancel_tx: WasmFiberCanceler,
    endpoints: PipeEndpoints,
    read_any_eof: Mutex<[bool; 2]>,
    terminal: Arc<Mutex<Option<PipeTerminalResult>>>,
}

impl PipeControlBlock {
    fn new(
        pipe_id: u64,
        join_handle: JoinHandle<Result<()>>,
        cancel_tx: WasmFiberCanceler,
        endpoints: PipeEndpoints,
        terminal: Arc<Mutex<Option<PipeTerminalResult>>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pipe_id,
            join: Mutex::new(Some(join_handle)),
            cancel_tx,
            endpoints,
            read_any_eof: Mutex::new([false, false]),
            terminal,
        })
    }

    fn is_finished(&self) -> bool {
        self.join
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    // Only shutdown may join a worker that has not yet returned.
    fn join(&self) -> PipeTerminalResult {
        let mut handle = self.join.lock().unwrap();
        if let Some(worker) = handle.take() {
            if worker.join().is_err() {
                *self.terminal.lock().unwrap() = Some(PipeTerminalResult::RuntimeError(
                    "pipe worker thread panicked".into(),
                ));
            }
        }
        self.terminal.lock().unwrap().clone().unwrap_or_else(|| {
            PipeTerminalResult::RuntimeError("pipe worker did not publish a terminal result".into())
        })
    }

    pub(crate) fn wait_join_for_cleanup(&self) -> Result<()> {
        match self.join() {
            PipeTerminalResult::RuntimeError(message) => Err(anyhow!(message)),
            _ => Ok(()),
        }
    }

    pub(crate) fn cancel(&self) {
        // Latch cancellation before closing stdin can wake a waiting guest.
        if self.terminal.lock().unwrap().is_none() {
            self.cancel_tx.request();
        }
        self.endpoints.stdin.close();
    }

    fn close_streams(&self) {
        self.endpoints.stdin.close();
        self.endpoints.stdout.discard_and_close();
        self.endpoints.stderr.discard_and_close();
    }
}

pub(crate) type PipeRegistryEntry = Arc<PipeControlBlock>;

#[derive(Clone)]
pub(crate) struct WasmPipeProcess {
    control: Arc<PipeControlBlock>,
}

impl WasmPipeProcess {
    pub(crate) fn id(&self) -> u64 {
        self.control.pipe_id
    }

    pub(crate) fn try_write(&self, data: &[u8]) -> Result<bool> {
        self.control.endpoints.stdin.try_write(data)
    }

    pub(crate) fn try_read(
        &self,
        stream: PipeStream,
        max_bytes: usize,
    ) -> Result<Option<(Bytes, bool)>> {
        match stream {
            PipeStream::Stdout => self.control.endpoints.stdout.try_read(max_bytes),
            PipeStream::Stderr => self.control.endpoints.stderr.try_read(max_bytes),
        }
    }

    pub(crate) fn try_read_any(
        &self,
        max_bytes: usize,
    ) -> Result<Option<(Option<PipeStream>, Bytes, bool)>> {
        let mut eof = self.control.read_any_eof.lock().unwrap();
        for (index, stream) in [PipeStream::Stdout, PipeStream::Stderr]
            .into_iter()
            .enumerate()
        {
            if !eof[index] {
                if let Some((data, at_eof)) = self.try_read(stream, max_bytes)? {
                    eof[index] = at_eof;
                    return Ok(Some((Some(stream), data, at_eof)));
                }
            }
        }
        Ok((eof[0] && eof[1]).then_some((None, Bytes::new(), true)))
    }

    pub(crate) fn close_stdin(&self) {
        self.control.endpoints.stdin.close();
    }

    pub(crate) fn cancel(&self) {
        self.control.cancel();
    }

    pub(crate) fn try_join(&self, close: bool) -> Result<bool> {
        if !self.control.is_finished() {
            return Ok(false);
        }
        let result = self.control.join();
        runtime_state.pipes.write().unwrap().remove(&self.id());
        if close {
            self.control.close_streams();
            if let PipeTerminalResult::RuntimeError(message) = result {
                return Err(anyhow!(message));
            }
        } else {
            result.into_result()?;
        }
        Ok(true)
    }

    pub(crate) fn is_alive(&self) -> bool {
        !self.control.is_finished()
            && self.control.terminal.lock().unwrap().is_none()
            && !self.control.endpoints.outputs_closed()
    }

    pub(crate) fn abandon(&self) {
        self.control.close_streams();
        self.control.cancel();
    }
}

fn validate_capacity(capacity: usize) -> Result<()> {
    if !(1..=MAX_PIPE_CAPACITY).contains(&capacity) {
        return Err(anyhow!(
            "pipe capacity must be between 1 and {MAX_PIPE_CAPACITY} bytes"
        ));
    }
    Ok(())
}

pub fn tt_wasm_pipe_spawn(
    module_uid: String,
    config: Option<WasmConfig>,
    capacity: usize,
) -> Result<WasmPipeProcess> {
    lifecycle::ensure_running()?;
    reap_finished_pipes();
    validate_capacity(capacity)?;
    let loaded = runtime_state
        .modules
        .read()
        .unwrap()
        .get(&module_uid)
        .ok_or_else(|| anyhow!("module `{module_uid}` not found"))?
        .clone();
    let mut cfg = loaded.config;
    if let Some(config) = config {
        cfg = config;
    }
    if cfg.max_instructions.is_some() && !loaded.fuel {
        return Err(anyhow!(
            "module `{module_uid}` was loaded without fuel support"
        ));
    }
    let fuel = loaded.fuel;
    let instance_pre = loaded.instance_pre;
    let (streams, endpoints) = bounded_stdio(capacity);
    let terminal = Arc::new(Mutex::new(None));
    let worker_terminal = Arc::clone(&terminal);
    let (canceler_tx, canceler_rx) = std_mpsc::channel();
    let handle = spawn_tt_thread("wasm-pipe".to_string(), move || {
        let engine = if fuel {
            &runtime_state.fuel_engine
        } else {
            &runtime_state.engine
        };
        let wasi_view = match SyncWasmStates::new_with_pipe(cfg.clone(), streams) {
            Ok(state) => state,
            Err(err) => {
                let message = format!("{err:#}");
                let _ = canceler_tx.send(Err(anyhow!(message.clone())));
                return Err(anyhow!(message));
            }
        };
        let mut store = Store::new(engine, wasi_view);
        store.limiter(|state| &mut state.limits);
        if fuel {
            let _ = store.set_fuel(cfg.max_instructions.unwrap_or(u64::MAX));
        }
        crate::runtime::wasm_fiber::configure_epoch_deadline(&mut store, None);
        let fiber = WasmFiber::new(store, instance_pre)?;
        let _ = canceler_tx.send(Ok(fiber.canceler()));
        let result = fiber.block_on_status();
        let mut terminal = worker_terminal.lock().unwrap();
        if terminal.is_none() {
            *terminal = Some(match &result {
                Ok(WasmFiberStatus::Canceled) => PipeTerminalResult::Canceled,
                Ok(WasmFiberStatus::Finished) => PipeTerminalResult::Success,
                Ok(WasmFiberStatus::Suspended) => PipeTerminalResult::RuntimeError(
                    "pipe worker terminated while suspended".into(),
                ),
                Err(err) => PipeTerminalResult::GuestError(format!("{err:#}")),
            });
        }
        result.map(|_| ())
    })?;
    let cancel_tx = match canceler_rx.recv() {
        Ok(Ok(cancel_tx)) => cancel_tx,
        Ok(Err(err)) => {
            let _ = handle.join();
            return Err(err);
        }
        Err(_) => {
            return handle
                .join()
                .unwrap_or_else(|_| Err(anyhow!("pipe worker panicked")))
                .and_then(|_| Err(anyhow!("failed to receive pipe cancel handle")))
        }
    };
    if let Err(err) = lifecycle::ensure_running() {
        cancel_tx.request();
        let _ = handle.join();
        return Err(err);
    }
    let pipe_id = runtime_state.next_run_uid.fetch_add(1, Ordering::Relaxed);
    let control = PipeControlBlock::new(pipe_id, handle, cancel_tx, endpoints, terminal);
    runtime_state
        .pipes
        .write()
        .unwrap()
        .insert(pipe_id, Arc::clone(&control));
    Ok(WasmPipeProcess { control })
}

pub(crate) fn reap_finished_pipes() {
    runtime_state.pipes.write().unwrap().retain(|_, entry| {
        if !entry.is_finished() {
            return true;
        }
        entry.join();
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_caches_result_after_worker_exits() {
        let (_streams, endpoints) = bounded_stdio(8);
        let terminal = Arc::new(Mutex::new(None));
        let worker_terminal = Arc::clone(&terminal);
        let worker = std::thread::spawn(move || {
            *worker_terminal.lock().unwrap() =
                Some(PipeTerminalResult::GuestError("guest failed".into()));
            Ok(())
        });
        let (cancel_sender, _cancel_rx) = tokio::sync::mpsc::channel(1);
        let cancel_tx = WasmFiberCanceler::for_test(cancel_sender);
        let control = PipeControlBlock::new(1, worker, cancel_tx, endpoints, terminal);

        for _ in 0..2 {
            assert_eq!(
                control.join().into_result().unwrap_err().to_string(),
                "guest failed"
            );
            assert!(control.is_finished());
        }
    }
}
