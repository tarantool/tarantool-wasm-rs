//! Conversion utilities between MessagePack values and Wasmtime component types.
//! These helpers are used by the public API to bridge Lua, MessagePack and
//! WebAssembly worlds.

mod lua;
mod msgpack;
mod types;

pub use lua::{from_rmpv, to_rmpv};
pub(crate) use lua::{from_rmpv_with_ext, to_rmpv_with_userdata};
pub(crate) use msgpack::rmpv_to_tarantool_msgpack_bytes;
pub use msgpack::{msgpack_bytes_to_rmpv, rmpv_to_msgpack_bytes};
pub use types::pretty_type;

use anyhow::{anyhow, Result};
use rmpv::Value as RmpvValue;
use std::collections::{HashMap, HashSet};
use wasmtime::component::{ResourceAny, Type, Val};

#[cfg(test)]
mod tests;

fn integer<T: TryFrom<i128>>(value: &RmpvValue, name: &str) -> Result<T> {
    // MessagePack integers span i64::MIN through u64::MAX.
    let n = value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
        .ok_or_else(|| anyhow!("expected {name}"))?;
    T::try_from(n).map_err(|_| anyhow!("integer {n} out of range for {name}"))
}

/// Convert a [`rmpv::Value`] into a [`Val`] according to the expected [`Type`].
pub fn to_component_val(ty: &Type, val: &RmpvValue) -> Result<Val> {
    to_component_val_with(ty, val, None)
}

type LowerResource<'a> = dyn FnMut(&Type, &RmpvValue) -> Result<Val> + 'a;

