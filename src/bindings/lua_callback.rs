//! Host calls from WebAssembly components into registered Lua closures.

mod control;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use crate::bindings::docs::adder::lua_callback;
use crate::bindings::helpers::debug_assert_tx_thread;
use crate::bindings::types::validate_msgpack_value;
use crate::bindings::LuaCallbackHandler;
use crate::runtime::convert::{
    msgpack_bytes_to_rmpv, rmpv_to_msgpack_bytes, rmpv_to_tarantool_msgpack_bytes,
};
use crate::runtime::metrics;
use crate::runtime::tarantool_wasm::SyncWasmStates;
use mlua::ffi;
use tarantool::tlua::{AsLua, LuaThread};
use wasmtime::component::Resource;

use self::control::{CallbackControl, HookGuard};

pub(crate) const CALLBACK_REGISTRY_PREFIX: &str = "tarantool-wasm-rs.callback.";
const CALLBACK_RUNNER_KEY: &str = "tarantool-wasm-rs.callback_runner";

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

pub(crate) fn install_callback_runner(lua: &mlua::Lua) -> mlua::Result<()> {
    let runner: mlua::Function = lua
        .load(
            r#"
            local msgpack = require('msgpack')
            local create, resume, status = coroutine.create, coroutine.resume, coroutine.status
            local pcall, tostring = pcall, tostring
            local traceback = debug.traceback

            return function(callback, payload, check)
                local ok, request = pcall(msgpack.decode, payload)
                if not ok then
                    return 'request', tostring(request)
                end
                local failure = check()
                if failure then
                    return 'callback', failure
                end

                local thread = create(callback)
                local ok, result = resume(thread, request)
                while ok do
                    local failure = check()
                    if failure then
                        return 'callback', failure
                    end
                    if status(thread) ~= 'suspended' then
                        break
                    end
                    ok, result = resume(thread)
                end
                if not ok then
                    return 'callback', traceback(thread, tostring(result))
                end

                local ok, response = pcall(msgpack.encode, result)
                if not ok then
                    return 'response', tostring(response)
                end
                return 'ok', response
            end
            "#,
        )
        .eval()?;
    lua.set_named_registry_value(CALLBACK_RUNNER_KEY, runner)
}

fn callback_registration(
    lua: &mlua::Lua,
    name: &str,
) -> Result<(mlua::Function, Option<Duration>), String> {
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
            Ok((callback, timeout_ms.map(Duration::from_millis)))
        }
        _ => Err(format!("Lua callback `{name}` is not registered")),
    }
}

fn invoke_callback(
    name: String,
    payload: Vec<u8>,
    canceled: Arc<AtomicBool>,
) -> Result<Vec<u8>, String> {
    let started = Instant::now();
    let result = invoke_callback_inner(name, payload, canceled);
    metrics::observe_lua_callback(started.elapsed());
    result
}

