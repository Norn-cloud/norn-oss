use crate::hegel_support::{assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, DisclosedField, DisclosureRole};
use norn_cell::{CellError, HostStore, Model, SqliteCell, StoreOptions};
use norn_checker::ifc::v2::admission::{ActionFlows, ProgramFacts};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::{DeclassifyGuard, WriteTarget};
use norn_core::CoreEnv;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelSet};
use norn_ir::{MarkingId, ObjectTypeDef, RuntimeValue};
use norn_kernel::action_commit::v2_claims::{ClaimFence, claim_delta_digest};
use norn_kernel::action_commit::v2_claims::{ClaimRead, ClaimSnapshotState as St};
use norn_kernel::action_commit::v2_commit::{V2Admitted, V2CommitPlan, V2Stop, check_v2_commit};
use norn_kernel::action_commit::v2_exec::resolve::{CallSlot, attempt};
use norn_kernel::action_commit::v2_labels::{ClearanceStage, LabelRefusal};
use norn_kernel::action_commit::{ActionCallRecord, ClaimBinding};
use norn_kernel::{
    ACTION_CALL_TYPE, CellCommit, CellHost, CommitError, FactExpectation, FactKey, FactMutation,
    FactVersion, FactWrite,
};
use norn_testkit::finite::check_oracle;
use serde_json::{Value, from_value, json};

use crate::builders::{install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;

type Cell = SqliteCell<(), (), ()>;

const SHIFT: &str = "till.CashShift";
const SCOPE: &str = "example/dev";
const TREASURY: &str = "restricted.treasury";

#[rustfmt::skip]
fn marking() -> Value {
    json!({"id": TREASURY, "label": "Treasury", "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}})
}

#[rustfmt::skip]
fn cell() -> Result<Cell, Box<dyn std::error::Error>> {
    let (int, text) = (json!({"kind": "integer"}), json!({"kind": "text"}));
    let secret = |id: &str| json!({"id": id, "type": int, "markings": [TREASURY], "constraints": {"nullable": true}});
    let shift = json!({"name": SHIFT, "consumption": "affine", "properties": [
        {"id": "status", "type": text}, {"id": "counted", "type": int, "constraints": {"nullable": true}},
        secret("expected_balance"), secret("variance")]});
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.push(from_value::<ObjectTypeDef>(shift.clone())?);
    let env = |id: &str, payload: Value| {
        json!({"irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "till", "name": id,
            "version": "1.0.0", "lifecycle": "draft", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"}, "payload": payload})
    };
    let set = json!([
        env("till.CashShift.entity", json!({"entityVersion": "2.0", "objectType": shift})),
        env("till.markings.entity", json!({"entityVersion": "2.0", "markings": [marking()]})),
    ]);
    let canonical = String::from_utf8(RuntimeValue::from_json(set)?.canonical_json()?)?;
    let model = Model::from_definitions(&defs, &[])?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.install_definitions(model, install_input(canonical, "blind-cashier".into(), json!({}), 1), Some(0), SCOPE)?;
    let opened = json!({"status": "open", "counted": null, "expected_balance": 1000, "variance": null});
    store.commit(&writes_batch(SCOPE, 2, vec![put_row(SHIFT, "s1", from_value(opened)?)]))?;
    Ok(SqliteCell::new(store, SCOPE, |_| ())?)
}

#[test]
fn a_filtered_query_gives_the_listed_rows_that_match() -> Result<(), Box<dyn std::error::Error>> {
    let cell = cell()?;
    let treasury: norn_ir::MarkingIr = from_value(marking())?;
    let clearances = [
        (ClassificationLabel::default(), Vec::new()),
        (
            ClassificationLabel::from_marking(&treasury),
            vec![treasury.id.as_str().to_owned()],
        ),
    ];
    let values = [
        RuntimeValue::Null,
        RuntimeValue::from("open"),
        RuntimeValue::from("closed"),
        RuntimeValue::from(1_000_i64),
    ];
    check_oracle(clearances, |(clearance, reveals)| {
        let reader = cell.owner().issue_caller_authority(AuthorityGrants {
            principal: "reader".to_owned(),
            clearance,
            reveals,
            roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
            declassifications: BTreeSet::new(),
        });
        let view = cell.store().read(&reader);
        let listed = view.list(SHIFT, None, 10)?;
        assert_eq!(listed.len(), 1);
        for name in [
            "status",
            "counted",
            "expected_balance",
            "variance",
            "undeclared",
        ] {
            for value in &values {
                let filter = BTreeMap::from([(name.to_owned(), value.clone())]);
                let mut want = listed.clone();
                want.retain(|row| row.fields().get(name).map(DisclosedField::value) == Some(value));
                assert_eq!(view.query(SHIFT, &filter, None, 10)?, want, "{filter:?}");
            }
        }
        Ok(())
    })
}

fn sealed_hierarchy_cell(
    path: &std::path::Path,
) -> Result<(Cell, Vec<norn_ir::MarkingIr>), Box<dyn std::error::Error>> {
    let markings: Vec<norn_ir::MarkingIr> = from_value(json!([
        {"id": "yard", "label": "Yard", "severity": "high", "category": "untrusted", "mask": {"kind": "redacted"}},
        {"id": "yard.c", "label": "Yard Child", "severity": "low", "category": "restricted", "mask": {"kind": "redacted"}},
        {"id": "pii", "label": "PII", "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}},
        {"id": "pii.ssn", "label": "SSN", "severity": "low", "category": "restricted", "mask": {"kind": "redacted"}}
    ]))?;
    let types_json = json!([
        {
            "name": "vault.Safe",
            "identity": [{"name": "pk", "properties": ["code"]}],
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "public", "type": {"kind": "text"}},
                {"id": "yard_val", "type": {"kind": "text"}, "markings": ["yard"]},
                {"id": "yard_child_val", "type": {"kind": "text"}, "markings": ["yard.c"]},
                {"id": "pii_val", "type": {"kind": "text"}, "markings": ["pii"]},
                {"id": "pii_ssn_val", "type": {"kind": "text"}, "markings": ["pii.ssn"]}
            ]
        },
        {
            "name": "vault.ChildBox",
            "markings": ["yard.c"],
            "identity": [{"name": "pk", "properties": ["code"]}],
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "amount", "type": {"kind": "integer"}}
            ]
        },
        {
            "name": "vault.SsnBox",
            "markings": ["pii.ssn"],
            "identity": [{"name": "pk", "properties": ["code"]}],
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "amount", "type": {"kind": "integer"}}
            ]
        },
        {
            "name": "vault.OpenBox",
            "identity": [{"name": "pk", "properties": ["code"]}],
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "amount", "type": {"kind": "integer"}}
            ]
        }
    ]);
    let defs: Vec<ObjectTypeDef> = from_value(types_json)?;
    let env = |id: &str, payload: Value| {
        json!({
            "irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "vault",
            "name": id, "version": "1.0.0", "lifecycle": "active",
            "scope": {"orgId": "example", "environmentId": "dev"}, "dependencies": [],
            "provenance": {"source": "system"}, "payload": payload
        })
    };
    let mut artifacts = vec![env(
        "vault.markings.entity",
        json!({"entityVersion": "2.0", "markings": &markings}),
    )];
    for def in &defs {
        artifacts.push(env(
            &format!("{}.entity", def.name.as_str()),
            json!({"entityVersion": "2.0", "objectType": def}),
        ));
    }
    let canonical =
        String::from_utf8(RuntimeValue::from_json(json!(artifacts))?.canonical_json()?)?;
    let model = Model::from_definitions(&defs, &[])?;
    let options = StoreOptions {
        checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes([9_u8; 32])),
        ..StoreOptions::default()
    };
    let mut store = HostStore::open(path, model.clone(), options)?;
    store.bind("scope", SCOPE)?;
    store.install_definitions(
        model,
        install_input(canonical, "sealed-reveals-ext".to_owned(), json!({}), 1),
        Some(0),
        SCOPE,
    )?;
    store.commit(&writes_batch(
        SCOPE,
        2,
        vec![
            put_row(
                "vault.Safe",
                "v1",
                from_value(json!({
                    "code": "v1", "public": "open", "yard_val": "y",
                    "yard_child_val": "yc", "pii_val": "p", "pii_ssn_val": "ps"
                }))?,
            ),
            put_row(
                "vault.ChildBox",
                "c1",
                from_value(json!({"code": "c1", "amount": 10}))?,
            ),
            put_row(
                "vault.SsnBox",
                "s1",
                from_value(json!({"code": "s1", "amount": 20}))?,
            ),
            put_row(
                "vault.OpenBox",
                "o1",
                from_value(json!({"code": "o1", "amount": 30}))?,
            ),
        ],
    ))?;
    let zero = || std::time::Duration::ZERO;
    let plan = |object_type: &str| norn_cell::TallyPlan {
        object_type: object_type.to_owned(),
        keys: BTreeSet::new(),
        sums: BTreeMap::from([("amount".to_owned(), None)]),
        marked: BTreeSet::from(["amount".to_owned()]),
    };
    let active = store.read().active_definitions_identity()?;
    store.plan_tallies(
        active.as_ref(),
        vec![
            plan("vault.ChildBox"),
            plan("vault.SsnBox"),
            plan("vault.OpenBox"),
        ],
    )?;
    while matches!(
        store.prove_next_records(3, &zero)?,
        norn_cell::Portion::Counting | norn_cell::Portion::Last(norn_cell::ProofStep::Counted)
    ) {}
    Ok((SqliteCell::new(store, SCOPE, |_| ())?, markings))
}

