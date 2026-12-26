use mlua::prelude::*;
use mlua::Value;

use super::args::parse_required_string;
use crate::runtime::convert::{from_rmpv, msgpack_bytes_to_rmpv, rmpv_to_msgpack_bytes, to_rmpv};
use crate::runtime::tarantool_wasm::{
    tt_wasm_interpreter_call, tt_wasm_interpreter_exec, tt_wasm_interpreter_key,
};

/// Execute source code in a module loaded with `{ interpreter = true }`.
fn interpreter_exec(_: &Lua, args: LuaMultiValue) -> LuaResult<bool> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let code = parse_required_string(iter.next(), "expected code as string")?;

    tt_wasm_interpreter_exec(module_uid, code).map_err(mlua::Error::external)?;
    Ok(true)
}

const DIRECT_MSGPACK_STRING_MIN_BYTES: usize = 64 * 1024;

fn encode_single_msgpack_string(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < DIRECT_MSGPACK_STRING_MIN_BYTES {
        return None;
    }
    let payload_len = u32::try_from(bytes.len()).ok()?;
    let mut encoded = Vec::with_capacity(6 + bytes.len());
    encoded.extend_from_slice(&[0x91, 0xdb]);
    encoded.extend_from_slice(&payload_len.to_be_bytes());
    encoded.extend_from_slice(bytes);
    Some(encoded)
}

fn encode_interpreter_args(lua: &Lua, args: &[Value]) -> LuaResult<Vec<u8>> {
    if let [Value::String(value)] = args {
        let bytes = value.as_bytes();
        if bytes.len() >= DIRECT_MSGPACK_STRING_MIN_BYTES {
            value.to_str()?;
        }
        if let Some(encoded) = encode_single_msgpack_string(bytes.as_ref()) {
            return Ok(encoded);
        }
    }

    let rmp_args = args
        .iter()
        .map(|value| to_rmpv(lua, value))
        .collect::<Result<Vec<_>, _>>()?;
    rmpv_to_msgpack_bytes(&rmpv::Value::Array(rmp_args)).map_err(mlua::Error::external)
}

fn msgpack_string_payload(bytes: &[u8]) -> Option<&[u8]> {
    let (&marker, rest) = bytes.split_first()?;
    let (header_len, payload_len): (usize, usize) = match marker {
        0xa0..=0xbf => (1, usize::from(marker & 0x1f)),
        0xc4 | 0xd9 => (2, usize::from(*rest.first()?)),
        0xc5 | 0xda => (
            3,
            usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?)),
        ),
        0xc6 | 0xdb => (
            5,
            usize::try_from(u32::from_be_bytes(rest.get(..4)?.try_into().ok()?)).ok()?,
        ),
        _ => return None,
    };
    (bytes.len() == header_len.checked_add(payload_len)?).then(|| &bytes[header_len..])
}

/// Call a function in a module loaded with `{ interpreter = true }`.
fn interpreter_call(lua: &Lua, args: LuaMultiValue) -> LuaResult<Value> {
    let mut iter = args.into_iter();
    let module_uid = parse_required_string(iter.next(), "expected module_uid as string")?;
    let func = parse_required_string(iter.next(), "expected function name as string")?;
    let rest_args: Vec<Value> = iter.collect();
    let args_msgpack = encode_interpreter_args(lua, &rest_args)?;

    let result_msgpack =
        tt_wasm_interpreter_call(module_uid, func, args_msgpack).map_err(mlua::Error::external)?;
    if result_msgpack.len() >= DIRECT_MSGPACK_STRING_MIN_BYTES {
        if let Some(payload) = msgpack_string_payload(&result_msgpack) {
            return lua.create_string(payload).map(Value::String);
        }
    }
    let result_val = msgpack_bytes_to_rmpv(&result_msgpack).map_err(mlua::Error::external)?;
    from_rmpv(lua, &result_val)
}

fn interpreter_key(_: &Lua, module_uid: String) -> LuaResult<String> {
    tt_wasm_interpreter_key(module_uid).map_err(mlua::Error::external)
}

pub(super) fn create_interpreter_functions(lua: &Lua) -> LuaResult<(LuaFunction, LuaFunction)> {
    let raw_exec = lua.create_function(interpreter_exec)?;
    let raw_call = lua.create_function(interpreter_call)?;
    let key_for = lua.create_function(interpreter_key)?;

    lua.load(
        r#"
        local raw_exec, raw_call, key_for = ...
        local fiber = require('fiber')
        local locks = setmetatable({}, {__mode = 'v'})

        local function pack(...)
            return {n = select('#', ...), ...}
        end

        local function serialized(raw, ...)
            local module_uid = select(1, ...)
            local key = key_for(module_uid)
            local lock = locks[key]
            if lock == nil then
                lock = fiber.channel(1)
                lock:put(true)
                locks[key] = lock
            end

            lock:get()
            local result = pack(pcall(raw, ...))
            lock:put(true)

            if not result[1] then
                error(result[2], 0)
            end
            return unpack(result, 2, result.n)
        end

        return function(...)
            return serialized(raw_exec, ...)
        end, function(...)
            return serialized(raw_call, ...)
        end
        "#,
    )
    .call((raw_exec, raw_call, key_for))
}

#[cfg(test)]
mod msgpack_string_payload_tests {
    use super::*;

    fn encoded(marker: u8, length: &[u8], payload_len: usize) -> Vec<u8> {
        let encoded_len = 1 + length.len() + payload_len;
        let mut bytes = Vec::with_capacity(encoded_len);
        bytes.push(marker);
        bytes.extend_from_slice(length);
        bytes.resize(encoded_len, b'x');
        bytes
    }

    #[test]
    fn accepts_exact_direct_decode_threshold() {
        let bytes = encoded(0xc5, &u16::to_be_bytes(65_533), 65_533);
        assert_eq!(bytes.len(), DIRECT_MSGPACK_STRING_MIN_BYTES);
        assert_eq!(
            msgpack_string_payload(&bytes).map(<[u8]>::len),
            Some(65_533)
        );
    }

    #[test]
    fn encodes_large_single_string_argument() {
        let payload = vec![b'x'; DIRECT_MSGPACK_STRING_MIN_BYTES];
        let encoded = encode_single_msgpack_string(&payload).unwrap();
        assert_eq!(&encoded[..6], &[0x91, 0xdb, 0, 1, 0, 0]);
        assert_eq!(&encoded[6..], payload);
        assert_eq!(
            encode_single_msgpack_string(&payload[..payload.len() - 1]),
            None
        );
    }

    #[test]
    fn accepts_str_and_bin_length_transitions() {
        for (marker, length) in [(0xc5, 65_535_u32), (0xda, 65_535)] {
            let bytes = encoded(marker, &(length as u16).to_be_bytes(), length as usize);
            assert_eq!(
                msgpack_string_payload(&bytes).map(<[u8]>::len),
                Some(65_535)
            );
        }
        for marker in [0xc6, 0xdb] {
            let bytes = encoded(marker, &u32::to_be_bytes(65_536), 65_536);
            assert_eq!(
                msgpack_string_payload(&bytes).map(<[u8]>::len),
                Some(65_536)
            );
        }
    }

    #[test]
    fn rejects_truncated_or_trailing_data() {
        for bytes in [
            &[0xc5, 0][..],
            &[0xc4, 2, b'x'][..],
            &[0xa1, b'x', b'y'][..],
            &[0xc6, 0, 1, 0, 0][..],
        ] {
            assert_eq!(msgpack_string_payload(bytes), None);
        }
    }
}
