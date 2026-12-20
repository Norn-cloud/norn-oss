use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_cell::cell_identity::CellId;
use norn_cell::classification::{ClassificationLabel, ClassificationLevel};
use norn_cell::disclosure::{
    AuthorityGrants, CallerAuthority, DisclosedRow, DisclosureError, DisclosureRole,
    GovernedReadView,
};
use norn_cell::engine::{
    CallbackEngine, CallbackStorageEmulator, EngineFault, EngineFaultKind, FaultEngine,
    FaultSwitch, NativeEngine, SqlEngine, SqlValue,
};
use norn_cell::{
    CellError, ClaimOutcome, HostStore, JournalMode, LedgerHead, Model, SqliteCell, StoreOptions,
};
use norn_ir::canonical::HashProfile;
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::world::outbox_ledger::{
    GenerationRecord, OutboxDigest, OutboxLedgerRefusal, ReconciliationDecision,
};
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, Effect, FactKey, FactMutation, FactVersion,
    FactWrite, FreshnessPolicy, Generation, IdempotencyKey, LogicalTime, Timer, TimerId,
};
use norn_projections::sqlite_ddl::{ID_COLUMN, WORLD_COLUMN, quote_identifier};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};

use super::super::builders::install_input;
use super::{Run, Sabotage, VoprResult, bump, eq, ok, req};

type Host<S = NativeEngine> = SqliteCell<Value, String, String, S>;
pub(super) type Batch = CellCommit<Value, String, String>;
pub(super) type FaultedCell = Host<FaultEngine<NativeEngine>>;
type Dump = BTreeMap<String, Vec<String>>;
type Oracle = MemoryCell<Value, String, String>;

const SCOPE: &str = "org_vopr/dev";
pub(super) const ACCOUNT: &str = "dst.Account";
const IFC_OBJECT: &str = "ifc.Record";
const ACCOUNT_DEFS_JSON: &str = r#"[{"name":"dst.Account","properties":[{"id":"id","type":{"kind":"text"}},{"id":"balance","type":{"kind":"integer"}},{"id":"secret","type":{"kind":"text"},"markings":["pii.secret"]}]}]"#;
const IFC_DEFS_JSON: &str = r#"[{"name":"ifc.Record","properties":[{"id":"name","type":{"kind":"text"}},{"id":"secret","type":{"kind":"text"},"markings":["restricted.secret"],"constraints":{"nullable":true}}]},{"name":"ifc.SecretRecord","extends":"ifc.Record","properties":[],"markings":["restricted.secret"]}]"#;
const IFC_ARTS_JSON: &str = r#"[{"irVersion":"0.1","artifactId":"ifc.Record.entity","kind":"entity","namespace":"ifc","name":"ifc.Record.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"ifc.Record","properties":[{"id":"name","type":{"kind":"text"}},{"id":"secret","type":{"kind":"text"},"markings":["restricted.secret"],"constraints":{"nullable":true}}]}}},{"irVersion":"0.1","artifactId":"ifc.SecretRecord.entity","kind":"entity","namespace":"ifc","name":"ifc.SecretRecord.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","objectType":{"name":"ifc.SecretRecord","extends":"ifc.Record","properties":[],"markings":["restricted.secret"]}}},{"irVersion":"0.1","artifactId":"ifc.markings.entity","kind":"entity","namespace":"ifc","name":"ifc.markings.entity","version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","markings":[{"id":"restricted.secret","label":"restricted.secret","severity":"critical","category":"restricted.secret","mask":{"kind":"redacted"}}]}}]"#;

