mod cache;
mod loader;

use super::composition::Composition;
use super::pipe::PipeRegistryEntry;
use super::*;
use cache::ComponentKey;
use loader::ComponentLoader;
use std::cell::RefCell;
use std::sync::OnceLock;
use wasmtime::component::types::ComponentItem;

#[derive(Clone)]
pub(super) enum LoadedModule {
    Regular(ModuleExecution),
    Interpreter(Arc<SharedInterpreterEntry>),
}

impl LoadedModule {
    pub(super) fn get(uid: &str) -> Result<Self> {
        runtime_state
            .modules
            .read()
            .unwrap()
            .get(uid)
            .cloned()
            .ok_or_else(|| anyhow!("module `{uid}` not found"))
    }
}

#[derive(Clone)]
pub(super) struct ModuleExecution {
    pub(super) instance_pre: InstancePre<SyncWasmStates>,
    pub(super) config: Arc<WasmConfig>,
    pub(super) fuel: Option<u64>,
    pub(super) export_cache: Arc<ExportCache>,
}

impl ModuleExecution {
    async fn load(path: PathBuf, config: Arc<WasmConfig>) -> Result<Self> {
        let key = ComponentKey {
            path,
            use_fuel: config.max_instructions.is_some(),
            precompiled: config.precompiled,
            graph: None,
        };
        let ready = ComponentLoader::load(key, config.interpreter)?;
        Self::prepare(ready, config, false).await
    }

    async fn prepare(
        ready: WorkerResultReceiver<InstancePre<SyncWasmStates>>,
        config: Arc<WasmConfig>,
        wrapped: bool,
    ) -> Result<Self> {
        let instance_pre = ready.wait_for_startup().await?;
        lifecycle::ensure_running()?;
        let mut export_cache = ExportCache::default();
        if wrapped {
            let Some((ComponentItem::ComponentInstance(root), index)) =
                instance_pre.component().get_export(None, "root")
            else {
                return Err(anyhow!("missing composition root instance"));
            };
            export_cache.root = Some((root, index));
        }
        Ok(Self {
            instance_pre,
            fuel: config.max_instructions,
            config,
            export_cache: Arc::new(export_cache),
        })
    }

    pub(super) fn get(uid: &str, config: Option<WasmConfig>) -> Result<Self> {
        let mut execution = match LoadedModule::get(uid)? {
            LoadedModule::Regular(module) => module,
            LoadedModule::Interpreter(entry) => entry.execution.clone(),
        };
        if let Some(config) = config {
            // Fuel support belongs to the compiled module even if the override omits a limit.
            if config.max_instructions.is_some() && execution.fuel.is_none() {
                return Err(anyhow!("module `{uid}` was loaded without fuel support"));
            }
            if execution.fuel.is_some() {
                execution.fuel = Some(config.max_instructions.unwrap_or(u64::MAX));
            }
            execution.config = Arc::new(config);
        }
        Ok(execution)
    }
}

pub(super) struct RuntimeState {
    pub(super) tx_thread_id: ThreadId,
    cache: Option<Cache>,
    linkers: [OnceLock<Result<Linker<SyncWasmStates>>>; 2],
    pub(super) loader: Mutex<Option<ComponentLoader>>,
    pub modules: RwLock<hashbrown::HashMap<String, LoadedModule>>,
    pub shared_interpreters: RwLock<HashMap<String, Arc<SharedInterpreterEntry>>>,
    pub sessions: RwLock<HashMap<String, Arc<WasmSession>>>,
    pub runs: RwLock<HashMap<u64, Arc<WasmRunEntry>>>,
    pub pipes: RwLock<HashMap<u64, PipeRegistryEntry>>,
    pub(super) stateless_workers: Mutex<Option<StatelessWorkerPool>>,
    pub next_uid: AtomicU64,
    pub next_session_uid: AtomicU64,
    pub next_run_uid: AtomicU64,
}