#[test]
fn sealed_authority_reveals_cannot_be_widened() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (cell, markings) = sealed_hierarchy_cell(&dir.path().join("sealed.sqlite"))?;
    let by_id: BTreeMap<&str, &norn_ir::MarkingIr> =
        markings.iter().map(|m| (m.id.as_str(), m)).collect();
    assert!(
        ClassificationLabel::from_marking(by_id["yard.c"])
            .flows_to(&ClassificationLabel::from_marking(by_id["yard"]))
    );
    assert!(
        ClassificationLabel::from_marking(by_id["pii.ssn"])
            .flows_to(&ClassificationLabel::from_marking(by_id["pii"]))
    );
    let owner = cell.owner();
    let child_rec = owner
        .read()
        .object(norn_cell::MAIN_WORLD, "vault.ChildBox", "c1")?
        .ok_or("child")?;
    let ssn_rec = owner
        .read()
        .object(norn_cell::MAIN_WORLD, "vault.SsnBox", "s1")?
        .ok_or("ssn")?;
    let open_rec = owner
        .read()
        .object(norn_cell::MAIN_WORLD, "vault.OpenBox", "o1")?
        .ok_or("open")?;
    let boxes = [
        ("vault.ChildBox", "c1", &child_rec, Some("yard.c")),
        ("vault.SsnBox", "s1", &ssn_rec, Some("pii.ssn")),
        ("vault.OpenBox", "o1", &open_rec, None),
    ];
    let sealed_sets: [&[&str]; 7] = [
        &[],
        &["yard"],
        &["pii"],
        &["yard", "pii"],
        &["yard", "yard.c"],
        &["pii", "pii.ssn"],
        &["yard", "yard.c", "pii", "pii.ssn"],
    ];
    let passed_sets: [&[&str]; 6] = [
        &[],
        &["yard"],
        &["yard.c"],
        &["pii.ssn"],
        &["yard.c", "pii.ssn"],
        &["yard", "yard.c", "pii", "pii.ssn"],
    ];
    let plan = |object_type: &str| norn_cell::TallyPlan {
        object_type: object_type.to_owned(),
        keys: BTreeSet::new(),
        sums: BTreeMap::from([("amount".to_owned(), None)]),
        marked: BTreeSet::from(["amount".to_owned()]),
    };
    let cases = sealed_sets
        .into_iter()
        .flat_map(|sealed| passed_sets.into_iter().map(move |passed| (sealed, passed)));
    check_oracle(cases, |(sealed, passed)| {
        let clearance = sealed
            .iter()
            .map(|id| ClassificationLabel::from_marking(by_id[id]))
            .fold(ClassificationLabel::default(), |all, one| all.join(&one));
        let sealed_vec: Vec<String> = sealed.iter().map(|id| (*id).to_owned()).collect();
        let passed_vec: Vec<String> = passed.iter().map(|id| (*id).to_owned()).collect();
        let authority = owner.issue_caller_authority(AuthorityGrants {
            principal: "reader".to_owned(),
            clearance,
            reveals: sealed_vec.clone(),
            roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
            declassifications: BTreeSet::new(),
        });
        assert_eq!(authority.reveals(), sealed_vec.as_slice());
        let view = cell.store().read(&authority);
        let safe = view.object("vault.Safe", "v1")?.ok_or("safe")?;
        let shown: BTreeSet<&str> = safe.row().fields().keys().map(String::as_str).collect();
        let mut want = BTreeSet::from(["code", "public"]);
        for (field, mark, val) in [
            ("yard_val", "yard", "y"),
            ("yard_child_val", "yard.c", "yc"),
            ("pii_val", "pii", "p"),
            ("pii_ssn_val", "pii.ssn", "ps"),
        ] {
            if sealed.contains(&mark) {
                want.insert(field);
            }
            let filter = BTreeMap::from([(field.to_owned(), RuntimeValue::from(val))]);
            assert_eq!(
                view.query("vault.Safe", &filter, None, 10)?.len(),
                usize::from(sealed.contains(&mark))
            );
        }
        assert_eq!(shown, want, "sealed={sealed:?}");
        for &(ty, id, rec, req_mark) in &boxes {
            let sealed_ok = req_mark.is_none_or(|m| sealed.contains(&m));
            let conj_ok = req_mark.is_none_or(|m| sealed.contains(&m) && passed.contains(&m));
            assert_eq!(view.object(ty, id)?.is_some(), sealed_ok);
            assert_eq!(view.may_count(ty, id, 1)?, sealed_ok);
            assert_eq!(view.list(ty, None, 10)?.len(), usize::from(sealed_ok));
            let classified = owner.classified_for_read(&authority, &passed_vec, &[rec])?;
            assert_eq!(
                classified
                    .first()
                    .is_some_and(|item| item.markings.is_some()),
                conj_ok
            );
            let total = owner.kept_total(&authority, &passed_vec, ty, |_, _| (true, true))?;
            assert_eq!(
                total,
                norn_cell::disclosure::TotalState::Counted(norn_cell::disclosure::KeptTotal {
                    listed: u64::from(conj_ok),
                    held: 0,
                    marked: conj_ok && req_mark.is_some(),
                })
            );
            let tally = owner
                .permitted_tally(&authority, &passed_vec, &plan(ty), |_, _| (true, true))?
                .ok_or("tally")?;
            assert_eq!(tally.rows().len(), usize::from(conj_ok));
        }
        Ok(())
    })
}

#[rustfmt::skip]
fn reconcile(catalog: &LabelCatalog, sinks: &[LabelSet; 3], hi: i64) -> IfcSummary {
    let int = |lo: i64, hi: i64| json!({"kind": "int", "lo": lo, "hi": hi});
    let lets = json!([
        {"id": 0, "ty": int(0, 1_000_000), "op": {"kind": "param", "param": 0}},
        {"id": 1, "ty": int(0, 1_000_000), "op": {"kind": "read", "path": {"alias": "till", "property": "expected_balance"}}},
        {"id": 2, "ty": int(hi.saturating_neg(), hi), "op": {"kind": "bin", "fun": "sub", "lhs": 0, "rhs": 1}},
        {"id": 3, "ty": {"kind": "bool"}, "op": {"kind": "const", "value": {"kind": "bool", "value": true}}},
    ]);
    let params = json!([{"name": "counted", "ty": int(0, 1_000_000)}]);
    let program = from_value(json!({"params": params, "body": {"lets": lets, "result": 2}})).expect("program");
    let facts = ProgramFacts::admit(program, &CoreEnv { budget: 1_000, ..CoreEnv::default() }).expect("admitted");
    let writes: Vec<_> = (["counted", "variance", "status"].into_iter().zip([0, 2, 3]).zip(sinks))
        .map(|((property, value), sink)| WriteTarget {
            object_type: ObjectTypeName(SHIFT.into()),
            property: PropertyId(property.into()),
            value: from_value(json!(value)).expect("value id"),
            sink: sink.clone(),
        })
        .collect();
    let schema = BTreeMap::new();
    let flows = ActionFlows { preconditions: &[], identity: &[], writes: &writes, governing: &[], declassify: DeclassifyGuard::default(), schema: &schema };
    facts.summarize(catalog, &flows).summary
}

#[rustfmt::skip]
fn record(turn: &str, delta: &ClaimDelta) -> ActionCallRecord {
    let call = json!({"actionId": "till.reconcile", "object": {"objectType": SHIFT, "key": "s1"},
        "input": {"counted": 990}, "actor": "cashier", "turn": turn, "transition": "reconcile", "from": "open", "to": "reconciled"});
    let mut record: ActionCallRecord = from_value(call).expect("record");
    record.claim_binding = ClaimBinding::Delta(claim_delta_digest(delta).expect("digest"));
    record
}

#[rustfmt::skip]
fn commit(record: &ActionCallRecord, delta: &ClaimDelta, shift: Option<FactVersion>) -> CellCommit<(), (), ()> {
    let reconciled = json!({"status": "reconciled", "counted": 990, "expected_balance": 1000, "variance": -10});
    let put = |values| FactMutation::Put { values };
    let mut writes = vec![FactWrite {
        key: FactKey::new(ACTION_CALL_TYPE, format!("till.reconcile/{}", record.turn)),
        expected: FactVersion(0),
        mutation: put(record.to_values()),
    }];
    let types = norn_kernel::TypeCatalog::default();
    let model = norn_kernel::CommitModel::new(&types);
    writes.extend(delta.consume.iter().map(|claim| FactWrite {
        key: norn_kernel::action_commit::v2_exec::claim_key(&model.canonical_claim(claim)),
        expected: FactVersion::ABSENT,
        mutation: put(record.to_values()),
    }));
    writes.extend(shift.map(|expected| FactWrite { key: FactKey::new(SHIFT, "s1"), expected, mutation: put(from_value(reconciled).expect("shift")) }));
    CellCommit { writes, ..CellCommit::empty() }
}

#[rustfmt::skip]
fn conflicted<T>(result: Result<T, CommitError<CellError>>, expected: u64, current: u64) -> bool {
    matches!(result, Err(CommitError::Conflict { key, expected: e, current: c })
        if key == FactKey::new(SHIFT, "s1") && e == FactVersion(expected) && c == FactVersion(current))
}

fn check_source_fence(
    cell: &mut Cell,
    audit: &ActionCallRecord,
    stale: &V2Admitted,
    current: &V2Admitted,
) -> Result<(), Box<dyn std::error::Error>> {
    let published = cell.owner().image()?;
    for (staged, admission) in [
        (None, stale),
        (Some(1), stale),
        (Some(2), stale),
        (Some(1), current),
    ] {
        let mut submission = commit(audit, &ClaimDelta::default(), None);
        if let Some(version) = staged {
            submission.reads.push(FactExpectation {
                key: FactKey::new(SHIFT, "s1"),
                expected: FactVersion(version),
            });
        }
        let refused = cell.commit_v2(submission, admission, None, None, None);
        assert!(conflicted(refused, 1, 2), "staged {staged:?}");
        assert_eq!(cell.owner().image()?, published);
    }
    let retry = commit(audit, &ClaimDelta::default(), None);
    cell.commit_v2(retry, current, None, None, None)?;
    Ok(())
}

#[rustfmt::skip]
fn reconcile_turn(turn: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut cell = cell()?;
    let catalog = LabelCatalog::new([&from_value(marking())?]);
    let treasury = catalog.label([&MarkingId(TREASURY.into())]).map_err(|err| format!("{err:?}"))?;
    let (public, sinks) = (LabelSet::default(), [LabelSet::default(), treasury, LabelSet::default()]);
    let sink_map: BTreeMap<_, _> = ["counted", "variance", "status"]
        .map(|p| (ObjectTypeName(SHIFT.into()), PropertyId(p.into())))
        .into_iter()
        .zip(sinks.clone())
        .collect();
    let s1 = FactKey::new(SHIFT, "s1");
    let claim = ClaimRef { object_type: ObjectTypeName(SHIFT.into()), object_id: "s1".into() };
    let consume = ClaimDelta { consume: BTreeSet::from([claim.clone()]), ..ClaimDelta::default() };
    let pin = ClaimDelta { pin: BTreeSet::from([claim.clone()]), ..ClaimDelta::default() };
    let expected_path: ReadPath = from_value(json!({"alias": "till", "property": "expected_balance"}))?;
    let read_at = |version| BTreeMap::from([(expected_path.clone(), (s1.clone(), FactVersion(version)))]);
    let allow = |_: &ActionCallRecord| -> Result<(), String> { Ok(()) };
    let (total, fallible) = (reconcile(&catalog, &sinks, 1_000_000), reconcile(&catalog, &sinks, 9));
    let links = BTreeMap::new();
    let check = |cell: &Cell, summary: &IfcSummary, record: &ActionCallRecord, delta: &ClaimDelta, reads: &[ClaimRead], version: u64| {
        let types = cell.owner().model().action_catalog();
        attempt(|attempt| {
            let slot = CallSlot::of(&record.action_id, &record.turn).read(attempt, cell)?.resolve(cell, record, delta, delta)?;
            check_v2_commit(&V2CommitPlan {
            host: cell, slot: &slot, record, authorize: &allow, summary, catalog: &catalog, clearance: &public, sinks: &sink_map,
            rows: &read_at(version), links: &links, traced: &BTreeMap::new(), delta, claim_reads: reads, laws: &[], now_ms: 10, types: norn_kernel::KeyScope::Catalog(&types),
            })
        })
    };
    let live = [ClaimRead { claim: claim.clone(), state: St::Live, version: 1 }];
    let first = record(turn, &consume);
    assert!(cell.supports_v2_commit());

    let roles = BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]);
    let grants = AuthorityGrants { principal: "cashier".into(), clearance: ClassificationLabel::default(), reveals: Vec::new(), roles, declassifications: BTreeSet::new() };
    let cashier = cell.owner().issue_caller_authority(grants);
    let seen = |cell: &Cell| -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let shown = cell.store().read(&cashier).object(SHIFT, "s1")?.ok_or("shift")?;
        Ok(shown.row().fields().keys().cloned().collect())
    };
    let before = seen(&cell)?;

    let refused = check(&cell, &fallible, &first, &consume, &live, 1);
    let at_commit_pc = |r: &LabelRefusal<CellError>| matches!(r, LabelRefusal::Uncleared { stage: ClearanceStage::CommitPc, .. });
    assert!(matches!(&refused, Err(V2Stop::Labels(r)) if at_commit_pc(r)), "{refused:?}");

    let produce = ClaimDelta { produce: BTreeSet::from([claim.clone()]), ..ClaimDelta::default() };
    let absent = [ClaimRead { claim: claim.clone(), state: St::Absent, version: 0 }];
    let admitted = check(&cell, &total, &first, &consume, &live, 1).map_err(|stop| format!("{stop:?}"))?;
    let stale_pin = check(&cell, &total, &record("turn-3", &pin), &pin, &live, 1).map_err(|stop| format!("{stop:?}"))?;
    let blind = check(&cell, &total, &record("turn-5", &produce), &produce, &absent, 1).map_err(|stop| format!("{stop:?}"))?;
    assert_eq!((&admitted.labels().commit_pc, &admitted.labels().writes), (&public, &sinks.to_vec()));
    assert_eq!(admitted.fences(), [ClaimFence { claim: claim.clone(), mode: BindingMode::Consume, expected_version: 1 }]);
    assert_ne!(admitted.contract_digest(), stale_pin.contract_digest());
    let mut swapped = first.clone();
    "different-cashier".clone_into(&mut swapped.actor);
    let refused = cell.commit_v2(commit(&swapped, &consume, Some(FactVersion(1))), &admitted, None, None, None);
    assert!(matches!(refused, Err(CommitError::ObservationAuthorization)));
    let mut wrong_slot = commit(&first, &consume, Some(FactVersion(1)));
    wrong_slot.writes.first_mut().ok_or("missing replay slot")?.key.key.push_str("-other");
    assert!(matches!(cell.commit_v2(wrong_slot, &admitted, None, None, None), Err(CommitError::ObservationAuthorization)));
    let no_claim = ClaimDelta::default();
    let audit = record("audit", &no_claim);
    let auditing = check(&cell, &total, &audit, &no_claim, &[], 1).map_err(|stop| format!("{stop:?}"))?;
    let missing = cell.commit_v2(commit(&first, &no_claim, Some(FactVersion(1))), &admitted, None, None, None);
    assert!(matches!(missing, Err(CommitError::ObservationAuthorization)));
    cell.commit_v2(commit(&first, &consume, Some(FactVersion(1))), &admitted, None, None, None)?;
    let refreshed = check(&cell, &total, &audit, &no_claim, &[], 2).map_err(|stop| format!("{stop:?}"))?;
    check_source_fence(&mut cell, &audit, &auditing, &refreshed)?;

    let after = seen(&cell)?;
    assert_eq!(before, ["counted", "status"]);
    assert!(!after.iter().any(|f| f == "expected_balance" || f == "variance"), "{after:?}");

    let stored = cell.load(&FactKey::new(ACTION_CALL_TYPE, format!("till.reconcile/{turn}")))?.values.ok_or("record")?;
    let recorded = ActionCallRecord::from_values(&stored).ok_or("decodes")?;
    assert_eq!(recorded.claim_binding, first.claim_binding);
    let consumed = [ClaimRead { claim: claim.clone(), state: St::Consumed, version: 2 }];
    let (mismatch_rec, second) = (record(turn, &pin), record("turn-2", &consume));
    for (rec, delta, tag) in [
        (&first, &consume, "replayed"),
        (&mismatch_rec, &pin, "mismatch"),
        (&second, &consume, "claims"),
    ] {
        let got = check(&cell, &total, rec, delta, &consumed, 2);
        let ok = match tag {
            "replayed" => matches!(got, Err(V2Stop::Replayed)),
            "mismatch" => matches!(got, Err(V2Stop::ReplayMismatch)),
            _ => matches!(got, Err(V2Stop::Claims(_))),
        };
        assert!(ok, "{tag}: {got:?}");
    }
    assert!(conflicted(cell.commit_v2(commit(&second, &consume, Some(FactVersion(1))), &admitted, None, None, None), 1, 2));
    assert!(conflicted(cell.commit_v2(commit(&record("turn-3", &pin), &pin, None), &stale_pin, None, None, None), 1, 2));

    cell.commit(CellCommit { writes: vec![FactWrite { key: s1.clone(), expected: FactVersion(2), mutation: FactMutation::Delete }], ..CellCommit::empty() })?;
    let tombstone = [ClaimRead::tombstone(claim, 3)];
    let reborn = check(&cell, &total, &record("turn-4", &produce), &produce, &tombstone, 2);
    assert!(matches!(reborn, Err(V2Stop::Claims(_))), "{reborn:?}");
    assert!(conflicted(cell.commit_v2(commit(&record("turn-5", &produce), &produce, Some(FactVersion(0))), &blind, None, None, None), 0, 3));
    Ok(())
}

