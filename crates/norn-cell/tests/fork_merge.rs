//! Core 08 (E3): `FORK-MERGE-1` action-command replay promotion from a
//! decision fork `D_i` into `main`, and `FORK-LIFE-1` closed-fork enforcement.
//!
//! Every write goes through the public cloud pack’s admitted definitions, real
//! `norn_kernel::commit_action`, and a real `ActionAuthorizer` — never copying
//! fork rows, pages, or receipts into `main`.

use super::builders::install_input;
use super::common::AllowAll;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use norn_cell::{
    AdmittedDefinitions, CellError, ForkActionCall, ForkMergeRefusalReason, ForkScenario,
    ForkState, HostStore, MAIN_WORLD, SqliteCell, execute_action_in_fork, promote_decision_fork,
};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::cell_host::{FactKey, JsonObject};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost as _, DecisionTurn,
    Entropy, FactEvent, LogicalTime, ScenarioClock, commit_action,
};
use serde_json::{Value, json};

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SCOPE_STR: &str = "org_demo/dev";
const BASE_CLOCK_MS: u64 = 1_792_972_800_000;

fn load_cloud_envelopes() -> TestResult<Vec<ArtifactEnvelope>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/packs/cloud/artifacts");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| Ok(serde_json::from_str(&fs::read_to_string(path)?)?))
        .collect()
}

fn load_cloud_definitions() -> TestResult<AdmittedDefinitions> {
    Ok(AdmittedDefinitions::from_envelopes(
        &load_cloud_envelopes()?
    )?)
}

fn scope_map() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".to_owned(), "org_demo".to_owned()),
        ("environmentId".to_owned(), "dev".to_owned()),
    ])
}

struct DenyActor {
    denied_actor: String,
    denial: ActionDenial,
}

impl DenyActor {
    fn check(&self, actor: &str) -> Result<(), ActionDenial> {
        if actor == self.denied_actor {
            return Err(self.denial.clone());
        }
        Ok(())
    }
}

impl ActionAuthorizer for DenyActor {
    fn authorize_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.check(r.actor)
    }
    fn authorize_read_type(&self, r: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.check(r.actor)
    }
    fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.check(r.actor)
    }
}

fn open_seeded_main(defs: &AdmittedDefinitions) -> TestResult<Cell> {
    let store = HostStore::open_in_memory(defs.model().clone())?;
    let mut cell = Cell::new(store, SCOPE_STR, |cmd| cmd.payload.clone())?;
    cell.advance_to(LogicalTime::from_millis(BASE_CLOCK_MS));
    advance(&mut cell, 1_000);
    commit_main_action(
        &mut cell,
        defs,
        "cloud.org.create",
        "planner:amal",
        "seed-org-base",
        org_input("org-base"),
    )?;
    Ok(cell)
}

fn commit_main_action(
    cell: &mut Cell,
    defs: &AdmittedDefinitions,
    action_id: &str,
    actor: &str,
    key: &str,
    input: Value,
) -> TestResult<ActionOutcome> {
    let admitted = defs
        .action(action_id)
        .ok_or_else(|| format!("missing action {action_id}"))?;
    let catalog = defs.catalog();
    let action_call = ActionCall {
        action: &admitted.root,
        action_artifact_id: &admitted.artifact_id,
        action_version: &admitted.version,
        scope: scope_map(),
        actor: actor.to_owned(),
        approved_intent: None,
        input: serde_json::from_value(input)?,
        idempotency_key: key.to_owned(),
        object_type: None,
        turn: DecisionTurn {
            id: key.to_owned(),
            now: cell.now(),
            world: cell.owner().world(),
            consumes: None,
        },
        trace: None,
    };
    Ok(commit_action(cell, &catalog, &action_call, &AllowAll)?)
}

fn fork_cell(parent: &Cell, world: &str) -> TestResult<Cell> {
    let fork_store = parent
        .owner()
        .fork(world, &parent.owner().verified_head()?)?;
    let mut fork = Cell::new(fork_store, SCOPE_STR, |cmd| cmd.payload.clone())?;
    fork.advance_to(parent.now());
    Ok(fork)
}

fn org_input(org_id: &str) -> Value {
    json!({"org_id": org_id, "org_slug": org_id, "display_name": org_id, "plan": "free", "max_cells": 1})
}

