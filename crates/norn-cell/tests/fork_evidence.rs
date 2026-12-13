//! Core 08 Fork Unit 2b (E4, `FORK-EVIDENCE-1` Lemma L6): pin-bound
//! fork writes and auditable simulated Decision Card
//! evidence that outlives its fork while never passing as `main` evidence.

#![cfg(feature = "native")]

use super::query_support;
use std::collections::BTreeMap;

use norn_cell::compute::{ForkQuestionResult, QueryContext, QueryResult};
use norn_cell::engine::NativeEngine;
use norn_cell::export::{ExportError, ExportManifest, ExportRecord};
use norn_cell::{
    CellError, ComparisonBaseline, ForkCommitEvidence, HostStore, MAIN_WORLD, Model,
    SimulatedDecisionCardEvidence, SqliteCell, verify_fork_commit_evidence,
    verify_main_export_record, verify_main_receipt,
};
use norn_checker::metric::compute::{QuestionPlan, admit};
use norn_ir::{Decimal, ObjectTypeDef, RuntimeValue as V};
use norn_kernel::{
    CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type SimCell = SqliteCell<SimEvent, (), ()>;

const SCOPE: &str = "org_demo/dev";
const CLOCK: u64 = 1_792_972_800_000;
const CARD_TYPE: &str = "demo.DecisionCard";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum SimEvent {
    LotRecorded { key: String },
    CardSaved { key: String },
}

fn plan_and_model() -> TestResult<(Model, QuestionPlan)> {
    let object = query_support::object_type();
    let catalog = query_support::fork_catalog(&object, "synthetic:fork-e4-evidence");
    let card: ObjectTypeDef = serde_json::from_value(json!({
        "name": CARD_TYPE,
        "properties": [
            { "id": "title", "type": { "kind": "text" } },
            { "id": "simulatedEvidence", "type": { "kind": "json-ext" } }
        ]
    }))?;
    let model = Model::from_definitions(&[object, card], &[])?;
    let (metric, mut question) = query_support::fork_measurement_question(
        "demo.recovered_total",
        "recovered",
        "2026-07-06T00:00:00Z",
    )?;
    "demo_recovered_weekly".clone_into(&mut question.name);
    let plan = admit(&[metric], &question, &catalog, 100)
        .map_err(|err| format!("admit sum plan: {err:?}"))?;
    Ok((model, plan))
}

fn open_sim_cell(store: HostStore) -> Result<SimCell, CellError> {
    let mut cell = SqliteCell::new(store, SCOPE, |_| ())?;
    cell.advance_to(LogicalTime::from_millis(CLOCK));
    Ok(cell)
}

fn main_context() -> QueryContext {
    query_support::fork_query_context(
        SCOPE,
        "pop:e4-fork-evidence",
        "mapping:e4-v1",
        "cursor/10",
        CLOCK,
    )
}

fn commit_conversion(cell: &mut SimCell, key: &str, recovered_mg: i64, time_ms: u64) -> TestResult {
    cell.advance_to(LogicalTime::from_millis(time_ms));
    let mut write =
        query_support::fork_conversion(key, recovered_mg, recovered_mg, "2026-10-19T12:00:00Z")?;
    let read = cell.owner().read();
    write.expected = FactVersion(read.version(MAIN_WORLD, query_support::TYPE, key)?);
    cell.commit(CellCommit {
        writes: vec![write],
        events: vec![SimEvent::LotRecorded {
            key: key.to_owned(),
        }],
        ..CellCommit::empty()
    })
    .map_err(|err| format!("commit conversion {key}: {err:?}"))?;
    Ok(())
}

fn fork_ev(cell: &SimCell, seq: u64) -> TestResult<ForkCommitEvidence> {
    Ok(cell
        .owner()
        .export_fork_commit_evidence(seq)?
        .ok_or("missing fork evidence")?)
}

struct SeededForks {
    main: SimCell,
    d1: SimCell,
    s1: SimCell,
    cell_id: norn_ir::cell_id::CellId,
    main_export: ExportRecord,
    d1_ev: ForkCommitEvidence,
    s1_ev: ForkCommitEvidence,
}

fn child(cell: &SimCell, world: &str) -> TestResult<SimCell> {
    let store = cell.owner();
    Ok(open_sim_cell(store.fork(world, &store.verified_head()?)?)?)
}

fn seed_nested_forks(decision: &str) -> TestResult<SeededForks> {
    let (model, _) = plan_and_model()?;
    let mut main = open_sim_cell(HostStore::open_in_memory(model)?)?;
    commit_conversion(&mut main, "lot-main", 100_000, CLOCK)?;
    verify_main_receipt(&main.owner().read().receipt_at(1)?.ok_or("main receipt 1")?)?;
    let cell_id = main.owner().cell_id()?.ok_or("main cell id missing")?;
    let main_export = main
        .owner()
        .export_record(1)?
        .ok_or("main export 1 missing")?;
    verify_main_export_record(&main_export)?;

    let mut d1 = child(&main, decision)?;
    commit_conversion(&mut d1, "lot-d1-a", 40_000, CLOCK + 1)?;
    commit_conversion(&mut d1, "lot-d1-b", 15_000, CLOCK + 2)?;
    let d1_ev = fork_ev(&d1, 2)?;

    let mut s1 = child(&d1, "scenario-1")?;
    commit_conversion(&mut s1, "lot-s1", 25_000, CLOCK + 3)?;
    let s1_ev = fork_ev(&s1, 4)?;
    Ok(SeededForks {
        main,
        d1,
        s1,
        cell_id,
        main_export,
        d1_ev,
        s1_ev,
    })
}

struct CardScenario {
    main: SimCell,
    d1: SimCell,
    cell_id: norn_ir::cell_id::CellId,
    main_answer: QueryResult,
    d1_answer: ForkQuestionResult,
    commit_ev: ForkCommitEvidence,
}

fn seed_card_scenario(decision: &str) -> TestResult<CardScenario> {
    let (model, plan) = plan_and_model()?;
    let mut main = open_sim_cell(HostStore::open_in_memory(model)?)?;
    commit_conversion(&mut main, "lot-main", 100_000, CLOCK)?;
    let cell_id = main.owner().cell_id()?.ok_or("main cell id missing")?;
    let main_answer = main
        .owner()
        .evaluate_question(&plan, main_context(), |_| Ok(true))?;
    let mut d1 = child(&main, decision)?;
    commit_conversion(&mut d1, "lot-d1", 50_000, CLOCK + 1)?;
    let d1_answer = d1
        .owner()
        .evaluate_question_in_fork(&plan, main_context(), |_| Ok(true))?;
    let commit_ev = fork_ev(&d1, 2)?;
    Ok(CardScenario {
        main,
        d1,
        cell_id,
        main_answer,
        d1_answer,
        commit_ev,
    })
}

#[test]
fn simulated_decision_card_evidence_persists_on_main_and_outlives_discarded_fork() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(5),
        &("decision-[a-z0-9]{1,30}"),
        |decision| {
            let run = || -> TestResult {
                assert_pin_bound_fork_writes_tag_receipts_rows_and_entries_across_nesting_depths(
                    &decision,
                )?;
                assert_lemma_l6_refuses_fork_evidence_as_main_at_depths_one_and_two(&decision)?;
                assert_same_world_id_sibling_commit_cannot_pose_as_inherited_ancestry(&decision)?;
                assert_simulated_decision_card_evidence_persists_on_main_and_outlives_discarded_fork(
                    &decision,
                )?;
                assert_simulated_decision_card_evidence_refuses_tampering_and_missing_tip(
                    &decision,
                )?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
}

fn assert_pin_bound_fork_writes_tag_receipts_rows_and_entries_across_nesting_depths(
    decision: &str,
) -> TestResult {
    let seeded = seed_nested_forks(decision)?;
    let d1_pin = seeded.d1.owner().fork_pin().cloned().ok_or("d1 pin")?;
    let s1_pin = seeded.s1.owner().fork_pin().cloned().ok_or("s1 pin")?;
    assert_eq!((d1_pin.main_horizon, s1_pin.main_horizon), (1, 1));
    assert_eq!(s1_pin.parent.as_str(), decision);
    let main = &seeded.main_export.receipt;
    assert!(!main.is_fork_minted());
    assert_eq!(main.fork_pin(), None);
    let row = main.body.written.first().ok_or("missing main row")?;
    assert_eq!(row.fork_world, None);
    for (ev, pin) in [(&seeded.d1_ev, &d1_pin), (&seeded.s1_ev, &s1_pin)] {
        verify_fork_commit_evidence(ev, &seeded.cell_id)?;
        assert!(ev.record.receipt.is_fork_minted());
        assert_eq!((&ev.commit_pin, &ev.exporting_pin), (pin, pin));
        assert_eq!(ev.lineage_chain, []);
        let entry = ev.record.entries.first().ok_or("missing entry")?;
        assert_eq!(entry.fork_pin.as_ref(), Some(pin));
    }
    let body = &seeded.d1_ev.record.receipt.body;
    let row = body.written.first().ok_or("missing row")?;
    assert_eq!(row.fork_world.as_deref(), Some(decision));

    let inherited = fork_ev(&seeded.s1, 2)?;
    verify_fork_commit_evidence(&inherited, &seeded.cell_id)?;
    assert_eq!(inherited.commit_pin, d1_pin);
    assert_eq!(inherited.exporting_pin, s1_pin);
    assert_eq!(inherited.lineage_chain.len(), 1);
    let tip = fork_ev(&seeded.s1, 3)?;
    verify_fork_commit_evidence(&tip, &seeded.cell_id)?;
    assert_eq!(tip.lineage_chain, Vec::new());

    assert!(seeded.s1.owner().export_record(1)?.is_some());
    for seq in [2, 4] {
        let export = seeded.s1.owner().export_record(seq);
        assert!(matches!(export, Err(CellError::ForkEvidenceForbidden)));
    }
    Ok(())
}

fn assert_lemma_l6_refuses_fork_evidence_as_main_at_depths_one_and_two(
    decision: &str,
) -> TestResult {
    let seeded = seed_nested_forks(decision)?;
    assert!(matches!(
        seeded.main.owner().export_fork_commit_evidence(1),
        Err(CellError::WorldSimulationForbidden)
    ));
    assert!(matches!(
        seeded.d1.owner().export_fork_commit_evidence(1),
        Err(CellError::ForkInvalidWorld)
    ));

    let manifest = seeded.main_export.advance(&ExportManifest::default())?;
    for ev in [&seeded.d1_ev, &seeded.s1_ev] {
        assert!(matches!(
            verify_main_receipt(&ev.record.receipt),
            Err(CellError::ForkEvidenceForbidden)
        ));
        assert!(matches!(
            verify_main_export_record(&ev.record),
            Err(CellError::ForkEvidenceForbidden)
        ));
        assert!(matches!(
            ev.record.advance(&manifest),
            Err(ExportError::Cell(CellError::ForkEvidenceForbidden))
        ));
        assert!(matches!(
            ev.record.validate_manifest(&manifest),
            Err(ExportError::Cell(CellError::ForkEvidenceForbidden))
        ));

        let mut stripped = ev.record.receipt.clone();
        stripped.body.fork_pin = None;
        for row in &mut stripped.body.written {
            row.fork_world = None;
        }
        assert!(matches!(
            verify_main_receipt(&stripped),
            Err(CellError::LedgerCorrupt { .. })
        ));

        let chain = [seeded.main_export.clone(), ev.record.clone()];
        let tip = ev.record.hash()?;
        assert!(matches!(
            HostStore::rebuild_export_history(NativeEngine::open_in_memory()?, &chain, &tip),
            Err(CellError::ForkEvidenceForbidden)
        ));
    }
    Ok(())
}

fn assert_same_world_id_sibling_commit_cannot_pose_as_inherited_ancestry(
    decision: &str,
) -> TestResult {
    let seeded = seed_nested_forks(decision)?;
    let mut forged = fork_ev(&seeded.s1, 2)?;
    let mut alt_d1 = child(&seeded.main, decision)?;
    commit_conversion(&mut alt_d1, "lot-evil", 99_000, CLOCK + 1)?;
    let alt_ev = fork_ev(&alt_d1, 2)?;
    assert_eq!(alt_ev.commit_pin, forged.commit_pin);
    forged.record = alt_ev.record;
    assert!(matches!(
        verify_fork_commit_evidence(&forged, &seeded.cell_id),
        Err(CellError::LedgerCorrupt { .. } | CellError::ForkInvalidWorld)
    ));
    Ok(())
}

fn assert_simulated_decision_card_evidence_persists_on_main_and_outlives_discarded_fork(
    decision: &str,
) -> TestResult {
    let mut sc = seed_card_scenario(decision)?;
    let bundle = SimulatedDecisionCardEvidence::build(
        &sc.cell_id,
        &sc.d1_answer,
        Some(ComparisonBaseline::Main(&sc.main_answer)),
        vec![sc.commit_ev],
    )?;
    sc.main.advance_to(LogicalTime::from_millis(CLOCK + 2));
    sc.main
        .commit(CellCommit {
            writes: vec![FactWrite {
                key: FactKey::new(CARD_TYPE, "card-1"),
                expected: FactVersion(0),
                mutation: FactMutation::Put {
                    values: BTreeMap::from([
                        ("title".to_owned(), V::from("Expedite supplier batch")),
                        ("simulatedEvidence".to_owned(), bundle.to_runtime_value()?),
                    ]),
                },
            }],
            events: vec![SimEvent::CardSaved {
                key: "card-1".to_owned(),
            }],
            ..CellCommit::empty()
        })
        .map_err(|err| format!("persist decision card: {err:?}"))?;

    sc.d1.discard_fork()?;
    assert!(matches!(
        sc.d1.owner().verified_head(),
        Err(CellError::ForkClosed { .. })
    ));
    assert!(matches!(
        sc.d1.owner().export_fork_commit_evidence(2),
        Err(CellError::ForkClosed { .. })
    ));

    let read = sc.main.owner().read();
    let stored = read
        .object(MAIN_WORLD, CARD_TYPE, "card-1")?
        .ok_or("missing card")?;
    let raw = stored
        .values
        .get("simulatedEvidence")
        .ok_or("missing simulatedEvidence")?;
    let decoded = SimulatedDecisionCardEvidence::from_runtime_value(raw)?;
    assert_eq!(decoded, bundle);
    for pointer in ["/cellId", "/commitEvidence/0/cellId"] {
        let mut wire = serde_json::to_value(&decoded)?;
        *wire.pointer_mut(pointer).ok_or("missing identity")? = json!("BAD");
        assert!(serde_json::from_value::<SimulatedDecisionCardEvidence>(wire).is_err());
    }
    decoded.verify(&sc.cell_id)?;
    Ok(())
}

fn assert_simulated_decision_card_evidence_refuses_tampering_and_missing_tip(
    decision: &str,
) -> TestResult {
    let sc = seed_card_scenario(decision)?;
    let base = Some(ComparisonBaseline::Main(&sc.main_answer));
    assert!(matches!(
        SimulatedDecisionCardEvidence::build(&sc.cell_id, &sc.d1_answer, base, Vec::new()),
        Err(CellError::ForkInvalidWorld)
    ));

    let mut tampered = sc.d1_answer.clone();
    for row in tampered.result.rows.values_mut() {
        row.value = Some(Decimal::parse("999.000")?);
    }
    assert!(matches!(
        SimulatedDecisionCardEvidence::build(
            &sc.cell_id,
            &tampered,
            base,
            vec![sc.commit_ev.clone()]
        ),
        Err(CellError::ForkInvalidWorld)
    ));

    let bundle =
        SimulatedDecisionCardEvidence::build(&sc.cell_id, &sc.d1_answer, base, vec![sc.commit_ev])?;
    let mut wrong_delta = bundle.clone();
    if let Some(compare) = wrong_delta.comparison.as_mut() {
        for delta in compare.deltas.values_mut() {
            delta.delta_value = Some(Decimal::parse("999.000")?);
        }
    }
    assert!(matches!(
        wrong_delta.verify(&sc.cell_id),
        Err(CellError::ForkInvalidWorld)
    ));

    let mut wrong_digest = bundle.clone();
    "tampered".clone_into(&mut wrong_digest.evidence_digest);
    assert!(matches!(
        wrong_digest.verify(&sc.cell_id),
        Err(CellError::ForkEvidenceForbidden)
    ));

    let mut mutated_commit = bundle;
    if let Some(first) = mutated_commit.commit_evidence.first_mut() {
        first.record.batch.logical_time = CLOCK + 999;
    }
    assert!(matches!(
        mutated_commit.verify(&sc.cell_id),
        Err(CellError::LedgerCorrupt { .. })
    ));
    Ok(())
}