#[test]
fn stale_publication_refuses_staged_and_unstaged_reads() -> Result<(), Box<dyn std::error::Error>> {
    reconcile_turn("turn-sample")
}

#[test]
fn blind_cashier_reconciles_without_spill_and_consumes_the_shift_once() {
    assert_hegel(6, |tc| {
        let turn = draw(&tc, "turn-[a-z]{1,12}");
        reconcile_turn(&turn).unwrap_or_else(|error| panic!("{error}"));
    });
}

const BRANCH: &str = "till.BranchShift";
const DESK: &str = "till.DeskShift";
const OTHER: &str = "till.Register";

fn inherited_model() -> Result<Model, Box<dyn std::error::Error>> {
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    let status = json!({"id": "status", "type": {"kind": "text"}});
    defs.extend(from_value::<Vec<ObjectTypeDef>>(json!([
        {"name": DESK, "extends": BRANCH},
        {"name": BRANCH, "extends": SHIFT},
        {"name": SHIFT, "properties": [status]},
        {"name": "till.OtherShift", "extends": SHIFT},
        {"name": OTHER, "properties": [status]},
    ]))?);
    Ok(Model::from_definitions(&defs, &[])?)
}

#[test]
fn malformed_catalog_paths_cannot_select_storage() -> Result<(), Box<dyn std::error::Error>> {
    let defs: Vec<ObjectTypeDef> = from_value(json!([
        {"name": SHIFT, "extends": BRANCH},
        {"name": BRANCH, "extends": SHIFT},
        {"name": DESK, "extends": "till.Missing"},
        {"name": OTHER},
    ]))?;
    let catalog = norn_kernel::TypeCatalog::new(&defs);
    for ty in [SHIFT, BRANCH, DESK, "till.Missing"] {
        assert!(catalog.storage_chain(&ObjectTypeName(ty.into())).is_none());
    }
    assert_eq!(
        catalog.storage_chain(&ObjectTypeName(OTHER.into())),
        Some(vec![OTHER.to_owned()])
    );
    let key = FactKey::new("till.Missing", "s1");
    assert_eq!(norn_kernel::CommitModel::new(&catalog).canonical(&key), key);
    Ok(())
}

fn capture_counter(
    cell: &Cell,
    call: &ActionCallRecord,
    source: &str,
    id: &str,
    version: u64,
) -> Result<V2Admitted, Box<dyn std::error::Error>> {
    let public = norn_ir::v2::label::LabelExpr::Static {
        label: LabelSet::default(),
    };
    let path = ReadPath {
        alias: "till".into(),
        hops: Vec::new(),
        property: PropertyId("status".into()),
    };
    let types = cell.owner().model().action_catalog();
    attempt(|attempt| {
        let delta = ClaimDelta::default();
        let slot = CallSlot::of(&call.action_id, &call.turn)
            .read(attempt, cell)?
            .resolve(cell, call, &delta, &delta)?;
        check_v2_commit(&V2CommitPlan {
            host: cell,
            slot: &slot,
            record: call,
            authorize: &|_| Ok(()),
            summary: &IfcSummary {
                commit_pc: public.clone(),
                write_set_pc: public,
                writes: Vec::new(),
                implicit_reads: Vec::new(),
                declassify: Vec::new(),
                endorse: Vec::new(),
            },
            catalog: &LabelCatalog::new([]),
            clearance: &LabelSet::default(),
            sinks: &BTreeMap::new(),
            rows: &BTreeMap::from([(path, (FactKey::new(source, id), FactVersion(version)))]),
            links: &BTreeMap::new(),
            traced: &BTreeMap::new(),
            delta: &delta,
            claim_reads: &[],
            laws: &[],
            now_ms: 10,
            types: norn_kernel::KeyScope::Catalog(&types),
        })
    })
    .map_err(|stop| format!("{stop:?}").into())
}

fn stage_counter(ty: &str, id: &str, expected: u64) -> FactExpectation {
    FactExpectation {
        key: FactKey::new(ty, id),
        expected: FactVersion(expected),
    }
}

fn check_staged_aliases(
    cell: &mut Cell,
    call: &ActionCallRecord,
    stale: &V2Admitted,
    fresh: &V2Admitted,
) -> Result<(), Box<dyn std::error::Error>> {
    let saved = cell.owner().image()?;
    let delta = ClaimDelta::default();
    for (admission, staged, expected, current, conflict) in [
        (fresh, SHIFT, 1, 2, SHIFT),
        (stale, SHIFT, 1, 2, DESK),
        (fresh, OTHER, 9, 1, OTHER),
    ] {
        let mut proposal = commit(call, &delta, None);
        proposal.reads.push(stage_counter(staged, "s1", expected));
        let result = cell.commit_v2(proposal, admission, None, None, None);
        assert!(matches!(result, Err(CommitError::Conflict {
            key, expected: FactVersion(e), current: FactVersion(c),
        }) if key == FactKey::new(conflict, "s1") && (e, c) == (expected, current)));
        assert_eq!(cell.owner().image()?, saved);
    }
    let mut overwrite = commit(call, &delta, None);
    overwrite.reads.push(stage_counter(DESK, "s1", 2));
    overwrite.writes.push(FactWrite {
        key: FactKey::new(DESK, "s1"),
        expected: FactVersion(1),
        mutation: FactMutation::Delete,
    });
    let result = cell.commit_v2(overwrite, stale, None, None, None);
    assert!(
        matches!(result, Err(CommitError::DuplicateKey { key }) if key == FactKey::new(DESK, "s1"))
    );
    assert_eq!(cell.owner().image()?, saved);
    Ok(())
}

fn delete_and_capture_stale(
    cell: &mut Cell,
    call: &ActionCallRecord,
) -> Result<(V2Admitted, V2Admitted), Box<dyn std::error::Error>> {
    let stale_root = capture_counter(cell, call, SHIFT, "s1", 2)?;
    let stale_child = capture_counter(cell, call, DESK, "s1", 2)?;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(DESK, "s1"),
            expected: FactVersion(2),
            mutation: FactMutation::Delete,
        }],
        ..CellCommit::empty()
    })?;
    Ok((stale_root, stale_child))
}

fn check_deleted_counter_after_reopen(
    path: &std::path::Path,
    deleted: &ActionCallRecord,
    stale: (&V2Admitted, &V2Admitted),
    positive: (&ActionCallRecord, &V2Admitted),
) -> Result<(), Box<dyn std::error::Error>> {
    let (stale_root, stale_child) = stale;
    let (other_id, control) = positive;
    let mut cell = Cell::open(
        path,
        inherited_model()?,
        StoreOptions::default(),
        SCOPE,
        |_| (),
    )?;
    let delta = ClaimDelta::default();
    let reader = cell.owner().read();
    for ty in [SHIFT, BRANCH, DESK, "till.OtherShift"] {
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, ty, "s1")?, 3);
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, ty, "s2")?, 1);
        assert_eq!(reader.version("another-world", ty, "s1")?, 0);
        let loaded = cell.load(&FactKey::new(ty, "s1"))?;
        assert_eq!(loaded.version, FactVersion(3));
        assert!(loaded.values.is_none());
    }
    assert_eq!(reader.version(norn_cell::MAIN_WORLD, OTHER, "s1")?, 1);
    assert!(
        cell.load(&FactKey::new("till.OtherShift", "s2"))?
            .values
            .is_none()
    );
    let saved = cell.owner().image()?;
    for (admission, captured, staged) in [
        (stale_root, SHIFT, None),
        (stale_child, DESK, None),
        (stale_root, SHIFT, Some(stage_counter(DESK, "s1", 3))),
        (stale_child, DESK, Some(stage_counter(SHIFT, "s1", 3))),
        (stale_child, DESK, Some(stage_counter(DESK, "s1", 2))),
    ] {
        let mut submission = commit(deleted, &delta, None);
        if let Some(read) = staged {
            submission.reads.push(read);
        }
        let result = cell.commit_v2(submission, admission, None, None, None);
        assert!(matches!(result, Err(CommitError::Conflict {
            key, expected: FactVersion(2), current: FactVersion(3),
        }) if key == FactKey::new(captured, "s1")));
        assert_eq!(cell.owner().image()?, saved);
    }
    let mut ok = commit(other_id, &delta, None);
    ok.reads = vec![
        stage_counter(BRANCH, "s2", 1),
        stage_counter(OTHER, "s1", 1),
    ];
    cell.commit_v2(ok, control, None, None, None)?;
    let slot = FactKey::new(ACTION_CALL_TYPE, "till.reconcile/counter-s2");
    assert_eq!(cell.load(&slot)?.version, FactVersion(1));
    Ok(())
}