pub(super) fn to_component_val_with(
    ty: &Type,
    val: &RmpvValue,
    mut session: Option<&mut LowerResource<'_>>,
) -> Result<Val> {
    // Only session calls support map and result parameters and resource handles.
    let has_session = session.is_some();
    let mut lower =
        |ty: &Type, value: &RmpvValue| to_component_val_with(ty, value, session.as_deref_mut());
    Ok(match ty {
        Type::S8 => Val::S8(integer(val, "s8")?),
        Type::S16 => Val::S16(integer(val, "s16")?),
        Type::S32 => Val::S32(integer(val, "s32")?),
        Type::S64 => Val::S64(integer(val, "s64")?),
        Type::U8 => Val::U8(integer(val, "u8")?),
        Type::U16 => Val::U16(integer(val, "u16")?),
        Type::U32 => Val::U32(integer(val, "u32")?),
        Type::U64 => Val::U64(integer(val, "u64")?),

        // Floats
        Type::Float32 => {
            let f = val.as_f64().ok_or_else(|| anyhow!("expected f32"))? as f32;
            Val::Float32(f)
        }
        Type::Float64 => {
            let f = val.as_f64().ok_or_else(|| anyhow!("expected f64"))?;
            Val::Float64(f)
        }

        // Boolean
        Type::Bool => Val::Bool(val.as_bool().unwrap_or(false)),

        // String
        Type::String => {
            let s = val.as_str().ok_or_else(|| anyhow!("expected string"))?;
            Val::String(s.to_string())
        }

        // Char
        Type::Char => {
            let s = val
                .as_str()
                .ok_or_else(|| anyhow!("expected char string"))?;
            let mut chars = s.chars();
            let c = chars
                .next()
                .ok_or_else(|| anyhow!("empty string for char"))?;
            if chars.next().is_some() {
                return Err(anyhow!("expected single character string"));
            }
            Val::Char(c)
        }

        // List
        Type::List(list_ty) => {
            let elem_ty = list_ty.ty();
            let arr = val
                .as_array()
                .ok_or_else(|| anyhow!("expected array for list"))?;
            let list = arr
                .iter()
                .map(|v| lower(&elem_ty, v))
                .collect::<Result<Vec<_>>>()?;
            Val::List(list)
        }

        // Option
        Type::Option(inner_ty) => match val {
            RmpvValue::Nil => Val::Option(None),
            _ => {
                let inner = lower(&inner_ty.ty(), val)?;
                Val::Option(Some(Box::new(inner)))
            }
        },

        // Tuple
        Type::Tuple(tuple_ty) => {
            let arr = val
                .as_array()
                .ok_or_else(|| anyhow!("expected array for tuple"))?;

            let tys = tuple_ty.types();

            if arr.len() != tys.len() {
                return Err(anyhow!(
                    "tuple length mismatch: expected {}, got {}",
                    tys.len(),
                    arr.len()
                ));
            }

            let items = arr
                .iter()
                .zip(tys)
                .map(|(v, t)| lower(&t, v))
                .collect::<Result<Vec<_>>>()?;

            Val::Tuple(items)
        }

        Type::Record(record_ty) => {
            let map = val
                .as_map()
                .ok_or_else(|| anyhow!("expected map for record"))?;

            let mut map_by_name: HashMap<&str, &RmpvValue> = HashMap::with_capacity(map.len());
            for (key, value) in map {
                if let Some(name) = key.as_str() {
                    map_by_name.entry(name).or_insert(value);
                }
            }

            let mut fields = Vec::new();

            for field in record_ty.fields() {
                let val_item = if let Some(value) = map_by_name.get(field.name) {
                    *value
                } else if matches!(field.ty, Type::Option(_)) {
                    &RmpvValue::Nil
                } else {
                    return Err(anyhow!("missing field `{}` in record", field.name));
                };

                let field_val = lower(&field.ty, val_item)?;
                fields.push((field.name.into(), field_val));
            }

            Val::Record(fields)
        }

        Type::Variant(variant_ty) => {
            let map = val
                .as_map()
                .ok_or_else(|| anyhow!("expected map for variant"))?;

            let [(key, value)] = map.as_slice() else {
                return Err(anyhow!("expected exactly one key in variant"));
            };
            let name = key
                .as_str()
                .ok_or_else(|| anyhow!("variant key must be string"))?;
            let case = variant_ty
                .cases()
                .find(|case| case.name == name)
                .ok_or_else(|| anyhow!("unknown variant case: {name}"))?;
            let payload = match &case.ty {
                Some(ty) => Some(Box::new(lower(ty, value)?)),
                None if matches!(value, RmpvValue::Boolean(true) | RmpvValue::Nil) => None,
                None => {
                    return Err(anyhow!(
                        "unexpected payload for unit variant `{name}`: {value:?}"
                    ))
                }
            };
            Val::Variant(name.to_string(), payload)
        }

        Type::Enum(enum_ty) => {
            let s = val
                .as_str()
                .ok_or_else(|| anyhow!("expected string for enum"))?;

            let case = enum_ty
                .names()
                .find(|&name| name == s)
                .ok_or_else(|| anyhow!("invalid enum case: {s}"))?;

            Val::Enum(case.to_string())
        }

        Type::Flags(flags_ty) => {
            let arr = val
                .as_array()
                .ok_or_else(|| anyhow!("expected array for flags"))?;

            let valid_flags: HashSet<&str> = flags_ty.names().collect();
            let mut active_flags = Vec::with_capacity(arr.len());

            for v in arr {
                let name = v
                    .as_str()
                    .ok_or_else(|| anyhow!("expected string in flags array"))?;
                if !valid_flags.contains(name) {
                    return Err(anyhow!("invalid flag name: {}", name));
                }
                active_flags.push(name.to_string());
            }

            Val::Flags(active_flags)
        }

        Type::Map(map) if has_session => {
            let key_ty = map.key();
            let value_ty = map.value();
            let entries = val.as_map().ok_or_else(|| anyhow!("expected map"))?;
            Val::Map(
                entries
                    .iter()
                    .map(|(key, value)| Ok((lower(&key_ty, key)?, lower(&value_ty, value)?)))
                    .collect::<Result<_>>()?,
            )
        }
        Type::Result(result) if has_session => {
            let Some([status, value]) = val.as_array().map(Vec::as_slice) else {
                return Err(anyhow!("expected [ok, value] for result"));
            };
            let ok = status
                .as_bool()
                .ok_or_else(|| anyhow!("result status must be boolean"))?;
            let ty = if ok { result.ok() } else { result.err() };
            let payload = ty.map(|ty| lower(&ty, value).map(Box::new)).transpose()?;
            Val::Result(if ok { Ok(payload) } else { Err(payload) })
        }
        Type::Own(_) | Type::Borrow(_) => {
            let lower_resource =
                session.ok_or_else(|| anyhow!("unsupported param type: {ty:?}"))?;
            lower_resource(ty, val)?
        }
        _ => return Err(anyhow!("unsupported param type: {ty:?}")),
    })
}