impl RuntimeState {
    pub(super) fn new() -> Self {
        // Disk caching is optional: service users may have no writable home.
        let cache = match Cache::new(CacheConfig::new()) {
            Ok(cache) => Some(cache),
            Err(err) => {
                tarantool::say_warn!(
                    "Wasmtime disk cache is unavailable; continuing without it: {err:#}"
                );
                None
            }
        };
        let modules = RwLock::new(hashbrown::HashMap::new());
        let shared_interpreters = RwLock::new(HashMap::new());
        let sessions = RwLock::new(HashMap::new());
        let runs = RwLock::new(HashMap::new());
        let pipes = RwLock::new(HashMap::new());
        let _ = on_shutdown(|| {
            if let Err(err) = shutdown_runtime() {
                eprintln!("failed to stop WASM runtime cleanly: {err}");
            }
        });

        RuntimeState {
            tx_thread_id: thread::current().id(),
            cache,
            linkers: Default::default(),
            loader: Mutex::new(None),
            modules,
            shared_interpreters,
            sessions,
            runs,
            pipes,
            stateless_workers: Mutex::new(None),
            next_uid: AtomicU64::new(0),
            next_session_uid: AtomicU64::new(0),
            next_run_uid: AtomicU64::new(0),
        }
    }

    fn linker(&self, use_fuel: bool) -> Result<&Linker<SyncWasmStates>> {
        self.linkers[usize::from(use_fuel)]
            .get_or_init(|| {
                let engine = Engine::new(&runtime_config(use_fuel, self.cache.clone()))?;
                build_runtime_linker(&engine)
            })
            .as_ref()
            .map_err(|err| anyhow!("failed to initialize Wasmtime runtime: {err:#}"))
    }

    pub(super) fn increment_epochs(&self) {
        // Shutdown must not initialize an unused engine.
        for linker in self.linkers.iter().filter_map(OnceLock::get).flatten() {
            linker.engine().increment_epoch();
        }
    }
}

/// Precompile a component with the exact runtime engine configuration.
pub fn tt_wasm_precompile_component(
    input: String,
    output: String,
    config: WasmConfig,
) -> Result<()> {
    lifecycle::ensure_running()?;
    let source =
        fs::read(&input).map_err(|err| anyhow!("failed to read component `{input}`: {err}"))?;
    if Engine::detect_precompiled(&source).is_some() {
        return Err(anyhow!("component `{input}` is already precompiled"));
    }
    let engine = runtime_state
        .linker(config.max_instructions.is_some())?
        .engine();
    let compilation_started = std::time::Instant::now();
    let artifact = engine
        .precompile_component(&source)
        .map_err(|err| anyhow!("failed to precompile component `{input}`: {err}"))?;
    metrics::observe_compilation(compilation_started.elapsed());
    fs::write(&output, artifact)
        .map_err(|err| anyhow!("failed to write precompiled component `{output}`: {err}"))
}

#[derive(Debug)]
pub struct RuntimeStats {
    pub(crate) metrics: metrics::MetricsSnapshot,
    pub modules: u64,
    pub sessions: u64,
    pub runs: u64,
    pub interpreters: u64,
}

pub fn tt_wasm_stats() -> RuntimeStats {
    super::pipe::reap_finished_pipes();
    RuntimeStats {
        metrics: metrics::snapshot(),
        modules: runtime_state.modules.read().unwrap().len() as u64,
        sessions: runtime_state.sessions.read().unwrap().len() as u64,
        runs: (runtime_state.runs.read().unwrap().len() + runtime_state.pipes.read().unwrap().len())
            as u64,
        interpreters: runtime_state.shared_interpreters.read().unwrap().len() as u64,
    }
}

// Reserve before yielding. The single loader fills in paths in request
// order, even when TX fibers collect their replies in reverse order.
thread_local! {
    static STARTING: RefCell<VecDeque<Arc<Startup>>> = const { RefCell::new(VecDeque::new()) };
}

#[derive(Default)]
struct Startup {
    path: OnceLock<PathBuf>,
    worker: OnceLock<ThreadId>,
}

struct InterpreterStartup(Arc<Startup>);

impl InterpreterStartup {
    fn reserve() -> Self {
        let startup = Arc::new(Startup::default());
        STARTING.with_borrow_mut(|queue| queue.push_back(Arc::clone(&startup)));
        Self(startup)
    }

    fn predecessor(&self, key: &str) -> Option<Option<ThreadId>> {
        STARTING.with_borrow(|queue| {
            queue
                .iter()
                .take_while(|entry| !Arc::ptr_eq(entry, &self.0))
                .find(|entry| {
                    entry
                        .path
                        .get()
                        .is_some_and(|path| path.to_string_lossy() == key)
                })
                .map(|entry| entry.worker.get().copied())
        })
    }
}

