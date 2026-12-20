mod interfaces;

use std::collections::BTreeMap;
use std::convert::Infallible;

use norn_ir::v2::closure::LawPolicy;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, RulePayloadV3, RuleVersionV3,
};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{
    ConstraintClass::{self, Integrity, Quality},
    DataQualityOutcome, Invariant, InvariantId, InvariantOwner, ObjectTypeDef, ObjectTypeName,
    PropertyId, RuntimeObject, RuntimeValue, SliceDeclaration, SliceKey,
};
use serde_json::json;

use crate::{
    CellCommit, Checked, CommitError, CommitModel, CommitSeal, CommitVersions, CommitView,
    Consumed, FactKey, FactMutation, FactVersion, FactWrite, Proposed, TypeCatalog, WrittenVersion,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BASE: &str = "demo.Base";
const CHILD: &str = "demo.Child";

struct EmptyView;

impl CommitView for EmptyView {
    type Error = Infallible;

    fn pending(&self, _consumed: &Consumed) -> Result<bool, Self::Error> {
        Ok(false)
    }

    fn version(&self, _key: &FactKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion::ABSENT)
    }
}

fn ge_inv(class: ConstraintClass, owner: &str, id: &str, prop: &str, min: i64) -> Invariant {
    let [r, m, c] = [0, 1, 2].map(ValueId::from_raw);
    let path = ReadPath {
        alias: "self".to_owned(),
        hops: Vec::new(),
        property: PropertyId(prop.to_owned()),
    };
    let bind = |id, ty, op| Let { id, ty, op };
    let range = |lo, hi| CoreType::Int(IntRange { lo, hi });
    let min_op = Op::Const {
        value: Literal::Int(min),
    };
    let cmp_op = Op::Bin {
        fun: BinOp::Ge,
        lhs: r,
        rhs: m,
    };
    let lets = vec![
        bind(r, range(-1_000, 1_000), Op::Read { path }),
        bind(m, range(min, min), min_op),
        bind(c, CoreType::Bool, cmp_op),
    ];
    let slice = vec![SliceDeclaration {
        name: "self".to_owned(),
        object_type: ObjectTypeName(owner.to_owned()),
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    Invariant {
        id: InvariantId(id.to_owned()),
        classification: class,
        description: None,
        rule: RulePayloadV3 {
            rule_id: id.to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice,
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block { lets, result: c },
            },
            bound: None,
            on_unknown: LawPolicy::ImplicitRefusal,
        },
        message: format!("{id} >= {min}"),
    }
}

fn with_model(f: impl FnOnce(&TypeCatalog<'_>, CommitModel<'_, '_>) -> TestResult) -> TestResult {
    let mut base: ObjectTypeDef = serde_json::from_value(json!({
        "name": BASE,
        "properties": [{"id": "base_floor", "type": {"kind": "integer"}}]
    }))?;
    base.invariants = vec![
        ge_inv(Quality, BASE, "base_quality", "base_floor", 50),
        ge_inv(Integrity, BASE, "base_integrity", "base_floor", 0),
    ];
    let mut child: ObjectTypeDef = serde_json::from_value(json!({
        "name": CHILD,
        "extends": BASE,
        "properties": [
            {"id": "balance", "type": {"kind": "integer"}},
            {"id": "reserve", "type": {"kind": "integer"}}
        ]
    }))?;
    child.invariants = vec![
        ge_inv(Quality, CHILD, "child_quality", "balance", 100),
        ge_inv(Integrity, CHILD, "child_first", "balance", 0),
        ge_inv(Integrity, CHILD, "child_second", "reserve", 0),
    ];
    let catalog = TypeCatalog::new([&base, &child]);
    let model = CommitModel::new(&catalog);
    f(&catalog, model)
}

fn row(fields: &[(&str, i64)]) -> RuntimeObject {
    fields
        .iter()
        .map(|(name, value)| ((*name).to_owned(), RuntimeValue::from(*value)))
        .collect()
}

fn put(object_type: &str, key: &str, fields: &[(&str, i64)]) -> FactWrite {
    FactWrite {
        key: FactKey::new(object_type, key),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: row(fields),
        },
    }
}

fn child_put(key: &str, balance: i64, reserve: i64, floor: i64) -> FactWrite {
    let fields = [
        ("balance", balance),
        ("reserve", reserve),
        ("base_floor", floor),
    ];
    put(CHILD, key, &fields)
}

fn commit_with(writes: Vec<FactWrite>) -> CellCommit<(), (), ()> {
    let mut commit = CellCommit::empty();
    commit.writes = writes;
    commit
}

fn check_door<'c>(
    model: CommitModel<'_, '_>,
    commit: &'c CellCommit<(), (), ()>,
) -> Result<Checked<'c, (), (), ()>, CommitError<Infallible>> {
    Proposed::new(commit)
        .authorize::<Infallible>(None, None)?
        .check(&model, &EmptyView)
}

fn violation(key: &str, owner: &str, id: &str) -> CommitError<Infallible> {
    CommitError::InvariantViolation {
        key: Box::new(FactKey::new(CHILD, key)),
        owner: InvariantOwner::Object(ObjectTypeName(owner.to_owned())),
        version: "3".to_owned(),
        id: InvariantId(id.to_owned()),
        message: format!("{id} >= 0"),
        outcome: Box::new(DataQualityOutcome::NotSatisfied),
    }
}

