use super::cache::{ComponentCache, Lookup};
use super::*;
use std::io::Read;
use store::stdio;

type Prepared = InstancePre<SyncWasmStates>;

struct LoadRequest {
    key: ComponentKey,
    result: WorkerResultSender<Prepared>,
}

enum Request {
    Resolve(PathBuf, Arc<Startup>, WorkerResultSender<()>),
    Load(LoadRequest, Input),
    Compose(Composition, bool, WorkerResultSender<Prepared>),
}

enum Input {
    Path,
    Resolved,
    Stream(Vec<u8>),
}

#[cfg(target_os = "linux")]
fn path_handle(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    // Pin the object without connecting to a FIFO writer.
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)
}

#[cfg(target_os = "linux")]
fn proc_fd(file: &fs::File) -> String {
    use std::os::fd::AsRawFd;
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

#[cfg(target_os = "linux")]
fn descriptor_path(file: &fs::File) -> Option<PathBuf> {
    let name = fs::read_link(proc_fd(file)).ok()?;
    (name.is_absolute() && !name.as_os_str().as_encoded_bytes().ends_with(b" (deleted)"))
        .then_some(name)
}

fn resolve(path: &Path) -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Ok(file) = path_handle(path) {
        if let Some(name) = descriptor_path(&file) {
            return Ok(name);
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Darwin realpath strips trailing directory markers even on regular files.
        let raw = path.as_os_str().as_encoded_bytes();
        if raw.ends_with(b"/.") || raw.ends_with(b"/") {
            return Err(anyhow!(
                "failed to canonicalize `{}`: expected a component file",
                path.display()
            ));
        }
    }
    path.canonicalize()
        .map_err(|err| anyhow!("failed to canonicalize `{}`: {err}", path.display()))
}

pub(in crate::runtime::tarantool_wasm) struct ComponentLoader {
    sender: std_mpsc::Sender<Request>,
    worker: JoinHandle<Result<()>>,
}

impl ComponentLoader {
    fn submit(request: Request) -> Result<()> {
        let mut slot = runtime_state.loader.lock().unwrap();
        let loader = match slot.as_ref() {
            Some(loader) => loader,
            None => slot.insert(Self::start()?),
        };
        loader
            .sender
            .send(request)
            .map_err(|_| anyhow!("component loader stopped unexpectedly"))
    }

    pub(super) async fn resolve(path: PathBuf, startup: Arc<Startup>) -> Result<()> {
        let (result, ready) = worker_result_channel();
        Self::submit(Request::Resolve(path, startup, result))?;
        ready.wait_for_startup().await
    }

    pub(super) fn load(
        key: ComponentKey,
        resolved: bool,
    ) -> Result<execution::WorkerResultReceiver<Prepared>> {
        let (result, ready) = worker_result_channel();
        let input = if resolved {
            Input::Resolved
        } else {
            Input::Path
        };
        Self::submit(Request::Load(LoadRequest { key, result }, input))?;
        Ok(ready)
    }

    pub(super) fn compose(
        graph: Composition,
        use_fuel: bool,
    ) -> Result<WorkerResultReceiver<Prepared>> {
        let (result, ready) = worker_result_channel();
        Self::submit(Request::Compose(graph, use_fuel, result))?;
        Ok(ready)
    }

    fn start() -> Result<Self> {
        let (sender, requests) = std_mpsc::channel::<Request>();
        // Serialize cache updates without holding a registry lock across I/O.
        let worker = spawn_tt_thread("wasm-loader".into(), move || {
            let mut cache = ComponentCache::new();
            while let Some(request) = next_request(&requests) {
                if lifecycle::ensure_running().is_err() {
                    break;
                }
                match request {
                    Request::Resolve(path, startup, result) if !result.is_closed() => {
                        let _ =
                            result.send(resolve(&path).map(|path| startup.path.set(path).unwrap()));
                    }
                    Request::Load(request, input) if !request.result.is_closed() => {
                        request.process(&mut cache, input);
                    }
                    Request::Compose(graph, use_fuel, result) if !result.is_closed() => {
                        let prepared = prepare_graph(&mut cache, graph, use_fuel, &result);
                        let _ = result.send(prepared);
                    }
                    _ => {}
                }
            }
            Ok(())
        })?;
        Ok(Self { sender, worker })
    }

    pub(in crate::runtime::tarantool_wasm) fn stop(self) -> JoinHandle<Result<()>> {
        drop(self.sender);
        self.worker
    }
}

fn next_request(requests: &std_mpsc::Receiver<Request>) -> Option<Request> {
    // Consecutive cache hits often arrive just as the loader would park.
    for _ in 0..256 {
        if let Ok(request) = requests.try_recv() {
            return Some(request);
        }
        std::hint::spin_loop();
    }
    requests.recv().ok()
}

#[cfg(target_os = "linux")]
fn open_direct(key: &ComponentKey, cache: &ComponentCache<Prepared>) -> Option<fs::File> {
    use nix::fcntl::{openat2, OFlag, OpenHow, ResolveFlag, AT_FDCWD};
    // Cache keys are canonical. Skip the extra openat2 attempt for aliases,
    // but let the kernel recheck known paths in case a symlink replaced one.
    let path = &key.path;
    if !cache.contains_key(key)
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let how = OpenHow::new()
        .flags(OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC)
        .resolve(ResolveFlag::RESOLVE_NO_SYMLINKS);
    openat2(AT_FDCWD, path, how).ok().map(Into::into)
}

fn open_component(
    key: &mut ComponentKey,
    resolved: bool,
    _cache: &ComponentCache<Prepared>,
) -> Result<fs::File> {
    if !resolved {
        #[cfg(target_os = "linux")]
        if let Some(file) = open_direct(key, _cache) {
            return Ok(file);
        }
        let path = &mut key.path;
        #[cfg(target_os = "linux")]
        if let Ok(file) = stdio::open_input(path) {
            // An unlinked FIFO can still have a writer. Keep the descriptor
            // and use the original key if the name is gone. Cache lookups
            // always compare all bytes, even for a reused name.
            if let Some(name) = descriptor_path(&file).or_else(|| path.canonicalize().ok()) {
                *path = name;
            }
            return Ok(file);
        }
        *path = resolve(path)?;
    }
    stdio::open_input(&key.path)
        .map_err(|err| anyhow!("failed to read component `{}`: {err}", key.path.display()))
}

impl LoadRequest {
    fn process(mut self, cache: &mut ComponentCache<Prepared>, input: Input) {
        let lookup = if let Input::Stream(source) = input {
            Ok(match cache.get(&self.key, &source) {
                Some(cached) => Lookup::Hit(cached),
                None => Lookup::Miss(source),
            })
        } else {
            let file = match open_component(&mut self.key, matches!(input, Input::Resolved), cache)
            {
                Ok(file) => file,
                Err(err) => {
                    let _ = self.result.send(Err(err));
                    return;
                }
            };
            match file.metadata() {
                Ok(meta) if meta.is_file() => cache.lookup(&self.key, file),
                Ok(_) => return self.read_stream(file),
                Err(err) => Err(err),
            }
        };
        let prepared = match lookup {
            Ok(Lookup::Hit(cached)) => {
                metrics::observe_component_cache_hit();
                Ok(cached.clone())
            }
            Ok(Lookup::Miss(source)) => {
                if self.result.is_closed() || lifecycle::ensure_running().is_err() {
                    return;
                }
                metrics::observe_component_cache_miss();
                compile(&self.key, &source).inspect(|prepared| {
                    cache.insert(self.key, source, prepared.clone());
                })
            }
            Err(err) => Err(anyhow!(
                "failed to read component `{}`: {err}",
                self.key.path.display()
            )),
        };
        let _ = self.result.send(prepared);
    }

    // A FIFO may depend on another load before its writer can produce data.
    // Return to the serial loader only once the stream is complete.
    fn read_stream(self, file: fs::File) {
        // Retain the reply channel until spawn succeeds so the caller gets the OS error.
        let (tx, rx) = std_mpsc::channel::<Self>();
        let worker = spawn_tt_thread("wasm-component-stream".into(), move || {
            let Ok(request) = rx.recv() else { return };
            match stdio::read_stream(file, &|| request.result.is_closed()) {
                Ok(source) => {
                    if let Some(loader) = runtime_state.loader.lock().unwrap().as_ref() {
                        let _ = loader
                            .sender
                            .send(Request::Load(request, Input::Stream(source)));
                    }
                }
                Err(err) => {
                    let _ = request.result.send(Err(anyhow!(
                        "failed to read component `{}`: {err}",
                        request.key.path.display()
                    )));
                }
            }
        });
        match worker {
            Ok(_) => {
                let _ = tx.send(self);
            }
            Err(err) => {
                let _ = self.result.send(Err(err));
            }
        }
    }
}

fn open_graph_input(path: &Path) -> Result<(PathBuf, fs::File)> {
    // Even a non-blocking open of a FIFO can wake a waiting writer.
    #[cfg(target_os = "linux")]
    {
        use std::io::ErrorKind;

        let handle = path_handle(path)?;
        anyhow::ensure!(handle.metadata()?.is_file(), "expected a regular file");
        // Reopen the pinned object, including anonymous and unlinked files.
        // The cache compares the bytes even when a descriptor number is reused.
        match stdio::open_input(Path::new(&proc_fd(&handle))) {
            Ok(file) => {
                let key = descriptor_path(&file).unwrap_or_else(|| path.to_owned());
                return Ok((key, file));
            }
            // /proc can be absent or restricted in a container.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied) => {}
            Err(e) => return Err(e.into()),
        }
    }
    // Without a pinned descriptor, the path may change between stat and open.
    let key = resolve(path)?;
    anyhow::ensure!(fs::metadata(&key)?.is_file(), "expected a regular file");
    let file = stdio::open_input(&key)?;
    anyhow::ensure!(file.metadata()?.is_file(), "expected a regular file");
    Ok((key, file))
}

fn prepare_graph(
    cache: &mut ComponentCache<Prepared>,
    mut graph: Composition,
    use_fuel: bool,
    result: &WorkerResultSender<Prepared>,
) -> Result<Prepared> {
    let check_cancelled = || -> Result<()> {
        anyhow::ensure!(!result.is_closed(), "composition cancelled");
        lifecycle::ensure_running()
    };
    composition::validate(&graph)?;
    let mut sources = composition::Sources::new();
    for (name, spec) in &mut graph {
        check_cancelled()?;
        let (key, mut file) = open_graph_input(&spec.path)
            .with_context(|| format!("component `{name}` at `{}`", spec.path.display()))?;
        spec.path = key;
        if sources.contains_key(&spec.path) {
            continue;
        }
        let path = spec.path.display();
        let context = || format!("failed to read component `{name}` at `{path}`");
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).with_context(context)?;
        anyhow::ensure!(
            Engine::detect_precompiled(&bytes).is_none(),
            "wasm.compose does not support precompiled component `{name}` at `{path}`"
        );
        sources.insert(spec.path.clone(), bytes);
    }
    let graph = Arc::new(graph);
    let key = ComponentKey {
        path: graph["root"].path.clone(),
        use_fuel,
        precompiled: false,
        graph: Some(Arc::clone(&graph)),
    };
    if let Some(prepared) = cache.get_graph(&key, &sources) {
        metrics::observe_component_cache_hit();
        return Ok(prepared.clone());
    }
    metrics::observe_component_cache_miss();
    check_cancelled()?;
    let prepared = if graph.len() == 1 {
        // Avoid wrapping a standalone component and re-exporting its resource types.
        compile(&key, &sources[&key.path])?
    } else {
        // Unsupported component types can panic in WAC. Keep the shared loader alive.
        let bytes = std::panic::catch_unwind(|| composition::compose(&graph, &sources))
            .map_err(|_| anyhow!("WAC panicked while composing components"))??;
        check_cancelled()?;
        compile(&key, &bytes)?
    };
    cache.insert_graph(key, sources, prepared.clone());
    Ok(prepared)
}