#[test]
fn inherited_source_uses_the_same_counter_at_publication_and_commit()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("inherited-counter.sqlite");
    let model = inherited_model()?;
    let catalog = model.action_catalog();
    let kernel = norn_kernel::CommitModel::new(&catalog);
    let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
    let row = |ty, id, status: &str| {
        put_row(
            ty,
            id,
            BTreeMap::from([("status".into(), RuntimeValue::String(status.into()))]),
        )
    };
    store.commit(&writes_batch(
        SCOPE,
        1,
        vec![
            row(DESK, "s1", "open"),
            row(DESK, "s2", "open"),
            row(OTHER, "s1", "open"),
        ],
    ))?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    let delta = ClaimDelta::default();
    let call = record("counter-test", &delta);
    let other_id = record("counter-s2", &delta);
    let root = capture_counter(&cell, &call, SHIFT, "s1", 1)?;
    let child = capture_counter(&cell, &call, DESK, "s1", 1)?;
    let control = capture_counter(&cell, &other_id, SHIFT, "s2", 1)?;
    cell.commit(CellCommit {
        writes: crate::governed::fact_writes(&cell, &[row(DESK, "s1", "closed")])?,
        ..CellCommit::empty()
    })?;
    let reader = cell.owner().read();
    for ty in [SHIFT, BRANCH, DESK, "till.OtherShift"] {
        assert_eq!(
            kernel.canonical(&FactKey::new(ty, "s1")),
            FactKey::new(SHIFT, "s1")
        );
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, ty, "s1")?, 2);
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, ty, "s2")?, 1);
        assert_eq!(reader.version("another-world", ty, "s1")?, 0);
    }
    assert_eq!(reader.version(norn_cell::MAIN_WORLD, OTHER, "s1")?, 1);
    assert!(matches!(
        reader.version(norn_cell::MAIN_WORLD, "till.Unknown", "s1"),
        Err(CellError::UnknownObjectType(_))
    ));
    assert!(
        cell.load(&FactKey::new("till.OtherShift", "s1"))?
            .values
            .is_none()
    );
    let saved = cell.owner().image()?;
    for (admission, captured, ty, id, version) in [
        (&root, SHIFT, DESK, "s1", 2),
        (&child, DESK, SHIFT, "s1", 2),
        (&child, DESK, DESK, "s1", 1),
        (&child, DESK, DESK, "s2", 1),
        (&child, DESK, OTHER, "s1", 1),
    ] {
        let mut stale = commit(&call, &delta, None);
        stale.reads.push(stage_counter(ty, id, version));
        let result = cell.commit_v2(stale, admission, None, None, None);
        assert!(matches!(result, Err(CommitError::Conflict {
            key, expected: FactVersion(1), current: FactVersion(2),
        }) if key == FactKey::new(captured, "s1")));
        assert_eq!(cell.owner().image()?, saved);
    }
    let fresh = capture_counter(&cell, &call, DESK, "s1", 2)?;
    check_staged_aliases(&mut cell, &call, &child, &fresh)?;
    let mut duplicate = commit(&call, &delta, None);
    duplicate.reads = vec![stage_counter(SHIFT, "s1", 2), stage_counter(DESK, "s1", 2)];
    let result = cell.commit_v2(duplicate, &fresh, None, None, None);
    assert!(
        matches!(result, Err(CommitError::DuplicateKey { key }) if key == FactKey::new(DESK, "s1"))
    );
    assert_eq!(cell.owner().image()?, saved);
    let mut retry = commit(&call, &delta, None);
    retry.reads = vec![
        stage_counter(BRANCH, "s1", 2),
        stage_counter(DESK, "s2", 1),
        stage_counter(OTHER, "s1", 1),
    ];
    cell.commit_v2(retry, &fresh, None, None, None)?;
    let slot = FactKey::new(ACTION_CALL_TYPE, "till.reconcile/counter-test");
    assert_eq!(cell.load(&slot)?.version, FactVersion(1));
    let deleted = record("counter-deleted", &delta);
    let (stale_root, stale_child) = delete_and_capture_stale(&mut cell, &deleted)?;
    drop(cell);
    check_deleted_counter_after_reopen(
        &path,
        &deleted,
        (&stale_root, &stale_child),
        (&other_id, &control),
    )?;
    Ok(())
}

struct HierarchyFixtures {
    shift: Value,
    branch: Value,
    desk: Value,
    other: Value,
    code: Value,
    note: Value,
}

impl HierarchyFixtures {
    fn new() -> Self {
        let status = json!({"id": "status", "type": {"kind": "text"}});
        let code = json!({"id": "code", "type": {"kind": "text"}});
        let note =
            json!({"id": "note", "type": {"kind": "text"}, "constraints": {"nullable": true}});
        Self {
            shift: json!({"name": SHIFT, "properties": [status]}),
            branch: json!({"name": BRANCH, "extends": SHIFT}),
            desk: json!({"name": DESK, "extends": BRANCH}),
            other: json!({"name": OTHER, "properties": [code]}),
            code,
            note,
        }
    }

    fn base(&self) -> [Value; 4] {
        [
            self.shift.clone(),
            self.branch.clone(),
            self.desk.clone(),
            self.other.clone(),
        ]
    }

    fn dropped(&self) -> [Value; 3] {
        [self.shift.clone(), self.branch.clone(), self.other.clone()]
    }

    fn additive(&self) -> [Value; 4] {
        [
            self.shift.clone(),
            self.branch.clone(),
            json!({"name": DESK, "extends": BRANCH, "properties": [self.note]}),
            self.other.clone(),
        ]
    }

    fn reparent_candidates(&self) -> [(&'static str, [Value; 4]); 5] {
        [
            (
                "reparent-cross-root",
                [
                    self.shift.clone(),
                    self.branch.clone(),
                    json!({"name": DESK, "extends": OTHER}),
                    self.other.clone(),
                ],
            ),
            (
                "reparent-same-root",
                [
                    self.shift.clone(),
                    self.branch.clone(),
                    json!({"name": DESK, "extends": SHIFT}),
                    self.other.clone(),
                ],
            ),
            (
                "promote-to-root",
                [
                    self.shift.clone(),
                    self.branch.clone(),
                    json!({"name": DESK}),
                    self.other.clone(),
                ],
            ),
            (
                "demote-to-child",
                [
                    self.shift.clone(),
                    self.branch.clone(),
                    self.desk.clone(),
                    json!({"name": OTHER, "extends": SHIFT, "properties": [self.code]}),
                ],
            ),
            (
                "reparent-ancestor-indirect",
                [
                    self.shift.clone(),
                    json!({"name": BRANCH, "extends": OTHER}),
                    self.desk.clone(),
                    self.other.clone(),
                ],
            ),
        ]
    }

    fn readd_refused_candidates(&self) -> [(&'static str, [Value; 4]); 2] {
        [
            (
                "readd-under-other-root",
                [
                    self.shift.clone(),
                    self.branch.clone(),
                    json!({"name": DESK, "extends": OTHER}),
                    self.other.clone(),
                ],
            ),
            (
                "readd-as-own-root",
                [
                    self.shift.clone(),
                    self.branch.clone(),
                    json!({"name": DESK}),
                    self.other.clone(),
                ],
            ),
        ]
    }
}

fn entity_bundle(
    defs_json: &[Value],
    receipt: &str,
    at: u64,
) -> Result<(Model, norn_cell::InstalledDefinitionInput), Box<dyn std::error::Error>> {
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    let mut artifacts = Vec::with_capacity(defs_json.len());
    for raw in defs_json {
        let def: ObjectTypeDef = from_value(raw.clone())?;
        let name = def.name.as_str();
        artifacts.push(json!({
            "irVersion": "0.1",
            "artifactId": format!("{name}.entity"),
            "kind": "entity",
            "namespace": "till",
            "name": name,
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": {},
            "dependencies": [],
            "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": def},
        }));
        defs.push(def);
    }
    let canonical =
        String::from_utf8(RuntimeValue::from_json(Value::Array(artifacts))?.canonical_json()?)?;
    Ok((
        Model::from_definitions(&defs, &[])?,
        install_input(canonical, receipt.to_owned(), json!({}), at),
    ))
}

fn is_storage_key_migration_refusal(err: &CellError) -> bool {
    matches!(
        err,
        CellError::DefinitionMigrationRefused(reason)
            if !reason.contains("cannot remove property")
                && !reason.contains("cannot remove object type")
                && !reason.contains("cannot remove link")
                && !reason.contains("incompatible column change")
                && !reason.contains("removes effective marking")
                && !reason.contains("effective contract")
                && !reason.contains("pack seal")
                && !reason.contains("cell scope")
    )
}

fn assert_migration_refused(
    cell: &mut Cell,
    defs_json: &[Value],
    receipt: &str,
    expected: u64,
    at: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let before = cell.owner().image()?;
    let (candidate, input) = entity_bundle(defs_json, receipt, at)?;
    let preflight = cell.check_definitions(&candidate, &input, Some(expected));
    assert!(
        matches!(&preflight, Err(err) if is_storage_key_migration_refusal(err)),
        "{receipt} preflight: {preflight:?}"
    );
    let installed = cell.install_definitions(candidate, input, Some(expected));
    assert!(
        matches!(&installed, Err(err) if is_storage_key_migration_refusal(err)),
        "{receipt} install: {installed:?}"
    );
    assert_eq!(cell.owner().image()?, before);
    assert_eq!(
        cell.owner().read().active_definitions_version()?,
        Some(expected)
    );
    Ok(())
}

fn put_field(ty: &str, id: &str, expected: u64, prop: &str, val: &str) -> FactWrite {
    FactWrite {
        key: FactKey::new(ty, id),
        expected: FactVersion(expected),
        mutation: FactMutation::Put {
            values: BTreeMap::from([(prop.to_owned(), RuntimeValue::String(val.to_owned()))]),
        },
    }
}

fn assert_action_receipt(
    cell: &Cell,
    expected: &ActionCallRecord,
) -> Result<(), Box<dyn std::error::Error>> {
    let slot = FactKey::new(
        ACTION_CALL_TYPE,
        format!("till.reconcile/{}", expected.turn),
    );
    let loaded = cell.load(&slot)?;
    assert_eq!(loaded.version, FactVersion(1));
    let values = loaded.values.ok_or("missing action receipt values")?;
    let decoded = ActionCallRecord::from_values(&values).ok_or("invalid action receipt")?;
    assert_eq!(decoded.action_id, expected.action_id);
    assert_eq!(decoded.object, expected.object);
    assert_eq!(decoded.turn, expected.turn);
    assert_eq!(decoded.actor, expected.actor);
    assert_eq!(decoded.claim_binding, expected.claim_binding);
    Ok(())
}

fn assert_catalog_hierarchy(cell: &Cell, desk_present: bool) {
    let catalog = cell.owner().model().action_catalog();
    assert_eq!(
        catalog.storage_chain(&ObjectTypeName(SHIFT.into())),
        Some(vec![SHIFT.to_owned()])
    );
    assert_eq!(
        catalog.storage_chain(&ObjectTypeName(BRANCH.into())),
        Some(vec![SHIFT.to_owned(), BRANCH.to_owned()])
    );
    assert_eq!(
        catalog.storage_chain(&ObjectTypeName(OTHER.into())),
        Some(vec![OTHER.to_owned()])
    );
    let expected_desk =
        desk_present.then(|| vec![SHIFT.to_owned(), BRANCH.to_owned(), DESK.to_owned()]);
    assert_eq!(
        catalog.storage_chain(&ObjectTypeName(DESK.into())),
        expected_desk
    );
}

fn assert_live_state(
    cell: &Cell,
    expected_def_version: u64,
    receipt_call: &ActionCallRecord,
    desk_version: u64,
    expected_status: &str,
    expected_note: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_catalog_hierarchy(cell, true);
    {
        let reader = cell.owner().read();
        assert_eq!(
            reader.active_definitions_version()?,
            Some(expected_def_version)
        );
        for ty in [DESK, BRANCH, SHIFT] {
            assert_eq!(
                reader.version(norn_cell::MAIN_WORLD, ty, "s1")?,
                desk_version
            );
        }
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, OTHER, "r1")?, 1);
        let live_desk = reader
            .object(norn_cell::MAIN_WORLD, DESK, "s1")?
            .ok_or("live desk row")?;
        assert_eq!(live_desk.object_type, DESK);
        assert_eq!(live_desk.version, desk_version);
        assert_eq!(
            live_desk
                .values
                .get("status")
                .and_then(RuntimeValue::as_str),
            Some(expected_status)
        );
        if let Some(note) = expected_note {
            assert_eq!(
                live_desk.values.get("note").and_then(RuntimeValue::as_str),
                Some(note)
            );
        }
        let live_other = reader
            .object(norn_cell::MAIN_WORLD, OTHER, "r1")?
            .ok_or("live other row")?;
        assert_eq!(live_other.object_type, OTHER);
        assert_eq!(
            live_other.values.get("code").and_then(RuntimeValue::as_str),
            Some("reg-1")
        );
        let hist_v1 = reader
            .object_at_version(norn_cell::MAIN_WORLD, DESK, "s1", 1)?
            .ok_or("historical desk v1")?;
        assert_eq!(hist_v1.object_type, DESK);
        assert_eq!(
            hist_v1.values.get("status").and_then(RuntimeValue::as_str),
            Some("open")
        );
        if desk_version >= 2 {
            let hist_v2 = reader
                .object_at_version(norn_cell::MAIN_WORLD, DESK, "s1", 2)?
                .ok_or("historical desk v2")?;
            assert_eq!(hist_v2.object_type, DESK);
            assert_eq!(
                hist_v2.values.get("status").and_then(RuntimeValue::as_str),
                Some(expected_status)
            );
            if let Some(note) = expected_note {
                assert_eq!(
                    hist_v2.values.get("note").and_then(RuntimeValue::as_str),
                    Some(note)
                );
            }
        }
    }
    assert_action_receipt(cell, receipt_call)?;
    Ok(())
}

