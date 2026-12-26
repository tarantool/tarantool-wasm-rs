use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

use bytes::Bytes;

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Read {
    Data(Bytes),
    Eof,
    Closed,
}

pub(super) enum Write<'a> {
    // Host writes and staged WASI chunks must be accepted in full.
    Atomic(&'a [u8]),
    Chunk(&'a Bytes),
    Partial(&'a [u8]),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum WriteError {
    TooLarge,
    ReaderClosed,
    WriterClosed,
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

impl QueueState {
    fn closed(&self) -> bool {
        self.producer_closed || self.consumer_closed
    }
}

pub(super) struct ByteQueue {
    pub(super) capacity: usize,
    state: Mutex<QueueState>,
}

fn register(wakers: &mut Vec<Waker>, waker: &Waker) {
    if !wakers.iter().any(|saved| saved.will_wake(waker)) {
        wakers.push(waker.clone());
    }
}

fn wake_all(wakers: Vec<Waker>) {
    for waker in wakers {
        waker.wake();
    }
}

impl ByteQueue {
    pub(super) fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            state: Mutex::new(QueueState::default()),
        })
    }

    pub(super) fn producer_closed(&self) -> bool {
        self.state.lock().unwrap().producer_closed
    }

    pub(super) fn closed(&self) -> bool {
        self.state.lock().unwrap().closed()
    }

    pub(super) fn close_producer(&self) {
        self.close(|state| state.producer_closed = true);
    }

    pub(super) fn close_consumer(&self) {
        self.close(|state| {
            state.consumer_closed = true;
            state.chunks.clear();
            state.bytes = 0;
        });
    }

    fn close(&self, update: impl FnOnce(&mut QueueState)) {
        let mut state = self.state.lock().unwrap();
        update(&mut state);
        let readers = std::mem::take(&mut state.read_wakers);
        let writers = std::mem::take(&mut state.write_wakers);
        // A waker can synchronously access the same queue.
        drop(state);
        wake_all(readers);
        wake_all(writers);
    }

    pub(super) fn poll_read_ready(&self, waker: &Waker) -> Poll<()> {
        let mut state = self.state.lock().unwrap();
        if state.bytes != 0 || state.closed() {
            Poll::Ready(())
        } else {
            register(&mut state.read_wakers, waker);
            Poll::Pending
        }
    }

    // Checking readiness and registering the optional waiter must share the lock.
    pub(super) fn read(&self, size: usize, waker: Option<&Waker>) -> Poll<Read> {
        let mut state = self.state.lock().unwrap();
        if let Some(chunk) = state.chunks.front_mut() {
            let data = chunk.split_to(size.min(chunk.len()));
            if chunk.is_empty() {
                state.chunks.pop_front();
            }
            state.bytes -= data.len();
            if !data.is_empty() {
                let writers = std::mem::take(&mut state.write_wakers);
                drop(state);
                wake_all(writers);
            }
            return Poll::Ready(Read::Data(data));
        }
        if state.producer_closed {
            return Poll::Ready(Read::Eof);
        }
        if state.consumer_closed {
            return Poll::Ready(Read::Closed);
        }
        if let Some(waker) = waker {
            register(&mut state.read_wakers, waker);
        }
        Poll::Pending
    }

    pub(super) fn write(
        &self,
        input: Write<'_>,
        waker: Option<&Waker>,
    ) -> Poll<Result<usize, WriteError>> {
        let len = match input {
            Write::Atomic(data) | Write::Partial(data) => data.len(),
            Write::Chunk(data) => data.len(),
        };
        let partial = matches!(input, Write::Partial(_));
        if !partial && len > self.capacity {
            return Poll::Ready(Err(WriteError::TooLarge));
        }
        let mut state = self.state.lock().unwrap();
        if state.consumer_closed {
            return Poll::Ready(Err(WriteError::ReaderClosed));
        }
        if state.producer_closed {
            return Poll::Ready(Err(WriteError::WriterClosed));
        }
        if len == 0 {
            return Poll::Ready(Ok(0));
        }

        let available = self.capacity - state.bytes;
        if available == 0 || (!partial && available < len) {
            if let Some(waker) = waker {
                register(&mut state.write_wakers, waker);
            }
            return Poll::Pending;
        }
        let chunk = match input {
            Write::Atomic(data) => Bytes::copy_from_slice(data),
            Write::Partial(data) => Bytes::copy_from_slice(&data[..available.min(len)]),
            Write::Chunk(data) => data.clone(),
        };
        let written = chunk.len();
        state.bytes += written;
        state.chunks.push_back(chunk);
        let readers = std::mem::take(&mut state.read_wakers);
        drop(state);
        wake_all(readers);
        Poll::Ready(Ok(written))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Weak,
    };
    use std::task::Wake;

    struct Waiter {
        queue: Weak<ByteQueue>,
        calls: AtomicUsize,
    }

    impl Waiter {
        fn new(queue: &Arc<ByteQueue>) -> Arc<Self> {
            Arc::new(Self {
                queue: Arc::downgrade(queue),
                calls: AtomicUsize::new(0),
            })
        }

        fn count(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl Wake for Waiter {
        fn wake(self: Arc<Self>) {
            assert!(self.queue.upgrade().unwrap().state.try_lock().is_ok());
            self.calls.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn partial_reads_release_only_consumed_bytes_and_keep_chunk_order() {
        let q = ByteQueue::new(4);
        assert_eq!(q.write(Write::Atomic(b"abcd"), None), Poll::Ready(Ok(4)));
        assert_eq!(q.read(2, None), Poll::Ready(Read::Data("ab".into())));
        assert!(q.write(Write::Atomic(b"xyz"), None).is_pending());
        assert_eq!(q.write(Write::Partial(b"xyz"), None), Poll::Ready(Ok(2)));
        assert_eq!(q.read(4, None), Poll::Ready(Read::Data("cd".into())));
        assert_eq!(q.read(4, None), Poll::Ready(Read::Data("xy".into())));
        assert!(q.read(4, None).is_pending());
    }

    #[test]
    fn oversized_atomic_writes_fail_without_buffering_a_prefix() {
        let q = ByteQueue::new(2);
        let chunk = Bytes::from_static(b"abc");
        for write in [Write::Atomic(&chunk), Write::Chunk(&chunk)] {
            assert_eq!(q.write(write, None), Poll::Ready(Err(WriteError::TooLarge)));
        }
        assert!(q.read(2, None).is_pending());
    }

    #[test]
    fn producer_close_preserves_data_until_eof() {
        let q = ByteQueue::new(4);
        assert_eq!(q.write(Write::Atomic(b"ab"), None), Poll::Ready(Ok(2)));
        q.close_producer();
        q.close_producer();
        assert_eq!(
            q.write(Write::Atomic(b"x"), None),
            Poll::Ready(Err(WriteError::WriterClosed))
        );
        assert_eq!(q.read(1, None), Poll::Ready(Read::Data("a".into())));
        assert_eq!(q.read(4, None), Poll::Ready(Read::Data("b".into())));
        assert_eq!(q.read(4, None), Poll::Ready(Read::Eof));
        assert_eq!(q.read(4, None), Poll::Ready(Read::Eof));
    }

    #[test]
    fn consumer_close_discards_data_and_wakes_blocked_writers() {
        let q = ByteQueue::new(1);
        let writer = Waiter::new(&q);
        let waker = Waker::from(writer.clone());
        assert_eq!(q.write(Write::Atomic(b"a"), None), Poll::Ready(Ok(1)));
        assert!(q.write(Write::Partial(b"b"), Some(&waker)).is_pending());
        q.close_consumer();
        q.close_consumer();
        assert_eq!(writer.count(), 1);
        assert_eq!(q.read(1, None), Poll::Ready(Read::Closed));
        assert_eq!(
            q.write(Write::Partial(b"b"), None),
            Poll::Ready(Err(WriteError::ReaderClosed))
        );
    }

    #[test]
    fn each_reader_wakes_once_per_registration_even_after_repolling() {
        let q = ByteQueue::new(1);
        let a = Waiter::new(&q);
        let b = Waiter::new(&q);
        let waker = Waker::from(a.clone());
        assert!(q.poll_read_ready(&waker).is_pending());
        assert!(q.poll_read_ready(&waker).is_pending());
        assert!(q.read(1, Some(&Waker::from(b.clone()))).is_pending());
        assert_eq!(q.write(Write::Partial(b""), None), Poll::Ready(Ok(0)));
        assert_eq!((a.count(), b.count()), (0, 0));
        assert_eq!(q.write(Write::Atomic(b"x"), None), Poll::Ready(Ok(1)));
        assert_eq!((a.count(), b.count()), (1, 1));
        assert!(q.poll_read_ready(&waker).is_ready());
        q.close_producer();
        assert_eq!((a.count(), b.count()), (1, 1));
    }

    #[test]
    fn pending_chunk_waits_for_enough_space_after_wakeup() {
        let q = ByteQueue::new(3);
        let writer = Waiter::new(&q);
        let waker = Waker::from(writer.clone());
        let chunk = Bytes::from_static(b"xy");
        let write = || q.write(Write::Chunk(&chunk), Some(&waker));
        assert_eq!(q.write(Write::Atomic(b"abc"), None), Poll::Ready(Ok(3)));
        assert!(write().is_pending());
        assert!(write().is_pending());
        assert_eq!(q.read(1, None), Poll::Ready(Read::Data("a".into())));
        assert_eq!(writer.count(), 1);
        assert!(write().is_pending());
        assert_eq!(q.read(2, None), Poll::Ready(Read::Data("bc".into())));
        assert_eq!(writer.count(), 2);
        assert_eq!(write(), Poll::Ready(Ok(2)));
        assert_eq!(q.read(3, None), Poll::Ready(Read::Data(chunk)));
    }

    #[test]
    fn producer_close_wakes_reader_waiting_for_eof() {
        let q = ByteQueue::new(1);
        let reader = Waiter::new(&q);
        let waker = Waker::from(reader.clone());
        assert!(q.read(1, Some(&waker)).is_pending());
        q.close_producer();
        assert_eq!(reader.count(), 1);
        assert!(q.poll_read_ready(&waker).is_ready());
        assert_eq!(q.read(1, Some(&waker)), Poll::Ready(Read::Eof));
    }
}