impl Drop for InterpreterStartup {
    fn drop(&mut self) {
        STARTING.with_borrow_mut(|queue| {
            let index = queue
                .iter()
                .position(|entry| Arc::ptr_eq(entry, &self.0))
                .unwrap();
            queue.remove(index);
        });
    }
}

/// Load a WebAssembly component from disk and register it in the runtime,
/// returning a unique module identifier.
pub async fn tt_wasm_load_module(path: String, config: Arc<WasmConfig>) -> Result<String> {
    lifecycle::ensure_running()?;
    // Pin the working directory before yielding. Keep trailing "/." and other
    // path components intact for the loader to validate against the filesystem.
    let input = Path::new(&path);
    let input = if input.is_relative() && !path.is_empty() {
        std::env::current_dir()?.join(input)
    } else {
        input.to_owned()
    };
    let uid = runtime_state.next_uid.fetch_add(1, Ordering::Relaxed);
    let loaded = if config.interpreter {
        // Shared interpreters use the resolved path as their identity, even on a cache hit.
        debug_assert_tx_thread();
        let reservation = InterpreterStartup::reserve();
        ComponentLoader::resolve(input, Arc::clone(&reservation.0)).await?;
        lifecycle::ensure_running()?;
        let canonical_path = reservation.0.path.get().unwrap();
        let path_key = canonical_path.to_string_lossy();

        while let Some(worker) = reservation.predecessor(&path_key) {
            if let Some(worker) = worker {
                ensure_target_not_active(worker, "interpreter startup")?;
            }
            tokio::task::yield_now().await;
            lifecycle::ensure_running()?;
        }
        let entry = {
            let existing = runtime_state
                .shared_interpreters
                .read()
                .unwrap()
                .get(path_key.as_ref())
                .cloned();
            if let Some(existing) = existing {
                if existing.execution.config != config {
                    return Err(anyhow!(
                        "interpreter `{path_key}` already loaded with a different config"
                    ));
                }
                existing.refcount.fetch_add(1, Ordering::Relaxed);
                existing
            } else {
                let path_key = path_key.into_owned();
                let execution = ModuleExecution::load(canonical_path.clone(), config).await?;
                let (cmd_tx, cmd_rx) = std_mpsc::channel();
                let (startup, ready) = WorkerStartup::channel(execution.instance_pre.engine());

                let state = Arc::new(interpreter::InterpreterState::new(
                    execution.instance_pre.engine(),
                ));
                let worker = spawn_tt_thread("wasm-interpreter".to_string(), {
                    let state = Arc::clone(&state);
                    let path_key_for_thread = path_key.clone();
                    let execution = execution.clone();
                    move || {
                        run_interpreter_worker(
                            path_key_for_thread,
                            execution,
                            &state,
                            startup,
                            cmd_rx,
                        )
                    }
                })?;

                reservation.0.worker.set(worker.thread().id()).unwrap();
                if let Err(err) = ready.await {
                    let _ = join_worker(worker).await;
                    return Err(err);
                }
                if let Err(err) = lifecycle::ensure_running() {
                    let _ = cmd_tx.send(InterpreterCommand::Close);
                    let _ = join_worker(worker).await;
                    return Err(err);
                }

                let created = Arc::new(SharedInterpreterEntry {
                    lock_id: uid,
                    path_key: path_key.clone(),
                    execution,
                    cmd_tx,
                    join_handle: Mutex::new(Some(worker)),
                    refcount: AtomicU64::new(1),
                    state,
                });
                runtime_state
                    .shared_interpreters
                    .write()
                    .unwrap()
                    .insert(path_key.clone(), Arc::clone(&created));
                created
            }
        };

        LoadedModule::Interpreter(entry)
    } else {
        LoadedModule::Regular(ModuleExecution::load(input, config).await?)
    };

    register_module(&path, uid, loaded)
}

pub(crate) async fn tt_wasm_compose_module(
    mut graph: Composition,
    config: Arc<WasmConfig>,
) -> Result<String> {
    lifecycle::ensure_running()?;
    // Resolve all relative paths against the same directory before yielding.
    if graph.values().any(|node| node.path.is_relative()) {
        let cwd = std::env::current_dir()?;
        for node in graph.values_mut() {
            node.path = cwd.join(&node.path);
        }
    }
    // A single node loads directly and may export its own interface named `root`.
    let wrapped = graph.len() > 1;
    let ready = ComponentLoader::compose(graph, config.max_instructions.is_some())?;
    let execution = ModuleExecution::prepare(ready, config, wrapped).await?;
    let uid = runtime_state.next_uid.fetch_add(1, Ordering::Relaxed);
    register_module("composition", uid, LoadedModule::Regular(execution))
}

