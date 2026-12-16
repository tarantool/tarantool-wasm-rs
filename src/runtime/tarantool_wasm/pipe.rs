use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering as AtomicOrdering},
        mpsc as std_mpsc, Arc, Mutex,
    },
    task::{Context, Poll, Waker},
    thread::JoinHandle,
};

use anyhow::{anyhow, Result};
use bytes::Bytes;
use bytes::BytesMut;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use wasmtime::format_err;
use wasmtime::Store;
use wasmtime_wasi::{
    cli::{IsTerminal, StdinStream, StdoutStream},
    p2::{InputStream, OutputStream, Pollable, StreamError},
};

use super::*;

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

fn wake_all(wakers: Vec<Waker>) {
    for waker in wakers {
        waker.wake();
    }
}

fn register_waker(wakers: &mut Vec<Waker>, waker: &Waker) {
    if !wakers.iter().any(|saved| saved.will_wake(waker)) {
        wakers.push(waker.clone());
    }
}

#[derive(Default)]
struct QueueState {
    chunks: VecDeque<Bytes>,
    bytes: usize,
    producer_closed: bool,
    consumer_closed: bool,
    read_wakers: Vec<Waker>,
    write_wakers: Vec<Waker>,
}

struct ByteQueue {
    capacity: usize,
    state: Mutex<QueueState>,
}

impl ByteQueue {
    fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            state: Mutex::new(QueueState::default()),
        })
    }

    fn close_producer(&self) {
        let mut state = self.state.lock().unwrap();
        if state.producer_closed {
            return;
        }
        state.producer_closed = true;
        let read_wakers = std::mem::take(&mut state.read_wakers);
        let write_wakers = std::mem::take(&mut state.write_wakers);
        drop(state);
        wake_all(read_wakers);
        wake_all(write_wakers);
    }

    fn close_consumer(&self) {
        let mut state = self.state.lock().unwrap();
        if state.consumer_closed {
            return;
        }
        state.consumer_closed = true;
        state.chunks.clear();
        state.bytes = 0;
        let read_wakers = std::mem::take(&mut state.read_wakers);
        let write_wakers = std::mem::take(&mut state.write_wakers);
        drop(state);
        wake_all(read_wakers);
        wake_all(write_wakers);
    }

    fn try_read(&self, size: usize) -> std::result::Result<Bytes, StreamError> {
        let mut state = self.state.lock().unwrap();
        if let Some(mut chunk) = state.chunks.pop_front() {
            let data = chunk.split_to(size.min(chunk.len()));
            if !chunk.is_empty() {
                state.chunks.push_front(chunk);
            }
            state.bytes -= data.len();
            let wakers = std::mem::take(&mut state.write_wakers);
            drop(state);
            wake_all(wakers);
            return Ok(data);
        }
        if state.producer_closed || state.consumer_closed {
            Err(StreamError::Closed)
        } else {
            Ok(Bytes::new())
        }
    }

    fn poll_read_ready(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = self.state.lock().unwrap();
        if state.bytes != 0 || state.producer_closed || state.consumer_closed {
            Poll::Ready(())
        } else {
            register_waker(&mut state.read_wakers, cx.waker());
            Poll::Pending
        }
    }

    async fn write_chunk(&self, bytes: Bytes) -> std::result::Result<(), StreamError> {
        if bytes.len() > self.capacity {
            return Err(StreamError::Trap(format_err!(
                "pipe output chunk exceeds capacity"
            )));
        }
        std::future::poll_fn(|cx| {
            let mut state = self.state.lock().unwrap();
            if state.consumer_closed || state.producer_closed {
                return Poll::Ready(Err(StreamError::Closed));
            }
            if self.capacity - state.bytes < bytes.len() {
                register_waker(&mut state.write_wakers, cx.waker());
                return Poll::Pending;
            }
            state.bytes += bytes.len();
            if !bytes.is_empty() {
                state.chunks.push_back(bytes.clone());
            }
            let wakers = std::mem::take(&mut state.read_wakers);
            drop(state);
            wake_all(wakers);
            Poll::Ready(Ok(()))
        })
        .await
    }
}

#[derive(Clone)]
pub(crate) struct PipeWriter {
    queue: Arc<ByteQueue>,
}

