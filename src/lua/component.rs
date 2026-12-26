use mlua::prelude::*;

use super::args::parse_required_string;
use super::config::parse_config_table;
use crate::runtime::tarantool_wasm::{
    tt_wasm_drop_module, tt_wasm_load_module, tt_wasm_precompile_component,
};

/// Load a WebAssembly component and return its unique identifier.
///
/// The first argument is a path to the component binary. The optional second
/// argument is a table with configuration options understood by
/// [`crate::runtime::tarantool_wasm::WasmConfig`].
fn load(lua: &Lua, args: LuaMultiValue) -> LuaResult<Option<String>> {
    let mut iter = args.into_iter();
    let path = parse_required_string(iter.next(), "expected path as string")?;

    let cfg = match iter.next() {
        Some(value) => {
            let tbl: LuaTable = LuaTable::from_lua(value, lua)?;
            parse_config_table(Some(tbl))?
        }
        None => parse_config_table(None)?,
    };

    tt_wasm_load_module(path, cfg).map_err(LuaError::runtime)
}

pub(super) fn create_load_function(lua: &Lua) -> LuaResult<LuaFunction> {
    // Wait outside mlua's callback so the first loader can restore its Lua state.
    lua.load(
        r#"
        local load = ...
        local fiber = require('fiber')
        return function(...)
            while true do
                local uid = load(...)
                if uid then return uid end
                fiber.sleep(0.001)
            end
        end
        "#,
    )
    .call(lua.create_function(load)?)
}

/// Precompile a component for faster subsequent loads.
///
/// The optional third argument accepts the same configuration table as
/// [`load`]. Only engine-affecting options, currently `max_instructions`, are
/// used while producing the artifact.
pub(super) fn precompile(lua: &Lua, args: LuaMultiValue) -> LuaResult<bool> {
    let mut iter = args.into_iter();
    let input = parse_required_string(iter.next(), "expected input path as string")?;
    let output = parse_required_string(iter.next(), "expected output path as string")?;
    let cfg = match iter.next() {
        Some(value) => {
            let tbl: LuaTable = LuaTable::from_lua(value, lua)?;
            parse_config_table(Some(tbl))?
        }
        None => parse_config_table(None)?,
    };

    tt_wasm_precompile_component(input, output, cfg).map_err(LuaError::runtime)?;
    Ok(true)
}

/// Drop a previously loaded module and free associated resources.
pub(super) fn drop(_: &Lua, module_uid: String) -> LuaResult<bool> {
    match tt_wasm_drop_module(module_uid) {
        Ok(()) => Ok(true),
        Err(e) => Err(LuaError::runtime(e)),
    }
}