fn compile(cache_key: &ComponentKey, source: &[u8]) -> Result<Prepared> {
    let path = &cache_key.path;
    let linker = runtime_state.linker(cache_key.use_fuel)?;
    let engine = linker.engine();
    let compilation_started = std::time::Instant::now();
    let component = if cache_key.precompiled {
        match Engine::detect_precompiled(source) {
            Some(Precompiled::Component) => {}
            Some(Precompiled::Module) => {
                return Err(anyhow!(
                    "precompiled artifact `{}` is a core module, not a component",
                    path.display()
                ));
            }
            None => {
                return Err(anyhow!(
                    "`{}` is not a precompiled component; remove `precompiled = true` or create it with `wasm.precompile`",
                    path.display()
                ));
            }
        }
        // Deserializing native code is unsafe for untrusted input. Lua callers
        // must opt in explicitly with `precompiled = true`.
        unsafe { Component::deserialize(engine, source) }?
    } else {
        if Engine::detect_precompiled(source).is_some() {
            return Err(anyhow!(
                "precompiled component `{}` requires `precompiled = true`",
                path.display()
            ));
        }
        Component::from_binary(engine, source)?
    };
    let prepared = linker.instantiate_pre(&component)?;
    metrics::observe_compilation(compilation_started.elapsed());

    Ok(prepared)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use nix::fcntl::{fcntl, FcntlArg};
    use nix::sys::memfd::{memfd_create, MFdFlags};
    use std::io::Write;

    #[test]
    fn composition_rejects_fifo_without_opening_it() -> Result<()> {
        let dir = nix::unistd::mkdtemp(&std::env::temp_dir().join("wasm-fifo-XXXXXX"))?;
        let path = dir.join("input");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU)?;
        // Older kernels also report IN_OPEN for O_PATH. Closing a real FIFO
        // reader releases this process's POSIX lock. Closing O_PATH keeps it.
        let fifo = fs::OpenOptions::new().read(true).write(true).open(&path)?;
        let mut lock = libc::flock {
            l_type: libc::F_WRLCK as _,
            l_whence: libc::SEEK_SET as _,
            l_start: 0,
            l_len: 0,
            l_pid: 0,
        };
        fcntl(&fifo, FcntlArg::F_SETLK(&lock))?;
        let err = open_graph_input(&path).unwrap_err();
        // F_GETLK ignores our own process's locks. An OFD query sees them.
        fcntl(&fifo, FcntlArg::F_OFD_GETLK(&mut lock))?;
        fs::remove_file(path)?;
        fs::remove_dir(dir)?;
        assert!(err.to_string().contains("regular file"));
        assert_eq!(i32::from(lock.l_type), libc::F_WRLCK);
        Ok(())
    }

    #[test]
    fn composition_reads_anonymous_files_from_the_start() -> Result<()> {
        let mut input = fs::File::from(memfd_create("wasm", MFdFlags::MFD_CLOEXEC)?);
        input.write_all(b"component")?;
        let path = PathBuf::from(proc_fd(&input));
        let (key, mut file) = open_graph_input(&path)?;
        assert_eq!(key, path);
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        assert_eq!(data, b"component");
        Ok(())
    }
}
