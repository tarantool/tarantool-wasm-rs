use mlua::prelude::*;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use super::args::parse_required_string;
use super::config::parse_config_table;
use super::task::Task;
use crate::runtime::tarantool_wasm::{
    composition::{ComponentSpec, Composition},
    tt_wasm_compose_module, tt_wasm_drop_module, tt_wasm_load_module, tt_wasm_precompile_component,
    WasmConfig,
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

fn composition_string(value: LuaValue, field: &str) -> LuaResult<String> {
    match value {
        LuaValue::String(s) if !s.as_bytes().is_empty() => Ok(s.to_str()?.to_string()),
        _ => Err(LuaError::runtime(format!(
            "expected {field} as a non-empty string"
        ))),
    }
}

fn parse_component(value: LuaValue) -> LuaResult<ComponentSpec> {
    let LuaValue::Table(spec) = value else {
        return Err(LuaError::runtime("expected a component table"));
    };
    let mut path = None;
    let mut imports = BTreeMap::new();
    for pair in spec.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        let field = composition_string(key, "component field")?;
        match field.as_str() {
            "path" => path = Some(composition_string(value, "path")?.into()),
            "imports" => {
                let LuaValue::Table(bindings) = value else {
                    return Err(LuaError::runtime("expected imports as a table"));
                };
                for binding in bindings.pairs::<LuaValue, LuaValue>() {
                    let (interface, provider) = binding?;
                    imports.insert(
                        composition_string(interface, "import name")?,
                        composition_string(provider, "provider name")?,
                    );
                }
            }
            _ => {
                return Err(LuaError::runtime(format!(
                    "unknown component field `{field}`"
                )))
            }
        }
    }
    let path = path.ok_or_else(|| LuaError::runtime("missing component path"))?;
    Ok(ComponentSpec { path, imports })
}

/// Load a graph of components as one module exposing the exports of `root`.
pub(super) async fn compose(
    _: Lua,
    (components, options): (LuaTable, Option<LuaTable>),
) -> LuaResult<String> {
    let config = parse_config_table(options)?;
    if config.interpreter || config.precompiled {
        return Err(LuaError::runtime(
            "wasm.compose does not support interpreter or precompiled mode",
        ));
    }
    let mut graph = Composition::new();
    for pair in components.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        let name = composition_string(key, "component name")?;
        let spec = parse_component(value).with_context(|_| format!("component `{name}`"))?;
        graph.insert(name, spec);
    }
    tt_wasm_compose_module(graph, Arc::new(config))
        .await
        .map_err(|err| LuaError::runtime(format!("{err:#}")))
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