fn org_call(action: &str, actor: &str, key: &str, input: Value) -> TestResult<ForkActionCall> {
    Ok(ForkActionCall {
        action_id: format!("cloud.org.{action}"),
        scope: scope_map(),
        actor: actor.to_owned(),
        input: serde_json::from_value(input)?,
        idempotency_key: key.to_owned(),
        object_type: None,
        trace: None,
        approved_intent: None,
    })
}

fn org_create_call(org_id: &str, actor: &str, key: &str) -> TestResult<ForkActionCall> {
    org_call("create", actor, key, org_input(org_id))
}

fn org_suspend_call(org_id: &str, key: &str) -> TestResult<ForkActionCall> {
    org_call("suspend", "planner:amal", key, json!({ "org_id": org_id }))
}

fn advance(cell: &mut Cell, offset_ms: u64) {
    cell.advance_to(LogicalTime::from_millis(
        BASE_CLOCK_MS.saturating_add(offset_ms),
    ));
}

fn execute(
    fork: &mut Cell,
    defs: &AdmittedDefinitions,
    cmd: &ForkActionCall,
) -> TestResult<ActionOutcome> {
    Ok(execute_action_in_fork(fork, defs, cmd, &AllowAll)?)
}

fn org(cell: &Cell, key: &str) -> Result<Option<norn_cell::ObjectRecord>, CellError> {
    cell.owner()
        .read()
        .object(MAIN_WORLD, "cloud.Organization", key)
}

fn assert_fork_closed<T>(res: &Result<T, CellError>, w: &str, s: &str) {
    assert!(matches!(res, Err(CellError::ForkClosed { world, state }) if world == w && state == s));
}

fn assert_action_fork_closed(
    fork: &mut Cell,
    defs: &AdmittedDefinitions,
    cmd: &ForkActionCall,
    w: &str,
    s: &str,
) {
    assert!(matches!(
        execute_action_in_fork(fork, defs, cmd, &AllowAll).err().as_deref(),
        Some(norn_kernel::ActionRefusal::Decision(
            norn_kernel::DecisionRefusal::Host(CellError::ForkClosed { world, state })
        )) if world == w && state == s
    ));
}

fn assert_refused(err: CellError, check: impl FnOnce(&ForkMergeRefusalReason) -> bool) {
    assert!(matches!(err, CellError::ForkMergeRefused { reason } if check(reason.as_ref())));
}

fn fork_receipt_hash(cell: &Cell, seq: u64) -> TestResult<String> {
    Ok(cell
        .owner()
        .read()
        .receipts_after(seq.saturating_sub(1), 1)?
        .first()
        .map(|r| r.hash.clone())
        .ok_or_else(|| format!("missing receipt at {seq}"))?)
}

#[test]
fn promotion_rechecks_authority_and_pins_for_each_decision_world() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(4),
        &("D_[a-z0-9]{1,28}"),
        |decision| {
            let run = || -> TestResult {
                assert_promote_cloud_org_create_replays_into_main_and_closes_decision_fork(
                    &decision,
                )?;
                assert_nested_exploratory_subfork_refuses_promotion_and_never_enters_main(
                    &decision,
                )?;
                assert_promote_refuses_when_read_version_moved_and_material_outcome_changed(
                    &decision,
                )?;
                assert_promote_succeeds_after_unrelated_main_commits_when_outcome_matches(
                    &decision,
                )?;
                assert_promote_refuses_revoked_principal_fail_closed_with_zero_main_writes(
                    &decision,
                )?;
                assert_promote_refuses_tampered_authorization_scope(&decision)?;
                assert_promote_refuses_stale_installed_definitions_and_retired_actions(&decision)?;
                assert_promote_refuses_empty_or_non_action_fork_history(&decision)?;
                assert_discarded_fork_refuses_read_commit_fork_and_scenario_open(&decision)?;
                assert_expired_fork_refuses_read_and_simulate(&decision)?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
}

fn assert_promote_cloud_org_create_replays_into_main_and_closes_decision_fork(
    decision: &str,
) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut fork = fork_cell(&main, decision)?;

    advance(&mut fork, 10_000);
    let org_cmd = org_create_call("org-promote", "planner:amal", "fork-org-promote-1")?;
    let ActionOutcome::Committed { receipt, .. } = execute(&mut fork, &defs, &org_cmd)? else {
        return Err("expected fresh fork commit".into());
    };
    let fork_hash = fork_receipt_hash(&fork, receipt.seq.0)?;
    assert!(org(&main, "org-promote")?.is_none());

    let report = promote_decision_fork(
        &mut main,
        &mut fork,
        &defs,
        &AllowAll,
        std::slice::from_ref(&org_cmd),
    )?;
    assert_eq!(report.source_world, decision);
    let promoted = report.promoted.first().ok_or("expected promoted command")?;
    assert_eq!(promoted.action_id, "cloud.org.create");
    assert_eq!(promoted.fork_commit_seq, receipt.seq.0);
    assert_eq!(
        promoted.target,
        FactKey::new("cloud.Organization", "org-promote")
    );
    assert_eq!(promoted.target_version, 1);
    assert_ne!(promoted.main_receipt_hash, fork_hash);
    assert_eq!(
        org(&main, "org-promote")?.ok_or("missing on main")?.version,
        1
    );

    assert_eq!(fork.fork_state()?, Some(ForkState::Promoted));
    assert_fork_closed(&org(&fork, "org-promote"), decision, "promoted");
    let second = org_create_call("org-after-promote", "planner:amal", "fork-org-after")?;
    assert_action_fork_closed(&mut fork, &defs, &second, decision, "promoted");
    assert_fork_closed(
        &promote_decision_fork(
            &mut main,
            &mut fork,
            &defs,
            &AllowAll,
            std::slice::from_ref(&org_cmd),
        ),
        decision,
        "promoted",
    );
    Ok(())
}