fn register_module(path: &str, uid: u64, loaded: LoadedModule) -> Result<String> {
    lifecycle::ensure_running()?;
    let uid = format!("{path}#{uid}");
    runtime_state
        .modules
        .write()
        .unwrap()
        .insert(uid.clone(), loaded);
    Ok(uid)
}

#[must_use = "the unregistered workers still need to be closed"]
pub struct CloseWorkers {
    sessions: Vec<(String, Arc<WasmSession>)>,
    interpreter: Option<Arc<SharedInterpreterEntry>>,
}

/// Unregister a module and return cleanup work only when it owns workers.
pub fn tt_wasm_drop_module(module_uid: String) -> Result<Option<CloseWorkers>> {
    lifecycle::ensure_running()?;
    let chain = current_call_chain();
    let mode = {
        let mut modules = runtime_state.modules.write().unwrap();
        // Check every worker before removing anything. A worker waiting for
        // this callback cannot process Close until the callback returns.
        if !chain.is_empty() {
            for (handle, session) in runtime_state.sessions.read().unwrap().iter() {
                if session.module_uid == module_uid {
                    session.check_wait(&chain, handle)?;
                }
            }
            if let Some(LoadedModule::Interpreter(entry)) = modules.get(&module_uid) {
                if entry.refcount.load(Ordering::Relaxed) == 1 {
                    reentrancy::check_target(
                        &chain,
                        entry.worker_thread_id()?,
                        &format!("interpreter `{}`", entry.path_key),
                    )?;
                }
            }
        }
        modules
            .remove(&module_uid)
            .ok_or_else(|| anyhow!("module `{module_uid}` not found"))?
    };

    let sessions_to_close: Vec<_> = runtime_state
        .sessions
        .write()
        .unwrap()
        .extract_if(|_, session| session.module_uid == module_uid)
        .collect();

    // Release the reference before any close can yield and change which
    // module owns the last reference to the interpreter.
    let mut interpreter_to_close = None;
    if let LoadedModule::Interpreter(entry) = mode {
        let previous = entry.refcount.fetch_sub(1, Ordering::Relaxed);
        if previous == 0 {
            entry.refcount.store(0, Ordering::Relaxed);
            return Err(anyhow!(
                "interpreter refcount underflow for path `{}`",
                entry.path_key
            ));
        }

        if previous == 1 {
            entry.state.close();
            {
                let mut registry = runtime_state.shared_interpreters.write().unwrap();
                if registry
                    .get(&entry.path_key)
                    .map(|current| Arc::ptr_eq(current, &entry))
                    .unwrap_or(false)
                {
                    registry.remove(&entry.path_key);
                }
            }
            interpreter_to_close = Some(entry);
        }
    }

    if sessions_to_close.is_empty() && interpreter_to_close.is_none() {
        return Ok(None);
    }

    Ok(Some(CloseWorkers {
        sessions: sessions_to_close,
        interpreter: interpreter_to_close,
    }))
}

impl CloseWorkers {
    pub async fn close(self) -> Result<()> {
        // All these workers are already unregistered. Close every one even if
        // an earlier close failed, and report the first error to the caller.
        let mut result = Ok(());
        for (session_handle, session) in self.sessions {
            result = result.and(close_session_impl(&session_handle, session).await);
        }
        if let Some(entry) = self.interpreter {
            result = result.and(close_interpreter_impl(entry).await);
        }
        result
    }
}

#[test]
fn cancelled_interpreter_load_releases_only_its_own_reservation() {
    let reserve = |path: &str| {
        let reservation = InterpreterStartup::reserve();
        reservation.0.path.set(path.into()).unwrap();
        reservation
    };
    let first = reserve("one");
    let middle = reserve("one");
    let last = reserve("one");
    let other = reserve("two");
    assert_eq!(other.predecessor("two"), None);
    assert_eq!(last.predecessor("one"), Some(None));

    let worker = thread::current().id();
    first.0.worker.set(worker).unwrap();
    drop(middle);
    assert_eq!(last.predecessor("one"), Some(Some(worker)));
    drop(first);
    assert_eq!(last.predecessor("one"), None);
}