fn invoke_callback_inner(
    name: String,
    payload: Vec<u8>,
    canceled: Arc<AtomicBool>,
) -> Result<Vec<u8>, String> {
    let stack = tarantool::lua_state();
    let state = stack.as_lua().cast::<ffi::lua_State>();
    // SAFETY: the module has initialized mlua on the same VM, and the private
    // Lua stack is kept alive through the callback by its registry reference.
    let lua = unsafe { mlua::Lua::get_or_init_from_ptr(state) };
    let (callback, timeout) = callback_registration(lua, &name)?;
    let request = msgpack_bytes_to_rmpv(&payload)
        .inspect_err(|_| metrics::observe_conversion_error("callback_request"))
        .map_err(|err| format!("invalid MessagePack callback payload: {err:#}"))?;
    // Tarantool msgpack preserves nil elements, binary values and array/map metadata.
    let request = rmpv_to_tarantool_msgpack_bytes(request)
        .inspect_err(|_| metrics::observe_conversion_error("callback_request"))
        .map_err(|err| format!("failed to convert callback payload to Lua: {err}"))?;

    let deadline = timeout
        .map(|timeout| {
            Instant::now()
                .checked_add(timeout)
                .ok_or_else(|| format!("Lua callback `{name}` timeout is too large"))
        })
        .transpose()?;
    let failure = |err: &str| format!("Lua callback `{name}` failed: {err}");
    let control = CallbackControl::new(name.clone(), canceled, deadline);
    control.check().map_err(|err| failure(&err.to_string()))?;
    let runner: mlua::Function = lua
        .named_registry_value(CALLBACK_RUNNER_KEY)
        .map_err(|err| failure(&err.to_string()))?;
    let request = lua
        .create_string(request)
        .map_err(|err| failure(&err.to_string()))?;
    let checker = control.clone();
    let check = lua
        .create_function(move |_, ()| Ok(checker.check().err().map(|err| err.to_string())))
        .map_err(|err| failure(&err.to_string()))?;

    // SAFETY: both stacks belong to the same VM and the fresh destination has
    // room for the four values. Moving them cannot yield. The Lua runner then
    // executes on the private stack without an mlua frame, on this same TX
    // fiber so an active Tarantool transaction and call chain stay in scope.
    let status = unsafe {
        lua.exec_raw::<()>((runner, callback, request, check), |source| {
            ffi::lua_xmove(source, state, 4);
        })
        .map_err(|err| failure(&err.to_string()))?;
        let _hook = HookGuard::install(state, control.clone());
        ffi::lua_pcall(state, 3, 2, 0)
    };
    if status != ffi::LUA_OK {
        let error = stack_string(&stack, -1).unwrap_or(b"could not run Lua callback");
        return Err(failure(&String::from_utf8_lossy(error)));
    }
    let response = stack_string(&stack, 2).ok_or_else(|| failure("invalid runner result"))?;
    match stack_string(&stack, 1) {
        Some(b"ok") => control.check().map_err(|err| failure(&err.to_string()))?,
        Some(b"request") => {
            metrics::observe_conversion_error("callback_request");
            return Err(format!(
                "failed to convert callback payload to Lua: {}",
                String::from_utf8_lossy(response)
            ));
        }
        Some(b"response") => {
            metrics::observe_conversion_error("callback_response");
            return Err(format!(
                "failed to convert Lua callback response: {}",
                String::from_utf8_lossy(response)
            ));
        }
        Some(b"callback") => return Err(failure(&String::from_utf8_lossy(response))),
        _ => return Err(failure("invalid runner status")),
    }

    let response = msgpack_bytes_to_rmpv(response)
        .inspect_err(|_| metrics::observe_conversion_error("callback_response"))
        .map_err(|err| format!("failed to convert Lua callback response: {err}"))?;
    rmpv_to_msgpack_bytes(&response)
        .inspect_err(|_| metrics::observe_conversion_error("callback_response"))
        .map_err(|err| format!("failed to encode Lua callback response: {err:#}"))
}

fn stack_string(stack: &LuaThread, index: i32) -> Option<&[u8]> {
    let state = stack.as_lua().cast::<ffi::lua_State>();
    // SAFETY: a Lua string remains live and immutable on this anchored stack.
    // Check the type first so lua_tolstring cannot allocate to coerce a number.
    unsafe {
        if ffi::lua_type(state, index) != ffi::LUA_TSTRING {
            return None;
        }
        let mut len = 0;
        let bytes = ffi::lua_tolstring(state, index, &mut len);
        Some(std::slice::from_raw_parts(bytes.cast(), len))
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
        // rmpv accepts a valid prefix and treats reserved 0xc1 as nil.
        // Reject malformed requests before dispatching any Lua work to TX.
        validate_msgpack_value(&payload)
            .inspect_err(|_| metrics::observe_conversion_error("callback_request"))
            .map_err(|err| format!("invalid MessagePack callback payload: {err}"))?;
        let canceled = Arc::new(AtomicBool::new(false));
        let _cancel_on_drop = CallbackCancellation {
            canceled: Arc::clone(&canceled),
        };

        self.executor()
            .execute(move || {
                debug_assert_tx_thread();
                invoke_callback(name, payload, canceled)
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