fn assert_nested_exploratory_subfork_refuses_promotion_and_never_enters_main(
    decision: &str,
) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut fork = fork_cell(&main, decision)?;
    advance(&mut fork, 10_000);
    execute(
        &mut fork,
        &defs,
        &org_create_call("org-d-nested", "planner:amal", "d-nested-org")?,
    )?;

    let mut sub = fork_cell(&fork, "S_1")?;
    advance(&mut sub, 11_000);
    let sub_cmd = org_create_call("org-exploratory-s1", "planner:amal", "subfork-org-1")?;
    execute(&mut sub, &defs, &sub_cmd)?;

    let err = promote_decision_fork(&mut main, &mut sub, &defs, &AllowAll, &[sub_cmd])
        .err()
        .ok_or("nested sub-fork S_1 must refuse promotion")?;
    assert_refused(
        err,
        |r| matches!(r, ForkMergeRefusalReason::NestedForkForbidden { world, parent } if world == "S_1" && parent == decision),
    );
    assert!(org(&main, "org-exploratory-s1")?.is_none());
    Ok(())
}

fn assert_promote_refuses_when_read_version_moved_and_material_outcome_changed(
    decision: &str,
) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut fork = fork_cell(&main, decision)?;
    advance(&mut fork, 10_000);
    let cmd1 = org_create_call("org-batch", "planner:amal", "d2-cmd-1")?;
    execute(&mut fork, &defs, &cmd1)?;
    advance(&mut fork, 11_000);
    let cmd2 = org_suspend_call("org-base", "d2-cmd-2")?;
    execute(&mut fork, &defs, &cmd2)?;

    advance(&mut main, 12_000);
    commit_main_action(
        &mut main,
        &defs,
        "cloud.org.close",
        "ops:omar",
        "main-close-org-base",
        json!({ "org_id": "org-base" }),
    )?;
    let head_before = main.owner().verified_head()?;
    let dump_before = main.owner().read().dump()?;

    let err = promote_decision_fork(&mut main, &mut fork, &defs, &AllowAll, &[cmd1, cmd2])
        .err()
        .ok_or("stale read version must refuse promotion")?;
    assert_refused(err, |r| {
        matches!(
            r,
            ForkMergeRefusalReason::MaterialOutcomeChanged { action_id, idempotency_key, moved_reads, .. }
                if action_id == "cloud.org.suspend"
                    && idempotency_key == "d2-cmd-2"
                    && moved_reads.iter().any(|e| e.contains("org-base"))
        )
    });
    assert_eq!(main.owner().verified_head()?, head_before);
    assert_eq!(main.owner().read().dump()?, dump_before);
    assert_eq!(fork.fork_state()?, Some(ForkState::Open));
    Ok(())
}

