mod cache;

use super::pipe::PipeRegistryEntry;
use super::*;
use cache::{ComponentCache, ComponentKey};
use std::cell::RefCell;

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
    fn load(path: &Path, config: WasmConfig) -> Result<Self> {
        let fuel = config.max_instructions.is_some();
        Ok(Self {
            instance_pre: load_component(path, fuel, config.precompiled)?,
            fuel: config.max_instructions,
            config: Arc::new(config),
            export_cache: Arc::new(ExportCache::default()),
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
    pub engine: Engine,
    pub linker: Arc<Linker<SyncWasmStates>>,
    pub fuel_engine: Engine,
    pub fuel_linker: Arc<Linker<SyncWasmStates>>,
    pub components: RwLock<ComponentCache<InstancePre<SyncWasmStates>>>,
    pub modules: RwLock<HashMap<String, LoadedModule>>,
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
        let engine = Engine::new(&runtime_config(false, cache.clone())).unwrap();
        let fuel_engine = Engine::new(&runtime_config(true, cache)).unwrap();

        let linker = build_runtime_linker(&engine);
        let fuel_linker = build_runtime_linker(&fuel_engine);

        let components = RwLock::new(ComponentCache::new());
        let modules = RwLock::new(HashMap::new());
        let shared_interpreters = RwLock::new(HashMap::new());
        let sessions = RwLock::new(HashMap::new());
        let runs = RwLock::new(HashMap::new());
        let pipes = RwLock::new(HashMap::new());
        let linker_ref = Arc::new(linker);
        let fuel_linker_ref = Arc::new(fuel_linker);

        let _ = on_shutdown(|| {
            if let Err(err) = shutdown_runtime() {
                eprintln!("failed to stop WASM runtime cleanly: {err}");
            }
        });

        RuntimeState {
            tx_thread_id: thread::current().id(),
            engine,
            linker: linker_ref,
            fuel_engine,
            fuel_linker: fuel_linker_ref,
            components,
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
}

fn load_component(
    path: &Path,
    use_fuel: bool,
    precompiled: bool,
) -> Result<InstancePre<SyncWasmStates>> {
    let source = fs::read(path)
        .map_err(|err| anyhow!("failed to read component `{}`: {err}", path.display()))?;
    let cache_key = ComponentKey {
        path: path.to_path_buf(),
        use_fuel,
        precompiled,
    };

    if let Some(cached) = runtime_state
        .components
        .read()
        .unwrap()
        .get(&cache_key, &source)
    {
        metrics::observe_component_cache_hit();
        return Ok(cached.clone());
    }
    metrics::observe_component_cache_miss();

    let engine = if use_fuel {
        &runtime_state.fuel_engine
    } else {
        &runtime_state.engine
    };
    let linker = if use_fuel {
        runtime_state.fuel_linker.as_ref()
    } else {
        runtime_state.linker.as_ref()
    };
    let compilation_started = std::time::Instant::now();
    let component = if precompiled {
        match Engine::detect_precompiled(&source) {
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
        unsafe { Component::deserialize(engine, &source) }?
    } else {
        if Engine::detect_precompiled(&source).is_some() {
            return Err(anyhow!(
                "precompiled component `{}` requires `precompiled = true`",
                path.display()
            ));
        }
        Component::from_binary(engine, &source)?
    };
    let prepared = linker.instantiate_pre(&component)?;
    metrics::observe_compilation(compilation_started.elapsed());

    let mut components = runtime_state.components.write().unwrap();
    if let Some(cached) = components.get(&cache_key, &source) {
        return Ok(cached.clone());
    }
    components.insert(cache_key, source, prepared.clone());

    Ok(prepared)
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
    let engine = if config.max_instructions.is_some() {
        &runtime_state.fuel_engine
    } else {
        &runtime_state.engine
    };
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

// A concurrent load must wait for publication of the same interpreter.
// The guard also removes the reservation if the loading fiber is cancelled.
thread_local! {
    static STARTING: RefCell<HashMap<String, ThreadId>> = RefCell::default();
}

struct InterpreterStartup(String);

impl Drop for InterpreterStartup {
    fn drop(&mut self) {
        STARTING.with_borrow_mut(|starting| starting.remove(&self.0));
    }
}

/// Load a WebAssembly component from disk and register it in the runtime,
/// returning a unique module identifier.
pub async fn tt_wasm_load_module(path: String, config: WasmConfig) -> Result<String> {
    lifecycle::ensure_running()?;
    let canonical_path = PathBuf::from(&path)
        .canonicalize()
        .map_err(|err| anyhow!("failed to canonicalize `{path}`: {err}"))?;

    let loaded = if config.interpreter {
        let path_key = canonical_path.to_string_lossy().to_string();

        debug_assert_tx_thread();
        while let Some(worker) = STARTING.with_borrow(|starting| starting.get(&path_key).copied()) {
            ensure_target_not_active(worker, "interpreter startup")?;
            tokio::task::yield_now().await;
            lifecycle::ensure_running()?;
        }
        let entry = {
            let existing = runtime_state
                .shared_interpreters
                .read()
                .unwrap()
                .get(&path_key)
                .cloned();
            if let Some(existing) = existing {
                if *existing.execution.config != config {
                    return Err(anyhow!(
                        "interpreter `{path_key}` already loaded with a different config"
                    ));
                }
                existing.refcount.fetch_add(1, Ordering::Relaxed);
                existing
            } else {
                let execution = ModuleExecution::load(&canonical_path, config)?;
                let (cmd_tx, cmd_rx) = std_mpsc::channel();
                let (ready_tx, ready_rx) = worker_result_channel();
                let startup = WorkerStartup {
                    caller_chain: current_call_chain(),
                    ready_tx,
                };

                let first_resource_id = Arc::new(AtomicU64::new(1));
                let worker = spawn_tt_thread("wasm-interpreter".to_string(), {
                    let first_resource_id = Arc::clone(&first_resource_id);
                    let path_key_for_thread = path_key.clone();
                    let execution = execution.clone();
                    move || {
                        run_interpreter_worker(
                            path_key_for_thread,
                            execution,
                            &first_resource_id,
                            startup,
                            cmd_rx,
                        )
                    }
                })?;

                STARTING.with_borrow_mut(|starting| {
                    starting.insert(path_key.clone(), worker.thread().id())
                });
                let _startup = InterpreterStartup(path_key.clone());
                if let Err(err) = ready_rx.wait_for_startup().await {
                    let _ = join_worker(worker).await;
                    return Err(err);
                }
                if let Err(err) = lifecycle::ensure_running() {
                    let _ = cmd_tx.send(InterpreterCommand::Close);
                    let _ = join_worker(worker).await;
                    return Err(err);
                }

                let created = Arc::new(SharedInterpreterEntry {
                    path_key: path_key.clone(),
                    execution,
                    cmd_tx,
                    join_handle: Mutex::new(Some(worker)),
                    refcount: AtomicU64::new(1),
                    first_resource_id,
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
        LoadedModule::Regular(ModuleExecution::load(&canonical_path, config)?)
    };

    lifecycle::ensure_running()?;
    let uid = format!(
        "{}#{}",
        path,
        runtime_state.next_uid.fetch_add(1, Ordering::Relaxed)
    );
    runtime_state
        .modules
        .write()
        .unwrap()
        .insert(uid.clone(), loaded);
    Ok(uid)
}

/// Drop a previously loaded module, freeing associated resources.
pub async fn tt_wasm_drop_module(module_uid: String) -> Result<()> {
    lifecycle::ensure_running()?;
    let chain = current_call_chain();
    let mode = {
        let mut modules = runtime_state.modules.write().unwrap();
        let std::collections::hash_map::Entry::Occupied(module) = modules.entry(module_uid.clone())
        else {
            return Err(anyhow!("module `{module_uid}` not found"));
        };
        // Check every worker before removing anything. A worker waiting for
        // this callback cannot process Close until the callback returns.
        if !chain.is_empty() {
            for (handle, session) in runtime_state.sessions.read().unwrap().iter() {
                if session.module_uid == module_uid {
                    session.check_wait(&chain, handle)?;
                }
            }
            if let LoadedModule::Interpreter(entry) = module.get() {
                if entry.refcount.load(Ordering::Relaxed) == 1 {
                    reentrancy::check_target(
                        &chain,
                        entry.worker_thread_id()?,
                        &format!("interpreter `{}`", entry.path_key),
                    )?;
                }
            }
        }
        module.remove()
    };

    let mut sessions_to_close = Vec::new();
    {
        let mut sessions = runtime_state.sessions.write().unwrap();
        sessions.retain(|session_handle, session| {
            if session.module_uid == module_uid {
                sessions_to_close.push((session_handle.clone(), Arc::clone(session)));
                false
            } else {
                true
            }
        });
    }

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
            let path_key = entry.path_key.clone();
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
            interpreter_to_close = Some((path_key, entry));
        }
    }

    // All these workers are already unregistered. Close every one even if
    // an earlier close failed, and report the first error to the caller.
    let mut result = Ok(());
    for (session_handle, session) in sessions_to_close {
        result = result.and(close_session_impl(&session_handle, session).await);
    }
    if let Some((path_key, entry)) = interpreter_to_close {
        result = result.and(close_interpreter_impl(&path_key, entry).await);
    }
    result
}

#[derive(Debug, serde::Serialize)]
pub struct ExportInfo {
    pub params: Vec<(String, String)>,
    pub results: Vec<String>,
}

type ExportNamespace = HashMap<String, ExportInfo>;
pub(super) type ExportMap = HashMap<String, ExportNamespace>;

/// Retrieve a map of exported functions grouped by namespace.
pub fn tt_wasm_export_names(module_uid: String) -> Result<ExportMap> {
    lifecycle::ensure_running()?;
    let execution = ModuleExecution::get(&module_uid, None)?;
    let ty = execution.instance_pre.component().component_type();
    let engine = execution.instance_pre.engine();

    let mut out: ExportMap = HashMap::new();

    for (name, item) in ty.exports(engine) {
        match item.ty {
            ComponentItem::ComponentFunc(f) => {
                out.entry("".to_string())
                    .or_default()
                    .insert(name.to_string(), export_info_from_component_func(f));
            }

            ComponentItem::ComponentInstance(inst) => {
                if name == "exports" {
                    // Exclude the `exports` instance — it is an internal interface used for module setup
                    // and is not intended to be invoked directly from Lua.
                    continue;
                }

                if name.starts_with("wasi") {
                    // Exclude `wasi:*` instances — they provide runtime support (e.g., `wasi:cli/run`)
                    // and are not designed to be called manually from user code.
                    continue;
                }
                collect_exports(engine, &inst, name, &mut out);
            }
            _ => {}
        }
    }

    Ok(out)
}