fn assert_deleted_state(
    cell: &Cell,
    expected_def_version: u64,
    desk_present: bool,
    receipt_call: &ActionCallRecord,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_catalog_hierarchy(cell, desk_present);
    {
        let reader = cell.owner().read();
        assert_eq!(
            reader.active_definitions_version()?,
            Some(expected_def_version)
        );
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, SHIFT, "s1")?, 2);
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, BRANCH, "s1")?, 2);
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, OTHER, "s1")?, 1);
        assert!(reader.object(norn_cell::MAIN_WORLD, SHIFT, "s1")?.is_none());
        assert!(
            reader
                .object(norn_cell::MAIN_WORLD, BRANCH, "s1")?
                .is_none()
        );
        let live_other = reader
            .object(norn_cell::MAIN_WORLD, OTHER, "s1")?
            .ok_or("live other row")?;
        assert_eq!(
            live_other.values.get("code").and_then(RuntimeValue::as_str),
            Some("reg-1")
        );
        let history_type = if desk_present {
            assert_eq!(reader.version(norn_cell::MAIN_WORLD, DESK, "s1")?, 2);
            assert!(reader.object(norn_cell::MAIN_WORLD, DESK, "s1")?.is_none());
            DESK
        } else {
            SHIFT
        };
        let hist_v1 = reader
            .object_at_version(norn_cell::MAIN_WORLD, history_type, "s1", 1)?
            .ok_or("historical desk v1")?;
        assert_eq!(hist_v1.object_type, DESK);
        assert_eq!(
            hist_v1.values.get("status").and_then(RuntimeValue::as_str),
            Some("open")
        );
        assert!(
            reader
                .object_at_version(norn_cell::MAIN_WORLD, history_type, "s1", 2)?
                .is_none()
        );
    }
    assert_action_receipt(cell, receipt_call)?;
    Ok(())
}

fn assert_drop_while_live_refused(
    cell: &mut Cell,
    dropped_defs: &[Value],
) -> Result<(), Box<dyn std::error::Error>> {
    let before = cell.owner().image()?;
    let (model, input) = entity_bundle(dropped_defs, "drop-while-live", 2)?;
    let expected = "cannot remove object type `till.DeskShift` while rows exist";
    let checked = cell.check_definitions(&model, &input, Some(1));
    assert!(
        matches!(
            &checked,
            Err(CellError::DefinitionMigrationRefused(reason)) if reason == expected
        ),
        "live drop preflight: {checked:?}"
    );
    let installed = cell.install_definitions(model, input, Some(1));
    assert!(
        matches!(
            &installed,
            Err(CellError::DefinitionMigrationRefused(reason)) if reason == expected
        ),
        "live drop install: {installed:?}"
    );
    assert_eq!(cell.owner().image()?, before);
    assert_eq!(cell.owner().read().active_definitions_version()?, Some(1));
    Ok(())
}

fn verify_same_root_reintroduction(
    path: &std::path::Path,
    readd_model: &Model,
    receipt_call: &ActionCallRecord,
    fence_call: &ActionCallRecord,
    stale_desk: &V2Admitted,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut cell = Cell::open(
        path,
        readd_model.clone(),
        StoreOptions::default(),
        SCOPE,
        |_| (),
    )?;
    assert_deleted_state(&cell, 3, true, receipt_call)?;

    let delta = ClaimDelta::default();
    let after_readd = cell.owner().image()?;
    let rebirth = cell.commit(CellCommit {
        writes: vec![put_field(DESK, "s1", 0, "status", "reborn")],
        ..CellCommit::empty()
    });
    assert!(matches!(rebirth, Err(CommitError::IdentityReuse)));
    let stale_v2 = cell.commit_v2(
        commit(fence_call, &delta, None),
        stale_desk,
        None,
        None,
        None,
    );
    assert!(matches!(
        stale_v2,
        Err(CommitError::Conflict {
            key,
            expected: FactVersion(1),
            current: FactVersion(2),
        }) if key == FactKey::new(DESK, "s1")
    ));
    assert_eq!(cell.owner().image()?, after_readd);

    let fresh_desk = capture_counter(&cell, fence_call, DESK, "s1", 2)?;
    cell.commit_v2(
        commit(fence_call, &delta, None),
        &fresh_desk,
        None,
        None,
        None,
    )?;
    cell.commit(CellCommit {
        writes: vec![put_field(DESK, "s2", 0, "status", "fresh")],
        ..CellCommit::empty()
    })?;
    drop(cell);

    let reopened = Cell::open(
        path,
        readd_model.clone(),
        StoreOptions::default(),
        SCOPE,
        |_| (),
    )?;
    assert_deleted_state(&reopened, 3, true, receipt_call)?;
    assert_action_receipt(&reopened, fence_call)?;
    let reader = reopened.owner().read();
    for ty in [DESK, BRANCH, SHIFT] {
        assert_eq!(reader.version(norn_cell::MAIN_WORLD, ty, "s2")?, 1);
    }
    let fresh_row = reader
        .object(norn_cell::MAIN_WORLD, DESK, "s2")?
        .ok_or("fresh desk s2 row")?;
    assert_eq!(fresh_row.object_type, DESK);
    assert_eq!(
        fresh_row
            .values
            .get("status")
            .and_then(RuntimeValue::as_str),
        Some("fresh")
    );
    Ok(())
}

fn require_value_refused(
    cell: &mut Cell,
    targets: &[Value],
    ty: &str,
    version: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let before = cell.owner().image()?;
    let (model, input) = entity_bundle(targets, "required", version.saturating_add(1))?;
    let reason =
        format!("cannot require property `{ty}.note` while stored rows lack a valid value");
    for result in [
        cell.check_definitions(&model, &input, Some(version)),
        cell.install_definitions(model, input, Some(version)),
    ] {
        assert!(
            matches!(&result, Err(CellError::DefinitionMigrationRefused(why)) if why == &reason),
            "{result:?}"
        );
    }
    assert_eq!(cell.owner().image()?, before);
    assert_eq!(
        cell.owner().read().active_definitions_version()?,
        Some(version)
    );
    Ok(())
}

fn append_test_field(
    defs: &mut [Value],
    ty: &str,
    field: Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let object = defs
        .iter_mut()
        .find(|def| def.get("name").and_then(Value::as_str) == Some(ty))
        .and_then(Value::as_object_mut)
        .ok_or("object")?;
    object
        .entry("properties")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("properties")?
        .push(field);
    Ok(())
}

#[test]
fn required_additions_follow_live_subtypes_and_materialized_defaults()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("required.sqlite");
    let fixtures = HierarchyFixtures::new();
    let (old, input) = entity_bundle(&fixtures.base(), "old", 1)?;
    let store = HostStore::open(&path, old.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(old, input, Some(0))?;
    cell.commit(CellCommit {
        writes: vec![put_field(DESK, "s1", 0, "status", "open")],
        ..CellCommit::empty()
    })?;
    let required = json!({"id":"note","type":{"kind":"text"}});
    for ty in [SHIFT, BRANCH, DESK] {
        let mut bad = fixtures.base();
        append_test_field(&mut bad, ty, required.clone())?;
        require_value_refused(&mut cell, &bad, ty, 1)?;
    }
    let mut safe = fixtures.base();
    append_test_field(&mut safe, OTHER, required)?;
    append_test_field(
        &mut safe,
        SHIFT,
        json!({"id":"note","type":{"kind":"text"},"default":"historic"}),
    )?;
    let (next, change) = entity_bundle(&safe, "compatible", 2)?;
    assert_eq!(cell.check_definitions(&next, &change, Some(1))?.version, 2);
    assert_eq!(
        cell.install_definitions(next.clone(), change, Some(1))?
            .version,
        2
    );
    drop(cell);
    let mut reopened = Cell::open(&path, next, StoreOptions::default(), SCOPE, |_| ())?;
    for ty in [SHIFT, BRANCH, DESK] {
        let row = reopened
            .owner()
            .read()
            .object(norn_cell::MAIN_WORLD, ty, "s1")?
            .ok_or("missing row")?;
        assert_eq!(row.object_type, DESK);
        assert_eq!(
            row.values.get("note").and_then(RuntimeValue::as_str),
            Some("historic")
        );
    }
    reopened.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(OTHER, "r1"),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: from_value(json!({"code":"B","note":"active"}))?,
            },
        }],
        ..CellCommit::empty()
    })?;
    Ok(())
}

#[test]
fn tightening_a_nullable_field_requires_values_on_all_rows()
-> Result<(), Box<dyn std::error::Error>> {
    check_backfill(false)?;
    check_backfill(true)
}

