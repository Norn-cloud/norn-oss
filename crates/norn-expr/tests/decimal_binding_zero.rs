use std::collections::{BTreeMap, BTreeSet};

use norn_expr::env::TypeEnvVersion;
use norn_expr::{
    EntityDefinitions, EnvOptions, EvaluationBudget, Expression, Type, Value, ZenTypeEnv,
};
use norn_ir::{InterfaceDef, InterfaceName, ObjectTypeDef, ObjectTypeName};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn decimal_ledger_amounts_keep_scale_and_sign() -> TestResult {
    let decimal = Type::Decimal {
        scale: 6,
        unit: None,
        currency_source: None,
        per_unit: None,
        rounding: norn_ir::Rounding::Refuse,
    };
    let env = ZenTypeEnv::input_only(
        BTreeMap::from([("amount".to_owned(), decimal)]),
        EnvOptions::default(),
    )?;
    let source = "string(trunc(input.amount, 28)) != string(trunc(trunc(input.amount, 6), 28)) ? '' : \
        (startsWith(string(trunc(input.amount, 28)), '-') ? '-' : '') + \
        (extract(string(trunc(input.amount)) + take((tokens(string(trunc(input.amount, 28)), 'alnum', 2, 29)[1] ?? '') + '000000', 6), '^-?0*([0-9]+)$')[1] ?? '')";
    let expr = compile(source)?;
    let values = (-25_i64..=25).flat_map(|whole| {
        [-1_i64, 0, 1, 100_000, 240_001]
            .map(move |frac| whole.saturating_mul(1_000_000).saturating_add(frac))
    });
    crate::check_oracle(values, |units| -> TestResult {
        let abs = units.unsigned_abs();
        let sign = if units < 0 { "-" } else { "" };
        let base = format!("{sign}{}.{:06}", abs / 1_000_000, abs % 1_000_000);
        for amount in [base.clone(), format!("{base}1")] {
            let expected = if amount == base {
                units.to_string()
            } else {
                String::new()
            };
            let value = Value::Number(amount.parse()?);
            let context = Value::object([("input", Value::object([("amount", value)]))]);
            let attempt = expr.evaluate_admitted_metered(
                &context,
                EvaluationBudget::default(),
                &env,
                &Type::Text { format: None },
            );
            assert_eq!(attempt.result?.value(), &Value::from(expected), "{amount}");
        }
        Ok(())
    })?;
    Ok(())
}

fn compile(source: &str) -> TestResult<Expression> {
    Expression::compile(source).map_err(|err| format!("compile `{source}`: {err:?}").into())
}

fn assert_refused(env: &ZenTypeEnv, source: &str, expected: &Type, code: &str) -> TestResult {
    let Err(err) = compile(source)?.check_typed(env, expected) else {
        return Err(format!("{source} -> {expected:?} must refuse with {code}").into());
    };
    assert!(
        err.iter().any(|d| d.code == code),
        "{source} -> {expected:?} expected {code}, got {err:?}"
    );
    Ok(())
}

fn interface_def(
    name: &str,
    extends: &[&str],
    bindings: &[(&str, &str)],
    flag: bool,
    links: &[(&str, &str, bool)],
) -> TestResult<InterfaceDef> {
    let mut properties: Vec<_> = bindings
        .iter()
        .map(|(id, group)| json!({"id": id, "type": {"kind": "decimal-binding", "group": group}}))
        .collect();
    if flag {
        properties.push(json!({"id": "flag", "type": {"kind": "boolean"}}));
    }
    let links: Vec<_> = links.iter().map(|(id, target, required)| {
        let to = if *required { "one" } else { "many" };
        json!({"id": id, "target": target, "cardinality": {"from": "many", "to": to, "required": required}})
    }).collect();
    Ok(serde_json::from_value(json!({
        "name": name, "extends": extends, "properties": properties, "links": links,
    }))?)
}

fn interface_env(interfaces: &[InterfaceDef], self_interface: &str) -> TestResult<ZenTypeEnv> {
    let defs = EntityDefinitions {
        property_types: &[],
        interfaces,
        object_types: &[],
        extensions: &[],
    };
    ZenTypeEnv::from_artifact_set_for_checking(&defs, &BTreeSet::new(), EnvOptions::default())
        .map_err(|err| format!("interface env: {err:?}"))?
        .bind_interface_self(&InterfaceName(self_interface.to_owned()))
        .map_err(|err| format!("bind self: {err:?}").into())
}