/// Convert a [`Val`] produced by Wasmtime back into a MessagePack value.
pub(super) fn val_to_rmpv(
    ty: &Type,
    value: &Val,
    lift_resource: &mut impl FnMut(ResourceAny) -> Result<RmpvValue>,
) -> Result<RmpvValue> {
    Ok(match (ty, value) {
        (Type::Own(_) | Type::Borrow(_), Val::Resource(resource)) => lift_resource(*resource)?,
        (Type::List(list), Val::List(values)) => {
            let elem_ty = list.ty();
            RmpvValue::Array(
                values
                    .iter()
                    .map(|value| val_to_rmpv(&elem_ty, value, lift_resource))
                    .collect::<Result<_>>()?,
            )
        }
        (Type::Map(map), Val::Map(values)) => {
            let key_ty = map.key();
            let value_ty = map.value();
            let mut entries = Vec::with_capacity(values.len());
            for (key, value) in values {
                entries.push((
                    val_to_rmpv(&key_ty, key, lift_resource)?,
                    val_to_rmpv(&value_ty, value, lift_resource)?,
                ));
            }
            RmpvValue::Map(entries)
        }
        (Type::Option(_), Val::Option(None)) => RmpvValue::Nil,
        (Type::Option(option), Val::Option(Some(value))) => {
            val_to_rmpv(&option.ty(), value, lift_resource)?
        }
        (Type::Tuple(tuple), Val::Tuple(values)) => {
            let types = tuple.types();
            if values.len() != types.len() {
                return Err(anyhow!("component returned tuple with invalid length"));
            }
            RmpvValue::Array(
                values
                    .iter()
                    .zip(types)
                    .map(|(value, ty)| val_to_rmpv(&ty, value, lift_resource))
                    .collect::<Result<_>>()?,
            )
        }
        (Type::Record(record), Val::Record(values)) => {
            let types = record.fields();
            if values.len() != types.len() {
                return Err(anyhow!("component returned record with invalid length"));
            }
            RmpvValue::Map(
                values
                    .iter()
                    .zip(types)
                    .map(|((name, value), field)| {
                        Ok((
                            RmpvValue::String(name.clone().into()),
                            val_to_rmpv(&field.ty, value, lift_resource)?,
                        ))
                    })
                    .collect::<Result<_>>()?,
            )
        }
        (Type::Variant(variant), Val::Variant(name, value)) => {
            let case = variant
                .cases()
                .find(|case| case.name == name)
                .ok_or_else(|| anyhow!("component returned unknown variant case `{name}`"))?;
            let value = match (&case.ty, value) {
                (Some(ty), Some(value)) => val_to_rmpv(ty, value, lift_resource)?,
                (None, None) => RmpvValue::Nil,
                _ => return Err(anyhow!("component returned invalid variant payload")),
            };
            RmpvValue::Map(vec![(RmpvValue::String(name.clone().into()), value)])
        }
        (Type::Result(result), Val::Result(value)) => {
            let (ok, ty, value) = match value {
                Ok(value) => (true, result.ok(), value),
                Err(value) => (false, result.err(), value),
            };
            let payload = match (ty, value) {
                (Some(ty), Some(value)) => val_to_rmpv(&ty, value, lift_resource)?,
                (None, None) => RmpvValue::Nil,
                _ => return Err(anyhow!("component returned invalid result payload")),
            };
            RmpvValue::Array(vec![RmpvValue::Boolean(ok), payload])
        }
        (Type::S8, Val::S8(i)) => (*i).into(),
        (Type::U8, Val::U8(i)) => (*i).into(),
        (Type::S16, Val::S16(i)) => (*i).into(),
        (Type::U16, Val::U16(i)) => (*i).into(),
        (Type::S32, Val::S32(i)) => (*i).into(),
        (Type::U32, Val::U32(i)) => (*i).into(),
        (Type::S64, Val::S64(i)) => (*i).into(),
        (Type::U64, Val::U64(i)) => (*i).into(),
        (Type::Float32, Val::Float32(f)) => RmpvValue::F64(f64::from(*f)),
        (Type::Float64, Val::Float64(f)) => RmpvValue::F64(*f),
        (Type::Bool, Val::Bool(b)) => RmpvValue::Boolean(*b),
        (Type::Char, Val::Char(c)) => c.to_string().into(),
        (Type::String, Val::String(s)) | (Type::Enum(_), Val::Enum(s)) => s.as_str().into(),
        (Type::Flags(_), Val::Flags(flags)) => {
            RmpvValue::Array(flags.iter().map(|s| s.as_str().into()).collect())
        }
        _ => return Err(anyhow!("Unsupported Val: {value:?}")),
    })
}
