use std::sync::{Arc, Mutex};

use mlua::prelude::*;
use mlua::Value;
use rmpv::Value as RmpvValue;

use super::args::{
    parse_calls_table, parse_function_selector, parse_required_string, split_function_selector,
};
use super::calls::wrap_instance_call;
use super::config::parse_config_table;
use super::resource::{
    from_rmpv_with_instance, mark_consumed, to_rmpv_with_instance_tracking, InstanceLease,
    LuaWasmResource,
};
use crate::runtime::tarantool_wasm::resources::{SessionBatchResult, SessionCallResult};
use crate::runtime::tarantool_wasm::{
    start_wasm_instance_call, start_wasm_session_call_functions_with_ownership,
    tt_wasm_close_session, tt_wasm_open_session, WasmInstanceTarget, WorkerResultReceiver,
};

/// Open a long-lived session for repeated calls to the same module instance.
///
/// The first argument is the module identifier. The optional second argument is
/// an execution config table overriding the module defaults for this session.
fn open_session(lua: &Lua, args: LuaMultiValue) -> LuaResult<String> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;

    let cfg = match iter.next() {
        Some(value) => {
            let tbl: LuaTable = LuaTable::from_lua(value, lua)?;
            Some(parse_config_table(Some(tbl))?)
        }
        None => None,
    };

    tt_wasm_open_session(module_uid, cfg).map_err(LuaError::runtime)
}

struct LuaInstanceCallState {
    receiver: WorkerResultReceiver<SessionCallResult>,
    instance: Arc<InstanceLease>,
    used: Vec<LuaWasmResource>,
}

pub(super) struct LuaInstanceCallHandle(Option<LuaInstanceCallState>);

impl LuaInstanceCallHandle {
    fn receiver(&self) -> LuaResult<&WorkerResultReceiver<SessionCallResult>> {
        self.0
            .as_ref()
            .map(|state| &state.receiver)
            .ok_or_else(|| LuaError::runtime("instance call result already taken"))
    }
}

impl LuaUserData for LuaInstanceCallHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("ready", |_, this, ()| {
            this.receiver().map(WorkerResultReceiver::is_ready)
        });
        methods.add_method_mut("take", |lua, this, ()| {
            let LuaInstanceCallState {
                receiver,
                instance,
                used,
            } = this
                .0
                .take()
                .ok_or_else(|| LuaError::runtime("instance call result already taken"))?;
            let result = receiver.recv_ready().map_err(mlua::Error::external)?;
            mark_consumed(&used, &result.consumed);
            let value = result.value.map_err(mlua::Error::external)?;
            from_rmpv_with_instance(lua, &value, instance)
        });
    }
}

struct LuaSessionBatchState {
    receiver: Option<WorkerResultReceiver<SessionBatchResult>>,
    instance: Arc<InstanceLease>,
    used: Vec<LuaWasmResource>,
}

struct LuaSessionBatchHandle(Mutex<LuaSessionBatchState>);

impl LuaUserData for LuaSessionBatchHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("ready", |_, this, ()| {
            this.0
                .lock()
                .map_err(|_| LuaError::runtime("session batch state lock poisoned"))?
                .receiver
                .as_ref()
                .map(WorkerResultReceiver::is_ready)
                .ok_or_else(|| LuaError::runtime("session batch result already taken"))
        });
        methods.add_method("take", |lua, this, ()| {
            let (receiver, instance, used) = {
                let mut state = this
                    .0
                    .lock()
                    .map_err(|_| LuaError::runtime("session batch state lock poisoned"))?;
                let receiver = state
                    .receiver
                    .take()
                    .ok_or_else(|| LuaError::runtime("session batch result already taken"))?;
                (
                    receiver,
                    Arc::clone(&state.instance),
                    std::mem::take(&mut state.used),
                )
            };
            let batch = receiver.recv_ready().map_err(mlua::Error::external)?;
            mark_consumed(&used, &batch.consumed);
            let results = batch.values.map_err(mlua::Error::external)?;
            let results_table = lua.create_table()?;
            for (index, result) in results.into_iter().enumerate() {
                let value = from_rmpv_with_instance(lua, &result, Arc::clone(&instance))?;
                results_table.set(index + 1, value)?;
            }
            Ok(LuaValue::Table(results_table))
        });
    }
}

