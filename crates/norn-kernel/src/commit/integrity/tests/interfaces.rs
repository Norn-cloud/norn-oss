use std::convert::Infallible;

use norn_ir::ConstraintClass::{Integrity, Quality};
use norn_ir::{
    DataQualityOutcome, InterfaceDef, InterfaceName, Invariant, InvariantId, InvariantOwner,
    ObjectTypeDef,
};
use serde_json::json;

use super::{BASE, CHILD, TestResult, check_door, commit_with, ge_inv, put, row};
use crate::{CommitError, CommitModel, FactKey, TypeCatalog};

const ROOT: &str = "demo.Root";
const LEFT: &str = "demo.Left";
const RIGHT: &str = "demo.Right";
const DIRECT: &str = "demo.Direct";
const PARENT_IFACE: &str = "demo.ParentContract";

fn interface_def(
    name: &str,
    extends: &[&str],
    prop: &str,
    invariants: Vec<Invariant>,
) -> Result<InterfaceDef, serde_json::Error> {
    let mut def: InterfaceDef = serde_json::from_value(json!({
        "name": name,
        "extends": extends,
        "properties": [{"id": prop, "type": {"kind": "integer"}}],
    }))?;
    def.invariants = invariants;
    Ok(def)
}

fn object_def(
    name: &str,
    extends: Option<&str>,
    implements: &[&str],
    props: &[&str],
) -> Result<ObjectTypeDef, serde_json::Error> {
    let properties: Vec<_> = props
        .iter()
        .map(|id| json!({"id": id, "type": {"kind": "integer"}}))
        .collect();
    let value = match extends {
        Some(parent) => json!({
            "name": name,
            "extends": parent,
            "implements": implements,
            "properties": properties,
        }),
        None => json!({
            "name": name,
            "implements": implements,
            "properties": properties,
        }),
    };
    serde_json::from_value(value)
}