impl PipeWriter {
    fn try_write(&self, data: &[u8]) -> Result<bool> {
        if data.len() > self.queue.capacity {
            return Err(anyhow!(
                "pipe write of {} bytes exceeds capacity {}",
                data.len(),
                self.queue.capacity
            ));
        }
        if data.is_empty() {
            return Ok(true);
        }
        let mut state = self.queue.state.lock().unwrap();
        if state.consumer_closed {
            return Err(anyhow!("pipe reader is closed"));
        }
        if state.producer_closed {
            return Err(anyhow!("pipe writer is closed"));
        }
        if self.queue.capacity - state.bytes < data.len() {
            return Ok(false);
        }
        state.bytes += data.len();
        state.chunks.push_back(Bytes::copy_from_slice(data));
        let wakers = std::mem::take(&mut state.read_wakers);
        drop(state);
        wake_all(wakers);
        Ok(true)
    }

    pub(crate) fn close(&self) {
        self.queue.close_producer();
    }
}

#[derive(Clone)]
pub(crate) struct PipeReader {
    queue: Arc<ByteQueue>,
}

impl PipeReader {
    pub(crate) fn discard_and_close(&self) {
        self.queue.close_consumer();
    }

    fn producer_closed(&self) -> bool {
        self.queue.state.lock().unwrap().producer_closed
    }

    fn try_read(&self, max_bytes: usize) -> Result<Option<(Bytes, bool)>> {
        let mut state = self.queue.state.lock().unwrap();
        if let Some(mut chunk) = state.chunks.pop_front() {
            let data = chunk.split_to(max_bytes.min(chunk.len()));
            if !chunk.is_empty() {
                state.chunks.push_front(chunk);
            }
            state.bytes -= data.len();
            let wakers = std::mem::take(&mut state.write_wakers);
            drop(state);
            wake_all(wakers);
            return Ok(Some((data, false)));
        }
        if state.producer_closed {
            Ok(Some((Bytes::new(), true)))
        } else if state.consumer_closed {
            Err(anyhow!("pipe reader is closed"))
        } else {
            Ok(None)
        }
    }
}

pub(crate) struct PipeWasiStreams {
    stdin: PipeInputFactory,
    stdout: PipeOutputFactory,
    stderr: PipeOutputFactory,
}

pub(crate) struct PipeEndpoints {
    pub(crate) stdin: PipeWriter,
    pub(crate) stdout: PipeReader,
    pub(crate) stderr: PipeReader,
}

impl PipeEndpoints {
    fn outputs_closed(&self) -> bool {
        self.stdout.producer_closed() && self.stderr.producer_closed()
    }
}

pub(crate) fn bounded_stdio(capacity: usize) -> (PipeWasiStreams, PipeEndpoints) {
    let stdin = ByteQueue::new(capacity);
    let stdout = ByteQueue::new(capacity);
    let stderr = ByteQueue::new(capacity);
    let stdout_producer = PipeProducer::new(Arc::clone(&stdout));
    let stderr_producer = PipeProducer::new(Arc::clone(&stderr));
    (
        PipeWasiStreams {
            stdin: PipeInputFactory(Arc::clone(&stdin)),
            stdout: PipeOutputFactory(stdout_producer),
            stderr: PipeOutputFactory(stderr_producer),
        },
        PipeEndpoints {
            stdin: PipeWriter { queue: stdin },
            stdout: PipeReader { queue: stdout },
            stderr: PipeReader { queue: stderr },
        },
    )
}

impl PipeWasiStreams {
    pub(crate) fn install(self, builder: &mut wasmtime_wasi::WasiCtxBuilder) {
        builder
            .stdin(self.stdin)
            .stdout(self.stdout)
            .stderr(self.stderr);
    }
}

#[derive(Clone)]
struct PipeInputFactory(Arc<ByteQueue>);

impl IsTerminal for PipeInputFactory {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdinStream for PipeInputFactory {
    fn async_stream(&self) -> Box<dyn AsyncRead + Send + Sync> {
        Box::new(PipeAsyncReader(Arc::clone(&self.0)))
    }