pub(super) fn start_export_call(
    lua: &Lua,
    instance: Arc<InstanceLease>,
    interface: Option<String>,
    func: String,
    args: impl IntoIterator<Item = Value>,
) -> LuaResult<LuaInstanceCallHandle> {
    let mut used = Vec::new();
    let args = args
        .into_iter()
        .map(|value| to_rmpv_with_instance_tracking(lua, &value, instance.as_ref(), &mut used))
        .collect::<Result<Vec<_>, _>>()?;
    start_instance_call(instance, interface, func, args, used)
}

pub(super) fn start_instance_call(
    instance: Arc<InstanceLease>,
    interface: Option<String>,
    func: String,
    args: Vec<RmpvValue>,
    used: Vec<LuaWasmResource>,
) -> LuaResult<LuaInstanceCallHandle> {
    let receiver = start_wasm_instance_call(instance.target(), interface, func, args)
        .map_err(mlua::Error::external)?;
    Ok(LuaInstanceCallHandle(Some(LuaInstanceCallState {
        receiver,
        instance,
        used,
    })))
}

/// Start a function call on an already opened long-lived WASM session.
fn session_call_start(lua: &Lua, args: LuaMultiValue) -> LuaResult<LuaInstanceCallHandle> {
    let mut iter = args.into_iter();
    let session_handle = parse_required_string(iter.next(), "expected session_handle as string")?;
    let (interface, func) = parse_function_selector(iter.next())?;
    let instance = InstanceLease::borrowed(WasmInstanceTarget::Session(session_handle));
    start_export_call(lua, instance, interface, func, iter)
}

/// Start multiple calls on an already opened long-lived WASM session.
fn session_batch_start(lua: &Lua, args: LuaMultiValue) -> LuaResult<LuaSessionBatchHandle> {
    let mut iter = args.into_iter();

    let session_handle = parse_required_string(iter.next(), "expected session_handle as string")?;
    let calls_tbl = parse_calls_table(iter.next())?;
    let instance = InstanceLease::borrowed(WasmInstanceTarget::Session(session_handle.clone()));
    let mut calls = Vec::new();
    let mut used: Vec<LuaWasmResource> = Vec::new();
    for call in calls_tbl.sequence_values::<LuaValue>() {
        let call = LuaTable::from_lua(call?, lua)?;
        let (interface, func) = match call.raw_get(1)? {
            LuaValue::String(selector) => split_function_selector(selector.to_str()?.as_ref()),
            _ => return Err(LuaError::runtime("call function name must be a string")),
        };
        let mut call_args = Vec::new();
        for index in 2..=call.raw_len() {
            let value = call.raw_get(index)?;
            call_args.push(to_rmpv_with_instance_tracking(
                lua,
                &value,
                instance.as_ref(),
                &mut used,
            )?);
        }
        calls.push((interface, func, call_args));
    }

    let receiver = start_wasm_session_call_functions_with_ownership(session_handle, calls)
        .map_err(mlua::Error::external)?;
    Ok(LuaSessionBatchHandle(Mutex::new(LuaSessionBatchState {
        receiver: Some(receiver),
        instance,
        used,
    })))
}

/// Close a long-lived WASM session.
fn close_session(_: &Lua, session_handle: String) -> LuaResult<bool> {
    tt_wasm_close_session(session_handle).map_err(LuaError::runtime)?;
    Ok(true)
}

pub(super) fn register(lua: &Lua, module: &LuaTable) -> LuaResult<()> {
    let call = wrap_instance_call(lua, lua.create_function(session_call_start)?)?;
    let batch = wrap_instance_call(lua, lua.create_function(session_batch_start)?)?;
    module.set("open_session", lua.create_function(open_session)?)?;
    module.set("session_call", call)?;
    module.set("session_batch", batch)?;
    module.set("close_session", lua.create_function(close_session)?)
}