fn check_backfill(overflow: bool) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("tighten.sqlite");
    let fixtures = HierarchyFixtures::new();
    let mut base = fixtures.base();
    let owner = if overflow { BRANCH } else { SHIFT };
    if overflow {
        for index in 0..norn_ir::MAX_SQLITE_COLUMNS_PER_TABLE {
            append_test_field(
                &mut base,
                owner,
                json!({
                    "id":format!("extra_{index}"),"type":{"kind":"text"},"constraints":{"nullable":true}
                }),
            )?;
        }
    }
    let (old, initial) = entity_bundle(&base, "original", 1)?;
    let store = HostStore::open(&path, old.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(old, initial, Some(0))?;
    cell.commit(CellCommit {
        writes: vec![
            put_field(DESK, "s1", 0, "status", "open"),
            put_field(DESK, "s2", 0, "status", "open"),
        ],
        ..CellCommit::empty()
    })?;
    let with_field = |field: Value| -> Result<_, Box<dyn std::error::Error>> {
        let mut definitions = base.clone();
        append_test_field(&mut definitions, owner, field)?;
        Ok(definitions)
    };
    let with_note = with_field(fixtures.note)?;
    let (nullable, optional) = entity_bundle(&with_note, "optional", 2)?;
    let note = nullable
        .schema()
        .object_table(owner)
        .ok_or("declaring table")?
        .columns
        .iter()
        .find(|c| c.property.as_str() == "note")
        .ok_or("note")?;
    assert_eq!(note.column.is_none(), overflow);
    assert_eq!(
        cell.check_definitions(&nullable, &optional, Some(1))?
            .version,
        2
    );
    cell.install_definitions(nullable.clone(), optional, Some(1))?;
    drop(cell);
    let mut cell = Cell::open(&path, nullable, StoreOptions::default(), SCOPE, |_| ())?;
    let complete = with_field(json!({"id":"note","type":{"kind":"text"}}))?;
    let defaulted = with_field(json!({"id":"note","type":{"kind":"text"},"default":"new"}))?;
    require_value_refused(&mut cell, &defaulted, owner, 2)?;
    for id in ["s1", "s2"] {
        require_value_refused(&mut cell, &complete, owner, 2)?;
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(DESK, id),
                expected: FactVersion(1),
                mutation: FactMutation::Put {
                    values: from_value(json!({"status":"open", "note":id}))?,
                },
            }],
            ..CellCommit::empty()
        })?;
    }
    let invalid =
        with_field(json!({"id":"note","type":{"kind":"text"},"constraints":{"maxLength":1}}))?;
    require_value_refused(&mut cell, &invalid, owner, 2)?;
    let (target, change) = entity_bundle(&complete, "backfilled", 3)?;
    assert_eq!(
        cell.check_definitions(&target, &change, Some(2))?.version,
        3
    );
    cell.install_definitions(target.clone(), change, Some(2))?;
    drop(cell);
    let reopened = Cell::open(&path, target, StoreOptions::default(), SCOPE, |_| ())?;
    for id in ["s1", "s2"] {
        let row = reopened
            .owner()
            .read()
            .object(norn_cell::MAIN_WORLD, DESK, id)?
            .ok_or("missing row")?;
        assert_eq!(
            row.values.get("note").and_then(RuntimeValue::as_str),
            Some(id)
        );
    }
    Ok(())
}

#[test]
fn parent_changes_are_refused_across_reopen_and_additive_upgrade_succeeds()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("parent-changes.sqlite");
    let fixtures = HierarchyFixtures::new();
    let (v1_model, v1_input) = entity_bundle(&fixtures.base(), "parent-v1", 1)?;
    let store = HostStore::open(&path, v1_model.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(v1_model.clone(), v1_input, Some(0))?;

    let candidates = fixtures.reparent_candidates();
    for (label, defs) in &candidates {
        assert_migration_refused(&mut cell, defs, &format!("{label}-empty"), 1, 2)?;
    }

    cell.commit(CellCommit {
        writes: vec![
            put_field(DESK, "s1", 0, "status", "open"),
            put_field(OTHER, "r1", 0, "code", "reg-1"),
        ],
        ..CellCommit::empty()
    })?;
    let delta = ClaimDelta::default();
    let receipt_call = record("parent-live-receipt", &delta);
    let admitted = capture_counter(&cell, &receipt_call, DESK, "s1", 1)?;
    cell.commit_v2(
        commit(&receipt_call, &delta, None),
        &admitted,
        None,
        None,
        None,
    )?;
    assert_live_state(&cell, 1, &receipt_call, 1, "open", None)?;

    for (label, defs) in &candidates {
        assert_migration_refused(&mut cell, defs, &format!("{label}-live"), 1, 3)?;
        assert_live_state(&cell, 1, &receipt_call, 1, "open", None)?;
    }

    drop(cell);
    let mut cell = Cell::open(&path, v1_model, StoreOptions::default(), SCOPE, |_| ())?;
    assert_live_state(&cell, 1, &receipt_call, 1, "open", None)?;

    let (v2_model, v2_input) = entity_bundle(&fixtures.additive(), "parent-additive-v2", 4)?;
    let checked = cell.check_definitions(&v2_model, &v2_input, Some(1))?;
    assert_eq!(checked.version, 2);
    let installed = cell.install_definitions(v2_model.clone(), v2_input, Some(1))?;
    assert_eq!(installed.version, 2);
    drop(cell);

    let mut cell = Cell::open(
        &path,
        v2_model.clone(),
        StoreOptions::default(),
        SCOPE,
        |_| (),
    )?;
    assert_live_state(&cell, 2, &receipt_call, 1, "open", None)?;

    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(DESK, "s1"),
            expected: FactVersion(1),
            mutation: FactMutation::Put {
                values: BTreeMap::from([
                    (
                        "status".to_owned(),
                        RuntimeValue::String("closed".to_owned()),
                    ),
                    ("note".to_owned(), RuntimeValue::String("ok".to_owned())),
                ]),
            },
        }],
        ..CellCommit::empty()
    })?;
    drop(cell);

    let reopened = Cell::open(&path, v2_model, StoreOptions::default(), SCOPE, |_| ())?;
    assert_live_state(&reopened, 2, &receipt_call, 2, "closed", Some("ok"))?;
    Ok(())
}

#[test]
fn deleted_rows_refuse_parent_changes_and_drop_readd_under_new_root()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("drop-readd.sqlite");
    let fixtures = HierarchyFixtures::new();
    let (base_model, v1_input) = entity_bundle(&fixtures.base(), "drop-v1", 1)?;
    let store = HostStore::open(&path, base_model.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(base_model.clone(), v1_input, Some(0))?;

    cell.commit(CellCommit {
        writes: vec![
            put_field(DESK, "s1", 0, "status", "open"),
            put_field(OTHER, "s1", 0, "code", "reg-1"),
        ],
        ..CellCommit::empty()
    })?;
    let delta = ClaimDelta::default();
    let receipt_call = record("drop-live-receipt", &delta);
    let receipt_admitted = capture_counter(&cell, &receipt_call, DESK, "s1", 1)?;
    cell.commit_v2(
        commit(&receipt_call, &delta, None),
        &receipt_admitted,
        None,
        None,
        None,
    )?;
    let fence_call = record("drop-readd-fence", &delta);
    let stale_desk = capture_counter(&cell, &fence_call, DESK, "s1", 1)?;

    let dropped_defs = fixtures.dropped();
    assert_drop_while_live_refused(&mut cell, &dropped_defs)?;

    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(DESK, "s1"),
            expected: FactVersion(1),
            mutation: FactMutation::Delete,
        }],
        ..CellCommit::empty()
    })?;
    assert_deleted_state(&cell, 1, true, &receipt_call)?;

    for (label, defs) in &fixtures.reparent_candidates() {
        assert_migration_refused(&mut cell, defs, &format!("{label}-deleted"), 1, 3)?;
        assert_deleted_state(&cell, 1, true, &receipt_call)?;
    }
    drop(cell);
    let mut cell = Cell::open(&path, base_model, StoreOptions::default(), SCOPE, |_| ())?;
    assert_deleted_state(&cell, 1, true, &receipt_call)?;

    let (drop_model, drop_input) = entity_bundle(&dropped_defs, "drop-after-delete", 4)?;
    let checked_drop = cell.check_definitions(&drop_model, &drop_input, Some(1))?;
    assert_eq!(checked_drop.version, 2);
    let installed_drop = cell.install_definitions(drop_model.clone(), drop_input, Some(1))?;
    assert_eq!(installed_drop.version, 2);
    drop(cell);

    let mut cell = Cell::open(
        &path,
        drop_model.clone(),
        StoreOptions::default(),
        SCOPE,
        |_| (),
    )?;
    assert_deleted_state(&cell, 2, false, &receipt_call)?;

    for (label, defs) in &fixtures.readd_refused_candidates() {
        assert_migration_refused(&mut cell, defs, label, 2, 5)?;
        assert_deleted_state(&cell, 2, false, &receipt_call)?;
    }
    drop(cell);

    let mut cell = Cell::open(&path, drop_model, StoreOptions::default(), SCOPE, |_| ())?;
    assert_deleted_state(&cell, 2, false, &receipt_call)?;

    let (readd_model, readd_input) = entity_bundle(&fixtures.base(), "readd-same-root", 6)?;
    let checked_readd = cell.check_definitions(&readd_model, &readd_input, Some(2))?;
    assert_eq!(checked_readd.version, 3);
    let installed_readd = cell.install_definitions(readd_model.clone(), readd_input, Some(2))?;
    assert_eq!(installed_readd.version, 3);
    drop(cell);

    verify_same_root_reintroduction(&path, &readd_model, &receipt_call, &fence_call, &stale_desk)
}

struct AllowV2Affine<'a>(&'a norn_kernel::action_commit::v2_exec::V2Policy);