    fn p2_stream(&self) -> Box<dyn InputStream> {
        Box::new(PipeInputStream(Arc::clone(&self.0)))
    }
}

struct PipeProducer {
    queue: Arc<ByteQueue>,
    owners: Arc<AtomicUsize>,
}

impl PipeProducer {
    fn new(queue: Arc<ByteQueue>) -> Self {
        Self {
            queue,
            owners: Arc::new(AtomicUsize::new(1)),
        }
    }
}

impl Clone for PipeProducer {
    fn clone(&self) -> Self {
        self.owners.fetch_add(1, AtomicOrdering::Relaxed);
        Self {
            queue: Arc::clone(&self.queue),
            owners: Arc::clone(&self.owners),
        }
    }
}

impl Drop for PipeProducer {
    fn drop(&mut self) {
        if self.owners.fetch_sub(1, AtomicOrdering::AcqRel) == 1 {
            self.queue.close_producer();
        }
    }
}

struct PipeOutputFactory(PipeProducer);

impl IsTerminal for PipeOutputFactory {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for PipeOutputFactory {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(PipeAsyncWriter(self.0.clone()))
    }

    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(PipeOutputStream {
            producer: self.0.clone(),
            staging: BytesMut::new(),
            staging_capacity: self.0.queue.capacity.min(8192),
            flush_pending: false,
            pending: None,
            pending_error: None,
        })
    }
}

struct PipeInputStream(Arc<ByteQueue>);

#[async_trait::async_trait]
impl InputStream for PipeInputStream {
    fn read(&mut self, size: usize) -> std::result::Result<Bytes, StreamError> {
        self.0.try_read(size)
    }
}

#[async_trait::async_trait]
impl Pollable for PipeInputStream {
    async fn ready(&mut self) {
        std::future::poll_fn(|cx| self.0.poll_read_ready(cx)).await
    }
}

struct PipeOutputStream {
    producer: PipeProducer,
    staging: BytesMut,
    staging_capacity: usize,
    flush_pending: bool,
    pending: Option<tokio::task::JoinHandle<std::result::Result<(), StreamError>>>,
    pending_error: Option<StreamError>,
}

#[async_trait::async_trait]
impl OutputStream for PipeOutputStream {
    fn write(&mut self, bytes: Bytes) -> std::result::Result<(), StreamError> {
        if let Some(err) = self.pending_error.take() {
            return Err(err);
        }
        if self.pending.is_some() || self.flush_pending {
            return Err(StreamError::Trap(format_err!(
                "pipe output write called before ready"
            )));
        }
        let available = self.staging_capacity - self.staging.len();
        if bytes.len() > available {
            return Err(StreamError::Trap(format_err!(
                "write of {} bytes exceeds pipe staging budget {}",
                bytes.len(),
                available
            )));
        }
        self.staging.extend_from_slice(&bytes);
        let chunk = self.staging.split().freeze();
        let producer = self.producer.clone();
        self.pending = Some(tokio::spawn(async move {
            producer.queue.write_chunk(chunk).await
        }));
        Ok(())
    }

    fn flush(&mut self) -> std::result::Result<(), StreamError> {
        if let Some(err) = self.pending_error.take() {
            return Err(err);
        }
        self.flush_pending = true;
        Ok(())
    }

    fn check_write(&mut self) -> std::result::Result<usize, StreamError> {
        if let Some(err) = self.pending_error.take() {
            return Err(err);
        }
        let state = self.producer.queue.state.lock().unwrap();
        if state.consumer_closed || state.producer_closed {
            return Err(StreamError::Closed);
        }
        if self.flush_pending || self.pending.is_some() {
            return Ok(0);
        }
        Ok(self.staging_capacity - self.staging.len())
    }
}

#[async_trait::async_trait]
impl Pollable for PipeOutputStream {
    async fn ready(&mut self) {
        if let Some(pending) = self.pending.take() {
            match pending.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => self.pending_error = Some(err),
                Err(err) => {
                    self.pending_error = Some(StreamError::Trap(format_err!(
                        "pipe output drain task failed: {err}"
                    )))
                }
            }
        }
        self.flush_pending = false;
    }
}

struct PipeAsyncReader(Arc<ByteQueue>);

impl AsyncRead for PipeAsyncReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.0.try_read(buf.remaining()) {
            Ok(bytes) if bytes.is_empty() => {
                if self.0.poll_read_ready(cx).is_ready() {
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
            Ok(bytes) => {
                buf.put_slice(&bytes);
                Poll::Ready(Ok(()))
            }
            Err(StreamError::Closed) => Poll::Ready(Ok(())),
            Err(err) => Poll::Ready(Err(io::Error::other(err.to_string()))),
        }
    }
}

struct PipeAsyncWriter(PipeProducer);