#[test]
fn quality_skipped_and_first_failing_integrity_reports_exact_id_and_owner() -> TestResult {
    with_model(|_, model| {
        let ok = commit_with(vec![child_put("c-quality-only", 10, 5, 10)]);
        assert_eq!(check_door(model, &ok)?.versions().written.len(), 1);

        let fail = commit_with(vec![child_put("c-both-fail", -1, -1, -1)]);
        assert_eq!(
            check_door(model, &fail).err(),
            Some(violation("c-both-fail", CHILD, "child_first")),
        );
        Ok(())
    })
}

#[test]
fn later_inherited_invariant_and_second_write_participate() -> TestResult {
    with_model(|_, model| {
        let inherited = commit_with(vec![child_put("c-inherited", 10, 5, -1)]);
        assert_eq!(
            check_door(model, &inherited).err(),
            Some(violation("c-inherited", BASE, "base_integrity")),
        );

        let second_child = commit_with(vec![
            child_put("c-first-ok", 10, 5, 10),
            child_put("c-second-bad", 10, -2, 10),
        ]);
        assert_eq!(
            check_door(model, &second_child).err(),
            Some(violation("c-second-bad", CHILD, "child_second")),
        );

        let second_base = commit_with(vec![
            child_put("c-first-ok", 10, 5, 10),
            child_put("c-second-base-bad", 10, 5, -3),
        ]);
        assert_eq!(
            check_door(model, &second_base).err(),
            Some(violation("c-second-base-bad", BASE, "base_integrity")),
        );
        Ok(())
    })
}

#[test]
fn evaluation_failure_is_distinct_from_invariant_violation() -> TestResult {
    with_model(|catalog, model| {
        let eval_key = FactKey::new(CHILD, "c-eval-fail");
        let fields = [("balance", 5_000), ("reserve", 5), ("base_floor", 10)];
        assert!(
            catalog
                .effective_object_values(&eval_key.object_type, &row(&fields))
                .is_ok()
        );

        let commit = commit_with(vec![put(CHILD, "c-eval-fail", &fields)]);
        let Err(err) = check_door(model, &commit) else {
            return Err("expected evaluation failure".into());
        };
        assert!(
            matches!(
                &err,
                CommitError::EffectiveValues { key, reason }
                    if *key == eval_key
                        && reason.contains("child_first")
                        && !reason.contains("child_quality")
            ),
            "expected EffectiveValues for child_first, got {err:?}",
        );
        assert!(!matches!(err, CommitError::InvariantViolation { .. }));
        Ok(())
    })
}

#[test]
fn commit_rejects_lost_duplicated_reordered_and_extra_rule_results() -> TestResult {
    with_model(|catalog, _| {
        let key = FactKey::new(CHILD, "c-coverage");
        let fields = row(&[("balance", 10), ("reserve", 5), ("base_floor", 10)]);
        let effective = catalog.effective_object_values(&key.object_type, &fields)?;
        let def = catalog
            .ancestry(&key.object_type)
            .into_iter()
            .find(|def| def.name == key.object_type)
            .ok_or("missing child")?;
        let shape = catalog
            .effective_type(&key.object_type)
            .ok_or("missing child shape")?;
        let owners = [super::Owner::Object(def)];
        let evaluate = || super::Evaluated::from_row(&owners, shape, &effective);
        let mut missing = evaluate();
        assert_eq!(missing.readings, [(1, Ok(true)), (2, Ok(true))]);
        evaluate().check::<Infallible>(&key)?;
        assert_eq!(missing.readings.pop(), Some((2, Ok(true))));
        let mut omitted = evaluate();
        omitted.readings.clear();
        let mut reordered = evaluate();
        reordered.readings.reverse();
        let mut duplicate = evaluate();
        let Some((slot, _)) = duplicate.readings.last_mut() else {
            return Err("missing last invariant".into());
        };
        *slot = 1;
        let mut extra = evaluate();
        extra.readings.push((3, Ok(true)));
        let mut quality = evaluate();
        let Some((slot, _)) = quality.readings.first_mut() else {
            return Err("missing first invariant".into());
        };
        *slot = 0;
        for broken in [missing, omitted, reordered, duplicate, extra, quality] {
            assert!(
                matches!(broken.check::<Infallible>(&key), Err(CommitError::EffectiveValues {key: refused, reason}) if refused == key && reason.contains("incomplete or inconsistent"))
            );
        }
        Ok(())
    })
}

#[test]
fn success_preserves_commit_identity_and_seal() -> TestResult {
    with_model(|_, model| {
        let commit = commit_with(vec![
            child_put("c-ok-1", 200, 10, 60),
            put(BASE, "b-ok-2", &[("base_floor", 10)]),
        ]);
        let checked = check_door(model, &commit)?;
        let expected = CommitVersions {
            written: vec![
                WrittenVersion {
                    key: FactKey::new(CHILD, "c-ok-1"),
                    version: FactVersion(1),
                },
                WrittenVersion {
                    key: FactKey::new(BASE, "b-ok-2"),
                    version: FactVersion(1),
                },
            ],
            linked: Vec::new(),
        };
        assert!(std::ptr::eq(checked.commit(), &raw const commit));
        assert_eq!(checked.commit(), &commit);
        assert_eq!(checked.versions(), &expected);

        let (seal, versions): (CommitSeal, CommitVersions) = checked.seal();
        assert_eq!(versions, expected);
        assert!(format!("{seal:?}").starts_with("CommitSeal"));
        Ok(())
    })
}
