use std::sync::Arc;

use mlua::prelude::*;

use super::resource::InstanceLease;
use super::session::export_call;
use super::task::{self, OnCancel};
use crate::runtime::convert::pretty_type;
use crate::runtime::tarantool_wasm::{
    tt_wasm_bind_instance, tt_wasm_export_names, WasmInstanceTarget,
};

/// Return a Lua table describing all exported functions of a module.
pub(super) fn exports(lua: &Lua, module_uid: String) -> LuaResult<LuaTable> {
    let exports = tt_wasm_export_names(&module_uid).map_err(LuaError::external)?;
    let result = lua.create_table()?;
    for (namespace, funcs) in exports {
        let target = if namespace.is_empty() {
            result.clone()
        } else {
            let table = lua.create_table_with_capacity(0, funcs.len())?;
            result.set(namespace, &table)?;
            table
        };
        for (name, func) in funcs {
            let entry = lua.create_table_with_capacity(0, 2)?;
            let params = func
                .params()
                .map(|(name, ty)| [name.to_owned(), pretty_type(&ty)]);
            let results = func.results().map(|ty| pretty_type(&ty));
            entry.set("params", lua.create_sequence_from(params)?)?;
            entry.set("result", lua.create_sequence_from(results)?)?;
            target.set(name, entry)?;
        }
    }
    Ok(result)
}

fn create_bound_export(
    lua: &Lua,
    instance: Arc<InstanceLease>,
    interface: Option<String>,
    func: String,
) -> LuaResult<LuaFunction> {
    task::wrap(lua, OnCancel::Finish, move |lua, args: LuaMultiValue| {
        export_call(
            lua,
            Arc::clone(&instance),
            interface.clone(),
            func.clone(),
            args,
        )
    })
}

fn resource_member(func: &str) -> Option<(&str, &str)> {
    if let Some(resource) = func.strip_prefix("[constructor]") {
        return Some((resource, "new"));
    }
    let rest = func.strip_prefix("[static]")?;
    rest.split_once('.')
}

/// Bind the exports of a loaded module to Lua functions.
async fn bind(
    lua: Lua,
    module_uid: String,
    interpreter_exec: LuaFunction,
    interpreter_call: LuaFunction,
) -> LuaResult<LuaTable> {
    let export_map = tt_wasm_export_names(&module_uid).map_err(mlua::Error::external)?;
    let instance = InstanceLease::owned(
        tt_wasm_bind_instance(module_uid.clone())
            .await
            .map_err(mlua::Error::external)?,
    );
    let lua = &lua;
    let is_interpreter = matches!(instance.target(), WasmInstanceTarget::Interpreter(_));
    let proxy = lua.create_table()?;
    for (namespace, funcs) in export_map {
        let interface = (!namespace.is_empty()).then_some(namespace);
        let target = if interface.is_some() {
            lua.create_table_with_capacity(0, funcs.len())?
        } else {
            proxy.clone()
        };
        for (func_name, _) in funcs {
            let bound = create_bound_export(
                lua,
                Arc::clone(&instance),
                interface.clone(),
                func_name.clone(),
            )?;
            target.set(func_name.as_str(), &bound)?;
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
        if let Some(namespace) = interface {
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
            .call((interpreter_exec, interpreter_call, module_uid))?;
        proxy.set("interpreter_exec", bound_exec)?;
        proxy.set("interpreter_call", bound_call)?;
    }
    Ok(proxy)
}

pub(super) fn create_bind_function(
    lua: &Lua,
    interpreter_exec: LuaFunction,
    interpreter_call: LuaFunction,
) -> LuaResult<LuaFunction> {
    task::wrap(lua, OnCancel::Abort, move |lua, module_uid| {
        bind(
            lua,
            module_uid,
            interpreter_exec.clone(),
            interpreter_call.clone(),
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
