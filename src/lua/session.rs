use std::sync::Arc;

use mlua::prelude::*;
use mlua::Value;
use rmpv::Value as RmpvValue;

use super::args::{
    parse_batch_calls, parse_calls_table, parse_function_selector, parse_required_string,
};
use super::config::parse_config_table;
use super::resource::{
    from_rmpv_with_instance, mark_consumed, to_rmpv_with_instance_tracking, InstanceLease,
    LuaWasmResource,
};
use super::task::{self, OnCancel};
use crate::runtime::tarantool_wasm::{
    start_wasm_instance_call, start_wasm_session_batch, tt_wasm_close_session,
    tt_wasm_open_session, WasmInstanceTarget,
};

/// Open a long-lived session for repeated calls to the same module instance.
///
/// The first argument is the module identifier. The optional second argument is
/// an execution config table overriding the module defaults for this session.
async fn open_session(lua: Lua, args: LuaMultiValue) -> LuaResult<String> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;

    let cfg = match iter.next() {
        Some(value) => {
            let tbl: LuaTable = LuaTable::from_lua(value, &lua)?;
            Some(parse_config_table(Some(tbl))?)
        }
        None => None,
    };

    tt_wasm_open_session(module_uid, cfg)
        .await
        .map_err(LuaError::runtime)
}

pub(super) async fn export_call(
    lua: Lua,
    instance: Arc<InstanceLease>,
    interface: Option<String>,
    func: String,
    args: impl IntoIterator<Item = Value>,
) -> LuaResult<LuaValue> {
    let mut used = Vec::new();
    let args = args
        .into_iter()
        .map(|value| to_rmpv_with_instance_tracking(&lua, &value, instance.as_ref(), &mut used))
        .collect::<Result<Vec<_>, _>>()?;
    instance_call(&lua, instance, interface, func, args, used).await
}

pub(super) async fn instance_call(
    lua: &Lua,
    instance: Arc<InstanceLease>,
    interface: Option<String>,
    func: String,
    args: Vec<RmpvValue>,
    used: Vec<LuaWasmResource>,
) -> LuaResult<LuaValue> {
    let result = start_wasm_instance_call(instance.target(), interface, func, args)
        .map_err(mlua::Error::external)?
        .recv()
        .await
        .map_err(mlua::Error::external)?;
    mark_consumed(&used, &result.consumed);
    let value = result.value.map_err(mlua::Error::external)?;
    from_rmpv_with_instance(lua, &value, &instance)
}

async fn session_call(lua: Lua, args: LuaMultiValue) -> LuaResult<LuaValue> {
    let mut iter = args.into_iter();
    let session_handle = parse_required_string(iter.next(), "expected session_handle as string")?;
    let (interface, func) = parse_function_selector(iter.next())?;
    let instance = InstanceLease::borrowed(WasmInstanceTarget::Session(session_handle));
    export_call(lua, instance, interface, func, iter).await
}

/// Start multiple calls on an already opened long-lived WASM session.
async fn session_batch(lua: Lua, args: LuaMultiValue) -> LuaResult<LuaTable> {
    let mut iter = args.into_iter();

    let session_handle = parse_required_string(iter.next(), "expected session_handle as string")?;
    let calls_tbl = parse_calls_table(iter.next())?;
    let instance = InstanceLease::borrowed(WasmInstanceTarget::Session(session_handle.clone()));
    let mut used = Vec::new();
    let calls = parse_batch_calls(&lua, calls_tbl, Some((&instance, &mut used)))?;
    let batch = start_wasm_session_batch(&session_handle, calls)
        .map_err(mlua::Error::external)?
        .recv()
        .await
        .map_err(mlua::Error::external)?;
    mark_consumed(&used, &batch.consumed);
    let results = batch.values.map_err(mlua::Error::external)?;
    let table = lua.create_table_with_capacity(results.len(), 0)?;
    for (index, result) in results.into_iter().enumerate() {
        let value = from_rmpv_with_instance(&lua, &result, &instance)?;
        table.raw_set(index + 1, value)?;
    }
    Ok(table)
}

/// Close a long-lived WASM session.
async fn close_session(_: Lua, session_handle: String) -> LuaResult<bool> {
    tt_wasm_close_session(session_handle)
        .await
        .map_err(LuaError::runtime)?;
    Ok(true)
}

pub(super) fn register(lua: &Lua, module: &LuaTable) -> LuaResult<()> {
    module.set(
        "open_session",
        task::wrap(lua, OnCancel::Abort, open_session)?,
    )?;
    module.set(
        "session_call",
        task::wrap(lua, OnCancel::Finish, session_call)?,
    )?;
    module.set(
        "session_batch",
        task::wrap(lua, OnCancel::Finish, session_batch)?,
    )?;
    module.set(
        "close_session",
        task::wrap(lua, OnCancel::Finish, close_session)?,
    )
}
