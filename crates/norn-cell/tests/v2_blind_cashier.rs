use crate::hegel_support::{assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, DisclosureRole};
use norn_cell::{CellError, HostStore, Model, SqliteCell};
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
use norn_kernel::action_commit::v2_labels::{ClearanceStage, LabelRefusal};
use norn_kernel::action_commit::{ActionCallRecord, ClaimBinding};
use norn_kernel::{
    ACTION_CALL_TYPE, CellCommit, CellHost, CommitError, FactExpectation, FactKey, FactMutation,
    FactVersion, FactWrite,
};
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
    writes.extend(delta.consume.iter().map(|claim| FactWrite {
        key: norn_kernel::action_commit::v2_exec::claim_key(claim),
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

fn check_stale_publication(
    cell: &mut Cell,
    audit: &ActionCallRecord,
    admission: &V2Admitted,
) -> Result<(), CellError> {
    let published = cell.owner().image()?;
    for staged in [None, Some(1), Some(2)] {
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
    Ok(())
}

#[test]
#[rustfmt::skip]
fn blind_cashier_reconciles_without_spill_and_consumes_the_shift_once() {
    assert_hegel(6, |tc| {
        let turn = draw(&tc, "turn-[a-z]{1,12}");
        let run = || -> Result<(), Box<dyn std::error::Error>> {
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
            let check = |cell: &Cell, summary: &IfcSummary, recorded: Option<&ActionCallRecord>, record: &ActionCallRecord, delta: &ClaimDelta, reads: &[ClaimRead], version: u64| {
                check_v2_commit(&V2CommitPlan {
                    host: cell, idempotency_key: &record.turn, recorded, record, authorize: &allow, summary, catalog: &catalog, clearance: &public, sinks: &sink_map,
                    rows: &read_at(version), links: &links, delta, claim_reads: reads, laws: &[], now_ms: 10,
                })
            };
            let live = [ClaimRead { claim: claim.clone(), state: St::Live, version: 1 }];
            let first = record(turn.as_str(), &consume);
            assert!(cell.supports_v2_commit());

            let roles = BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]);
            let grants = AuthorityGrants { principal: "cashier".into(), clearance: ClassificationLabel::default(), roles, declassifications: BTreeSet::new() };
            let cashier = cell.owner().issue_caller_authority(grants);
            let seen = |cell: &Cell| -> Result<Vec<String>, Box<dyn std::error::Error>> {
                let shown = cell.store().read(&cashier).object(SHIFT, "s1")?.ok_or("shift")?;
                Ok(shown.row().fields().keys().cloned().collect())
            };
            let before = seen(&cell)?;

            let refused = check(&cell, &fallible, None, &first, &consume, &live, 1);
            let at_commit_pc = |r: &LabelRefusal<CellError>| matches!(r, LabelRefusal::Uncleared { stage: ClearanceStage::CommitPc, .. });
            assert!(matches!(&refused, Err(V2Stop::Labels(r)) if at_commit_pc(r)), "{refused:?}");

            let produce = ClaimDelta { produce: BTreeSet::from([claim.clone()]), ..ClaimDelta::default() };
            let absent = [ClaimRead { claim: claim.clone(), state: St::Absent, version: 0 }];
            let admitted = check(&cell, &total, None, &first, &consume, &live, 1).map_err(|stop| format!("{stop:?}"))?;
            let stale_pin = check(&cell, &total, None, &record("turn-3", &pin), &pin, &live, 1).map_err(|stop| format!("{stop:?}"))?;
            let blind = check(&cell, &total, None, &record("turn-5", &produce), &produce, &absent, 1).map_err(|stop| format!("{stop:?}"))?;
            assert_eq!((&admitted.labels().commit_pc, &admitted.labels().writes), (&public, &sinks.to_vec()));
            assert_eq!(admitted.fences(), [ClaimFence { claim: claim.clone(), mode: BindingMode::Consume, expected_version: 1 }]);
            assert_ne!(admitted.contract_digest(), stale_pin.contract_digest());
            let mut swapped = first.clone();
            swapped.actor = "different-cashier".to_owned();
            let refused = cell.commit_v2(commit(&swapped, &consume, Some(FactVersion(1))), &admitted, None, None, None);
            assert!(matches!(refused, Err(CommitError::ObservationAuthorization)));
            let mut wrong_slot = commit(&first, &consume, Some(FactVersion(1)));
            wrong_slot.writes.first_mut().ok_or("missing replay slot")?.key.key.push_str("-other");
            assert!(matches!(cell.commit_v2(wrong_slot, &admitted, None, None, None), Err(CommitError::ObservationAuthorization)));
            let no_claim = ClaimDelta::default();
            let audit = record("audit", &no_claim);
            let auditing = check(&cell, &total, None, &audit, &no_claim, &[], 1).map_err(|stop| format!("{stop:?}"))?;
            let missing = cell.commit_v2(commit(&first, &no_claim, Some(FactVersion(1))), &admitted, None, None, None);
            assert!(matches!(missing, Err(CommitError::ObservationAuthorization)));
            cell.commit_v2(commit(&first, &consume, Some(FactVersion(1))), &admitted, None, None, None)?;
            check_stale_publication(&mut cell, &audit, &auditing)?;

            let after = seen(&cell)?;
            assert_eq!(before, ["counted", "status"]);
            assert!(!after.iter().any(|f| f == "expected_balance" || f == "variance"), "{after:?}");

            let stored = cell.load(&FactKey::new(ACTION_CALL_TYPE, format!("till.reconcile/{turn}")))?.values.ok_or("record")?;
            let recorded = ActionCallRecord::from_values(&stored).ok_or("decodes")?;
            assert_eq!(recorded.claim_binding, first.claim_binding);
            let consumed = [ClaimRead { claim: claim.clone(), state: St::Consumed, version: 2 }];
            let (mismatch_rec, second) = (record(turn.as_str(), &pin), record("turn-2", &consume));
            for (rec_opt, rec, delta, tag) in [
                (Some(&recorded), &first, &consume, "replayed"),
                (Some(&recorded), &mismatch_rec, &pin, "mismatch"),
                (None, &second, &consume, "claims"),
            ] {
                let got = check(&cell, &total, rec_opt, rec, delta, &consumed, 2);
                let ok = match tag {
                    "replayed" => matches!(got, Err(V2Stop::Replayed(_))),
                    "mismatch" => matches!(got, Err(V2Stop::ReplayMismatch)),
                    _ => matches!(got, Err(V2Stop::Claims(_))),
                };
                assert!(ok, "{tag}: {got:?}");
            }
            assert!(conflicted(cell.commit_v2(commit(&second, &consume, Some(FactVersion(1))), &admitted, None, None, None), 1, 2));
            assert!(conflicted(cell.commit_v2(commit(&record("turn-3", &pin), &pin, None), &stale_pin, None, None, None), 1, 2));

            cell.commit(CellCommit { writes: vec![FactWrite { key: s1.clone(), expected: FactVersion(2), mutation: FactMutation::Delete }], ..CellCommit::empty() })?;
            let tombstone = [ClaimRead::tombstone(claim, 3)];
            let reborn = check(&cell, &total, None, &record("turn-4", &produce), &produce, &tombstone, 2);
            assert!(matches!(reborn, Err(V2Stop::Claims(_))), "{reborn:?}");
            assert!(conflicted(cell.commit_v2(commit(&record("turn-5", &produce), &produce, Some(FactVersion(0))), &blind, None, None, None), 0, 3));
            Ok(())
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    });
}
