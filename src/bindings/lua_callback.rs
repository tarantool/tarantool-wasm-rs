//! Host calls from WebAssembly components into registered Lua closures.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use crate::bindings::docs::adder::lua_callback;
use crate::bindings::helpers::debug_assert_tx_thread;
use crate::bindings::LuaCallbackHandler;
use crate::runtime::convert::{from_rmpv, msgpack_bytes_to_rmpv};
use crate::runtime::lifecycle::{self, RuntimeLifecycle};
use crate::runtime::metrics;
use crate::runtime::tarantool_wasm::{
    current_call_chain, install_call_chain, ActiveCallChainGuard, CallChain, SyncWasmStates,
};
use lazy_static::lazy_static;
use mlua::{Function, Lua, LuaString};
use tarantool::coio::coio_call;
use tarantool::tlua::AsLua;
use wasmtime::component::Resource;

pub(crate) const CALLBACK_REGISTRY_PREFIX: &str = "tarantool-wasm-rs.callback.";
const CALLBACK_RUNNER_KEY: &str = "tarantool-wasm-rs.callback_runner";

/// Poll interval for a callback result while checking cancellation/deadline.
const CALLBACK_POLL: Duration = Duration::from_millis(10);

lazy_static! {
    /// Maps an in-flight callback id to the channel that receives its result.
    static ref CALLBACK_RESULT_TXS: StdMutex<
        HashMap<u64, std_mpsc::Sender<Result<Vec<u8>, String>>>,
    > = StdMutex::new(HashMap::new());

    /// Maps an in-flight callback id to its cancellation flag, so the Lua
    /// timeout/cancellation hook can observe guest abandonment.
    static ref CALLBACK_CANCELED: StdMutex<HashMap<u64, Arc<AtomicBool>>> =
        StdMutex::new(HashMap::new());

    /// Maps an in-flight callback id to the guest call chain it must carry, so
    /// a reentrant guest call from the callback fiber is still detected.
    static ref CALLBACK_CHAINS: StdMutex<HashMap<u64, CallChain>> =
        StdMutex::new(HashMap::new());
}

static CALLBACK_RESULT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn callback_registry_key(name: &str) -> String {
    format!("{CALLBACK_REGISTRY_PREFIX}{name}")
}

struct CallbackCancellation {
    canceled: Arc<AtomicBool>,
}

impl Drop for CallbackCancellation {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Release);
    }
}

fn callback_registration(
    lua: &Lua,
    name: &str,
) -> Result<(Function, Option<u64>), String> {
    let key = callback_registry_key(name);
    let registration: mlua::Value = lua
        .named_registry_value(&key)
        .map_err(|_| format!("Lua callback `{name}` is not registered"))?;
    match registration {
        // Accept registrations created before this runtime version was
        // reloaded in the same Tarantool process.
        mlua::Value::Function(callback) => Ok((callback, None)),
        mlua::Value::Table(registration) => {
            let callback = registration
                .get("callback")
                .map_err(|err| format!("invalid Lua callback `{name}` registration: {err}"))?;
            let timeout_ms: Option<u64> = registration
                .get("timeout_ms")
                .map_err(|err| format!("invalid Lua callback `{name}` timeout: {err}"))?;
            Ok((callback, timeout_ms))
        }
        _ => Err(format!("Lua callback `{name}` is not registered")),
    }
}

/// Deliver a callback result (already MessagePack-encoded by the callback
/// fiber) to the Rust channel that is waiting for it.
fn deliver_callback_result(id: u64, ok: bool, payload: &[u8]) {
    let sender = CALLBACK_RESULT_TXS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&id);
    CALLBACK_CANCELED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&id);
    CALLBACK_CHAINS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&id);
    if let Some(sender) = sender {
        let message = if ok {
            Ok(payload.to_vec())
        } else {
            Err(String::from_utf8_lossy(payload).into_owned())
        };
        let _ = sender.send(message);
    }
}

/// Lua bridge called by the callback runner fiber: forwards the encoded result
/// (or error) to the Rust side keyed by the callback id.
fn callback_result_send(_lua: &Lua, (id, ok, payload): (u64, bool, LuaString)) -> mlua::Result<()> {
    deliver_callback_result(id, ok, payload.as_bytes().as_ref());
    Ok(())
}

/// Lua bridge for the callback timeout/cancellation hook: reports whether the
/// guest has abandoned the callback (its call future was dropped).
fn callback_is_canceled(_lua: &Lua, id: u64) -> mlua::Result<bool> {
    let canceled = CALLBACK_CANCELED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&id)
        .map(|flag| flag.load(Ordering::Acquire))
        .unwrap_or(true);
    Ok(canceled || lifecycle::state() != RuntimeLifecycle::Running)
}

