use super::*;
use wasmtime::component::{types::ComponentItem, Component};
use wasmtime::{Config, Engine};

// Use Wasmtime's own type descriptors without compiling or running a guest.
fn component_type(definition: &str) -> Type {
    let engine = Engine::new(Config::new().wasm_component_model_map(true)).unwrap();
    let wat = format!(r#"(component (type $t {definition}) (export "test" (type $t)))"#);
    let component = Component::new(&engine, wat).unwrap();
    let ty = component.component_type();
    let export = ty.get_export(&engine, "test").unwrap();
    let ComponentItem::Type(ty) = export.ty else {
        panic!("expected a component type");
    };
    ty
}

fn round_trip(ty: &Type, value: RmpvValue) {
    let lowered = to_component_val(ty, &value).unwrap();
    assert_eq!(
        val_to_rmpv(ty, &lowered, &mut |_| unreachable!()).unwrap(),
        value,
        "{ty:?}"
    );
}

#[test]
fn export_types_preserve_nested_names_and_field_order() {
    let ty = component_type(
        r#"(record (field "items" (list (option u8))) (field "status" (result (error string))))"#,
    );
    assert_eq!(
        pretty_type(&ty),
        "record{items: list<option<u8>>, status: result<unit, string>}"
    );
}

#[test]
fn signed_integer_limits_round_trip() {
    for (ty, min, max) in [
        (Type::S8, i8::MIN as i64, i8::MAX as i64),
        (Type::S16, i16::MIN as i64, i16::MAX as i64),
        (Type::S32, i32::MIN as i64, i32::MAX as i64),
        (Type::S64, i64::MIN, i64::MAX),
    ] {
        round_trip(&ty, min.into());
        round_trip(&ty, max.into());
    }
}

#[test]
fn unsigned_integer_limits_round_trip() {
    for (ty, max) in [
        (Type::U8, u8::MAX as u64),
        (Type::U16, u16::MAX as u64),
        (Type::U32, u32::MAX as u64),
        (Type::U64, u64::MAX),
    ] {
        round_trip(&ty, 0.into());
        round_trip(&ty, max.into());
    }
}

#[test]
fn rejects_out_of_range_integers() {
    for (ty, value) in [
        (Type::S8, (-129).into()),
        (Type::S8, 128.into()),
        (Type::S16, (-32769).into()),
        (Type::S16, 32768.into()),
        (Type::S32, (-2147483649_i64).into()),
        (Type::S32, 2147483648_u32.into()),
        (Type::S64, (i64::MAX as u64 + 1).into()),
        (Type::U8, 256.into()),
        (Type::U16, 65536.into()),
        (Type::U32, 4294967296_u64.into()),
        (Type::U8, (-1).into()),
        (Type::U16, (-1).into()),
        (Type::U32, (-1).into()),
        (Type::U64, (-1).into()),
    ] {
        let err = to_component_val(&ty, &value).unwrap_err().to_string();
        assert!(
            err.contains("out of range") && err.contains(&pretty_type(&ty)),
            "{err}"
        );
    }
}

#[test]
fn integers_reject_other_messagepack_types() {
    for value in [1.0.into(), "1".into(), true.into(), RmpvValue::Nil] {
        let err = to_component_val(&Type::U32, &value).unwrap_err();
        assert_eq!(err.to_string(), "expected u32");
    }
}

#[test]
fn char_requires_one_unicode_scalar() {
    for ch in ["a", "я", "🦀"] {
        round_trip(&Type::Char, ch.into());
    }
    for invalid in ["", "ab", "e\u{301}"] {
        assert!(to_component_val(&Type::Char, &invalid.into()).is_err());
    }
}

#[test]
fn nested_integers_are_checked() {
    let ty = component_type("(tuple (list (option u8)) s16)");
    let tuple = |n: u32| {
        RmpvValue::Array(vec![
            RmpvValue::Array(vec![RmpvValue::Nil, n.into()]),
            (-1).into(),
        ])
    };
    round_trip(&ty, tuple(255));
    assert!(to_component_val(&ty, &tuple(256)).is_err());
    assert!(to_component_val(&ty, &RmpvValue::Array(vec![])).is_err());
}

#[test]
fn records_require_only_nonoptional_fields() {
    let ty = component_type(r#"(record (field "id" u8) (field "name" (option string)))"#);
    let input = RmpvValue::Map(vec![("id".into(), 7.into())]);
    let Val::Record(fields) = to_component_val(&ty, &input).unwrap() else {
        panic!("expected record");
    };
    assert!(matches!(fields[1].1, Val::Option(None)));
    assert!(to_component_val(&ty, &RmpvValue::Map(vec![])).is_err());
}

#[test]
fn variants_check_the_selected_payload() {
    let ty = component_type(r#"(variant (case "none") (case "count" u8))"#);
    let case = |name: &str, payload| RmpvValue::Map(vec![(name.into(), payload)]);
    for marker in [RmpvValue::Nil, true.into()] {
        let val = to_component_val(&ty, &case("none", marker)).unwrap();
        assert!(matches!(val, Val::Variant(_, None)));
    }
    round_trip(&ty, case("count", 255.into()));
    for invalid in [
        case("none", 42.into()),
        case("none", false.into()),
        case("count", 256.into()),
        case("unknown", true.into()),
    ] {
        assert!(to_component_val(&ty, &invalid).is_err());
        assert!(to_component_val_with(&ty, &invalid, Some(&mut |_, _| unreachable!())).is_err());
    }
}

#[test]
fn rejects_invalid_guest_payloads() {
    let variant = component_type(r#"(variant (case "none") (case "count" u8))"#);
    let result = component_type("(result (error string))");
    for (ty, value) in [
        (&variant, Val::Variant("count".into(), None)),
        (
            &variant,
            Val::Variant("none".into(), Some(Box::new(Val::U8(1)))),
        ),
        (&result, Val::Result(Err(None))),
        (&result, Val::Result(Ok(Some(Box::new(Val::U8(1)))))),
    ] {
        assert!(val_to_rmpv(ty, &value, &mut |_| unreachable!()).is_err());
    }
}

#[test]
fn session_result_checks_the_active_branch() {
    let ty = component_type("(result u8 (error string))");
    let result = |status, value| RmpvValue::Array(vec![status, value]);
    let lower =
        |value: &RmpvValue| to_component_val_with(&ty, value, Some(&mut |_, _| unreachable!()));
    for value in [
        result(true.into(), 255.into()),
        result(false.into(), "failed".into()),
    ] {
        assert!(to_component_val(&ty, &value).is_err());
        let val = lower(&value).unwrap();
        assert_eq!(
            val_to_rmpv(&ty, &val, &mut |_| unreachable!()).unwrap(),
            value
        );
    }
    assert!(lower(&result(true.into(), 256.into())).is_err());
    assert!(lower(&result(1.into(), 1.into())).is_err());
    assert!(lower(&RmpvValue::Array(vec![true.into()])).is_err());
}

#[test]
fn session_map_checks_keys_and_nested_values() {
    let ty = component_type("(map u8 (list s8))");
    let map =
        |key: u16, n: i16| RmpvValue::Map(vec![(key.into(), RmpvValue::Array(vec![n.into()]))]);
    let lower =
        |value: &RmpvValue| to_component_val_with(&ty, value, Some(&mut |_, _| unreachable!()));
    let input = map(255, -128);
    let val = lower(&input).unwrap();
    assert_eq!(
        val_to_rmpv(&ty, &val, &mut |_| unreachable!()).unwrap(),
        input
    );
    assert!(lower(&map(256, 0)).is_err());
    assert!(lower(&map(0, -129)).is_err());
}