const fn child_fields(
    direct: i64,
    parent: i64,
    left: i64,
    right: i64,
    root: i64,
) -> [(&'static str, i64); 5] {
    [
        ("direct_floor", direct),
        ("parent_floor", parent),
        ("left_floor", left),
        ("right_floor", right),
        ("root_floor", root),
    ]
}

fn interface_violation(
    object_type: &str,
    key: &str,
    owner: &str,
    id: &str,
) -> CommitError<Infallible> {
    CommitError::InvariantViolation {
        key: Box::new(FactKey::new(object_type, key)),
        owner: InvariantOwner::Interface(InterfaceName(owner.to_owned())),
        version: "3".to_owned(),
        id: InvariantId(id.to_owned()),
        message: format!("{id} >= 0"),
        outcome: Box::new(DataQualityOutcome::NotSatisfied),
    }
}

fn assert_invariant_model(
    catalog: &TypeCatalog<'_>,
    object_type: &str,
    id: &str,
    fields: &[(&str, i64)],
    expected_interface: &str,
) {
    let key = FactKey::new(object_type, id);
    assert!(
        catalog
            .effective_object_values(&key.object_type, &row(fields))
            .is_ok()
    );
    let model = CommitModel::new(catalog);
    let commit = commit_with(vec![put(object_type, id, fields)]);
    assert_eq!(
        check_door(&model, &commit).err(),
        Some(CommitError::InvariantModel {
            key,
            interface: expected_interface.to_owned(),
        }),
    );
}

fn with_interface_model(
    f: impl FnOnce(&TypeCatalog<'_>, &CommitModel<'_, '_>) -> TestResult,
) -> TestResult {
    let governed = |name: &str, parents: &[&str], label: &str| {
        let field = format!("{label}_floor");
        interface_def(
            name,
            parents,
            &field,
            vec![
                ge_inv(Quality, name, &format!("{label}_quality"), &field, 50),
                ge_inv(Integrity, name, &format!("{label}_integrity"), &field, 0),
            ],
        )
    };
    let root = governed(ROOT, &[], "root")?;
    let left = governed(LEFT, &[ROOT], "left")?;
    let right = governed(RIGHT, &[ROOT], "right")?;
    let direct = governed(DIRECT, &[LEFT, RIGHT], "direct")?;
    let parent_iface = governed(PARENT_IFACE, &[ROOT], "parent")?;
    let base = object_def(BASE, None, &[PARENT_IFACE], &["root_floor", "parent_floor"])?;
    let child = object_def(
        CHILD,
        Some(BASE),
        &[DIRECT],
        &["left_floor", "right_floor", "direct_floor"],
    )?;
    let catalog = TypeCatalog::new([&base, &child]).with_interfaces([
        &root,
        &left,
        &right,
        &direct,
        &parent_iface,
    ]);
    let model = CommitModel::new(&catalog);
    f(&catalog, &model)
}

#[test]
fn interface_invariants_cover_direct_inherited_and_diamond_while_skipping_quality() -> TestResult {
    with_interface_model(|catalog, model| {
        let types = catalog
            .invariant_types(&FactKey::new(CHILD, "child").object_type)
            .ok_or("missing object ancestry")?;
        let contracts = catalog
            .invariant_interfaces(&types)
            .map_err(|missing| missing.0)?;
        assert_eq!(contracts.len(), 5);
        assert_eq!(
            contracts
                .iter()
                .filter(|iface| iface.name.as_str() == ROOT)
                .count(),
            1
        );
        let quality_only = child_fields(10, 10, 10, 10, 10);
        assert!(
            catalog
                .effective_object_values(
                    &FactKey::new(CHILD, "c-quality").object_type,
                    &row(&quality_only),
                )
                .is_ok()
        );
        let ok_quality = commit_with(vec![put(CHILD, "c-quality", &quality_only)]);
        assert_eq!(check_door(model, &ok_quality)?.versions().written.len(), 1);

        let all_pass = commit_with(vec![
            put(CHILD, "c-all-pass", &child_fields(60, 60, 60, 60, 60)),
            put(
                BASE,
                "b-quality",
                &[("parent_floor", 10), ("root_floor", 10)],
            ),
        ]);
        assert_eq!(check_door(model, &all_pass)?.versions().written.len(), 2);

        let cases = [
            (
                "c-direct",
                child_fields(-1, 10, 10, 10, 10),
                DIRECT,
                "direct_integrity",
            ),
            (
                "c-parent",
                child_fields(10, -1, 10, 10, 10),
                PARENT_IFACE,
                "parent_integrity",
            ),
            (
                "c-left",
                child_fields(10, 10, -1, 10, 10),
                LEFT,
                "left_integrity",
            ),
            (
                "c-right",
                child_fields(10, 10, 10, -1, 10),
                RIGHT,
                "right_integrity",
            ),
            (
                "c-diamond",
                child_fields(10, 10, 10, 10, -1),
                ROOT,
                "root_integrity",
            ),
        ];
        for (key, fields, owner, id) in cases {
            let commit = commit_with(vec![put(CHILD, key, &fields)]);
            assert_eq!(
                check_door(model, &commit).err(),
                Some(interface_violation(CHILD, key, owner, id)),
            );
        }

        let base_root_fail = commit_with(vec![put(
            BASE,
            "b-root",
            &[("parent_floor", 10), ("root_floor", -1)],
        )]);
        assert_eq!(
            check_door(model, &base_root_fail).err(),
            Some(interface_violation(BASE, "b-root", ROOT, "root_integrity")),
        );
        Ok(())
    })
}

#[test]
fn second_row_interface_violations_report_exact_owner_id_key_and_outcome() -> TestResult {
    with_interface_model(|_, model| {
        let valid = child_fields(10, 10, 10, 10, 10);
        let cases = [
            (
                "c-second-direct",
                child_fields(-2, 10, 10, 10, 10),
                DIRECT,
                "direct_integrity",
            ),
            (
                "c-second-parent",
                child_fields(10, -3, 10, 10, 10),
                PARENT_IFACE,
                "parent_integrity",
            ),
            (
                "c-second-root",
                child_fields(10, 10, 10, 10, -4),
                ROOT,
                "root_integrity",
            ),
        ];
        for (key, fields, owner, id) in cases {
            let commit = commit_with(vec![
                put(CHILD, "c-first-ok", &valid),
                put(CHILD, key, &fields),
            ]);
            assert_eq!(
                check_door(model, &commit).err(),
                Some(interface_violation(CHILD, key, owner, id)),
            );
        }
        Ok(())
    })
}

#[test]
fn missing_direct_and_ancestor_interfaces_reject_with_invariant_model() -> TestResult {
    let fields = [("amount", 10)];

    let unrelated = interface_def(
        "demo.Unrelated",
        &[],
        "amount",
        vec![ge_inv(
            Integrity,
            "demo.Unrelated",
            "unrelated_integrity",
            "amount",
            0,
        )],
    )?;
    let direct_missing = object_def(CHILD, None, &["demo.MissingDirect"], &["amount"])?;
    let direct_catalog = TypeCatalog::new([&direct_missing]).with_interfaces([&unrelated]);
    assert_invariant_model(
        &direct_catalog,
        CHILD,
        "c-missing-direct",
        &fields,
        "demo.MissingDirect",
    );

    let sub_iface = interface_def(
        "demo.SubContract",
        &["demo.MissingAncestor"],
        "amount",
        vec![
            ge_inv(Quality, "demo.SubContract", "sub_quality", "amount", 50),
            ge_inv(Integrity, "demo.SubContract", "sub_integrity", "amount", 0),
        ],
    )?;
    let ancestor_missing = object_def(CHILD, None, &["demo.SubContract"], &["amount"])?;
    let ancestor_catalog = TypeCatalog::new([&ancestor_missing]).with_interfaces([&sub_iface]);
    assert_invariant_model(
        &ancestor_catalog,
        CHILD,
        "c-missing-ancestor",
        &fields,
        "demo.MissingAncestor",
    );

    let parent_fields = [("base_floor", 10), ("amount", 10)];
    let base = object_def(BASE, None, &["demo.MissingFromBase"], &["base_floor"])?;
    let child = object_def(CHILD, Some(BASE), &[], &["amount"])?;
    let parent_catalog = TypeCatalog::new([&base, &child]).with_interfaces(std::iter::empty());
    assert_invariant_model(
        &parent_catalog,
        CHILD,
        "c-missing-parent",
        &parent_fields,
        "demo.MissingFromBase",
    );
    Ok(())
}

#[test]
fn unknown_missing_and_cyclic_objects_have_no_complete_integrity_plan() -> TestResult {
    let base = object_def(BASE, None, &[], &["amount"])?;
    let dangling = object_def(CHILD, Some(BASE), &[], &["amount"])?;
    let back = object_def(BASE, Some(CHILD), &[], &["prior"])?;
    for catalog in [
        TypeCatalog::new([&base]),
        TypeCatalog::new([&dangling]),
        TypeCatalog::new([&dangling, &back]),
    ] {
        let key = FactKey::new(CHILD, "c-ancestry");
        assert!(catalog.invariant_types(&key.object_type).is_none());
        let model = CommitModel::new(&catalog);
        let commit = commit_with(vec![put(CHILD, "c-ancestry", &[("amount", 10)])]);
        assert!(check_door(&model, &commit).is_err());
    }
    Ok(())
}

#[test]
fn incomplete_interfaces_cannot_hide_consumption_and_report_first_unresolved_path() -> TestResult {
    let child = object_def(CHILD, None, &[DIRECT], &["amount"])?;
    let mut affine = interface_def(ROOT, &[], "amount", Vec::new())?;
    affine.consumption = norn_ir::ConsumptionMode::Affine;
    let left = interface_def(LEFT, &["demo.MissingGrandparent"], "amount", Vec::new())?;
    let cycle = interface_def(RIGHT, &[RIGHT], "amount", Vec::new())?;
    for (parents, missing) in [
        ([ROOT, "demo.MissingSibling"], "demo.MissingSibling"),
        ([ROOT, RIGHT], RIGHT),
        (
            ["demo.MissingFirst", "demo.MissingSecond"],
            "demo.MissingFirst",
        ),
        ([LEFT, "demo.MissingRight"], "demo.MissingGrandparent"),
    ] {
        let direct = interface_def(DIRECT, &parents, "amount", Vec::new())?;
        let catalog = TypeCatalog::new([&child]).with_interfaces([&direct, &left, &cycle, &affine]);
        assert!(catalog.restricts_consumption(&child.name));
        assert_eq!(
            catalog.invariant_interfaces(&[&child]).err(),
            Some(InterfaceName(missing.to_owned()))
        );
    }
    let complete = interface_def(DIRECT, &[], "amount", Vec::new())?;
    let catalog = TypeCatalog::new([&child]).with_interfaces([&complete]);
    assert!(!catalog.restricts_consumption(&child.name));
    Ok(())
}

#[test]
fn cyclic_interface_base_rejects_with_invariant_model() -> TestResult {
    let fields = [("amount", 10)];

    let entry = interface_def(
        "demo.Entry",
        &["demo.LoopBase"],
        "amount",
        vec![ge_inv(
            Integrity,
            "demo.Entry",
            "entry_integrity",
            "amount",
            0,
        )],
    )?;
    let loop_base = interface_def(
        "demo.LoopBase",
        &["demo.LoopBase"],
        "amount",
        vec![ge_inv(
            Integrity,
            "demo.LoopBase",
            "loop_integrity",
            "amount",
            0,
        )],
    )?;
    let self_obj = object_def(CHILD, None, &["demo.Entry"], &["amount"])?;
    let self_catalog = TypeCatalog::new([&self_obj]).with_interfaces([&entry, &loop_base]);
    assert_invariant_model(
        &self_catalog,
        CHILD,
        "c-self-loop",
        &fields,
        "demo.LoopBase",
    );

    let cycle_a = interface_def(
        "demo.CycleA",
        &["demo.CycleB"],
        "amount",
        vec![ge_inv(
            Integrity,
            "demo.CycleA",
            "cycle_a_integrity",
            "amount",
            0,
        )],
    )?;
    let cycle_b = interface_def(
        "demo.CycleB",
        &["demo.CycleA"],
        "amount",
        vec![ge_inv(
            Integrity,
            "demo.CycleB",
            "cycle_b_integrity",
            "amount",
            0,
        )],
    )?;
    let mutual_obj = object_def(CHILD, None, &["demo.CycleA"], &["amount"])?;
    let mutual_catalog = TypeCatalog::new([&mutual_obj]).with_interfaces([&cycle_a, &cycle_b]);
    assert_invariant_model(
        &mutual_catalog,
        CHILD,
        "c-mutual-loop",
        &fields,
        "demo.CycleA",
    );
    Ok(())
}
