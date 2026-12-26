use std::sync::Arc;

use mlua::prelude::*;
use mlua::Value;

use super::calls::wrap_instance_call;
use super::resource::InstanceLease;
use super::session::start_export_call;
use crate::runtime::tarantool_wasm::{
    tt_wasm_bind_instance, tt_wasm_export_names, WasmInstanceTarget,
};

/// Return a Lua table describing all exported functions of a module.
pub(super) fn exports(lua: &Lua, module_uid: String) -> LuaResult<Value> {
    match tt_wasm_export_names(module_uid) {
        Ok(export_map) => {
            let result = lua.create_table()?;

            for (namespace, funcs) in export_map {
                let func_table = lua.create_table()?;

                for (func_name, info) in funcs {
                    let entry = lua.create_table()?;

                    let param_list = lua.create_table()?;
                    for (i, (name, typ)) in info.params.iter().enumerate() {
                        let pair = lua.create_table()?;
                        pair.set(1, name.clone())?;
                        pair.set(2, typ.clone())?;
                        param_list.set(i + 1, pair)?;
                    }

                    let result_list = lua.create_table()?;
                    for (i, typ) in info.results.iter().enumerate() {
                        result_list.set(i + 1, typ.clone())?;
                    }

                    entry.set("params", param_list)?;
                    entry.set("result", result_list)?;
                    func_table.set(func_name, entry)?;
                }

                if namespace.is_empty() {
                    for pair in func_table.pairs::<Value, Value>() {
                        let (k, v) = pair?;
                        result.set(k, v)?;
                    }
                } else {
                    result.set(namespace, func_table)?;
                }
            }

            Ok(LuaValue::Table(result))
        }
        Err(e) => Err(mlua::Error::external(e)),
    }
}

fn create_bound_export(
    lua: &Lua,
    instance: Arc<InstanceLease>,
    interface: Option<String>,
    func: String,
) -> LuaResult<LuaFunction> {
    let start = lua.create_function(move |lua, args: LuaMultiValue| {
        start_export_call(
            lua,
            Arc::clone(&instance),
            interface.clone(),
            func.clone(),
            args,
        )
    })?;
    wrap_instance_call(lua, start)
}

fn resource_member(func: &str) -> Option<(&str, &str)> {
    if let Some(resource) = func.strip_prefix("[constructor]") {
        return Some((resource, "new"));
    }
    let rest = func.strip_prefix("[static]")?;
    rest.split_once('.')
}

/// Bind the exports of a loaded module to Lua functions.
fn bind(
    lua: &Lua,
    module_uid: String,
    serialized_interpreter_exec: &LuaFunction,
    serialized_interpreter_call: &LuaFunction,
) -> LuaResult<LuaTable> {
    let export_map = tt_wasm_export_names(module_uid.clone()).map_err(mlua::Error::external)?;
    let instance = InstanceLease::owned(
        tt_wasm_bind_instance(module_uid.clone()).map_err(mlua::Error::external)?,
    );
    let is_interpreter = matches!(instance.target(), WasmInstanceTarget::Interpreter(_));
    let proxy = lua.create_table()?;
    for (namespace, funcs) in export_map {
        let interface = (!namespace.is_empty()).then_some(namespace.clone());
        let target = if interface.is_some() {
            lua.create_table()?
        } else {
            proxy.clone()
        };
        for func_name in funcs.into_keys() {
            let bound = create_bound_export(
                lua,
                Arc::clone(&instance),
                interface.clone(),
                func_name.clone(),
            )?;
            target.set(func_name.clone(), bound.clone())?;
            if let Some((resource, member)) = resource_member(&func_name) {
                let resource_table = match target.get(resource)? {
                    LuaValue::Table(table) => table,
                    LuaValue::Nil => {
                        let table = lua.create_table()?;
                        target.set(resource, table.clone())?;
                        table
                    }
                    _ => {
                        return Err(LuaError::runtime(format!(
                            "resource binding `{resource}` conflicts with an export"
                        )))
                    }
                };
                resource_table.set(member, bound)?;
            }
        }
        if interface.is_some() {
            proxy.set(namespace, target)?;
        }
    }
    if is_interpreter {
        let (bound_exec, bound_call): (LuaFunction, LuaFunction) = lua
            .load(
                r#"
                local interpreter_exec, interpreter_call, module_uid = ...
                return function(code)
                    return interpreter_exec(module_uid, code)
                end, function(func, ...)
                    return interpreter_call(module_uid, func, ...)
                end
                "#,
            )
            .call((
                serialized_interpreter_exec.clone(),
                serialized_interpreter_call.clone(),
                module_uid,
            ))?;
        proxy.set("interpreter_exec", bound_exec)?;
        proxy.set("interpreter_call", bound_call)?;
    }
    Ok(proxy)
}

pub(super) fn create_bind_function(
    lua: &Lua,
    serialized_interpreter_exec: LuaFunction,
    serialized_interpreter_call: LuaFunction,
) -> LuaResult<LuaFunction> {
    lua.create_function(move |lua, module_uid: String| {
        bind(
            lua,
            module_uid,
            &serialized_interpreter_exec,
            &serialized_interpreter_call,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::resource_member;

    #[test]
    fn only_constructors_and_static_functions_get_resource_aliases() {
        assert_eq!(
            resource_member("[constructor]counter"),
            Some(("counter", "new"))
        );
        assert_eq!(
            resource_member("[static]counter.sum"),
            Some(("counter", "sum"))
        );
        for name in [
            "[method]counter.get",
            "counter.sum",
            "[static]counter",
            "new",
        ] {
            assert_eq!(resource_member(name), None, "{name}");
        }
    }
}
