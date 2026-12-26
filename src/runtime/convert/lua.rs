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
    to_rmpv_with_userdata(lua, val, &mut |_| Ok(None))
}

pub(crate) fn to_rmpv_with_userdata(
    lua: &mlua::Lua,
    val: &mlua::Value,
    userdata: &mut impl FnMut(&mlua::AnyUserData) -> mlua::Result<Option<rmpv::Value>>,
) -> mlua::Result<rmpv::Value> {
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
            // Inspect keys without allocating Lua handles for the values.
            let is_array = t.pairs::<mlua::Value, bool>().all(|p| {
                p.map(|(k, _)| matches!(k, mlua::Value::Integer(_)))
                    .unwrap_or(false)
            });

            if is_array {
                let mut vec = Vec::with_capacity(t.raw_len());
                for pair in t.sequence_values::<mlua::Value>() {
                    let v = pair?;
                    vec.push(to_rmpv_with_userdata(lua, &v, userdata)?);
                }
                rmpv::Value::Array(vec)
            } else {
                let mut map = Vec::new();
                for pair in t.pairs::<mlua::Value, mlua::Value>() {
                    let (k, v) = pair?;
                    map.push((
                        to_rmpv_with_userdata(lua, &k, userdata)?,
                        to_rmpv_with_userdata(lua, &v, userdata)?,
                    ));
                }
                rmpv::Value::Map(map)
            }
        }
        UserData(data) => match userdata(data)? {
            Some(value) => value,
            None => lua_value_to_rmpv_via_msgpack(lua, val)?,
        },
        other => lua_value_to_rmpv_via_msgpack(lua, other)?,
    })
}

// LuaJIT pushes integers as doubles. Preserve larger values as Tarantool cdata.
fn lua_number_integer(i: &rmpv::Integer) -> Option<i64> {
    const MAX_SAFE: u64 = (1 << 53) - 1;
    i.as_i64().filter(|value| value.unsigned_abs() <= MAX_SAFE)
}

/// Convert a [`rmpv::Value`] into a Lua value using the provided [`mlua::Lua`] state.
pub fn from_rmpv(lua: &mlua::Lua, val: &rmpv::Value) -> mlua::Result<mlua::Value> {
    from_rmpv_with_ext(lua, val, &|_| Ok(None))
}

pub(crate) fn from_rmpv_with_ext(
    lua: &mlua::Lua,
    val: &rmpv::Value,
    extension: &impl Fn(&rmpv::Value) -> mlua::Result<Option<mlua::Value>>,
) -> mlua::Result<mlua::Value> {
    use mlua::Value as LV;
    use rmpv::Value::*;

    Ok(match val {
        Nil => LV::Nil,
        Boolean(b) => LV::Boolean(*b),
        Integer(i) => {
            if let Some(value) = lua_number_integer(i) {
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
            let tbl = lua.create_table_with_capacity(arr.len(), 0)?;
            for (i, v) in arr.iter().enumerate() {
                tbl.raw_set(i + 1, from_rmpv_with_ext(lua, v, extension)?)?;
            }
            LV::Table(tbl)
        }
        Map(map) => {
            let tbl = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map {
                tbl.raw_set(
                    from_rmpv_with_ext(lua, k, extension)?,
                    from_rmpv_with_ext(lua, v, extension)?,
                )?;
            }
            LV::Table(tbl)
        }
        Ext(_, _) => match extension(val)? {
            Some(value) => value,
            None => rmpv_to_lua_via_msgpack(lua, val)?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_integers_use_lua_numbers() {
        let boundary = 1_i64 << 53;
        for n in [-boundary + 1, 0, boundary - 1] {
            assert_eq!(lua_number_integer(&n.into()), Some(n));
        }
        for n in [
            i64::MIN,
            -boundary - 1,
            -boundary,
            boundary,
            boundary + 1,
            i64::MAX,
        ] {
            assert_eq!(lua_number_integer(&n.into()), None);
        }
        assert_eq!(lua_number_integer(&u64::MAX.into()), None);
    }
}
