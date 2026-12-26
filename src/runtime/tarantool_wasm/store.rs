mod stdio;

use super::*;
use crate::bindings::handles::NativeHandles;
use crate::runtime::tx_fiber::TxFiber;

use std::{
    num::NonZeroUsize,
    sync::{Arc, OnceLock},
};

/// Build the lookup table on the first socket check, off TX. All stores
/// using this configuration share it.
#[derive(Clone, Debug)]
pub struct AllowList<T> {
    entries: Vec<T>,
    index: OnceLock<HashSet<T>>,
}

impl<T> From<Vec<T>> for AllowList<T> {
    fn from(entries: Vec<T>) -> Self {
        Self {
            entries,
            index: OnceLock::new(),
        }
    }
}

// Interpreter configuration equality must not depend on prior socket use.
impl<T: PartialEq> PartialEq for AllowList<T> {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl<T: Eq> Eq for AllowList<T> {}

impl<T: Copy + Eq + std::hash::Hash> AllowList<T> {
    fn allows(&self, value: T) -> bool {
        self.entries.is_empty()
            || self
                .index
                .get_or_init(|| self.entries.iter().copied().collect())
                .contains(&value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Configuration options controlling how a module is executed.
pub struct WasmConfig {
    /// Inherit environment variables from the Tarantool process.
    pub inherit_env: bool,
    /// Additional environment variables to set.
    pub env: HashMap<String, String>,
    /// Inherit command line arguments of the process.
    pub inherit_args: bool,
    /// Extra arguments passed to the module.
    pub args: Vec<String>,
    /// Inherit standard input handle.
    pub inherit_stdin: bool,
    /// Inherit standard output handle.
    pub inherit_stdout: bool,
    /// Inherit standard error handle.
    pub inherit_stderr: bool,
    /// File path to use as standard input instead of inheriting.
    pub stdin: Option<String>,
    /// File path to use as standard output instead of inheriting.
    pub stdout: Option<String>,
    /// File path to use as standard error instead of inheriting.
    pub stderr: Option<String>,
    /// Allow access to the host network.
    pub inherit_network: bool,
    /// Allow DNS name resolution.
    pub allow_ip_name_lookup: bool,
    /// Allow creating TCP sockets.
    pub allow_tcp: bool,
    /// Allow creating UDP sockets.
    pub allow_udp: bool,
    /// Restrict networking to these IP addresses.
    pub allowed_ips: AllowList<IpAddr>,
    /// Restrict networking to these ports.
    pub allowed_ports: AllowList<u16>,
    /// Directories pre-opened for WASI with their permissions.
    pub preopened_dirs: Vec<(String, String, FsPerms)>,
    /// Maximum amount of linear memory a module may allocate.
    pub memory_limit: Option<usize>,
    /// Limit on the number of Wasmtime instructions (fuel) a module may consume.
    pub max_instructions: Option<u64>,
    /// Enable shared interpreter mode for this module.
    pub interpreter: bool,
    /// Load a trusted component precompiled by this runtime.
    pub precompiled: bool,
}

impl Default for WasmConfig {
    fn default() -> Self {
        Self {
            inherit_env: true,
            env: HashMap::new(),
            inherit_args: false,
            args: Vec::new(),
            inherit_stdin: true,
            inherit_stdout: true,
            inherit_stderr: true,
            stdin: None,
            stdout: None,
            stderr: None,
            inherit_network: true,
            allow_ip_name_lookup: true,
            allow_tcp: true,
            allow_udp: true,
            allowed_ips: Vec::new().into(),
            allowed_ports: Vec::new().into(),
            preopened_dirs: Vec::new(),
            memory_limit: None,
            max_instructions: None,
            interpreter: false,
            precompiled: false,
        }
    }
}

/// Mutable runtime state associated with an executing module.
pub(crate) struct WasmStates {
    pub(crate) table: ResourceTable,
    pub(crate) handles: NativeHandles,
    pub(crate) ctx: WasiCtx,
    pub(crate) http: WasiHttpCtx,
    pub(crate) tls: WasiTlsCtx,
    pub(crate) yielder: Option<mpsc::Sender<WasmFiberStatus>>,
    pub(crate) executor: Executor,
    pub(crate) tx_fiber: Option<Arc<TxFiber>>,
    pub(crate) tx_mode: TxMode,
    pub(crate) caller_session_id: Option<u64>,
    pub(crate) instance_thread_id: ThreadId,
    caller_chain: CallChain,
}

pub(super) enum StoreIo<'a> {
    Files(&'a dyn Fn() -> bool),
    Pipe(super::pipe::PipeWasiStreams),
}

impl WasmStates {
    fn new(config: &Arc<WasmConfig>, io: StoreIo<'_>) -> Result<Self> {
        let table = ResourceTable::new();
        let mut builder = WasiCtxBuilder::new();
        match io {
            StoreIo::Files(cancelled) => stdio::install(&mut builder, config, cancelled)?,
            StoreIo::Pipe(streams) => streams.install(&mut builder),
        }
        if config.inherit_env {
            builder.inherit_env();
        }
        for (k, v) in config.env.iter() {
            let _ = builder.env(k, v);
        }
        if config.inherit_args {
            builder.inherit_args();
        }
        if !config.args.is_empty() {
            builder.args(&config.args);
        }
        if config.inherit_network {
            builder.inherit_network();

            let network = Arc::clone(config);
            builder.socket_addr_check(move |addr, reason| {
                let implicit_bind = addr.ip().is_unspecified()
                    && addr.port() == 0
                    && matches!(reason, SocketAddrUse::TcpBind | SocketAddrUse::UdpBind);
                let allowed = implicit_bind
                    || network.allowed_ips.allows(addr.ip())
                        && network.allowed_ports.allows(addr.port());
                Box::pin(async move { allowed })
            });
        }
        builder
            .allow_ip_name_lookup(config.allow_ip_name_lookup)
            .allow_tcp(config.allow_tcp)
            .allow_udp(config.allow_udp);

        let mut filesystem_builder = config
            .preopened_dirs
            .iter()
            .any(|(_, _, perms)| *perms == FsPerms::ReadWrite)
            .then(|| {
                let mut builder = WasiCtxBuilder::new();
                // Keep Wasmtime 49's 1 MiB file write limit for Python 3.12's
                // single-call resource extraction.
                builder.max_io_size(NonZeroUsize::new(1024 * 1024).unwrap());
                builder
            });
        let preopen_builder = filesystem_builder.as_mut().unwrap_or(&mut builder);
        for (host, guest, perms) in config.preopened_dirs.iter() {
            preopen_builder
                .preopened_dir(host, guest, *perms)
                .map_err(|err| {
                    anyhow!("failed to preopen directory `{host}` as `{guest}`: {err}")
                })?;
        }

        let mut ctx = builder.build();
        if let Some(mut filesystem_builder) = filesystem_builder {
            // max_io_size also controls sockets. Move only the filesystem context.
            std::mem::swap(ctx.filesystem(), filesystem_builder.build().filesystem());
        }
        Ok(Self {
            table,
            handles: NativeHandles::new(),
            ctx,
            http: WasiHttpCtx::new(),
            tls: WasiTlsCtxBuilder::new().build(),
            yielder: None,
            executor: Executor::TxPush, // start outside the transaction
            tx_fiber: None,
            tx_mode: TxMode::None,
            caller_session_id: None,
            instance_thread_id: thread::current().id(),
            caller_chain: Vec::new(),
        })
    }
}

/// Thread safe wrapper providing access to [`WasmStates`] along with store
/// limits.
pub(crate) struct SyncWasmStates {
    pub(crate) state: Mutex<WasmStates>,
    pub(crate) limits: TrackingStoreLimits,
}

pub(crate) struct TrackingStoreLimits {
    inner: StoreLimits,
    linear_memory_bytes: usize,
    pending_growth: usize,
}

impl TrackingStoreLimits {
    fn new(inner: StoreLimits) -> Self {
        Self {
            inner,
            linear_memory_bytes: 0,
            pending_growth: 0,
        }
    }
}

impl Drop for TrackingStoreLimits {
    fn drop(&mut self) {
        metrics::remove_memory_bytes(self.linear_memory_bytes);
    }
}

impl ResourceLimiter for TrackingStoreLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> std::result::Result<bool, wasmtime::Error> {
        self.pending_growth = 0;
        let allowed = self.inner.memory_growing(current, desired, maximum)?;
        if allowed {
            let growth = desired.saturating_sub(current);
            self.linear_memory_bytes = self.linear_memory_bytes.saturating_add(growth);
            self.pending_growth = growth;
            metrics::add_memory_bytes(growth);
        }
        Ok(allowed)
    }

    fn memory_grow_failed(
        &mut self,
        error: wasmtime::Error,
    ) -> std::result::Result<(), wasmtime::Error> {
        let growth = std::mem::take(&mut self.pending_growth);
        self.linear_memory_bytes = self.linear_memory_bytes.saturating_sub(growth);
        metrics::remove_memory_bytes(growth);
        self.inner.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> std::result::Result<bool, wasmtime::Error> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(
        &mut self,
        error: wasmtime::Error,
    ) -> std::result::Result<(), wasmtime::Error> {
        self.inner.table_grow_failed(error)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}

impl SyncWasmStates {
    fn new(config: &Arc<WasmConfig>, io: StoreIo<'_>) -> Result<Self> {
        let mut builder = StoreLimitsBuilder::new();
        if let Some(limit) = config.memory_limit {
            builder = builder.memory_size(limit);
        }
        let limits = TrackingStoreLimits::new(builder.build());
        Ok(SyncWasmStates {
            state: Mutex::new(WasmStates::new(config, io)?),
            limits,
        })
    }

    /// Open a transaction by spawning its dedicated fiber.
    ///
    /// All host calls made while the transaction is open are dispatched to this
    /// fiber (see [`Executor::TxFiber`]), so the fiber-local `box` transaction
    /// is preserved without keeping the guest on the TX thread.
    ///
    /// Must be called from outside the TX thread: spawning the fiber pushes work
    /// onto TX. Returns an error if that submission fails.
    pub fn begin_tx(&mut self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        // Reuse an existing fiber: a second `begin` without an intervening
        // commit/rollback must reach the same fiber so Tarantool reports the
        // duplicate begin, rather than silently spawning a new transaction and
        // orphaning the first.
        if state.tx_fiber.is_none() {
            // `TxFiber::spawn` submits to TX; safe from the guest's OS thread.
            // The spawn callback never touches `WasmStates`, so holding the
            // lock here cannot deadlock it.
            state.tx_fiber = Some(TxFiber::spawn()?);
        }
        let fiber = Arc::clone(state.tx_fiber.as_ref().unwrap());
        state.tx_mode = TxMode::Started;
        state.executor = Executor::TxFiber(fiber);
        Ok(())
    }

    pub fn end_tx(&mut self) {
        let mut state = self.state.lock().unwrap();
        state.tx_mode = TxMode::None;
        state.executor = Executor::TxPush;
        // Dropping the handle closes the job channel; the fiber rolls back any
        // still-open transaction and exits.
        state.tx_fiber = None;
    }

    pub(crate) fn executor(&self) -> ChainedExecutor {
        let state = self.state.lock().unwrap();
        let mut call_chain = Vec::with_capacity(state.caller_chain.len() + 1);
        call_chain.extend_from_slice(&state.caller_chain);
        call_chain.push(state.instance_thread_id);
        ChainedExecutor::new(state.executor.clone(), call_chain)
    }
    pub(crate) fn caller_session_id(&self) -> Option<u64> {
        self.state.lock().unwrap().caller_session_id
    }
    pub(crate) fn set_caller_session_id(&mut self, session_id: Option<u64>) {
        self.state.get_mut().unwrap().caller_session_id = session_id;
    }

    pub(crate) fn enter_call(&mut self, call_chain: CallChain) -> Result<()> {
        let state = self.state.get_mut().unwrap();
        if call_chain.contains(&state.instance_thread_id) {
            return Err(anyhow!(
                "reentrant WASM call reached an already active component instance"
            ));
        }
        state.caller_chain = call_chain;
        Ok(())
    }

    pub(crate) fn leave_call(&mut self) {
        self.state.get_mut().unwrap().caller_chain.clear();
    }

    // Retained for the (now unused) task-rescheduling path: transactions used
    // to migrate the guest onto TX via `yield_now`. The dedicated-fiber model
    // in `crate::runtime::tx_fiber` no longer needs it.
    #[allow(dead_code)]
    pub(crate) async fn yield_now(&self) {
        let maybe_yielder = {
            let guard = self.state.lock().unwrap();
            guard.yielder.clone()
        };

        if let Some(handle) = maybe_yielder {
            let _ = handle.send(WasmFiberStatus::Suspended).await;
            tokio::task::yield_now().await;
        }
    }

    pub(crate) fn can_reschedule_to_tx(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .yielder
            .is_some()
    }
}

impl WasiView for SyncWasmStates {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        let state = self.state.get_mut().unwrap();
        WasiCtxView {
            ctx: &mut state.ctx,
            table: &mut state.table,
        }
    }
}

impl WasiHttpView for SyncWasmStates {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        let state = self.state.get_mut().unwrap();
        WasiHttpCtxView {
            ctx: &mut state.http,
            table: &mut state.table,
            hooks: Default::default(),
        }
    }
}

impl WasiTlsView for SyncWasmStates {
    fn tls(&mut self) -> WasiTlsCtxView<'_> {
        let state = self.state.get_mut().unwrap();
        WasiTlsCtxView {
            ctx: &mut state.tls,
            table: &mut state.table,
        }
    }
}

impl HasData for SyncWasmStates {
    type Data<'a> = &'a mut SyncWasmStates;
}

impl ModuleExecution {
    pub(super) fn init_store(&self, io: StoreIo<'_>) -> Result<Store<SyncWasmStates>> {
        let started = std::time::Instant::now();
        let result = (|| {
            let wasi_view = SyncWasmStates::new(&self.config, io)?;
            let mut store = Store::new(self.instance_pre.engine(), wasi_view);
            store.limiter(|state| &mut state.limits);
            self.reset_store_fuel(&mut store);
            crate::runtime::wasm_fiber::configure_epoch_deadline(&mut store, None);
            Ok(store)
        })();
        metrics::observe_store_setup(started.elapsed());
        result
    }

    pub(super) fn reset_store_fuel(&self, store: &mut Store<SyncWasmStates>) {
        if self.fuel {
            let limit = self.config.max_instructions.unwrap_or(u64::MAX);
            let _ = store.set_fuel(limit);
        }
    }
}

/// Component initialization can call host functions before any export runs.
pub(super) async fn instantiate_with_call_chain(
    store: &mut Store<SyncWasmStates>,
    instance_pre: &InstancePre<SyncWasmStates>,
    caller_chain: CallChain,
) -> Result<Instance> {
    store.data_mut().enter_call(caller_chain)?;
    let result = instance_pre.instantiate_async(&mut *store).await;
    store.data_mut().leave_call();
    result.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_checks_do_not_change_shared_config_equality() {
        let config = WasmConfig {
            allowed_ports: vec![80, 443].into(),
            ..WasmConfig::default()
        };
        let other = config.clone();
        assert!(config.allowed_ips.allows(IpAddr::from([127, 0, 0, 1])));
        assert!(config.allowed_ports.allows(443));
        assert!(!config.allowed_ports.allows(8080));
        assert_eq!(config, other);
        assert_ne!(config, WasmConfig::default());
    }
}
