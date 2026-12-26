use super::resource::{to_rmpv_with_instance_tracking, InstanceLease, LuaWasmResource};
use crate::runtime::convert::to_rmpv;
use mlua::prelude::*;
use mlua::Value;
use rmpv::Value as RmpvValue;

fn conversion_error(expected_to: &'static str, message: &'static str) -> mlua::Error {
    mlua::Error::FromLuaConversionError {
        from: "Value",
        to: expected_to.to_string(),
        message: Some(message.to_string()),
    }
}

pub(super) fn parse_required_string(
    value: Option<Value>,
    message: &'static str,
) -> LuaResult<String> {
    match value {
        Some(Value::String(s)) => Ok(s.to_str()?.to_string()),
        _ => Err(conversion_error("String", message)),
    }
}

pub(super) fn parse_function_selector(value: Option<Value>) -> LuaResult<(Option<String>, String)> {
    let selector = parse_required_string(value, "expected function name as string")?;
    Ok(split_function_selector(&selector))
}

fn split_function_selector(selector: &str) -> (Option<String>, String) {
    match selector.split_once("::") {
        Some((iface, func)) => (Some(iface.to_string()), func.to_string()),
        None => (None, selector.to_string()),
    }
}

pub(super) fn parse_calls_table(value: Option<Value>) -> LuaResult<LuaTable> {
    match value {
        Some(Value::Table(table)) => Ok(table),
        _ => Err(conversion_error("table", "expected calls table")),
    }
}

pub(super) fn parse_batch_calls(
    lua: &Lua,
    rows: LuaTable,
    mut session: Option<(&InstanceLease, &mut Vec<LuaWasmResource>)>,
) -> LuaResult<Vec<BatchCall>> {
    let mut calls = Vec::with_capacity(rows.raw_len());
    for row in rows.sequence_values::<LuaValue>() {
        let row = match row? {
            LuaValue::Table(row) => row,
            other if session.is_some() => LuaTable::from_lua(other, lua)?,
            _ => return Err(conversion_error("table", "each call must be table")),
        };
        let (interface, func) = match row.raw_get(1)? {
            LuaValue::String(s) => split_function_selector(s.to_str()?.as_ref()),
            _ if session.is_some() => {
                return Err(LuaError::runtime("call function name must be a string"))
            }
            _ => {
                return Err(conversion_error(
                    "string",
                    "call entry first element must be a function name string",
                ))
            }
        };

        let len = row.raw_len();
        let mut args = Vec::with_capacity(len.saturating_sub(1));
        for idx in 2..=len {
            let value = row.raw_get(idx)?;
            args.push(match &mut session {
                Some((instance, used)) => {
                    to_rmpv_with_instance_tracking(lua, &value, instance, used)?
                }
                None => to_rmpv(lua, &value)?,
            });
        }
        calls.push((interface, func, args));
    }
    Ok(calls)
}

pub(super) type BatchCall = (Option<String>, String, Vec<RmpvValue>);