fn assert_promote_succeeds_after_unrelated_main_commits_when_outcome_matches(
    decision: &str,
) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut fork = fork_cell(&main, decision)?;
    advance(&mut fork, 10_000);
    let cmd = org_create_call("org-concurrent-ok", "planner:amal", "d3-org-1")?;
    execute(&mut fork, &defs, &cmd)?;

    advance(&mut main, 12_000);
    commit_main_action(
        &mut main,
        &defs,
        "cloud.org.create",
        "planner:amal",
        "main-unrelated-org",
        org_input("org-main-other"),
    )?;
    let report = promote_decision_fork(&mut main, &mut fork, &defs, &AllowAll, &[cmd])?;
    assert_eq!(
        report.main_head_after.commits,
        report.main_head_before.commits.saturating_add(1)
    );
    assert!(org(&main, "org-concurrent-ok")?.is_some());
    assert_eq!(fork.fork_state()?, Some(ForkState::Promoted));
    Ok(())
}

fn assert_promote_refuses_revoked_principal_fail_closed_with_zero_main_writes(
    decision: &str,
) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut fork = fork_cell(&main, decision)?;
    advance(&mut fork, 10_000);
    let cmd = org_create_call("org-revoked", "planner:amal", "d4-revoked-1")?;
    execute(&mut fork, &defs, &cmd)?;
    let head_before = main.owner().verified_head()?;

    for denial in [
        ActionDenial::Forbidden {
            reason: "actor.revoked".to_owned(),
        },
        ActionDenial::Invisible,
    ] {
        let auth = DenyActor {
            denied_actor: "planner:amal".to_owned(),
            denial,
        };
        let err = promote_decision_fork(
            &mut main,
            &mut fork,
            &defs,
            &auth,
            std::slice::from_ref(&cmd),
        )
        .err()
        .ok_or("revoked actor must be refused")?;
        assert_refused(
            err,
            |r| matches!(r, ForkMergeRefusalReason::AuthorizationDenied { actor, .. } if actor == "planner:amal"),
        );
        assert_eq!(main.owner().verified_head()?, head_before);
    }
    Ok(())
}

fn canonical_envelopes_json(envelopes: &[ArtifactEnvelope]) -> TestResult<String> {
    let bytes = RuntimeValue::from_json(serde_json::to_value(envelopes)?)?.canonical_json()?;
    Ok(String::from_utf8(bytes)?)
}

fn open_installed_cloud_main(
    envelopes: &[ArtifactEnvelope],
    defs: &AdmittedDefinitions,
) -> TestResult<Cell> {
    let mut store = HostStore::open_in_memory(defs.model().clone())?;
    store.install_definitions(
        defs.model().clone(),
        install_input(
            canonical_envelopes_json(envelopes)?,
            "a".repeat(64),
            json!({"added": [], "removed": [], "changed": [], "narrowing": []}),
            BASE_CLOCK_MS,
        ),
        Some(0),
        SCOPE_STR,
    )?;
    let mut main = Cell::new(store, SCOPE_STR, |cmd| cmd.payload.clone())?;
    advance(&mut main, 1_000);
    Ok(main)
}

fn assert_promote_refuses_tampered_authorization_scope(decision: &str) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut fork = fork_cell(&main, decision)?;
    advance(&mut fork, 2_000);
    let mut cmd = org_create_call("org-scope", "planner:amal", "scope-cmd-1")?;
    execute(&mut fork, &defs, &cmd)?;
    cmd.scope.insert("orgId".to_owned(), "org_other".to_owned());
    let err = promote_decision_fork(&mut main, &mut fork, &defs, &AllowAll, &[cmd])
        .err()
        .ok_or("tampered scope must refuse promotion")?;
    assert_refused(err, |r| {
        matches!(r, ForkMergeRefusalReason::UnauthenticatedForkHistory { .. })
    });
    Ok(())
}

