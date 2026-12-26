use mlua::prelude::*;
use mlua::Value;
use rmpv::Value as RmpvValue;

use super::args::{
    parse_batch_calls, parse_calls_table, parse_function_selector, parse_required_string,
};
use super::config::parse_config_table;
use crate::runtime::convert::{from_rmpv, to_rmpv};
use crate::runtime::tarantool_wasm::{
    start_wasm_call_function, start_wasm_call_functions, tt_wasm_run_module, WasmRunHandle,
    WorkerResultReceiver,
};

/// A lightweight wrapper around [`WasmRunHandle`] used to expose join
/// operations to the Lua side.
struct WasmJoinHandle(WasmRunHandle);

impl LuaUserData for WasmJoinHandle {}

impl FromLua for WasmJoinHandle {
    fn from_lua(value: Value, _lua: &'_ Lua) -> std::result::Result<Self, mlua::Error> {
        value
            .as_userdata()
            .ok_or_else(|| LuaError::runtime("argument is not a join handle"))?
            .take()
    }
}

struct LuaCallHandle(Option<WorkerResultReceiver<RmpvValue>>);

impl LuaUserData for LuaCallHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("ready", |_, this, ()| {
            Ok(this.0.as_ref().is_some_and(WorkerResultReceiver::is_ready))
        });
        methods.add_method_mut("take", |lua, this, ()| {
            let result = this
                .0
                .take()
                .ok_or_else(|| LuaError::runtime("call result already taken"))?
                .recv_ready()
                .map_err(LuaError::runtime)?;
            from_rmpv(lua, &result)
        });
    }
}

struct LuaBatchHandle(Option<WorkerResultReceiver<Vec<RmpvValue>>>);

impl LuaUserData for LuaBatchHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("ready", |_, this, ()| {
            Ok(this.0.as_ref().is_some_and(WorkerResultReceiver::is_ready))
        });
        methods.add_method_mut("take", |lua, this, ()| {
            let values = this
                .0
                .take()
                .ok_or_else(|| LuaError::runtime("batch result already taken"))?
                .recv_ready()
                .map_err(LuaError::runtime)?;
            let results = lua.create_table()?;
            for (index, value) in values.into_iter().enumerate() {
                results.set(index + 1, from_rmpv(lua, &value)?)?;
            }
            Ok(results)
        });
    }
}

/// Start execution of a previously loaded module in a background fiber.
///
/// Returns a [`WasmJoinHandle`] that can be used to wait for completion.
fn run(lua: &Lua, args: LuaMultiValue) -> LuaResult<WasmJoinHandle> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;

    let cfg = match iter.next() {
        Some(value) => {
            let tbl: LuaTable = LuaTable::from_lua(value, lua)?;
            Some(parse_config_table(Some(tbl))?)
        }
        None => None,
    };
    tt_wasm_run_module(module_uid, cfg)
        .map(WasmJoinHandle)
        .map_err(LuaError::runtime)
}

fn finish_run(_: &Lua, mut handle: WasmJoinHandle) -> LuaResult<bool> {
    handle.0.join().map_err(LuaError::runtime)?;
    Ok(true)
}

fn run_is_finished(_: &Lua, handle: LuaUserDataRef<WasmJoinHandle>) -> LuaResult<bool> {
    Ok(handle.0.is_ready())
}

fn request_run_cancel(_: &Lua, handle: LuaUserDataRef<WasmJoinHandle>) -> LuaResult<bool> {
    handle.0.cancel().map_err(LuaError::runtime)?;
    Ok(true)
}

/// Call a function exported by a loaded module.
///
/// The first argument is the module identifier, the second is the function
/// name (optionally prefixed with `"interface::"`). Remaining values are
/// passed as arguments.
fn call_start(lua: &Lua, args: LuaMultiValue) -> LuaResult<LuaCallHandle> {
    let mut iter = args.into_iter();

    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let (interface, func) = parse_function_selector(iter.next())?;
    let rest_args: Vec<Value> = iter.collect();

    let rmp_args = rest_args
        .iter()
        .map(|v| to_rmpv(lua, v))
        .collect::<Result<Vec<_>, _>>()?;

    start_wasm_call_function(module_uid, interface, func, rmp_args)
        .map(|receiver| LuaCallHandle(Some(receiver)))
        .map_err(mlua::Error::external)
}

/// Execute multiple function calls in a single roundtrip to the WASM runtime.
fn batch_start(lua: &Lua, args: LuaMultiValue) -> LuaResult<LuaBatchHandle> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let calls_tbl = parse_calls_table(iter.next())?;
    let calls = parse_batch_calls(lua, calls_tbl)?;

    start_wasm_call_functions(module_uid, calls)
        .map(|receiver| LuaBatchHandle(Some(receiver)))
        .map_err(mlua::Error::external)
}

const CALL_WRAPPER_KEY: &str = "wasm.call_wrapper";

fn create_async_execution_functions(
    lua: &Lua,
) -> LuaResult<(LuaFunction, LuaFunction, LuaFunction)> {
    // Yield after the Rust callback returns so mlua's active Lua state is restored.
    lua.load(
        r#"
        local finish_run, run_is_finished, request_run_cancel = ...
        local fiber = require('fiber')
        local monotonic = require('clock').monotonic

        local function wait_for_result(handle, ready)
            local fast_wait_until = monotonic() + 0.0005
            repeat
                if monotonic() < fast_wait_until then
                    fiber.yield()
                else
                    fiber.sleep(0.001)
                end
            until ready(handle)
        end

        local joining = {}
        local function join(handle)
            if joining[handle] then
                error('worker result is already awaited by another fiber', 2)
            end
            if run_is_finished(handle) then return finish_run(handle) end
            joining[handle] = true
            local ok, err = pcall(wait_for_result, handle, run_is_finished)
            joining[handle] = nil
            if not ok then error(err, 0) end
            return finish_run(handle)
        end

        local function cancel(handle)
            request_run_cancel(handle)
            return join(handle)
        end

        local function wrap(start, stateless)
            return function(...)
                local handle = start(...)
                if handle:ready() then return handle:take() end
                if stateless then
                    wait_for_result(handle, handle.ready)
                else
                    local ok, err = pcall(wait_for_result, handle, handle.ready)
                    if not ok then
                        -- A session must record consumed resources even after cancellation.
                        fiber.create(function()
                            if not handle:ready() then wait_for_result(handle, handle.ready) end
                            pcall(handle.take, handle)
                        end)
                        error(err, 0)
                    end
                end
                return handle:take()
            end
        end

        return wrap, join, cancel
        "#,
    )
    .call((
        lua.create_function(finish_run)?,
        lua.create_function(run_is_finished)?,
        lua.create_function(request_run_cancel)?,
    ))
}

pub(super) fn wrap_instance_call(lua: &Lua, start: LuaFunction) -> LuaResult<LuaFunction> {
    let wrap: LuaFunction = lua.named_registry_value(CALL_WRAPPER_KEY)?;
    wrap.call(start)
}

pub(super) fn register(lua: &Lua, module: &LuaTable) -> LuaResult<()> {
    let (wrap_call, join, cancel) = create_async_execution_functions(lua)?;
    let call: LuaFunction = wrap_call.call((lua.create_function(call_start)?, true))?;
    let batch: LuaFunction = wrap_call.call((lua.create_function(batch_start)?, true))?;
    lua.set_named_registry_value(CALL_WRAPPER_KEY, wrap_call)?;

    module.set("run", lua.create_function(run)?)?;
    module.set("join", join)?;
    module.set("cancel", cancel)?;
    module.set("call", call)?;
    module.set("batch", batch)
}