impl AsyncWrite for PipeAsyncWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut state = self.0.queue.state.lock().unwrap();
        if state.consumer_closed || state.producer_closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "pipe is closed",
            )));
        }
        let available = self.0.queue.capacity - state.bytes;
        if available == 0 {
            register_waker(&mut state.write_wakers, cx.waker());
            return Poll::Pending;
        }
        let size = available.min(buf.len());
        state.bytes += size;
        state.chunks.push_back(Bytes::copy_from_slice(&buf[..size]));
        let wakers = std::mem::take(&mut state.read_wakers);
        drop(state);
        wake_all(wakers);
        Poll::Ready(Ok(size))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_async(test: impl std::future::Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    #[test]
    fn cloned_p2_output_handles_have_independent_staging_budgets() {
        run_async(async {
            let (streams, endpoints) = bounded_stdio(8);
            let PipeWasiStreams {
                stdin,
                stdout,
                stderr,
            } = streams;
            let mut a = stdout.p2_stream();
            let mut b = stdout.p2_stream();

            // Neither check_write call reserves shared queue capacity. In
            // particular, A must not prevent B from accepting its local chunk.
            assert_eq!(a.check_write().unwrap(), 8);
            assert_eq!(b.check_write().unwrap(), 8);
            b.write(Bytes::from_static(b"BBBB")).unwrap();
            a.write(Bytes::from_static(b"AAAA")).unwrap();
            b.flush().unwrap();
            a.flush().unwrap();
            b.ready().await;
            a.ready().await;

            drop(a);
            drop(b);
            drop(stdout);
            drop(stdin);
            drop(stderr);

            let (first, first_eof) = endpoints.stdout.try_read(8).unwrap().unwrap();
            let (second, second_eof) = endpoints.stdout.try_read(8).unwrap().unwrap();
            let (tail, tail_eof) = endpoints.stdout.try_read(8).unwrap().unwrap();
            assert!(!first_eof);
            assert!(!second_eof);
            assert!(tail_eof);
            assert!(tail.is_empty());

            // Scheduling between distinct handles is intentionally unordered,
            // but each write must remain an intact queue chunk.
            let mut chunks = vec![first, second];
            chunks.sort();
            assert_eq!(chunks, vec!["AAAA", "BBBB"]);
        });
    }

    #[test]
    fn cloned_p2_input_handles_share_cursor_readiness_and_eof() {
        run_async(async {
            let (streams, endpoints) = bounded_stdio(8);
            let mut a = streams.stdin.p2_stream();
            let mut b = streams.stdin.p2_stream();

            assert!(endpoints.stdin.try_write(b"abcdef").unwrap());
            a.ready().await;
            b.ready().await;
            assert_eq!(a.read(2).unwrap(), Bytes::from_static(b"ab"));
            assert_eq!(b.read(2).unwrap(), Bytes::from_static(b"cd"));

            endpoints.stdin.close();
            a.ready().await;
            assert_eq!(a.read(8).unwrap(), Bytes::from_static(b"ef"));
            b.ready().await;
            assert!(matches!(b.read(1), Err(StreamError::Closed)));
            assert!(matches!(a.read(1), Err(StreamError::Closed)));
        });
    }

    #[test]
    fn blocked_write_accepts_no_bytes() {
        let (_streams, endpoints) = bounded_stdio(4);
        assert!(endpoints.stdin.try_write(b"abc").unwrap());
        assert!(!endpoints.stdin.try_write(b"de").unwrap());
        assert_eq!(endpoints.stdin.queue.try_read(4).unwrap(), "abc");
        assert!(endpoints.stdin.try_write(b"de").unwrap());
    }

    #[test]
    fn output_queue_reports_eof_only_after_buffer_is_drained() {
        run_async(async {
            let (streams, endpoints) = bounded_stdio(8);
            let PipeWasiStreams {
                stdin,
                stdout,
                stderr,
            } = streams;
            let mut output = stdout.p2_stream();
            output.write(Bytes::from_static(b"tail")).unwrap();
            output.ready().await;

            drop(output);
            drop(stdout);
            drop(stdin);
            drop(stderr);

            let (data, eof) = endpoints.stdout.try_read(8).unwrap().unwrap();
            assert_eq!(data, "tail");
            assert!(!eof);
            let (data, eof) = endpoints.stdout.try_read(8).unwrap().unwrap();
            assert!(data.is_empty());
            assert!(eof);
        });
    }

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
