use super::*;
use nix::errno::Errno;
use nix::fcntl::{fcntl, FcntlArg, OFlag};
#[cfg(not(target_os = "macos"))]
use nix::poll::{poll, PollFd, PollFlags};
use std::fs::File;
use std::io::{ErrorKind, Read};
#[cfg(not(target_os = "macos"))]
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

const IO_POLL_MS: u16 = 25;

fn check_wait(cancelled: &dyn Fn() -> bool) -> Result<()> {
    lifecycle::ensure_running()?;
    if cancelled() {
        return Err(anyhow!("WASM startup cancelled"));
    }
    Ok(())
}

pub(in crate::runtime::tarantool_wasm) fn open_input(path: &Path) -> std::io::Result<File> {
    // A blocking open waits for a writer before we can check cancellation.
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

fn read_input(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    let mut file = open_input(path)?;
    if file.metadata()?.is_file() {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        return Ok(bytes);
    }
    read_stream(file, cancelled)
}

pub(in crate::runtime::tarantool_wasm) fn read_stream(
    mut file: File,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    // Darwin poll reports buffered FIFO data but can miss the last writer
    // closing. select also reports EOF. Use a dynamic set for fds above 1023.
    #[cfg(target_os = "macos")]
    let mut wait = {
        use rustix::event::{fd_set_insert, fd_set_num_elements, select, FdSetElement, Timespec};
        use std::os::fd::AsRawFd;

        let fd = file.as_raw_fd();
        let mut set = vec![FdSetElement::default(); fd_set_num_elements(1, fd + 1)];
        let timeout = Timespec::try_from(Duration::from_millis(IO_POLL_MS.into()))?;
        move || {
            fd_set_insert(&mut set, fd);
            // SAFETY: file stays open throughout this loop and is the only fd in the set.
            unsafe { select(fd + 1, Some(&mut set), None, None, Some(&timeout)) }
                .map_err(|err| Errno::from_raw(err.raw_os_error()))
        }
    };
    loop {
        check_wait(cancelled)?;
        // Before the first writer connects a nonblocking read can return
        // zero. Wait for data or hangup before treating zero as EOF.
        #[cfg(not(target_os = "macos"))]
        let ready = poll(
            &mut [PollFd::new(file.as_fd(), PollFlags::POLLIN)],
            IO_POLL_MS,
        );
        #[cfg(target_os = "macos")]
        let ready = wait();
        match ready {
            Ok(0) | Err(Errno::EINTR) => continue,
            Err(err) => return Err(err.into()),
            Ok(_) => {}
        }
        // Cancellation during poll must leave a new writer's data for the next reader.
        check_wait(cancelled)?;
        match file.read(&mut buf) {
            Ok(0) => return Ok(bytes),
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(err) => return Err(err.into()),
        }
    }
}

fn open_output(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options
        .create(true)
        .write(true)
        .truncate(true)
        .custom_flags(libc::O_NONBLOCK);
    let mut retry = false;
    loop {
        check_wait(cancelled)?;
        match options.open(path) {
            Ok(file) => {
                if retry && !file.metadata()?.file_type().is_fifo() {
                    return Err(anyhow!("output path no longer refers to a FIFO"));
                }
                // Only opening a FIFO should be interruptible. WASI expects
                // normal blocking writes once the reader has connected.
                fcntl(&file, FcntlArg::F_SETFL(OFlag::empty()))?;
                return Ok(file);
            }
            Err(err)
                if err.raw_os_error() == Some(libc::ENXIO)
                    && fs::metadata(path).is_ok_and(|m| m.file_type().is_fifo()) =>
            {
                // A path can be replaced while we wait for the reader.
                // Never create or truncate a replacement on a retry.
                options.create(false).truncate(false);
                retry = true;
                thread::sleep(Duration::from_millis(IO_POLL_MS.into()));
            }
            Err(err) => return Err(err.into()),
        }
    }
}

pub(super) fn install(
    builder: &mut WasiCtxBuilder,
    config: &WasmConfig,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    if let Some(path) = &config.stdin {
        let bytes = read_input(Path::new(path), cancelled)
            .with_context(|| format!("failed to read stdin from `{path}`"))?;
        builder.stdin(MemoryInputPipe::new(bytes));
    } else if config.inherit_stdin {
        builder.inherit_stdin();
    }
    if let Some(path) = &config.stdout {
        let file = open_output(Path::new(path), cancelled)
            .with_context(|| format!("failed to open stdout file `{path}`"))?;
        builder.stdout(OutputFile::new(file));
    } else if config.inherit_stdout {
        builder.inherit_stdout();
    }
    if let Some(path) = &config.stderr {
        let file = open_output(Path::new(path), cancelled)
            .with_context(|| format!("failed to open stderr file `{path}`"))?;
        builder.stderr(OutputFile::new(file));
    } else if config.inherit_stderr {
        builder.inherit_stderr();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn retry_never_truncates_a_file_replacing_an_output_fifo() -> Result<()> {
        let dir = nix::unistd::mkdtemp(&std::env::temp_dir().join("wasm-stdio-XXXXXX"))?;
        let path = dir.join("out");
        for cancel in [false, true] {
            nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU)?;
            let first = std::cell::Cell::new(true);
            let result = open_output(&path, &|| {
                if first.replace(false) {
                    return false;
                }
                fs::remove_file(&path).unwrap();
                fs::write(&path, b"keep").unwrap();
                cancel
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&path)?, b"keep");
            fs::remove_file(&path)?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn cancelled_reader_leaves_ready_bytes_for_the_next_reader() -> Result<()> {
        let (reader, writer) = nix::unistd::pipe()?;
        let mut reader = File::from(reader);
        File::from(writer).write_all(b"next")?;
        let first = std::cell::Cell::new(true);
        let err = read_stream(reader.try_clone()?, &|| !first.replace(false)).unwrap_err();
        assert!(err.to_string().contains("cancelled"));
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"next");
        Ok(())
    }

    #[test]
    fn named_fifo_observes_writer_close_even_without_data() -> Result<()> {
        let dir = nix::unistd::mkdtemp(&std::env::temp_dir().join("wasm-fifo-XXXXXX"))?;
        let path = dir.join("input");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU)?;
        for data in [b"".as_slice(), b"input"] {
            let reader = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)?;
            // The writer can close before the first readiness check.
            OpenOptions::new()
                .write(true)
                .open(&path)?
                .write_all(data)?;
            let start = std::time::Instant::now();
            let bytes = read_stream(reader, &|| start.elapsed() > Duration::from_secs(2))?;
            assert_eq!(bytes, data);
        }
        fs::remove_file(path)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn fifo_reads_all_chunks_until_the_writer_closes() -> Result<()> {
        let (reader, writer) = nix::unistd::pipe()?;
        let payload = vec![42; 20_000];
        let data = payload.clone();
        let writer = thread::spawn(move || File::from(writer).write_all(&data));
        let bytes = read_stream(reader.into(), &|| false)?;
        writer.join().unwrap()?;
        assert_eq!(bytes, payload);
        Ok(())
    }

    #[test]
    fn idle_terminal_observes_cancellation_without_eof() -> Result<()> {
        let pty = nix::pty::openpty(None, None)?;
        let path = nix::unistd::ttyname(&pty.slave)?;
        let (tx, rx) = std_mpsc::channel();
        let worker = thread::spawn(move || {
            let first = std::cell::Cell::new(true);
            let result = read_input(&path, &|| !first.replace(false));
            let _ = tx.send(result);
        });
        // Keep the terminal open while waiting. A blocking read or poll
        // must fail the test within a bounded time even if no data arrives.
        let err = rx.recv_timeout(Duration::from_secs(5))?.unwrap_err();
        worker.join().unwrap();
        assert!(err.to_string().contains("cancelled"));
        Ok(())
    }
}
