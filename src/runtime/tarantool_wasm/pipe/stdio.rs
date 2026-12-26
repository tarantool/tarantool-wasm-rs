use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use anyhow::{anyhow, Result};
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use wasmtime::format_err;
use wasmtime_wasi::{
    cli::{IsTerminal, StdinStream, StdoutStream},
    p2::{InputStream, OutputStream, Pollable, StreamError},
};

use super::queue::{ByteQueue, Read, Write, WriteError};

pub(super) struct PipeWriter {
    queue: Arc<ByteQueue>,
}

impl PipeWriter {
    pub(super) fn try_write(&self, data: &[u8]) -> Result<bool> {
        if data.is_empty() {
            return Ok(true);
        }
        match self.queue.write(Write::Atomic(data), None) {
            Poll::Ready(Ok(_)) => Ok(true),
            Poll::Pending => Ok(false),
            Poll::Ready(Err(WriteError::TooLarge)) => Err(anyhow!(
                "pipe write of {} bytes exceeds capacity {}",
                data.len(),
                self.queue.capacity
            )),
            Poll::Ready(Err(WriteError::ReaderClosed)) => Err(anyhow!("pipe reader is closed")),
            Poll::Ready(Err(WriteError::WriterClosed)) => Err(anyhow!("pipe writer is closed")),
        }
    }

    pub(super) fn close(&self) {
        self.queue.close_producer();
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        self.close();
    }
}

pub(super) struct PipeReader {
    queue: Arc<ByteQueue>,
}

impl PipeReader {
    pub(super) fn discard_and_close(&self) {
        self.queue.close_consumer();
    }

    pub(super) fn try_read(&self, max_bytes: usize) -> Result<Option<(Bytes, bool)>> {
        match self.queue.read(max_bytes, None) {
            Poll::Ready(Read::Data(data)) => Ok(Some((data, false))),
            Poll::Ready(Read::Eof) => Ok(Some((Bytes::new(), true))),
            Poll::Ready(Read::Closed) => Err(anyhow!("pipe reader is closed")),
            Poll::Pending => Ok(None),
        }
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        self.discard_and_close();
    }
}

pub(crate) struct PipeWasiStreams {
    stdin: PipeInputFactory,
    stdout: PipeOutputFactory,
    stderr: PipeOutputFactory,
}

pub(super) struct PipeEndpoints {
    pub(super) stdin: PipeWriter,
    pub(super) stdout: PipeReader,
    pub(super) stderr: PipeReader,
}

impl PipeEndpoints {
    pub(super) fn outputs_closed(&self) -> bool {
        self.stdout.queue.producer_closed() && self.stderr.queue.producer_closed()
    }
}

pub(super) fn bounded_stdio(capacity: usize) -> (PipeWasiStreams, PipeEndpoints) {
    let stdin = ByteQueue::new(capacity);
    let stdout = ByteQueue::new(capacity);
    let stderr = ByteQueue::new(capacity);
    // All handles for a guest stream share one endpoint. Only its last
    // owner may close the queue, including when the guest exits.
    (
        PipeWasiStreams {
            stdin: PipeInputFactory(Arc::new(PipeReader {
                queue: Arc::clone(&stdin),
            })),
            stdout: PipeOutputFactory(Arc::new(PipeWriter {
                queue: Arc::clone(&stdout),
            })),
            stderr: PipeOutputFactory(Arc::new(PipeWriter {
                queue: Arc::clone(&stderr),
            })),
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
struct PipeInputFactory(Arc<PipeReader>);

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

struct PipeOutputFactory(Arc<PipeWriter>);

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
            write_limit: self.0.queue.capacity.min(8192),
            flush_pending: false,
            pending: None,
            pending_error: None,
        })
    }
}

struct PipeInputStream(Arc<PipeReader>);

#[async_trait::async_trait]
impl InputStream for PipeInputStream {
    fn read(&mut self, size: usize) -> std::result::Result<Bytes, StreamError> {
        match self.0.queue.read(size, None) {
            Poll::Ready(Read::Data(data)) => Ok(data),
            Poll::Ready(Read::Eof | Read::Closed) => Err(StreamError::Closed),
            Poll::Pending => Ok(Bytes::new()),
        }
    }
}

#[async_trait::async_trait]
impl Pollable for PipeInputStream {
    async fn ready(&mut self) {
        std::future::poll_fn(|cx| self.0.queue.poll_read_ready(cx.waker())).await
    }
}