/// RAII wrapper that keeps a reentrancy call-chain guard alive on the callback
/// fiber for the duration of the callback. Dropping it (when the fiber exits)
/// removes the chain from the active-chain registry. The inner value is never
/// read; it exists only for its `Drop` side effect.
struct LuaChainGuard(#[allow(dead_code)] Option<ActiveCallChainGuard>);

impl mlua::UserData for LuaChainGuard {}

/// Lua bridge: installs the callback's captured guest call chain on the current
/// (callback) fiber so a reentrant guest call from the callback is rejected.
fn callback_install_chain(lua: &Lua, id: u64) -> mlua::Result<LuaChainGuard> {
    let chain = CALLBACK_CHAINS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&id)
        .unwrap_or_default();
    let _ = lua;
    Ok(LuaChainGuard(Some(install_call_chain(chain))))
}

/// Install the Lua callback runner in the registry (called once at module init).
///
/// The runner executes a registered callback inside a fresh Tarantool fiber, so
/// the callback runs on its own Lua coroutine. A `fiber.yield()`/`box.commit()`
/// inside the callback then yields that fiber without ever suspending an mlua
/// frame on the shared main `lua_State` (which mlua's `StackGuard` does not
/// allow; see the E0.4 / R8 findings). The callback is still run as a Lua
/// coroutine and resumed to completion (so `coroutine.yield` works), and a
/// `debug.sethook` count hook interrupts busy loops for the timeout. The result
/// is MessagePack-encoded on the fiber's own coroutine and returned through the
/// `callback_result_send` bridge.
pub(crate) fn install_callback_runner(lua: &Lua) -> mlua::Result<()> {
    let send = lua.create_function(callback_result_send)?;
    let is_canceled = lua.create_function(callback_is_canceled)?;
    let install_chain = lua.create_function(callback_install_chain)?;
    let runner: Function = lua
        .load(
            r#"
            local send, is_canceled, install_chain = ...
            local fiber = require('fiber')
            local clock = require('clock')
            local msgpack = require('msgpack')
            return function(callback, request, id, timeout_ms)
                fiber.new(function()
                    local ok, result = pcall(function()
                        -- Carry the guest call chain onto this fiber so a
                        -- reentrant guest call is still rejected.
                        local chain_guard = install_chain(id)
                        local deadline = timeout_ms
                            and (clock.monotonic() + timeout_ms / 1000)
                            or nil
                        local co = coroutine.create(function()
                            return callback(request)
                        end)
                        local function check()
                            if coroutine.running() ~= co then
                                -- LuaJIT's count hook is VM-global and fires on
                                -- whatever coroutine is running, not only `co`.
                                -- Ignore (and clear) it when it fires elsewhere.
                                debug.sethook()
                                return
                            end
                            if is_canceled(id) then
                                error('Lua callback was canceled', 0)
                            end
                            if deadline and clock.monotonic() >= deadline then
                                error('Lua callback timed out', 0)
                            end
                        end
                        local run_ok, run_res = pcall(function()
                            if deadline then
                                debug.sethook(co, check, '', 10000)
                            end
                            local rok, res = coroutine.resume(co)
                            while coroutine.status(co) == 'suspended' do
                                check()
                                rok, res = coroutine.resume(co)
                            end
                            if not rok then error(res, 0) end
                            return res
                        end)
                        debug.sethook(co)
                        if not run_ok then error(run_res, 0) end
                        return run_res
                    end)
                    if ok then
                        local enc_ok, payload = pcall(msgpack.encode, result)
                        if enc_ok then
                            send(id, true, payload)
                        else
                            send(id, false, 'callback result is not msgpack-encodable: '
                                .. tostring(payload))
                        end
                    else
                        send(id, false, tostring(result))
                    end
                end)
            end
            "#,
        )
        .call::<(Function,)>((send, is_canceled, install_chain))?
        .0;
    lua.set_named_registry_value(CALLBACK_RUNNER_KEY, runner)?;
    Ok(())
}

fn invoke_callback(
    lua: &Lua,
    name: String,
    payload: Vec<u8>,
    canceled: Arc<AtomicBool>,
) -> Result<Vec<u8>, String> {
    let started = Instant::now();
    let result = invoke_callback_inner(lua, name, payload, canceled);
    metrics::observe_lua_callback(started.elapsed());
    result
}