pub(super) fn tmp(name: &str) -> VoprResult<(tempfile::TempDir, PathBuf)> {
    let dir = ok(tempfile::tempdir())?;
    let path = dir.path().join(name);
    Ok((dir, path))
}
fn canon(raw: &str) -> VoprResult<String> {
    let val: Value = ok(serde_json::from_str(raw))?;
    ok(String::from_utf8(ok(
        ok(RuntimeValue::from_json(val))?.canonical_json()
    )?))
}
pub(super) fn account_defs() -> VoprResult<Vec<ObjectTypeDef>> {
    let mut defs: Vec<ObjectTypeDef> = ok(serde_json::from_str(ACCOUNT_DEFS_JSON))?;
    defs.push(crate::common::action_call_type());
    Ok(defs)
}
pub(super) fn base_model() -> VoprResult<Model> {
    ok(Model::from_definitions(&account_defs()?, &[]))
}
pub(super) fn open_native(
    path: &Path,
    j: JournalMode,
    sync_full: bool,
) -> VoprResult<NativeEngine> {
    let opts = StoreOptions {
        journal_mode: j,
        cache_pages: Some(8),
        ..StoreOptions::default()
    };
    if sync_full {
        ok(NativeEngine::open(path, opts))
    } else {
        ok(NativeEngine::open_unsynced(path, opts))
    }
}
fn check_late_ack(cell: &Host) -> VoprResult {
    eq(
        "late outcome",
        &ok(cell.owner().read().outbox_prior_outcomes())?,
        &vec![("pay".to_owned(), vec![0])],
    )?;
    let ledger = ok(cell.owner().read().outbox_ledger("pay"))?.ok_or("missing outbox ledger")?;
    let prior = ledger
        .prior_generations()
        .get(&0)
        .and_then(GenerationRecord::outcome)
        .ok_or("missing late outcome")?;
    let expected = HashProfile::Norn1.hash_canonical_bytes(br#""late""#);
    eq(
        "prior result payload",
        &Some(prior.outcome_digest),
        &OutboxDigest::from_hex(&expected),
    )?;
    req("late success", prior.ok)
}

fn cmd_payload<T: Clone>(c: &Command<T>) -> T {
    c.payload.clone()
}
pub(super) fn open_cell<S: SqlEngine>(engine: S, model: Model) -> VoprResult<Host<S>> {
    let id = ok(CellId::try_from(
        "00000000000000000000000000000001".to_owned(),
    ))?;
    let st = ok(HostStore::from_engine_with_identity_source(
        engine,
        model,
        move |_| Ok(id.clone()),
    ))?;
    ok(SqliteCell::new(st, SCOPE, cmd_payload))
}
fn snap<S: SqlEngine>(cell: &Host<S>) -> VoprResult<(Dump, LedgerHead)> {
    Ok((
        ok(cell.owner().read().dump())?,
        ok(cell.owner().verified_head())?,
    ))
}
pub(super) fn acct_b(id: &str, ver: u64, bal: i64, secret: &str) -> VoprResult<Batch> {
    let values: BTreeMap<String, RuntimeValue> = ok(serde_json::from_value(
        json!({"id": id, "balance": bal, "secret": secret}),
    ))?;
    Ok(Batch {
        writes: vec![FactWrite {
            key: FactKey::new(ACCOUNT, id),
            expected: FactVersion(ver),
            mutation: FactMutation::Put { values },
        }],
        events: vec![json!("vopr.write")],
        ..Batch::empty()
    })
}
fn cmd(id: &str, g: u64, payload: &str) -> Command<String> {
    Command {
        id: CommandId(id.to_owned()),
        generation: Generation(g),
        idempotency_key: IdempotencyKey(format!("{id}-g{g}")),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: payload.to_owned(),
    }
}
fn expect_governed_rows(view: &GovernedReadView<'_>, expected: &[&str]) -> VoprResult {
    for id in ["r1", "r2"] {
        let visible = expected.contains(&id);
        eq(
            "point",
            &ok(view.object(IFC_OBJECT, id))?.is_some(),
            &visible,
        )?;
        eq("count", &ok(view.may_count(IFC_OBJECT, id, 1))?, &visible)?;
    }
    let check = |tag: &str, rows: &[DisclosedRow]| {
        let ids = rows.iter().map(DisclosedRow::id).collect::<Vec<_>>();
        eq(tag, ids.as_slice(), expected)
    };
    check("list", &ok(view.list(IFC_OBJECT, None, 10))?)?;
    check(
        "query",
        &ok(view.query(IFC_OBJECT, &BTreeMap::new(), None, 10))?,
    )?;
    check("export", ok(view.export(IFC_OBJECT, None, 10))?.rows())?;
    check("mirror", ok(view.mirror(IFC_OBJECT, None, 10))?.rows())
}

fn auth(s: &HostStore, critical: bool) -> CallerAuthority {
    let clearance = if critical {
        ClassificationLabel::new(
            ClassificationLevel::Critical,
            ["restricted.secret".to_owned()],
            true,
        )
    } else {
        ClassificationLabel::default()
    };
    let scope = BTreeSet::from([SCOPE.to_owned()]);
    let roles = [
        DisclosureRole::Read,
        DisclosureRole::Export,
        DisclosureRole::Mirror,
    ]
    .map(|r| (r, scope.clone()))
    .into();
    s.issue_caller_authority(AuthorityGrants {
        principal: "caller".to_owned(),
        clearance,
        roles,
        declassifications: BTreeSet::new(),
    })
}

impl Run<'_> {
    fn open_faulted(&self, p: &Path, f: &FaultSwitch, m: Model) -> VoprResult<FaultedCell> {
        open_cell(
            FaultEngine::new(open_native(p, self.j, self.sync_full)?, f.clone()),
            m,
        )
    }

    pub(super) fn storage_and_disk_full(&mut self) -> VoprResult {
        let (_dir, path) = tmp("storage.sqlite")?;
        let (model, faults) = (base_model()?, FaultSwitch::default());
        let mut cell = self.open_faulted(&path, &faults, model.clone())?;
        let mut oracle = Oracle::new(cmd_payload).with_types(account_defs()?);
        for id in ["left", "right"] {
            let b = acct_b(id, 0, 10, "seed")?;
            eq(
                "receipt",
                &ok(cell.commit(b.clone()))?,
                &ok(oracle.commit(b))?,
            )?;
            bump(&mut self.c.commits);
        }
        let before = snap(&cell)?;
        req(
            "conflict",
            matches!(
                cell.commit(acct_b("left", 0, 99, "bad")?),
                Err(norn_kernel::CommitError::Conflict { .. })
            ),
        )?;
        eq("conflict snap", &snap(&cell)?, &before)?;
        bump(&mut self.c.conflicts);
        let large = acct_b("left", 1, 50, &"f".repeat(65_536))?;
        faults.arm(EngineFault {
            kind: EngineFaultKind::DiskFull { max_pages: 1 },
            transaction: 0,
            at_statement: 0,
        });
        let res = cell.commit(large);
        req("SQLite full fault fired", faults.disarm())?;
        req(
            "disk full",
            matches!(res, Err(norn_kernel::CommitError::Host(_))),
        )?;
        bump(&mut self.c.disk_full_refusals);
        if self.sab == Sabotage::LeakRefusedWrite {
            ok(cell.commit(acct_b("left", 1, 50, "leak")?))?;
        }
        eq("disk rollback", &snap(&cell)?, &before)?;
        drop(cell);
        let mut cell = self.open_faulted(&path, &faults, model)?;
        bump(&mut self.c.reopens);
        eq("reopen", &snap(&cell)?, &before)?;
        let retry = acct_b("left", 1, 50, "recovered")?;
        eq(
            "retry",
            &ok(cell.commit(retry.clone()))?,
            &ok(oracle.commit(retry))?,
        )?;
        for id in ["left", "right"] {
            let key = FactKey::new(ACCOUNT, id);
            eq(
                "memory vs disk",
                &ok(cell.load(&key))?,
                &ok(oracle.load(&key))?,
            )?;
        }
        Ok(())
    }

    pub(super) fn stormy_clocks(&mut self) -> VoprResult {
        let (_dir, path) = tmp("clock.sqlite")?;
        let mut cell = open_cell(open_native(&path, self.j, self.sync_full)?, base_model()?)?;
        let base = u64::from(self.rng.pick(100)).saturating_add(10);
        cell.advance_to(LogicalTime::from_millis(base));
        let earlier = base.saturating_sub(5);
        if self.sab == Sabotage::LoseClock {
            drop(cell);
            cell = open_cell(open_native(&path, self.j, self.sync_full)?, base_model()?)?;
        }
        cell.advance_to(LogicalTime::from_millis(earlier));
        eq("clock floor", &cell.now().as_millis(), &base)?;
        bump(&mut self.c.clock_jumps);
        let due_a = base.saturating_add(10);
        let due_b = base.saturating_add(5);
        let sched = |id: &str, due: u64| {
            Effect::Schedule(Timer {
                id: TimerId(id.into()),
                due: LogicalTime::from_millis(due),
                payload: id.into(),
            })
        };
        ok(cell.commit(Batch {
            effects: vec![sched("a", due_a), sched("b", due_b)],
            ..Batch::empty()
        }))?;
        eq("not due", &ok(cell.clock())?, &None)?;
        cell.advance_to(LogicalTime::from_millis(due_b));
        let due = ok(cell.clock())?.ok_or_else(|| "due timer".to_owned())?;
        eq("next due", due.timer.id.0.as_str(), "b")
    }

    pub(super) fn hostile_outbox(&mut self) -> VoprResult {
        for late_first in [true, false] {
            self.ack_order(late_first)?;
        }
        Ok(())
    }

    fn ack_order(&mut self, late_first: bool) -> VoprResult {
        let (_dir, path) = tmp("outbox.sqlite")?;
        let mut cell = open_cell(open_native(&path, self.j, self.sync_full)?, base_model()?)?;
        let c0 = cmd("pay", 0, "p0");
        ok(cell.commit(Batch {
            effects: vec![Effect::Perform(c0.clone())],
            ..Batch::empty()
        }))?;
        req(
            "fresh claim",
            matches!(ok(cell.claim_perform())?, ClaimOutcome::Fresh(_)),
        )?;
        ok(cell.reconcile_outbox(
            &c0.id,
            c0.generation,
            ReconciliationDecision::AuthorizeReissue { next_generation: 1 },
            None,
        ))?;
        let c1 = cmd("pay", 1, "p1");
        ok(cell.commit(Batch {
            effects: vec![Effect::Perform(c1.clone())],
            ..Batch::empty()
        }))?;
        eq(
            "fresh claim g1",
            &ok(cell.claim_perform())?,
            &ClaimOutcome::Fresh(c1.clone()),
        )?;
        drop(cell);
        let mut cell = open_cell(open_native(&path, self.j, self.sync_full)?, base_model()?)?;
        eq(
            "retry dispatch",
            &ok(cell.claim_perform())?,
            &ClaimOutcome::OutcomeUnknown(c1.clone()),
        )?;
        let routed = if self.sab == Sabotage::RetagStaleAck {
            &c1
        } else {
            &c0
        };
        let mut replies = [(routed, "late", false), (&c1, "ok", true)];
        if !late_first {
            replies.reverse();
        }
        for (command, input, active) in replies {
            eq(
                if active { "active ACK" } else { "stale ACK" },
                &ok(cell.complete_perform(command, input.into()))?.is_some(),
                &active,
            )?;
        }
        bump(&mut self.c.outbox_stale_acks);
        let settled = ok(cell.owner().image())?;
        eq(
            "duplicate late ACK",
            &ok(cell.complete_perform(&c0, "late".into()))?,
            &None,
        )?;
        eq("late duplicate image", &ok(cell.owner().image())?, &settled)?;
        eq(
            "duplicate ACK",
            &ok(cell.complete_perform(&c1, "ok".into()))?,
            &None,
        )?;
        eq("duplicate ACK state", &ok(cell.owner().image())?, &settled)?;
        let divergent = cell.complete_perform(&c1, "different".into());
        req(
            &format!("conflicting ACK: {divergent:?}"),
            matches!(divergent, Err(CellError::OutboxLedgerRefused {
                command_id, generation: 1, refusal: OutboxLedgerRefusal::OutcomeDiverged,
            }) if command_id == "pay"),
        )?;
        eq("rejected ACK state", &ok(cell.owner().image())?, &settled)?;
        drop(cell);
        let mut cell = open_cell(open_native(&path, self.j, self.sync_full)?, base_model()?)?;
        eq("unique outcome", &ok(cell.executions())?, &1)?;
        check_late_ack(&cell)?;
        eq(
            "recorded result",
            &ok(cell.claim_perform())?,
            &ClaimOutcome::Recorded {
                command: c1.clone(),
                performed: norn_kernel::Performed {
                    command: c1.id,
                    generation: c1.generation,
                    input: "ok".into(),
                },
            },
        )
    }

    pub(super) fn check_governed_disclosure(&mut self) -> VoprResult {
        let mut defs = norn_cell::kernel_record_types();
        let extra: Vec<ObjectTypeDef> = ok(serde_json::from_str(IFC_DEFS_JSON))?;
        defs.extend(extra);
        let model = ok(Model::from_definitions(&defs, &[]))?;
        let physical_table = model
            .schema()
            .object_table(IFC_OBJECT)
            .ok_or_else(|| "fact table unavailable".to_owned())?;
        let column = physical_table
            .columns
            .iter()
            .find(|c| c.property.as_str() == "name")
            .and_then(|c| c.column.as_deref())
            .ok_or_else(|| "name column unavailable".to_owned())?;
        let update = format!(
            "UPDATE {} SET {} = ?1 WHERE {ID_COLUMN} = ?2 AND {WORLD_COLUMN} = ?3",
            quote_identifier(&physical_table.table),
            quote_identifier(column)
        );
        let (_dir, path) = tmp("ifc.sqlite")?;
        let mut cell = open_cell(open_native(&path, self.j, self.sync_full)?, model.clone())?;
        let input = install_input(canon(IFC_ARTS_JSON)?, "ifc".into(), json!({}), 1);
        ok(cell.install_definitions(model, input, Some(0)))?;
        let vals: BTreeMap<String, RuntimeValue> = ok(serde_json::from_value(
            json!({"name": "v", "secret": "top"}),
        ))?;
        let public_vals: BTreeMap<String, RuntimeValue> =
            ok(serde_json::from_value(json!({"name": "other"})))?;
        ok(cell.commit(Batch {
            writes: vec![
                FactWrite {
                    key: FactKey::new(IFC_OBJECT, "r1"),
                    expected: FactVersion::ABSENT,
                    mutation: FactMutation::Put { values: vals },
                },
                FactWrite {
                    key: FactKey::new(IFC_OBJECT, "r2"),
                    expected: FactVersion::ABSENT,
                    mutation: FactMutation::Put {
                        values: public_vals,
                    },
                },
            ],
            ..Batch::empty()
        }))?;
        let low = auth(cell.owner(), false);
        let view = cell.store().read(&low);
        let row = ok(view.object(IFC_OBJECT, "r1"))?.ok_or_else(|| "visible".to_owned())?;
        req("redacted", !row.row().fields().contains_key("secret"))?;
        eq(
            "concealed missing",
            &view.object("ifc.SecretRecord", "none"),
            &Ok(None),
        )?;
        let high = auth(cell.owner(), true);
        let high_view = cell.store().read(&high);
        let hrow = ok(high_view.object(IFC_OBJECT, "r1"))?.ok_or_else(|| "high".to_owned())?;
        req(
            "high sees secret",
            hrow.row().fields().contains_key("secret"),
        )?;
        expect_governed_rows(&view, &["r1", "r2"])?;
        let corruptor = ok(open_native(&path, self.j, self.sync_full))?;
        ok(corruptor.execute(
            &update,
            &[
                SqlValue::Text("changed".to_owned()),
                SqlValue::Text("r1".to_owned()),
                SqlValue::Text(norn_cell::MAIN_WORLD.to_owned()),
            ],
        ))?;
        drop(corruptor);
        expect_governed_rows(&view, &["r2"])?;
        expect_governed_rows(&high_view, &["r2"])?;
        let bad = cell.owner().issue_caller_authority(AuthorityGrants {
            principal: "none".into(),
            clearance: ClassificationLabel::default(),
            roles: BTreeMap::new(),
            declassifications: BTreeSet::new(),
        });
        eq(
            "unauth",
            &cell.store().read(&bad).object(IFC_OBJECT, "r1"),
            &Err(DisclosureError::Unavailable),
        )?;
        bump(&mut self.c.disclosure_refusals);
        Ok(())
    }

    pub(super) fn check_poison_and_isolation(&mut self) -> VoprResult {
        let (_d1, p1) = tmp("a.sqlite")?;
        let (_d2, p2) = tmp("b.sqlite")?;
        let faults = FaultSwitch::default();
        let mut victim = self.open_faulted(&p1, &faults, base_model()?)?;
        let mut sibling = open_cell(open_native(&p2, self.j, self.sync_full)?, base_model()?)?;
        ok(victim.commit(acct_b("shared", 0, 5, "a")?))?;
        ok(sibling.commit(acct_b("shared", 0, 7, "b")?))?;
        let victim_before = snap(&victim)?;
        let sibling_before = snap(&sibling)?;
        faults.arm(EngineFault {
            kind: EngineFaultKind::Crash,
            transaction: 0,
            at_statement: u32::MAX,
        });
        let result = victim.commit(acct_b("shared", 1, 25, "lost")?);
        req(
            "victim interrupted",
            faults.disarm() && matches!(result, Err(norn_kernel::CommitError::Host(_))),
        )?;
        req(
            "crashed handle refused",
            victim.load(&FactKey::new(ACCOUNT, "shared")).is_err(),
        )?;
        if self.sab == Sabotage::WriteSibling {
            ok(sibling.commit(acct_b("shared", 1, 25, "lost")?))?;
        }
        eq("idle", &snap(&sibling)?, &sibling_before)?;
        ok(sibling.commit(acct_b("shared", 1, 8, "live")?))?;
        let sibling_after = snap(&sibling)?;
        drop(victim);
        let mut reopened = self.open_faulted(&p1, &faults, base_model()?)?;
        eq("isolated rollback", &snap(&reopened)?, &victim_before)?;
        ok(reopened.commit(acct_b("shared", 1, 6, "recovered")?))?;
        eq("isolated recovery", &snap(&sibling)?, &sibling_after)
    }

    pub(super) fn native_callback_refinement(&mut self) -> VoprResult {
        let (_d1, p1) = tmp("nat.sqlite")?;
        let (_d2, p2) = tmp("callback.sqlite")?;
        let m = base_model()?;
        let mut nat = open_cell(open_native(&p1, self.j, self.sync_full)?, m.clone())?;
        let faults = FaultSwitch::default();
        let db = open_native(&p2, self.j, self.sync_full)?;
        ok(db.admitted())?;
        let storage = CallbackStorageEmulator::new(db).with_faults(faults.clone());
        let engine = FaultEngine::new(CallbackEngine::new(storage), faults.clone());
        let mut callback = open_cell(engine, m)?;
        for (i, bal) in [(0_u64, 10_i64), (1, 20), (2, 30)] {
            let b = acct_b("a", i, bal, "s")?;
            if i == 1 {
                let before = snap(&callback)?;
                faults.arm(EngineFault {
                    kind: EngineFaultKind::Commit,
                    transaction: 0,
                    at_statement: 0,
                });
                let refused = callback.commit(b.clone());
                req("callback COMMIT fired", faults.disarm())?;
                req(
                    "callback COMMIT refused",
                    matches!(refused, Err(norn_kernel::CommitError::Host(_))),
                )?;
                eq("callback rollback", &snap(&callback)?, &before)?;
                bump(&mut self.c.callback_refusals);
            }
            eq(
                "native vs callback",
                &ok(nat.commit(b.clone()))?.seq,
                &ok(callback.commit(b))?.seq,
            )?;
        }
        eq("native vs callback dump", &snap(&nat)?, &snap(&callback)?)
    }
}