struct PipeOutputStream {
    producer: Arc<PipeWriter>,
    write_limit: usize,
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
        if bytes.len() > self.write_limit {
            return Err(StreamError::Trap(format_err!(
                "write of {} bytes exceeds pipe staging budget {}",
                bytes.len(),
                self.write_limit
            )));
        }
        let producer = self.producer.clone();
        self.pending = Some(tokio::spawn(async move {
            std::future::poll_fn(|cx| producer.queue.write(Write::Chunk(&bytes), Some(cx.waker())))
                .await
                .map(|_| ())
                .map_err(|err| match err {
                    WriteError::TooLarge => {
                        StreamError::Trap(format_err!("pipe output chunk exceeds capacity"))
                    }
                    WriteError::ReaderClosed | WriteError::WriterClosed => StreamError::Closed,
                })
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
        if self.producer.queue.closed() {
            return Err(StreamError::Closed);
        }
        if self.flush_pending || self.pending.is_some() {
            return Ok(0);
        }
        Ok(self.write_limit)
    }
}

#[async_trait::async_trait]
impl Pollable for PipeOutputStream {
    async fn ready(&mut self) {
        // WASI may drop the readiness future after a single poll.
        if let Some(pending) = self.pending.as_mut() {
            match pending.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => self.pending_error = Some(err),
                Err(err) => {
                    self.pending_error = Some(StreamError::Trap(format_err!(
                        "pipe output drain task failed: {err}"
                    )))
                }
            }
            self.pending = None;
        }
        self.flush_pending = false;
    }
}

struct PipeAsyncReader(Arc<PipeReader>);

impl AsyncRead for PipeAsyncReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        match self.0.queue.read(buf.remaining(), Some(cx.waker())) {
            Poll::Ready(Read::Data(bytes)) => {
                buf.put_slice(&bytes);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Read::Eof | Read::Closed) => Poll::Ready(Ok(())),
            Poll::Pending => Poll::Pending,
        }
    }
}

struct PipeAsyncWriter(Arc<PipeWriter>);

impl AsyncWrite for PipeAsyncWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.0
            .queue
            .write(Write::Partial(buf), Some(cx.waker()))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe is closed"))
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
    fn interrupted_ready_keeps_the_pending_write() {
        run_async(async {
            let (streams, endpoints) = bounded_stdio(1);
            let mut out = streams.stdout.p2_stream();
            out.write(Bytes::from_static(b"a")).unwrap();
            out.ready().await;
            out.write(Bytes::from_static(b"b")).unwrap();
            let mut cx = Context::from_waker(std::task::Waker::noop());
            for _ in 0..2 {
                assert!(out.ready().as_mut().poll(&mut cx).is_pending());
                assert_eq!(out.check_write().unwrap(), 0);
            }
            assert_eq!(endpoints.stdout.try_read(1).unwrap().unwrap().0, "a");
            out.ready().await;
            assert_eq!(out.check_write().unwrap(), 1);
            assert_eq!(endpoints.stdout.try_read(1).unwrap().unwrap().0, "b");
        });
    }

    #[test]
    fn async_empty_io_neither_waits_nor_enqueues_a_chunk() {
        let (streams, endpoints) = bounded_stdio(2);
        let mut reader = Box::into_pin(streams.stdin.async_stream());
        let mut writer = Box::into_pin(streams.stdout.async_stream());
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut empty = ReadBuf::new(&mut []);
        assert!(matches!(
            reader.as_mut().poll_read(&mut cx, &mut empty),
            Poll::Ready(Ok(()))
        ));
        assert!(matches!(
            writer.as_mut().poll_write(&mut cx, b""),
            Poll::Ready(Ok(0))
        ));
        assert!(endpoints.stdout.try_read(2).unwrap().is_none());
    }

    #[test]
    fn async_writer_returns_partial_progress_then_broken_pipe() {
        let (streams, endpoints) = bounded_stdio(2);
        let mut writer = Box::into_pin(streams.stdout.async_stream());
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut write = |bytes: &[u8]| writer.as_mut().poll_write(&mut cx, bytes);
        assert!(matches!(write(b"abc"), Poll::Ready(Ok(2))));
        assert!(write(b"c").is_pending());
        assert_eq!(
            endpoints.stdout.try_read(2).unwrap(),
            Some(("ab".into(), false))
        );
        assert!(matches!(write(b"c"), Poll::Ready(Ok(1))));
        endpoints.stdout.discard_and_close();
        assert!(matches!(
            write(b"d"),
            Poll::Ready(Err(err)) if err.kind() == io::ErrorKind::BrokenPipe
        ));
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
    fn last_guest_reader_unblocks_writes_with_a_closed_error() {
        let (streams, endpoints) = bounded_stdio(1);
        let mut p2 = streams.stdin.p2_stream();
        let reader = streams.stdin.async_stream();
        drop(streams);
        assert!(endpoints.stdin.try_write(b"a").unwrap());
        assert_eq!(p2.read(1).unwrap(), "a");
        drop(p2);
        assert!(endpoints.stdin.try_write(b"b").unwrap());
        assert!(!endpoints.stdin.try_write(b"c").unwrap());
        drop(reader);
        let err = endpoints.stdin.try_write(b"c").unwrap_err();
        assert_eq!(err.to_string(), "pipe reader is closed");
    }

    #[test]
    fn blocked_write_accepts_no_bytes() {
        let (streams, endpoints) = bounded_stdio(4);
        assert!(endpoints.stdin.try_write(b"abc").unwrap());
        assert!(!endpoints.stdin.try_write(b"de").unwrap());
        assert_eq!(streams.stdin.p2_stream().read(4).unwrap(), "abc");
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
}