fn invoke_callback_inner(
    lua: &Lua,
    name: String,
    payload: Vec<u8>,
    canceled: Arc<AtomicBool>,
) -> Result<Vec<u8>, String> {
    let (callback, timeout) = callback_registration(lua, &name)?;
    let request = msgpack_bytes_to_rmpv(&payload)
        .inspect_err(|_| metrics::observe_conversion_error("callback_request"))
        .map_err(|err| format!("invalid MessagePack callback payload: {err:#}"))?;
    let lua_request = from_rmpv(lua, &request)
        .inspect_err(|_| metrics::observe_conversion_error("callback_request"))
        .map_err(|err| format!("failed to convert callback payload to Lua: {err}"))?;

    let deadline = timeout.map(|timeout_ms| {
        Instant::now()
            .checked_add(Duration::from_millis(timeout_ms))
            .ok_or_else(|| format!("Lua callback `{name}` timeout is too large"))
    }).transpose()?;
    if canceled.load(Ordering::Acquire) || lifecycle::state() != RuntimeLifecycle::Running {
        return Err(format!("Lua callback `{name}` was canceled"));
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return Err(format!("Lua callback `{name}` timed out"));
    }

    let runner: Function = lua
        .named_registry_value(CALLBACK_RUNNER_KEY)
        .map_err(|_| "Lua callback runner is not initialized".to_string())?;

    let id = CALLBACK_RESULT_ID.fetch_add(1, Ordering::Relaxed);
    let (sender, receiver) = std_mpsc::channel();
    {
        let mut pending = CALLBACK_RESULT_TXS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        pending.insert(id, sender);
    }
    CALLBACK_CANCELED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(id, Arc::clone(&canceled));
    CALLBACK_CHAINS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(id, current_call_chain());

    // Spawn the callback fiber. This only schedules the fiber (no yield), so
    // the mlua frame here stays short.
    runner
        .call::<()>((callback, lua_request, id, timeout))
        .map_err(|err| format!("failed to spawn Lua callback `{name}`: {err}"))?;

    // Wait for the callback fiber, yielding cooperatively outside any mlua
    // frame (the same coio_call idiom as the worker result receiver).
    match recv_callback_result(Arc::new(receiver), &canceled, deadline) {
        Ok(result) => Ok(result),
        Err(err) => {
            // Drop our side of the channel; a still-running callback fiber will
            // find no receiver for its id and its result is discarded.
            CALLBACK_RESULT_TXS
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(&id);
            CALLBACK_CANCELED
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(&id);
            CALLBACK_CHAINS
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(&id);
            Err(err)
        }
    }
}

/// Cooperatively receive a callback result, honoring cancellation and deadline.
fn recv_callback_result(
    receiver: Arc<std_mpsc::Receiver<Result<Vec<u8>, String>>>,
    canceled: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<Vec<u8>, String> {
    loop {
        if canceled.load(Ordering::Acquire) || lifecycle::state() != RuntimeLifecycle::Running {
            return Err("Lua callback was canceled".to_string());
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            return Err("Lua callback timed out".to_string());
        }
        let timeout = deadline
            .map(|deadline| deadline.saturating_duration_since(now).min(CALLBACK_POLL))
            .unwrap_or(CALLBACK_POLL);

        let mut received: Option<Result<Vec<u8>, String>> = None;
        let mut disconnected = false;
        let rx = Arc::clone(&receiver);
        coio_call(
            &mut |rx: Box<Arc<std_mpsc::Receiver<Result<Vec<u8>, String>>>>| {
                match rx.recv_timeout(timeout) {
                    Ok(message) => received = Some(message),
                    Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
                }
                0
            },
            rx,
        );
        if let Some(message) = received {
            return message;
        }
        if disconnected {
            return Err("Lua callback fiber did not deliver a result".to_string());
        }
    }
}

impl lua_callback::Host for SyncWasmStates {
    async fn open(&mut self, name: String) -> Result<Resource<LuaCallbackHandler>, String> {
        if name.is_empty() {
            return Err("callback name must not be empty".to_string());
        }

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state
            .table
            .push(LuaCallbackHandler { name })
            .map_err(|err| format!("failed to create Lua callback handler: {err}"))
    }
}

impl lua_callback::HostHandler for SyncWasmStates {
    async fn call(
        &mut self,
        self_: Resource<LuaCallbackHandler>,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        let name = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            state
                .table
                .get(&self_)
                .map_err(|err| format!("invalid Lua callback handler: {err}"))?
                .name
                .clone()
        };
        let canceled = Arc::new(AtomicBool::new(false));
        let _cancel_on_drop = CallbackCancellation {
            canceled: Arc::clone(&canceled),
        };

        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                let lua_thread = tarantool::lua_state();
                // SAFETY: execution is pinned to Tarantool's TX thread and
                // the thread handle keeps the underlying state alive for this call.
                let state = lua_thread.as_lua().cast::<mlua::ffi::lua_State>();
                let lua = unsafe { mlua::Lua::get_or_init_from_ptr(state) };
                invoke_callback(lua, name, payload, canceled)
            })
            .await
    }

    async fn drop(&mut self, self_: Resource<LuaCallbackHandler>) -> Result<(), wasmtime::Error> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.table.delete(self_)?;
        Ok(())
    }
}
