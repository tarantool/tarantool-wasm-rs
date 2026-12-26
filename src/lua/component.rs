use mlua::prelude::*;
use std::sync::{Arc, LazyLock};

use super::args::parse_required_string;
use super::config::parse_config_table;
use super::task::Task;
use crate::runtime::tarantool_wasm::{
    tt_wasm_drop_module, tt_wasm_load_module, tt_wasm_precompile_component, WasmConfig,
};

/// Load a WebAssembly component and return its unique identifier.
///
/// The first argument is a path to the component binary. The optional second
/// argument is a table with configuration options understood by
/// [`crate::runtime::tarantool_wasm::WasmConfig`].
pub(super) async fn load(lua: Lua, args: LuaMultiValue) -> LuaResult<String> {
    let mut iter = args.into_iter();
    let path = parse_required_string(iter.next(), "expected path as string")?;

    static DEFAULT: LazyLock<Arc<WasmConfig>> = LazyLock::new(Arc::default);
    let cfg = match iter.next() {
        Some(value) => {
            let tbl = LuaTable::from_lua(value, &lua)?;
            if tbl.is_empty() && tbl.metatable().is_none() {
                Arc::clone(&DEFAULT)
            } else {
                Arc::new(parse_config_table(Some(tbl))?)
            }
        }
        None => Arc::clone(&DEFAULT),
    };

    tt_wasm_load_module(path, cfg)
        .await
        .map_err(LuaError::runtime)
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
pub(super) fn drop(_: &Lua, module_uid: String) -> LuaResult<(Option<Task>, LuaValue)> {
    let Some(workers) = tt_wasm_drop_module(module_uid).map_err(LuaError::runtime)? else {
        return Ok((None, LuaValue::Boolean(true)));
    };
    Task::start(async move {
        workers.close().await.map_err(LuaError::runtime)?;
        Ok(LuaValue::Boolean(true))
    })
}