fn test_interfaces() -> TestResult<[InterfaceDef; 5]> {
    let i0 = interface_def(
        "core.Conversion",
        &[],
        &[
            ("input", "conversion"),
            ("output", "conversion"),
            ("loss", "conversion"),
        ],
        true,
        &[
            ("other", "core.Conversion", true),
            ("others", "core.Conversion", false),
        ],
    )?;
    let i1 = interface_def(
        "toy.ChildConversion",
        &["core.Conversion"],
        &[("child_qty", "conversion")],
        false,
        &[],
    )?;
    let i2 = interface_def(
        "toy.I1",
        &[],
        &[("a", "g")],
        true,
        &[("peer", "toy.I2", true)],
    )?;
    let i3 = interface_def("toy.I2", &[], &[("b", "g")], false, &[])?;
    let i4 = interface_def("toy.I3", &["toy.I1", "toy.I2"], &[], false, &[])?;
    Ok([i0, i1, i2, i3, i4])
}

#[test]
fn interface_decimal_binding_admits_same_owner_same_instance_and_refuses_owner_mismatches()
-> TestResult {
    let all = test_interfaces()?;
    let conv_env = interface_env(&all, "core.Conversion")?;
    crate::check_oracle(
        [
            "self.input == self.output + self.loss",
            "self.input - self.output == self.loss",
            "self.input - self.output >= 0",
            "self.input >= self.output",
            "(self.flag ? self.input : self.output) == self.loss",
            "self.other.input == self.other.output + self.other.loss",
            "self.input > 0",
            "-self.input < 0",
        ],
        |src| -> TestResult {
            assert!(
                compile(src)?.check_typed(&conv_env, &Type::Bool).is_ok(),
                "{src}"
            );
            Ok(())
        },
    )?;
    let child_env = interface_env(&all, "toy.ChildConversion")?;
    assert!(
        compile("self.input == self.output + self.loss")?
            .check_typed(&child_env, &Type::Bool)
            .is_ok()
    );
    let (i1_env, i3_env) = (
        interface_env(&all, "toy.I1")?,
        interface_env(&all, "toy.I3")?,
    );
    for (env, src) in [
        (&child_env, "self.input == self.child_qty"),
        (&child_env, "self.input + self.child_qty > 0"),
        (&child_env, "self.input - self.child_qty == 0"),
        (&i1_env, "self.a == self.peer.b"),
        (&i1_env, "self.a + self.peer.b > 0"),
        (&i1_env, "self.a - self.peer.b == 0"),
        (&i3_env, "self.a == self.b"),
        (&i3_env, "self.a + self.b > 0"),
        (&i3_env, "self.a - self.b == 0"),
        (&i3_env, "self.a > self.b"),
    ] {
        assert_refused(env, src, &Type::Bool, "core.values.unit_mismatch")?;
    }
    assert_refused(
        &i3_env,
        "(self.flag ? self.a : self.b) > 0",
        &Type::Bool,
        "expr.type.error",
    )
}

#[test]
fn nested_alias_shadowing_isolates_and_restores_bound_scopes() -> TestResult {
    let mut ifaces = test_interfaces()?.to_vec();
    ifaces.push(interface_def(
        "toy.OuterConversion",
        &["core.Conversion"],
        &[("outer_only", "outer"), ("outer_peer", "outer")],
        false,
        &[("outer_items", "toy.OuterConversion", false)],
    )?);
    let (conv_env, outer_env) = (
        interface_env(&ifaces, "core.Conversion")?,
        interface_env(&ifaces, "toy.OuterConversion")?,
    );
    crate::check_oracle(
        [
            (
                &conv_env,
                "all(self.others as x, all(self.others as x, x.input == x.output + x.loss))",
            ),
            (
                &conv_env,
                "all(self.others as x, all(self.others as x, x.input == #.output))",
            ),
            (
                &outer_env,
                "all(self.outer_items as x, (x.outer_only == x.outer_peer) and all(self.others as x, x.input == #.output) and (x.outer_only == #.outer_peer))",
            ),
        ],
        |(env, src)| -> TestResult {
            let Err(err) = compile(src)?.check_typed(env, &Type::Bool) else {
                return Err(format!("{src} outside exact VM").into());
            };
            assert!(
                !err.iter().any(|d| d.code == "core.values.unit_mismatch")
                    && err.iter().all(|d| d.code == "core.values.inexact"),
                "{src}: {err:?}"
            );
            Ok(())
        },
    )?;
    for src in [
        "all(self.others as x, all(self.others as x, x.input == self.input))",
        "all(self.others as x, all(self.others as y, x.input == #.output))",
        "all(self.others as x, all(self.others as y, all(self.others as x, x.input == y.input)))",
    ] {
        assert_refused(&conv_env, src, &Type::Bool, "core.values.unit_mismatch")?;
    }
    Ok(())
}

