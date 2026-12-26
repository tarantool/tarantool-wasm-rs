use super::task::{self, OnCancel};
use mlua::prelude::*;
use mlua::Value;

use super::args::{
    parse_batch_calls, parse_calls_table, parse_function_selector, parse_required_string,
};
use super::config::parse_config_table;
use crate::runtime::convert::{from_rmpv, to_rmpv};
use crate::runtime::tarantool_wasm::{
    start_wasm_call_function, start_wasm_call_functions, tt_wasm_run_module, WasmRunHandle,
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

/// Start execution of a previously loaded module in a background fiber.
///
/// Returns a [`WasmJoinHandle`] that can be used to wait for completion.
async fn run(lua: Lua, args: LuaMultiValue) -> LuaResult<WasmJoinHandle> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;

    let cfg = match iter.next() {
        Some(value) => {
            let tbl: LuaTable = LuaTable::from_lua(value, &lua)?;
            Some(parse_config_table(Some(tbl))?)
        }
        None => None,
    };
    tt_wasm_run_module(module_uid, cfg)
        .await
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

fn prepare_join(
    _: &Lua,
    (handle, cancel): (LuaUserDataRef<WasmJoinHandle>, bool),
) -> LuaResult<()> {
    handle.0.prepare_join(cancel).map_err(LuaError::runtime)
}

/// Call a function exported by a loaded module.
///
/// The first argument is the module identifier, the second is the function
/// name (optionally prefixed with `"interface::"`). Remaining values are
/// passed as arguments.
async fn call(lua: Lua, args: LuaMultiValue) -> LuaResult<Value> {
    let mut iter = args.into_iter();

    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let (interface, func) = parse_function_selector(iter.next())?;
    let rmp_args = iter
        .map(|v| to_rmpv(&lua, &v))
        .collect::<LuaResult<Vec<_>>>()?;
    let value = start_wasm_call_function(module_uid, interface, func, rmp_args)
        .map_err(mlua::Error::external)?
        .recv()
        .await
        .map_err(LuaError::runtime)?;
    from_rmpv(&lua, &value)
}

/// Execute multiple function calls in a single roundtrip to the WASM runtime.
async fn batch(lua: Lua, args: LuaMultiValue) -> LuaResult<LuaTable> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let calls_tbl = parse_calls_table(iter.next())?;
    let calls = parse_batch_calls(&lua, calls_tbl, None)?;
    let values = start_wasm_call_functions(module_uid, calls)
        .map_err(mlua::Error::external)?
        .recv()
        .await
        .map_err(LuaError::runtime)?;
    let results = lua.create_table_with_capacity(values.len(), 0)?;
    for (index, value) in values.into_iter().enumerate() {
        results.raw_set(index + 1, from_rmpv(&lua, &value)?)?;
    }
    Ok(results)
}

fn create_async_execution_functions(
    lua: &Lua,
) -> LuaResult<(LuaFunction, LuaFunction, LuaFunction)> {
    // Yield after the Rust callback returns so mlua's active Lua state is restored.
    lua.load(
        r#"
        local finish_run, run_is_finished, prepare_join = ...
        local fiber = require('fiber')
        local monotonic = require('clock').monotonic

        local function wait_for_result(handle, ready)
            local fast_wait_until = monotonic() + 0.0005
            while true do
                if monotonic() < fast_wait_until then
                    fiber.yield()
                else
                    fiber.sleep(0.001)
                end
                local done, value = ready(handle)
                if done then return value end
            end
        end

        local joining = {}
        local function join(handle, cancel)
            prepare_join(handle, cancel)
            if joining[handle] then
                -- The original waiter owns the join. prepare_join already requested cancellation.
                if cancel then return true end
                error('worker result is already awaited by another fiber', 2)
            end
            if run_is_finished(handle) then return finish_run(handle) end
            joining[handle] = true
            local ok, err = pcall(wait_for_result, handle, run_is_finished)
            joining[handle] = nil
            if not ok then error(err, 0) end
            return finish_run(handle)
        end

        local function wrap(start, abort_on_cancel)
            return function(...)
                local handle, value = start(...)
                if handle == nil then return value end
                local ok, result = pcall(wait_for_result, handle, handle.poll)
                if ok then return result end
                if abort_on_cancel then
                    handle:abort()
                elseif handle:pending() then
                    -- Finish cleanup and record consumed resources after cancellation.
                    fiber.create(function() pcall(wait_for_result, handle, handle.poll) end)
                end
                error(result, 0)
            end
        end

        return wrap, function(handle) return join(handle, false) end,
                     function(handle) return join(handle, true) end
        "#,
    )
    .call((
        lua.create_function(finish_run)?,
        lua.create_function(run_is_finished)?,
        lua.create_function(prepare_join)?,
    ))
}

pub(super) fn register(lua: &Lua, module: &LuaTable) -> LuaResult<()> {
    let (wrap_call, join, cancel) = create_async_execution_functions(lua)?;
    task::install_wrapper(lua, wrap_call)?;

    module.set("run", task::wrap(lua, OnCancel::Abort, run)?)?;
    module.set("join", join)?;
    module.set("cancel", cancel)?;
    module.set("call", task::wrap(lua, OnCancel::Abort, call)?)?;
    module.set("batch", task::wrap(lua, OnCancel::Abort, batch)?)
}
