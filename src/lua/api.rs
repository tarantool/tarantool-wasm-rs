use mlua::prelude::*;

use super::task::{self, OnCancel};
use super::{calls, component, interpreter, pipe, proxy, session, stats};
use crate::bindings::lua_callback::{callback_registry_key, install_callback_runner};

/// Keep a Lua closure alive under a stable name that guest components can call.
fn register_callback(
    lua: &Lua,
    (name, callback, options): (String, LuaFunction, Option<LuaTable>),
) -> LuaResult<bool> {
    if name.is_empty() {
        return Err(LuaError::runtime("callback name must not be empty"));
    }

    let timeout_ms = options
        .map(|options| options.get::<Option<u64>>("timeout_ms"))
        .transpose()?
        .flatten();
    if timeout_ms == Some(0) {
        return Err(LuaError::runtime(
            "callback timeout_ms must be greater than zero",
        ));
    }

    let registration = lua.create_table()?;
    registration.set("callback", callback)?;
    if let Some(timeout_ms) = timeout_ms {
        registration.set("timeout_ms", timeout_ms)?;
    }
    lua.set_named_registry_value(&callback_registry_key(&name), registration)?;
    Ok(true)
}

/// Remove a previously registered Lua callback.
fn unregister_callback(lua: &Lua, name: String) -> LuaResult<bool> {
    if name.is_empty() {
        return Err(LuaError::runtime("callback name must not be empty"));
    }
    let key = callback_registry_key(&name);
    let existed = !matches!(lua.named_registry_value::<LuaValue>(&key)?, LuaValue::Nil);
    lua.unset_named_registry_value(&key)?;
    Ok(existed)
}

pub(crate) fn create_module(lua: &Lua) -> LuaResult<LuaTable> {
    let module = lua.create_table()?;
    install_callback_runner(lua)?;
    module.set("register_callback", lua.create_function(register_callback)?)?;
    module.set(
        "unregister_callback",
        lua.create_function(unregister_callback)?,
    )?;

    // Session, proxy and resource calls share the wrapper installed by calls.
    calls::register(lua, &module)?;
    session::register(lua, &module)?;

    module.set("load", task::wrap(lua, OnCancel::Abort, component::load)?)?;
    module.set(
        "compose",
        task::wrap(lua, OnCancel::Abort, component::compose)?,
    )?;
    module.set("precompile", lua.create_function(component::precompile)?)?;
    module.set(
        "drop",
        task::wrap_start(lua, OnCancel::Finish, lua.create_function(component::drop)?)?,
    )?;
    module.set("stats", lua.create_function(stats::stats)?)?;
    module.set("pipe", pipe::create_pipe(lua)?)?;

    let (exec, call) = interpreter::create_interpreter_functions(lua)?;
    super::resource::register_drop(lua)?;
    let bind = proxy::create_bind_function(lua, exec.clone(), call.clone())?;
    module.set("interpreter_exec", exec)?;
    module.set("interpreter_call", call)?;
    module.set("exports", lua.create_function(proxy::exports)?)?;
    module.set("bind", bind)?;
    Ok(module)
}