impl norn_kernel::ActionAuthorizer for AllowV2Affine<'_> {
    fn v2_policy(&self) -> Option<&norn_kernel::action_commit::v2_exec::V2Policy> {
        Some(self.0)
    }

    fn authorize(
        &self,
        _: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }

    fn authorize_read(
        &self,
        _: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(
        &self,
        _: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
}

fn affine_v2_action(
    id: &str,
    bindings: &Value,
    target: &str,
    target_type: &str,
    next_status: &str,
) -> norn_ir::ActionRoot {
    let text = json!({"kind": "text", "maxBytes": 32});
    let rule = json!({
        "ruleId": format!("set_{next_status}"),
        "ruleVersion": "3",
        "params": {},
        "output": text,
        "slice": [{"key": "triggerObject", "name": target, "objectType": target_type}],
        "program": {
            "params": [],
            "body": {
                "lets": [{"id": 0, "ty": text, "op": {"kind": "const", "value": {"kind": "text", "value": next_status}}}],
                "result": 0
            }
        }
    });
    from_value(json!({
        "actionId": id,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {"type": "object", "properties": {}},
        "outputSchema": {"type": "object", "properties": {}},
        "writes": [{"entityKind": target_type, "change": "modified"}],
        "extensions": {
            "norn.v2/1.0.0": {
                "action": {
                    "contract": {"actionId": id, "actionVersion": "2", "bindings": bindings},
                    "writes": [{"binding": target, "objectType": target_type, "property": "status", "rule": rule}]
                }
            }
        }
    }))
    .expect("v2 action")
}

fn run_affine_call(
    cell: &mut SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
    types: &norn_kernel::TypeCatalog<'_>,
    policy: &norn_kernel::action_commit::v2_exec::V2Policy,
    action: &norn_ir::ActionRoot,
    ids: RuntimeValue,
    key: &str,
) -> Result<norn_kernel::ActionOutcome, norn_kernel::ActionRefusal<CellError>> {
    let mut input = norn_kernel::cell_host::JsonObject::new();
    input.insert("ids".to_owned(), ids);
    let request = norn_kernel::ActionCall {
        action,
        action_artifact_id: &format!("{}.action", action.action_id),
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "example".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "cashier".to_owned(),
        approved_intent: None,
        input,
        idempotency_key: key.to_owned(),
        object_type: None,
        trace: None,
        turn: norn_kernel::DecisionTurn {
            id: format!("turn-{key}"),
            now: norn_kernel::LogicalTime::from_millis(10_000),
            world: norn_kernel::World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    };
    norn_kernel::commit_action(cell, types, &request, &AllowV2Affine(policy))
}

fn assert_affine_alias_refusals(
    cell: &mut SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
    types: &norn_kernel::TypeCatalog<'_>,
    policy: &norn_kernel::action_commit::v2_exec::V2Policy,
    before: &norn_cell::StoreImage,
) -> Result<(), Box<dyn std::error::Error>> {
    use norn_kernel::ActionRefusal;

    for (id, base_mode, key, want) in [
        (
            "till.alias_double_consume",
            "consume",
            "alias-double",
            "claim.already_consumed",
        ),
        (
            "till.alias_consume_pin",
            "pin",
            "alias-pin",
            "claim.pinned_elsewhere",
        ),
    ] {
        let action = affine_v2_action(
            id,
            &json!([
                {"name": "desk", "objectType": DESK, "mode": "consume"},
                {"name": "base", "objectType": SHIFT, "mode": base_mode}
            ]),
            "desk",
            DESK,
            "closed",
        );
        let refused = run_affine_call(
            cell,
            types,
            policy,
            &action,
            from_value(json!({"desk": "s1", "base": "s1"}))?,
            key,
        );
        assert!(
            matches!(&refused, Err(ActionRefusal::V2Domain { refusal, .. }) if refusal.code == want),
            "expected {want}, got {refused:?}"
        );
        assert_eq!(&cell.owner().image()?, before);
    }
    Ok(())
}

fn assert_legacy_leaf_claim_refuses_all_aliases(
    cell: &mut SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
    types: &norn_kernel::TypeCatalog<'_>,
    policy: &norn_kernel::action_commit::v2_exec::V2Policy,
) -> Result<(), Box<dyn std::error::Error>> {
    use norn_kernel::ActionRefusal;
    use norn_kernel::action_commit::v2_exec::{claim_key, legacy_family_claim_keys};

    let model = norn_kernel::CommitModel::new(types);
    let legacy_record = record("legacy-leaf-consume", &ClaimDelta::default());
    for (row_id, row_type, binding_name, action_id, key) in [
        (
            "s2",
            DESK,
            "desk",
            "till.consume_legacy_desk",
            "legacy-desk",
        ),
        (
            "s3",
            SHIFT,
            "base",
            "till.consume_legacy_root",
            "legacy-root",
        ),
    ] {
        let canonical = model.canonical_key(&FactKey::new(DESK, row_id));
        let canonical_claim = canonical.to_claim_ref();
        let canonical_key = claim_key(&canonical);
        let legacy_leaf_key = legacy_family_claim_keys(types, &canonical)
            .into_iter()
            .find(|candidate| candidate.key.contains(DESK))
            .ok_or("legacy leaf claim key")?;
        cell.commit(CellCommit {
            writes: vec![
                put_field(row_type, row_id, 0, "status", "open"),
                FactWrite {
                    key: legacy_leaf_key.clone(),
                    expected: FactVersion::ABSENT,
                    mutation: FactMutation::Put {
                        values: legacy_record.to_values(),
                    },
                },
            ],
            ..CellCommit::empty()
        })?;
        assert!(cell.load(&legacy_leaf_key)?.exists());
        assert!(!cell.load(&canonical_key)?.exists());
        assert_eq!(
            cell.consumed_claims(&[FactKey::new(DESK, row_id), FactKey::new(SHIFT, row_id)])?,
            BTreeSet::from([canonical_claim])
        );
        let before_legacy = cell.owner().image()?;
        let action = affine_v2_action(
            action_id,
            &json!([{"name": binding_name, "objectType": row_type, "mode": "consume"}]),
            binding_name,
            row_type,
            "reclosed",
        );
        let refused = run_affine_call(
            cell,
            types,
            policy,
            &action,
            from_value(json!({binding_name: row_id}))?,
            key,
        );
        assert!(
            matches!(&refused, Err(ActionRefusal::V2Domain { refusal, .. }) if refusal.code == "claim.already_consumed"),
            "expected legacy leaf claim refusal for {row_type}, got {refused:?}"
        );
        assert_eq!(cell.owner().image()?, before_legacy);
    }
    Ok(())
}

fn assert_pin_write_and_consume_desk(
    cell: &mut SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
    types: &norn_kernel::TypeCatalog<'_>,
    policy: &norn_kernel::action_commit::v2_exec::V2Policy,
) -> Result<(), Box<dyn std::error::Error>> {
    use norn_kernel::action_commit::v2_exec::{claim_key, legacy_family_claim_keys};

    let pin_write_desk = affine_v2_action(
        "till.pin_write_desk",
        &json!([{"name": "desk", "objectType": DESK, "mode": "pin"}]),
        "desk",
        DESK,
        "counted",
    );
    run_affine_call(
        cell,
        types,
        policy,
        &pin_write_desk,
        from_value(json!({"desk": "s1"}))?,
        "pin-write-1",
    )?;
    assert_eq!(
        cell.load(&FactKey::new(DESK, "s1"))?
            .values
            .and_then(|values| values.get("status").cloned()),
        Some(RuntimeValue::String("counted".to_owned()))
    );

    let consume_desk = affine_v2_action(
        "till.consume_desk",
        &json!([{"name": "desk", "objectType": DESK, "mode": "consume"}]),
        "desk",
        DESK,
        "closed",
    );
    run_affine_call(
        cell,
        types,
        policy,
        &consume_desk,
        from_value(json!({"desk": "s1"}))?,
        "consume-1",
    )?;
    let model = norn_kernel::CommitModel::new(types);
    let canonical_s1 = model.canonical_key(&FactKey::new(DESK, "s1"));
    let root_claim = canonical_s1.to_claim_ref();
    let root_claim_key = claim_key(&canonical_s1);
    let legacy_desk_key = legacy_family_claim_keys(types, &canonical_s1)
        .into_iter()
        .find(|candidate| candidate.key.contains(DESK))
        .ok_or("legacy desk claim key")?;
    assert!(cell.load(&root_claim_key)?.exists());
    assert!(!cell.load(&legacy_desk_key)?.exists());
    assert_eq!(
        cell.consumed_claims(&[FactKey::new(DESK, "s1"), FactKey::new(SHIFT, "s1")])?,
        BTreeSet::from([root_claim])
    );
    Ok(())
}

fn affine_shifts() -> [Value; 3] {
    let status = json!({"id": "status", "type": {"kind": "text"}});
    [
        json!({"name": SHIFT, "consumption": "affine", "properties": [status]}),
        json!({"name": BRANCH, "extends": SHIFT}),
        json!({"name": DESK, "extends": BRANCH}),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Named {
    object_type: &'static str,
    key: &'static str,
    consumed: bool,
}

impl Named {
    fn digest(self) -> Result<ClaimBinding, Box<dyn std::error::Error>> {
        let claims = BTreeSet::from([ClaimRef {
            object_type: ObjectTypeName(self.object_type.into()),
            object_id: self.key.into(),
        }]);
        let delta = if self.consumed {
            ClaimDelta {
                consume: claims,
                ..ClaimDelta::default()
            }
        } else {
            ClaimDelta {
                pin: claims,
                ..ClaimDelta::default()
            }
        };
        Ok(ClaimBinding::Delta(claim_delta_digest(&delta)?))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Differs {
    Nowhere,
    Actor,
    Input,
}

fn check_repeated_call(
    asked: Named,
    recorded: Named,
    differs: Differs,
) -> Result<(), Box<dyn std::error::Error>> {
    use norn_kernel::action_commit::v2_exec::V2Policy;
    use norn_kernel::cell_host::JsonObject;
    use norn_kernel::{ActionOutcome, ActionRefusal, FactEvent, LogicalTime, TypeCatalog};

    let (model, input) = entity_bundle(&affine_shifts(), "repeated-call", 1)?;
    let store = HostStore::open_in_memory(model.clone())?;
    let mut cell: SqliteCell<FactEvent, JsonObject, JsonObject> =
        SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.install_definitions(model.clone(), input, Some(0))?;
    cell.advance_to(LogicalTime::from_millis(10_000));
    cell.commit(CellCommit {
        writes: vec![put_field(asked.object_type, asked.key, 0, "status", "open")],
        ..CellCommit::empty()
    })?;
    let (policy, types) = (V2Policy::default(), TypeCatalog::new(model.object_types()));
    let mode = if asked.consumed { "consume" } else { "pin" };
    let action = affine_v2_action(
        "till.close",
        &json!([{"name": "shift", "objectType": asked.object_type, "mode": mode}]),
        "shift",
        asked.object_type,
        "closed",
    );
    let ids: RuntimeValue = from_value(json!({"shift": asked.key}))?;
    let first = run_affine_call(&mut cell, &types, &policy, &action, ids.clone(), "close-1")?;
    let ActionOutcome::Committed { mut record, .. } = first else {
        return Err("the first call is saved".into());
    };
    let root = Named {
        object_type: SHIFT,
        ..asked
    };
    assert_eq!(record.claim_binding, root.digest()?);
    record.claim_binding = recorded.digest()?;
    match differs {
        Differs::Nowhere => {}
        Differs::Actor => "another cashier".clone_into(&mut record.actor),
        Differs::Input => {
            record
                .input
                .insert("note".to_owned(), RuntimeValue::Bool(true));
        }
    }
    let key = FactKey::new(ACTION_CALL_TYPE, "till.close/close-1");
    let expected = cell.load(&key)?.version;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key,
            expected,
            mutation: FactMutation::Put {
                values: record.to_values(),
            },
        }],
        ..CellCommit::empty()
    })?;
    let before = cell.owner().image()?;
    let again = run_affine_call(&mut cell, &types, &policy, &action, ids, "close-1");
    if differs == Differs::Nowhere && [asked, root].contains(&recorded) {
        assert_eq!(again?, ActionOutcome::Replayed { record });
    } else {
        assert!(
            matches!(&again, Err(ActionRefusal::IdempotencyConflict { key }) if key == "close-1"),
            "{again:?}"
        );
    }
    assert_eq!(cell.owner().image()?, before);
    Ok(())
}

#[test]
fn a_repeated_call_returns_its_receipt_and_no_other_call_does() {
    assert_hegel(96, |tc| {
        let named = || Named {
            object_type: [SHIFT, BRANCH, DESK][draw(&tc, 0_usize..3)],
            key: ["s1", "s2"][draw(&tc, 0_usize..2)],
            consumed: draw(&tc, 0_u8..2) == 0,
        };
        let asked = named();
        let recorded = match draw(&tc, 0_u8..4) {
            0 => named(),
            1 => Named {
                object_type: SHIFT,
                ..asked
            },
            _ => asked,
        };
        let differs = [
            Differs::Nowhere,
            Differs::Nowhere,
            Differs::Actor,
            Differs::Input,
        ][draw(&tc, 0_usize..4)];
        check_repeated_call(asked, recorded, differs)
            .unwrap_or_else(|error| panic!("{asked:?} {recorded:?} {differs:?}: {error}"));
    });
}

#[test]
fn inherited_affine_claims_canonicalize_to_storage_root() -> Result<(), Box<dyn std::error::Error>>
{
    use norn_kernel::action_commit::v2_exec::V2Policy;
    use norn_kernel::cell_host::JsonObject;
    use norn_kernel::{ActionRefusal, FactEvent, LogicalTime, TypeCatalog};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("affine-alias.sqlite");
    let (model, bundle_input) = entity_bundle(&affine_shifts(), "affine-alias-v1", 1)?;
    let store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
    let mut cell: SqliteCell<FactEvent, JsonObject, JsonObject> =
        SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
    cell.install_definitions(model.clone(), bundle_input, Some(0))?;
    cell.advance_to(LogicalTime::from_millis(10_000));
    cell.commit(CellCommit {
        writes: vec![put_field(DESK, "s1", 0, "status", "open")],
        ..CellCommit::empty()
    })?;

    let policy = V2Policy::default();
    let types = TypeCatalog::new(model.object_types());
    let before = cell.owner().image()?;
    assert_affine_alias_refusals(&mut cell, &types, &policy, &before)?;
    assert_pin_write_and_consume_desk(&mut cell, &types, &policy)?;

    let after_first = cell.owner().image()?;
    drop(cell);
    let mut reopened: SqliteCell<FactEvent, JsonObject, JsonObject> =
        SqliteCell::open(&path, model.clone(), StoreOptions::default(), SCOPE, |_| {
            JsonObject::new()
        })?;
    reopened.advance_to(LogicalTime::from_millis(10_000));
    assert_eq!(
        reopened.consumed_claims(&[FactKey::new(SHIFT, "s1"), FactKey::new(DESK, "s1")])?,
        BTreeSet::from([ClaimRef {
            object_type: ObjectTypeName(SHIFT.into()),
            object_id: "s1".to_owned(),
        }])
    );
    let consume_again = affine_v2_action(
        "till.consume_desk_again",
        &json!([{"name": "desk", "objectType": DESK, "mode": "consume"}]),
        "desk",
        DESK,
        "reclosed",
    );
    let refused = run_affine_call(
        &mut reopened,
        &types,
        &policy,
        &consume_again,
        from_value(json!({"desk": "s1"}))?,
        "consume-2",
    );
    assert!(
        matches!(&refused, Err(ActionRefusal::V2Domain { refusal, .. }) if refusal.code == "claim.already_consumed"),
        "expected canonical cross-tx refusal, got {refused:?}"
    );
    assert_eq!(reopened.owner().image()?, after_first);
    assert_legacy_leaf_claim_refuses_all_aliases(&mut reopened, &types, &policy)?;
    Ok(())
}

fn run_nullable_to_required_currency_upgrade(
    stored_kind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("currency-narrow.sqlite");
    let ty_name = "ledger.Voucher";
    let v1_def = json!({
        "name": ty_name,
        "properties": [
            {"id": "currency", "type": {"kind": "text"}, "constraints": {"nullable": true}}
        ]
    });
    let v2_def = json!({
        "name": ty_name,
        "properties": [
            {
                "id": "currency",
                "type": {
                    "kind": "enum",
                    "values": [{"value": "EGP"}, {"value": "USD"}, {"value": "EUR"}]
                },
                "constraints": {}
            }
        ]
    });
    let (v1_model, v1_input) = entity_bundle(&[v1_def], "currency-v1", 1)?;
    let (v2_model, v2_input) = entity_bundle(&[v2_def], "currency-v2", 2)?;
    let store = HostStore::open(&path, v1_model.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(v1_model, v1_input, Some(0))?;

    let stored_val = match stored_kind {
        "valid" => RuntimeValue::String("EGP".to_owned()),
        "lowercase" => RuntimeValue::String("egp".to_owned()),
        "unknown" => RuntimeValue::String("ZZZ".to_owned()),
        _ => RuntimeValue::Null,
    };
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ty_name, "v1"),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: BTreeMap::from([("currency".to_owned(), stored_val)]),
            },
        }],
        ..CellCommit::empty()
    })?;

    let expect_ok = stored_kind == "valid";
    let checked = cell.check_definitions(&v2_model, &v2_input, Some(1));
    assert_eq!(checked.is_ok(), expect_ok, "{stored_kind}: {checked:?}");
    if expect_ok {
        let installed = cell.install_definitions(v2_model.clone(), v2_input, Some(1))?;
        assert_eq!(installed.version, 2);
        drop(cell);
        let mut reopened = Cell::open(&path, v2_model, StoreOptions::default(), SCOPE, |_| ())?;
        reopened.with_definitions_version(2, |_| ())?;
    } else {
        let err = checked.err().map_or_else(String::new, |e| e.to_string());
        assert!(err.contains("cannot require property"), "{err}");
        let installed = cell.install_definitions(v2_model, v2_input, Some(1));
        assert!(installed.is_err(), "{stored_kind}");
    }
    Ok(())
}