#[test]
fn list_and_optional_decimal_binding_refuse_v1_even_without_owners() -> TestResult {
    let b = Type::DecimalBinding {
        group: "mass".into(),
    };
    crate::check_oracle(
        [
            b.clone(),
            b.clone().optional(),
            b.clone().list(),
            b.clone().list().optional(),
            b.optional().list(),
        ],
        |ty| -> TestResult {
            let env = ZenTypeEnv::input_only(
                BTreeMap::from([("qty".to_owned(), ty)]),
                EnvOptions::default(),
            )
            .map_err(|e| format!("env: {e:?}"))?;
            assert!(env.reference_at_version(TypeEnvVersion::V1).is_err());
            assert_eq!(env.reference_at_version(TypeEnvVersion::V2)?.version, 2);
            assert_eq!(env.reference_at_version(TypeEnvVersion::V3)?.version, 3);
            Ok(())
        },
    )?;
    Ok(())
}

#[test]
fn child_redeclaring_inherited_decimal_binding_refuses_and_changes_env_hash() -> TestResult {
    let parent = interface_def("toy.Parent", &[], &[("x", "g"), ("y", "g")], false, &[])?;
    let c0 = interface_def("toy.Child", &["toy.Parent"], &[], false, &[])?;
    let c1 = interface_def("toy.Child", &["toy.Parent"], &[("x", "g")], false, &[])?;
    let (inh, red) = (
        interface_env(&[parent.clone(), c0], "toy.Child")?,
        interface_env(&[parent, c1], "toy.Child")?,
    );
    assert!(
        compile("self.x == self.y")?
            .check_typed(&inh, &Type::Bool)
            .is_ok()
    );
    assert_refused(
        &red,
        "self.x == self.y",
        &Type::Bool,
        "core.values.unit_mismatch",
    )?;
    crate::check_oracle([&inh, &red], |env| -> TestResult {
        assert_eq!(env.reference()?.version, 3);
        assert!(env.reference_at_version(TypeEnvVersion::V1).is_err());
        Ok(())
    })?;
    assert_ne!(inh.to_canonical_value(), red.to_canonical_value());
    assert_ne!(inh.content_sha256()?, red.content_sha256()?);
    assert_ne!(inh.reference()?, red.reference()?);
    assert_eq!(
        inh.reference_at_version(TypeEnvVersion::V2)?,
        red.reference_at_version(TypeEnvVersion::V2)?
    );
    let v2 = String::from_utf8(inh.canonical_json_at_version(TypeEnvVersion::V2)?)?;
    assert!(!v2.contains("decimalBindingOwners"));
    Ok(())
}

#[test]
fn concrete_type_implementing_two_interfaces_with_different_units_refuses_cross_field_ops()
-> TestResult {
    let all = test_interfaces()?;
    let concrete: ObjectTypeDef = serde_json::from_str(
        r#"{"name":"toy.DualUnit","implements":["toy.I1","toy.I2"],"properties":[{"id":"a","type":{"kind":"decimal","scale":3,"unit":{"system":"ucum","code":"g"}}},{"id":"b","type":{"kind":"decimal","scale":3,"unit":{"system":"ucum","code":"mL"}}},{"id":"flag","type":{"kind":"boolean"}}],"links":[{"id":"peer","target":"toy.I2","cardinality":{"from":"many","to":"one","required":true}}]}"#,
    )?;
    let defs = EntityDefinitions {
        property_types: &[],
        interfaces: &all,
        object_types: &[concrete],
        extensions: &[],
    };
    let env =
        ZenTypeEnv::from_artifact_set_for_checking(&defs, &BTreeSet::new(), EnvOptions::default())
            .map_err(|e| format!("env: {e:?}"))?
            .bind_self(&ObjectTypeName("toy.DualUnit".into()))
            .map_err(|e| format!("self: {e:?}"))?;
    crate::check_oracle(
        ["self.a > 0", "self.b > 0", "self.a + self.a > 0"],
        |src| -> TestResult {
            assert!(
                compile(src)?.check_typed(&env, &Type::Bool).is_ok(),
                "{src}"
            );
            Ok(())
        },
    )?;
    let i3 = interface_env(&all, "toy.I3")?;
    for (target, src) in [
        (&env, "self.a == self.b"),
        (&env, "self.a + self.b > 0"),
        (&env, "self.a - self.b == 0"),
        (&i3, "self.a == self.b"),
    ] {
        assert_refused(target, src, &Type::Bool, "core.values.unit_mismatch")?;
    }
    Ok(())
}
