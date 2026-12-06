use std::collections::{BTreeMap, BTreeSet};

use norn_expr::env::TypeEnvVersion;
use norn_expr::{EntityDefinitions, EnvOptions, Expression, Type, ZenTypeEnv};
use norn_ir::{InterfaceDef, InterfaceName, ObjectTypeDef, ObjectTypeName};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

fn interface_def(json: &str) -> TestResult<InterfaceDef> {
    Ok(serde_json::from_str(json)?)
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
    Ok([
        interface_def(
            r#"{
                "name": "core.Conversion",
                "properties": [
                    {"id": "input", "type": {"kind": "decimal-binding", "group": "conversion"}},
                    {"id": "output", "type": {"kind": "decimal-binding", "group": "conversion"}},
                    {"id": "loss", "type": {"kind": "decimal-binding", "group": "conversion"}},
                    {"id": "flag", "type": {"kind": "boolean"}}
                ],
                "links": [
                    {"id": "other", "target": "core.Conversion", "cardinality": {"from": "many", "to": "one", "required": true}},
                    {"id": "others", "target": "core.Conversion", "cardinality": {"from": "many", "to": "many", "required": false}}
                ]
            }"#,
        )?,
        interface_def(
            r#"{
                "name": "toy.ChildConversion",
                "extends": ["core.Conversion"],
                "properties": [
                    {"id": "child_qty", "type": {"kind": "decimal-binding", "group": "conversion"}}
                ]
            }"#,
        )?,
        interface_def(
            r#"{
                "name": "toy.I1",
                "properties": [
                    {"id": "a", "type": {"kind": "decimal-binding", "group": "g"}},
                    {"id": "flag", "type": {"kind": "boolean"}}
                ],
                "links": [
                    {"id": "peer", "target": "toy.I2", "cardinality": {"from": "many", "to": "one", "required": true}}
                ]
            }"#,
        )?,
        interface_def(
            r#"{
                "name": "toy.I2",
                "properties": [
                    {"id": "b", "type": {"kind": "decimal-binding", "group": "g"}}
                ]
            }"#,
        )?,
        interface_def(
            r#"{
                "name": "toy.I3",
                "extends": ["toy.I1", "toy.I2"],
                "properties": []
            }"#,
        )?,
    ])
}

#[test]
fn interface_decimal_binding_admits_same_owner_same_instance_and_refuses_owner_mismatches()
-> TestResult {
    let all = test_interfaces()?;
    let conv_env = interface_env(&all, "core.Conversion")?;
    for source in [
        "self.input == self.output + self.loss",
        "self.input - self.output == self.loss",
        "self.input - self.output >= 0",
        "self.input >= self.output",
        "(self.flag ? self.input : self.output) == self.loss",
        "self.other.input == self.other.output + self.other.loss",
        "self.input > 0",
        "-self.input < 0",
    ] {
        let checked = compile(source)?.check_typed(&conv_env, &Type::Bool);
        assert!(checked.is_ok(), "{source} should be admitted: {checked:?}");
    }

    let child_env = interface_env(&all, "toy.ChildConversion")?;
    assert!(
        compile("self.input == self.output + self.loss")?
            .check_typed(&child_env, &Type::Bool)
            .is_ok(),
        "inherited same-declaring-interface fields on same instance must be admitted"
    );

    let i1_env = interface_env(&all, "toy.I1")?;
    let i3_env = interface_env(&all, "toy.I3")?;
    for (env, source) in [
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
        assert_refused(env, source, &Type::Bool, "core.values.unit_mismatch")?;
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
    let mut interfaces = test_interfaces()?.to_vec();
    interfaces.push(interface_def(
        r#"{
            "name": "toy.OuterConversion",
            "extends": ["core.Conversion"],
            "properties": [
                {"id": "outer_only", "type": {"kind": "decimal-binding", "group": "outer"}},
                {"id": "outer_peer", "type": {"kind": "decimal-binding", "group": "outer"}}
            ],
            "links": [
                {"id": "outer_items", "target": "toy.OuterConversion", "cardinality": {"from": "many", "to": "many", "required": false}}
            ]
        }"#,
    )?);
    let conv_env = interface_env(&interfaces, "core.Conversion")?;
    let outer_env = interface_env(&interfaces, "toy.OuterConversion")?;

    for (env, source) in [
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
    ] {
        let Err(err) = compile(source)?.check_typed(env, &Type::Bool) else {
            return Err(format!("{source} is outside exact scaled VM function set").into());
        };
        assert!(
            !err.iter().any(|d| d.code == "core.values.unit_mismatch"),
            "{source} must not fail unit algebra, got {err:?}"
        );
        assert!(
            err.iter().all(|d| d.code == "core.values.inexact"),
            "{source} expected only exact-function gate core.values.inexact, got {err:?}"
        );
    }

    for source in [
        "all(self.others as x, all(self.others as x, x.input == self.input))",
        "all(self.others as x, all(self.others as y, x.input == #.output))",
        "all(self.others as x, all(self.others as y, all(self.others as x, x.input == y.input)))",
    ] {
        assert_refused(&conv_env, source, &Type::Bool, "core.values.unit_mismatch")?;
    }
    Ok(())
}

#[test]
fn list_and_optional_decimal_binding_refuse_v1_even_without_owners() -> TestResult {
    let binding = Type::DecimalBinding {
        group: "mass".into(),
    };
    for ty in [
        binding.clone(),
        binding.clone().optional(),
        binding.clone().list(),
        binding.clone().list().optional(),
        binding.optional().list(),
    ] {
        let env = ZenTypeEnv::input_only(
            BTreeMap::from([("qty".to_owned(), ty)]),
            EnvOptions::default(),
        )
        .map_err(|err| format!("input_only env: {err:?}"))?;
        assert!(
            env.reference_at_version(TypeEnvVersion::V1).is_err(),
            "DecimalBinding (including list/optional wrappers) must refuse norn.expr.env/1"
        );
        assert_eq!(env.reference_at_version(TypeEnvVersion::V2)?.version, 2);
        assert_eq!(env.reference_at_version(TypeEnvVersion::V3)?.version, 3);
    }
    Ok(())
}