#[test]
fn nullable_to_required_currency_enum_upgrade_scans_stored_rows() {
    use norn_testkit::hegel::generators as gs;
    assert_hegel(6, |tc| {
        let stored_kind = tc.draw(gs::sampled_from(vec![
            "valid",
            "lowercase",
            "unknown",
            "null",
        ]));
        let result = run_nullable_to_required_currency_upgrade(stored_kind);
        assert!(result.is_ok(), "{stored_kind}: {result:?}");
    });
}

fn run_invoice_amount_currency_upgrade_case(
    valid_currency: bool,
    tighten_amount_nullable: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    let ty_name = "accounting.Invoice";
    let v1_def = json!({
        "name": ty_name,
        "properties": [
            {"id": "currency", "type": {"kind": "text"}, "constraints": {"nullable": false, "maxLength": 16}},
            {"id": "amount", "type": {"kind": "decimal", "scale": 6}, "constraints": {"nullable": tighten_amount_nullable}}
        ]
    });
    let v2_def = json!({
        "name": ty_name,
        "properties": [
            {"id": "currency", "type": {"kind": "enum", "values": [{"value": "EGP"}, {"value": "USD"}, {"value": "EUR"}]}, "constraints": {"nullable": false}},
            {"id": "amount", "type": {"kind": "decimal", "scale": 6, "currencySource": {"links": [], "property": "currency"}}, "constraints": {"nullable": false}}
        ]
    });
    let (v1_model, v1_input) = entity_bundle(&[v1_def], "invoice-v1", 1)?;
    let (v2_model, v2_input) = entity_bundle(&[v2_def], "invoice-v2", 2)?;
    let store = HostStore::open(&path, v1_model.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(v1_model, v1_input, Some(0))?;
    let currency = if valid_currency { "USD" } else { "ZZZ" };
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ty_name, "inv-1"),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: BTreeMap::from([
                    (
                        "currency".to_owned(),
                        RuntimeValue::String(currency.to_owned()),
                    ),
                    (
                        "amount".to_owned(),
                        RuntimeValue::String("125.500000".to_owned()),
                    ),
                ]),
            },
        }],
        ..CellCommit::empty()
    })?;
    let checked = cell.check_definitions(&v2_model, &v2_input, Some(1));
    if tighten_amount_nullable {
        assert!(checked.is_err(), "{checked:?}");
        let err = checked.err().map_or_else(String::new, |e| e.to_string());
        assert!(err.contains("cannot require property"), "{err}");
    } else {
        assert!(checked.is_ok(), "{checked:?}");
        let installed = cell.install_definitions(v2_model.clone(), v2_input, Some(1))?;
        assert_eq!(installed.version, 2);
        let currency_decl = v2_model
            .object_types()
            .find(|def| def.name.as_str() == ty_name)
            .and_then(|def| def.properties.iter().find(|p| p.id.as_str() == "currency"))
            .ok_or("missing currency")?;
        let currency_prop =
            norn_checker::EffectiveProperty::from_declared_property(currency_decl, &[]);
        assert!(
            currency_prop
                .check_runtime_value(&RuntimeValue::String("USD".to_owned()))
                .is_ok()
        );
        assert!(
            currency_prop
                .check_runtime_value(&RuntimeValue::String("egp".to_owned()))
                .is_err()
        );
        assert!(
            currency_prop
                .check_runtime_value(&RuntimeValue::String("ZZZ".to_owned()))
                .is_err()
        );
        drop(cell);
        let mut reopened = Cell::open(&path, v2_model, StoreOptions::default(), SCOPE, |_| ())?;
        reopened.with_definitions_version(2, |_| ())?;
    }
    Ok(())
}

#[test]
fn invoice_amount_plain_to_currency_bound_decimal_upgrade() {
    norn_testkit::finite::check_property(
        [(true, false), (false, false), (true, true), (false, true)],
        |(valid_currency, tighten_amount_nullable)| {
            let res =
                run_invoice_amount_currency_upgrade_case(valid_currency, tighten_amount_nullable);
            assert!(
                res.is_ok(),
                "valid={valid_currency} tighten={tighten_amount_nullable}: {res:?}"
            );
        },
    );
}

fn run_non_blank_text_upgrade_case(
    stored_kind: &str,
    tighten_nullable: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("non-blank-upgrade.sqlite");
    let ty_name = "ledger.Memo";
    let v1_def = json!({
        "name": ty_name,
        "properties": [
            {"id": "note", "type": {"kind": "text"}, "constraints": {"nullable": tighten_nullable, "maxLength": 64}}
        ]
    });
    let v2_def = json!({
        "name": ty_name,
        "properties": [
            {
                "id": "note",
                "type": {"kind": "text"},
                "constraints": {
                    "nullable": false,
                    "maxLength": 64,
                    "pattern": r"[^\s\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]"
                }
            }
        ]
    });
    let (v1_model, v1_input) = entity_bundle(&[v1_def], "memo-v1", 1)?;
    let (v2_model, v2_input) = entity_bundle(&[v2_def], "memo-v2", 2)?;
    let store = HostStore::open(&path, v1_model.clone(), StoreOptions::default())?;
    let mut cell = Cell::new(store, SCOPE, |_| ())?;
    cell.install_definitions(v1_model, v1_input, Some(0))?;

    let stored_val = match stored_kind {
        "valid" => RuntimeValue::String(" ok ".to_owned()),
        "empty" => RuntimeValue::String(String::new()),
        "spaces" => RuntimeValue::String("   ".to_owned()),
        "emspace" => RuntimeValue::String("\u{2003}".to_owned()),
        _ => RuntimeValue::Null,
    };
    if !tighten_nullable && stored_val.is_null() {
        return Ok(());
    }
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ty_name, "m1"),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: BTreeMap::from([("note".to_owned(), stored_val)]),
            },
        }],
        ..CellCommit::empty()
    })?;

    let checked = cell.check_definitions(&v2_model, &v2_input, Some(1));
    if tighten_nullable && stored_kind != "valid" {
        assert!(checked.is_err(), "{stored_kind}: {checked:?}");
        let err = checked.err().map_or_else(String::new, |e| e.to_string());
        assert!(err.contains("cannot require property"), "{err}");
        let installed = cell.install_definitions(v2_model, v2_input, Some(1));
        assert!(installed.is_err(), "{stored_kind}");
    } else {
        assert!(checked.is_ok(), "{stored_kind}: {checked:?}");
        let installed = cell.install_definitions(v2_model.clone(), v2_input, Some(1))?;
        assert_eq!(installed.version, 2);
        let catalog = v2_model.type_catalog();
        let blank_values =
            BTreeMap::from([("note".to_owned(), RuntimeValue::String("   ".to_owned()))]);
        let valid_values =
            BTreeMap::from([("note".to_owned(), RuntimeValue::String("saved".to_owned()))]);
        let no_refinement: Option<&fn(&str) -> Option<&'static norn_ir::v2::ty::CoreType>> = None;
        assert!(
            !catalog.fields_in_range(
                &norn_ir::ObjectTypeName(ty_name.to_owned()),
                (&blank_values, &|_| false),
                None,
                no_refinement,
            ),
            "{stored_kind}: blank write must refuse"
        );
        assert!(
            catalog.fields_in_range(
                &norn_ir::ObjectTypeName(ty_name.to_owned()),
                (&valid_values, &|_| false),
                None,
                no_refinement,
            ),
            "{stored_kind}: non-blank write must pass"
        );
        cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(ty_name, "m2"),
                expected: FactVersion(0),
                mutation: FactMutation::Put {
                    values: valid_values,
                },
            }],
            ..CellCommit::empty()
        })?;
        drop(cell);
        let mut reopened = Cell::open(&path, v2_model, StoreOptions::default(), SCOPE, |_| ())?;
        reopened.with_definitions_version(2, |_| ())?;
    }
    Ok(())
}

#[test]
fn non_blank_text_upgrade_with_existing_blank_row() {
    norn_testkit::finite::check_property(
        [
            ("valid", true),
            ("empty", true),
            ("spaces", true),
            ("emspace", true),
            ("null", true),
            ("spaces", false),
            ("valid", false),
        ],
        |(stored_kind, tighten_nullable)| {
            let res = run_non_blank_text_upgrade_case(stored_kind, tighten_nullable);
            assert!(
                res.is_ok(),
                "stored={stored_kind} tighten={tighten_nullable}: {res:?}"
            );
        },
    );
}
