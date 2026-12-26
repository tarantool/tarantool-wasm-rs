use super::msgpack::{msgpack_bytes_to_rmpv, rmpv_to_tarantool_msgpack_bytes};

fn lua_msgpack_module(lua: &mlua::Lua) -> mlua::Result<mlua::Table> {
    let require: mlua::Function = lua.globals().get("require")?;
    require.call("msgpack")
}

fn lua_value_to_rmpv_via_msgpack(lua: &mlua::Lua, val: &mlua::Value) -> mlua::Result<rmpv::Value> {
    let msgpack = lua_msgpack_module(lua)?;
    let encode: mlua::Function = msgpack.get("encode")?;
    let encoded: mlua::LuaString = encode.call(val.clone())?;
    let bytes = encoded.as_bytes();
    msgpack_bytes_to_rmpv(bytes.as_ref()).map_err(mlua::Error::external)
}

fn rmpv_to_lua_via_msgpack(lua: &mlua::Lua, val: &rmpv::Value) -> mlua::Result<mlua::Value> {
    let encoded = rmpv_to_tarantool_msgpack_bytes(val.clone()).map_err(mlua::Error::external)?;
    let msgpack = lua_msgpack_module(lua)?;
    let decode: mlua::Function = msgpack.get("decode")?;
    decode.call(lua.create_string(&encoded)?)
}

/// Convert a [`mlua::Value`] into an [`rmpv::Value`].
pub fn to_rmpv(lua: &mlua::Lua, val: &mlua::Value) -> Result<rmpv::Value, mlua::Error> {
    use mlua::Value::*;
    Ok(match val {
        Nil => rmpv::Value::Nil,
        Boolean(b) => rmpv::Value::Boolean(*b),
        Integer(i) => rmpv::Value::Integer((*i).into()),
        Number(n) => rmpv::Value::F64(*n),
        String(s) => {
            let str_val = s.to_str()?;
            rmpv::Value::String(rmpv::Utf8String::from(str_val.to_string()))
        }
        Table(t) => {
            // Try array-style first, fallback to map
            let is_array = t.clone().pairs::<mlua::Value, mlua::Value>().all(|p| {
                p.map(|(k, _)| matches!(k, mlua::Value::Integer(_)))
                    .unwrap_or(false)
            });

            if is_array {
                let mut vec = Vec::new();
                for pair in t.clone().sequence_values::<mlua::Value>() {
                    let v = pair?;
                    vec.push(to_rmpv(lua, &v)?);
                }
                rmpv::Value::Array(vec)
            } else {
                let mut map = Vec::new();
                for pair in t.clone().pairs::<mlua::Value, mlua::Value>() {
                    let (k, v) = pair?;
                    map.push((to_rmpv(lua, &k)?, to_rmpv(lua, &v)?));
                }
                rmpv::Value::Map(map)
            }
        }
        other => lua_value_to_rmpv_via_msgpack(lua, other)?,
    })
}

/// Convert a [`rmpv::Value`] into a Lua value using the provided [`mlua::Lua`] state.
pub fn from_rmpv(lua: &mlua::Lua, val: &rmpv::Value) -> mlua::Result<mlua::Value> {
    use mlua::Value as LV;
    use rmpv::Value::*;

    Ok(match val {
        Nil => LV::Nil,
        Boolean(b) => LV::Boolean(*b),
        Integer(i) => {
            if let Some(value) = i.as_i64() {
                LV::Integer(value)
            } else {
                rmpv_to_lua_via_msgpack(lua, val)?
            }
        }
        F32(f) => LV::Number(*f as f64),
        F64(f) => LV::Number(*f),
        String(s) => LV::String(lua.create_string(s.as_str().unwrap_or(""))?),
        Binary(bytes) => LV::String(lua.create_string(bytes)?),
        Array(arr) => {
            let seq = arr
                .iter()
                .map(|v| from_rmpv(lua, v))
                .collect::<mlua::Result<Vec<_>>>()?;
            LV::Table(lua.create_sequence_from(seq)?)
        }
        Map(map) => {
            let tbl = lua.create_table()?;
            for (k, v) in map {
                tbl.set(from_rmpv(lua, k)?, from_rmpv(lua, v)?)?;
            }
            LV::Table(tbl)
        }
        Ext(_, _) => rmpv_to_lua_via_msgpack(lua, val)?,
    })
}