#[test]
fn child_redeclaring_inherited_decimal_binding_refuses_and_changes_env_hash() -> TestResult {
    let parent = interface_def(
        r#"{
            "name": "toy.Parent",
            "properties": [
                {"id": "x", "type": {"kind": "decimal-binding", "group": "g"}},
                {"id": "y", "type": {"kind": "decimal-binding", "group": "g"}}
            ]
        }"#,
    )?;
    let child_inherited = interface_def(
        r#"{
            "name": "toy.Child",
            "extends": ["toy.Parent"],
            "properties": []
        }"#,
    )?;
    let child_redeclared = interface_def(
        r#"{
            "name": "toy.Child",
            "extends": ["toy.Parent"],
            "properties": [
                {"id": "x", "type": {"kind": "decimal-binding", "group": "g"}}
            ]
        }"#,
    )?;

    let inherited_interfaces = [parent.clone(), child_inherited];
    let redeclared_interfaces = [parent, child_redeclared];
    let inherited_env = interface_env(&inherited_interfaces, "toy.Child")?;
    let redeclared_env = interface_env(&redeclared_interfaces, "toy.Child")?;

    assert!(
        compile("self.x == self.y")?
            .check_typed(&inherited_env, &Type::Bool)
            .is_ok(),
        "inheriting both x and y from toy.Parent must admit self.x == self.y"
    );
    assert_refused(
        &redeclared_env,
        "self.x == self.y",
        &Type::Bool,
        "core.values.unit_mismatch",
    )?;

    assert_eq!(inherited_env.reference()?.version, 3);
    assert_eq!(redeclared_env.reference()?.version, 3);
    assert_ne!(
        inherited_env.to_canonical_value(),
        redeclared_env.to_canonical_value(),
        "norn.expr.env/3 canonical env value must include decimalBindingOwners"
    );
    assert_ne!(
        inherited_env.content_sha256()?,
        redeclared_env.content_sha256()?,
        "inheriting vs redeclaring an identical DecimalBinding must produce distinct /3 env hashes"
    );
    assert_ne!(
        inherited_env.reference()?,
        redeclared_env.reference()?,
        "inheriting vs redeclaring an identical DecimalBinding must produce distinct /3 receipt refs"
    );
    assert_eq!(
        inherited_env.reference_at_version(TypeEnvVersion::V2)?,
        redeclared_env.reference_at_version(TypeEnvVersion::V2)?,
        "historical norn.expr.env/2 projection must stay byte-identical without decimalBindingOwners"
    );
    let v2_json = String::from_utf8(inherited_env.canonical_json_at_version(TypeEnvVersion::V2)?)?;
    assert!(
        !v2_json.contains("decimalBindingOwners"),
        "historical norn.expr.env/2 preimage must omit decimalBindingOwners"
    );
    assert!(
        inherited_env
            .reference_at_version(TypeEnvVersion::V1)
            .is_err(),
        "DecimalBinding environments must refuse historical V1 serialization"
    );
    assert!(
        redeclared_env
            .reference_at_version(TypeEnvVersion::V1)
            .is_err(),
        "DecimalBinding environments must refuse historical V1 serialization"
    );
    Ok(())
}

#[test]
fn concrete_type_implementing_two_interfaces_with_different_units_refuses_cross_field_ops()
-> TestResult {
    let all = test_interfaces()?;
    let concrete: ObjectTypeDef = serde_json::from_str(
        r#"{
            "name": "toy.DualUnit",
            "implements": ["toy.I1", "toy.I2"],
            "properties": [
                {"id": "a", "type": {"kind": "decimal", "scale": 3, "unit": {"system": "ucum", "code": "g"}}},
                {"id": "b", "type": {"kind": "decimal", "scale": 3, "unit": {"system": "ucum", "code": "mL"}}},
                {"id": "flag", "type": {"kind": "boolean"}}
            ],
            "links": [
                {"id": "peer", "target": "toy.I2", "cardinality": {"from": "many", "to": "one", "required": true}}
            ]
        }"#,
    )?;
    let defs = EntityDefinitions {
        property_types: &[],
        interfaces: &all,
        object_types: &[concrete],
        extensions: &[],
    };
    let concrete_env =
        ZenTypeEnv::from_artifact_set_for_checking(&defs, &BTreeSet::new(), EnvOptions::default())
            .map_err(|err| format!("concrete env: {err:?}"))?
            .bind_self(&ObjectTypeName("toy.DualUnit".to_owned()))
            .map_err(|err| format!("bind self: {err:?}"))?;

    for source in ["self.a > 0", "self.b > 0", "self.a + self.a > 0"] {
        let checked = compile(source)?.check_typed(&concrete_env, &Type::Bool);
        assert!(checked.is_ok(), "{source} should be admitted: {checked:?}");
    }
    for source in [
        "self.a == self.b",
        "self.a + self.b > 0",
        "self.a - self.b == 0",
    ] {
        assert_refused(
            &concrete_env,
            source,
            &Type::Bool,
            "core.values.unit_mismatch",
        )?;
    }

    let i3_env = interface_env(&all, "toy.I3")?;
    assert_refused(
        &i3_env,
        "self.a == self.b",
        &Type::Bool,
        "core.values.unit_mismatch",
    )
}