fn assert_promote_refuses_stale_installed_definitions_and_retired_actions(
    decision: &str,
) -> TestResult {
    let all = load_cloud_envelopes()?;
    let full_defs = AdmittedDefinitions::from_envelopes(&all)?;
    let without: Vec<ArtifactEnvelope> = all
        .iter()
        .filter(|e| e.artifact_id != "cloud.org.create.action")
        .cloned()
        .collect();
    let retired_defs = AdmittedDefinitions::from_envelopes(&without)?;

    let mut main = open_installed_cloud_main(&all, &full_defs)?;
    let mut fork = fork_cell(&main, decision)?;
    advance(&mut fork, 2_000);
    let cmd = org_create_call("org-def", "planner:amal", "def-cmd-1")?;
    execute(&mut fork, &full_defs, &cmd)?;

    main.install_definitions(
        retired_defs.model().clone(),
        install_input(
            canonical_envelopes_json(&without)?,
            "b".repeat(64),
            json!({"added": [], "removed": ["cloud.org.create.action"], "changed": [], "narrowing": []}),
            BASE_CLOCK_MS.saturating_add(3_000),
        ),
        Some(1),
    )?;
    let stale_err = promote_decision_fork(
        &mut main,
        &mut fork,
        &full_defs,
        &AllowAll,
        std::slice::from_ref(&cmd),
    )
    .err()
    .ok_or("stale AdmittedDefinitions must refuse promotion")?;
    assert_refused(
        stale_err,
        |r| matches!(r, ForkMergeRefusalReason::ReplayRejected { code, .. } if code == "core.world.definition_mismatch"),
    );
    let retired_err = promote_decision_fork(&mut main, &mut fork, &retired_defs, &AllowAll, &[cmd])
        .err()
        .ok_or("retired action must refuse promotion")?;
    assert_refused(
        retired_err,
        |r| matches!(r, ForkMergeRefusalReason::ActionNotAdmitted { action_id } if action_id == "cloud.org.create"),
    );
    Ok(())
}

fn assert_promote_refuses_empty_or_non_action_fork_history(decision: &str) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    let mut empty = fork_cell(&main, decision)?;
    let err = promote_decision_fork(&mut main, &mut empty, &defs, &AllowAll, &[])
        .err()
        .ok_or("empty decision fork must refuse promotion")?;
    assert_refused(err, |r| {
        matches!(r, ForkMergeRefusalReason::NoCommandsToPromote { .. })
    });

    let mut raw = fork_cell(&main, "D_RAW")?;
    advance(&mut raw, 10_000);
    raw.commit(CellCommit::empty())?;
    let forged = org_create_call("org-raw", "planner:amal", "forged-key")?;
    let err = promote_decision_fork(&mut main, &mut raw, &defs, &AllowAll, &[forged])
        .err()
        .ok_or("raw non-action fork commit must refuse promotion")?;
    assert_refused(err, |r| {
        matches!(r, ForkMergeRefusalReason::UnauthenticatedForkHistory { .. })
    });
    Ok(())
}

fn assert_discarded_fork_refuses_read_commit_fork_and_scenario_open(decision: &str) -> TestResult {
    let defs = load_cloud_definitions()?;
    let mut main = open_seeded_main(&defs)?;
    assert!(matches!(
        main.discard_fork(),
        Err(CellError::WorldSimulationForbidden)
    ));
    assert!(matches!(
        main.expire_fork(),
        Err(CellError::WorldSimulationForbidden)
    ));

    let mut discarded = fork_cell(&main, decision)?;
    assert_eq!(discarded.fork_state()?, Some(ForkState::Open));
    discarded.discard_fork()?;
    assert_eq!(discarded.fork_state()?, Some(ForkState::Discarded));
    assert_fork_closed(&discarded.discard_fork(), decision, "discarded");
    assert_fork_closed(&org(&discarded, "org-base"), decision, "discarded");
    assert_fork_closed(&discarded.owner().verified_head(), decision, "discarded");
    let cmd = org_create_call("org-closed", "planner:amal", "closed-key")?;
    assert_action_fork_closed(&mut discarded, &defs, &cmd, decision, "discarded");
    let base = main.owner().verified_head()?;
    assert_fork_closed(
        &discarded.owner().fork("S_AFTER_DISCARD", &base),
        decision,
        "discarded",
    );
    assert_fork_closed(
        &ForkScenario::open(
            discarded,
            BTreeMap::new(),
            ScenarioClock::synchronized(LogicalTime::from_millis(
                BASE_CLOCK_MS.saturating_add(20_000),
            )),
            Entropy::from_bytes([7_u8; 32]),
        ),
        decision,
        "discarded",
    );
    Ok(())
}

fn assert_expired_fork_refuses_read_and_simulate(decision: &str) -> TestResult {
    let defs = load_cloud_definitions()?;
    let main = open_seeded_main(&defs)?;
    let mut expired = fork_cell(&main, decision)?;
    expired.expire_fork()?;
    assert_eq!(expired.fork_state()?, Some(ForkState::Expired));
    assert_fork_closed(&org(&expired, "org-base"), decision, "expired");
    let mut store = expired.into_store();
    assert_fork_closed(
        &store.record_simulated("cmd-1", 0, &RuntimeValue::Null),
        decision,
        "expired",
    );
    Ok(())
}
