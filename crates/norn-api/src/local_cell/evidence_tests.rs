use super::{
    LocalCell, ScopeQuery, TestResult, actor, call_in, open_cell_at, rerr, roles_in, scope_query,
};
use crate::clock::ManualClock;
use crate::local_cell::evidence::{Evidence, OriginalBinding as B, OriginalReceipt, RunPolicy};
use crate::source_acl::SourceAclMirror;
use hegel::generators as gs;
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_checker::completeness::{
    AccessExpectation, ClientComparison, ClientExercise, ClientOutcome, ClientSurface,
    ParityVerdict, compare_clients,
};
use norn_ir::completeness::{Grade, Origin, Reason, Report, Verdict};
use std::{collections::BTreeSet, sync::Arc};

const TRANSFER: &str = "supply.Transfer";
const REQ: &str = "supply.transfer.request";
const REL: &str = "supply.transfer.release";
const UNOBS: &str = "ledger.TaxCode";
const PACK: &str = include_str!("../../../norn-cell/tests/fixtures/governed-create.json");
const BASE_POLICY: &str = include_str!("../../../../fixtures/completeness/patch.json");
const ACL_MAP: &str = r#"{"connectorId":"fixture","sourceSystem":"fixture","dataset":"fixture","freshnessTtlMs":60000,"sourceObjectIdField":"id","aclVersionField":"version","syncedAtField":"syncedAt","bindings":[]}"#;

struct Case {
    ids: [String; 3],
    masks: [u8; 2],
    modes: [u8; 3],
    tr: [String; 2],
    sku: String,
    qty: i64,
    replays: u8,
    released: bool,
    mut_kind: u8,
}

fn policy_for(run_ref: &str, custodian: Option<&str>, deadline: u64) -> TestResult<RunPolicy> {
    let mut p: RunPolicy = serde_json::from_str(BASE_POLICY)?;
    p.run_ref = run_ref.into();
    p.independent_effect_actor = custodian.map(str::to_owned);
    p.assertion.trigger = REQ.into();
    p.assertion.effect = REL.into();
    p.assertion.sources = BTreeSet::from([TRANSFER.into()]);
    p.assertion.deadline_commit = deadline;
    p.binding.implementation_ids = BTreeSet::from([REQ.into(), REL.into()]);
    p.binding.path_refs = BTreeSet::from([format!("{REQ}/{REL}")]);
    Ok(p)
}

fn check_admission(cell: &LocalCell, c: &Case, policy: &RunPolicy) {
    let [sm, wm, _] = c.modes;
    let sq = match sm {
        0 => scope_query(),
        1 => ScopeQuery {
            org_id: Some("org_foreign".into()),
            ..scope_query()
        },
        _ => ScopeQuery::default(),
    };
    let all = ["viewer", "member", "admin", "warehouse"];
    let [ar, wr] = c.masks.map(|m| roles_in(m, &all));
    let act = actor(&c.ids[0], &ar);
    let mut pol = policy.clone();
    let wit = match wm {
        0 => Some(actor(&c.ids[1], &wr)),
        1 => None,
        2 => {
            pol.independent_effect_actor = Some(c.ids[0].clone());
            Some(act.clone())
        }
        _ => Some(actor(&c.ids[2], &wr)),
    };
    let full = |m: u8| (m & 4) != 0 && (m & 8) != 0;
    let ok = sm == 0 && wm == 0 && full(c.masks[0]) && full(c.masks[1]);
    let got = cell.evidence_with_witness(&sq, &act, &pol, wit.as_ref());
    assert_eq!(got.is_some(), ok);
}

fn check_finding(
    rep: &Report,
    wref: &str,
    trig: &OriginalReceipt,
    eff: Option<&OriginalReceipt>,
    out: (Verdict, Reason),
) -> TestResult {
    let tf = trig.facts.first().ok_or("tf")?;
    let hit = rep
        .findings
        .iter()
        .find(|f| f.trigger_ref.as_deref() == Some(tf.evidence_ref.as_str()))
        .ok_or("finding")?;
    assert_eq!((hit.verdict, hit.reason), out);
    let mut want = BTreeSet::new();
    for r in std::iter::once(trig).chain(eff) {
        let f = r.facts.first().ok_or("v")?;
        want.insert((r.commit_ref.as_str(), Grade::Sampled, Origin::Synthetic));
        want.insert((f.evidence_ref.as_str(), Grade::Sampled, Origin::Synthetic));
    }
    if matches!(out.0, Verdict::Satisfied | Verdict::ProvenAbsence) {
        want.insert((wref, Grade::Structural, Origin::Synthetic));
    }
    let citations = hit
        .evidence
        .iter()
        .map(|x| (x.reference.as_str(), x.grade, x.origin));
    assert_eq!(citations.collect::<BTreeSet<_>>(), want);
    Ok(())
}

fn check_oracle(
    run: &Evidence<'_>,
    c: &Case,
    (oa, ob, ra): (&OriginalReceipt, &OriginalReceipt, Option<&OriginalReceipt>),
) -> TestResult {
    use ClientSurface::{Cli, Hosted, Native, Web};
    use ParityVerdict::{Match, Unknown};
    use Reason::{CompleteWindow as Cw, IncompleteWindow as Iw, KeyMismatch as Km};
    use Reason::{Matched, UnlinkedEffect as Ue};
    use Verdict::{
        Counterexample as Ce, MissingEvidence as Me, ProvenAbsence as Pa, Satisfied as Sat,
    };
    let (fa, fb) = (oa.facts.first().ok_or("fa")?, ob.facts.first().ok_or("fb")?);
    let b = B::new;
    let (ba, bb) = (b(REQ, "req-a", fa, None), b(REQ, "req-b", fb, None));
    for invalid in [b(REQ, "req-a", fb, None), b(REQ, "req-a", fa, Some(fb))] {
        assert!(run.original_batch(&[invalid]).is_none());
    }
    let absent = Some((Pa, Cw));
    let (binds, win, ea, eb) = if let Some(rel) = ra {
        let rf = rel.facts.first().ok_or("rf")?;
        let (ed, un) = (b(REL, "rel-a", rf, Some(fa)), b(REL, "rel-a", rf, None));
        assert!(run.original_batch(&[ba, bb, ed, un]).is_none());
        match c.mut_kind {
            0 => (vec![ba, bb, ed, ed], true, (Sat, Matched, true), absent),
            1 => (vec![ba, ed], false, (Me, Iw, true), None),
            2 => (vec![ba, bb, un], false, (Me, Ue, false), Some((Me, Ue))),
            _ => {
                let x = b(REL, "rel-a", rf, Some(fb));
                (vec![ba, bb, x], true, (Pa, Cw, false), Some((Ce, Km)))
            }
        }
    } else if matches!(c.mut_kind, 0 | 2) {
        (vec![ba, bb], true, (Pa, Cw, false), absent)
    } else {
        (vec![ba], false, (Me, Ue, false), None)
    };
    let probe = run.original_probe(&binds).ok_or("probe")?;
    let mut batch = run.original_batch(&binds).ok_or("batch")?;
    let wire = serde_json::to_string(&batch)?;
    assert_eq!(batch.window.is_some(), win);
    assert!(!wire.contains(&c.tr[0]) && !wire.contains(&c.sku) && !wire.contains(&c.ids[0]));
    batch.observations.reverse();
    let native = ClientExercise {
        surface: ClientSurface::Native,
        expected_access: AccessExpectation::Allowed,
        outcome: ClientOutcome::Evidence(vec![batch]),
    };
    let input = ClientComparison {
        probe,
        policy: None,
        exercises: vec![native],
    };
    let report = compare_clients(&input)?;
    println!("CAPTURED_BATCH={}", serde_json::to_string(&(&input, &report))?);
    let actual = report.clients.iter().map(|c| (c.surface, c.verdict));
    let expected = [Cli, Hosted, Web, Native]
        .into_iter()
        .zip([Unknown, Unknown, Unknown, Match]);
    assert!(actual.eq(expected));
    let rep = report.reference;
    assert_eq!(rep.origin, Origin::Synthetic);
    assert_eq!(rep.findings.len(), if eb.is_some() { 2 } else { 1 });
    let wref = &input.probe.pins.window_ref;
    check_finding(&rep, wref, oa, ra.filter(|_| ea.2), (ea.0, ea.1))?;
    if let Some(o) = eb {
        check_finding(&rep, wref, ob, ra.filter(|_| o == (Ce, Km)), o)?;
    }
    Ok(())
}

fn check_tamper(
    cell: &LocalCell,
    db_path: &std::path::Path,
    mirror: &SourceAclMirror,
    (run, unobs): (&Evidence<'_>, &Evidence<'_>),
    (req, wit, ob_seq, deadline): (&super::LocalActor, &super::LocalActor, u64, u64),
) -> TestResult {
    let db = NativeEngine::open(db_path, norn_cell::StoreOptions::default())?;
    let sql = "DELETE FROM _norn_fact_values WHERE object_type=?1 AND version=1";
    db.execute(sql, &[TRANSFER.into()])?;
    assert!(run.original(REQ, "req-a").is_none());
    db.execute(
        "DELETE FROM _norn_receipt WHERE commit_seq=?1",
        &[i64::try_from(ob_seq)?.into()],
    )?;
    assert!(
        unobs.original_batch(&[]).ok_or("u")?.window.is_none() && run.original_batch(&[]).is_some()
    );
    mirror
        .govern(TRANSFER, &serde_json::from_str(ACL_MAP)?)
        .map_err(rerr)?;
    assert!(run.original_batch(&[]).is_none() && unobs.original_batch(&[]).is_some());
    let fresh = policy_for(
        "after-acl",
        Some(&wit.user_id),
        deadline.checked_add(1).ok_or("n")?,
    )?;
    assert!(
        cell.evidence_with_witness(&scope_query(), req, &fresh, Some(wit))
            .is_none()
    );
    Ok(())
}

fn check_property(c: &Case) -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("evidence.db");
    let docs: Vec<serde_json::Value> = serde_json::from_str(PACK)?;
    let mut cell = open_cell_at(Some(&db_path), &docs)?;
    let mirror = Arc::new(SourceAclMirror::new(Arc::new(ManualClock::at(0))));
    cell.host.source_acl = Some(Arc::clone(&mirror));
    let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
    let commits = 2_u64.checked_add(u64::from(c.released)).ok_or("c")?;
    let deadline = head.checked_add(commits).ok_or("d")?;
    let policy = policy_for("run-1", Some(&c.ids[1]), deadline)?;
    check_admission(&cell, c, &policy);
    let sq = scope_query();
    let [req, wit, oth] = c
        .ids
        .each_ref()
        .map(|id| actor(id, &["admin", "warehouse"]));
    let open = |a, p| cell.evidence_with_witness(&sq, a, p, Some(&wit));
    let run = open(&req, &policy).ok_or("run")?;
    let wrong = open(&oth, &policy).ok_or("wrong actor")?;
    assert_eq!(run.first_commit(), head.checked_add(1).ok_or("f")?);
    assert!(!run.definition_revision().is_empty() && run.scope_ref() == wrong.scope_ref());
    assert_ne!(run.run_ref(), wrong.run_ref());
    let mut alt = policy.clone();
    match c.modes[2] {
        0 => alt.run_ref.push('2'),
        1 => alt.profile_revision.push('2'),
        _ => alt.binding_revision.push('2'),
    }
    assert_ne!(open(&req, &alt).ok_or("alt")?.run_ref(), run.run_ref());
    let solo_p = policy_for("solo", None, deadline)?;
    let solo = cell.evidence(&sq, &req, &solo_p).ok_or("solo")?;
    let mut empty_p = solo_p;
    empty_p.assertion.sources = BTreeSet::from([UNOBS.into()]);
    let unobs = cell.evidence(&sq, &req, &empty_p).ok_or("unobs")?;
    assert!(unobs.original_batch(&[]).ok_or("e")?.window.is_none());
    assert!(run.original(REQ, "req-a").is_none());
    let req_in =
        |id: &str| serde_json::json!({"transfer_id": id, "sku": &c.sku, "quantity": c.qty});
    call_in(&cell, &req, REQ, "req-a", req_in(&c.tr[0])).map_err(rerr)?;
    let oa = run.original(REQ, "req-a").ok_or("oa")?;
    assert_eq!(
        (oa.facts.len(), oa.links.len(), oa.version_refs().len()),
        (1, 0, 1)
    );
    let late = open(&req, &policy).ok_or("late")?;
    for peer in [&wrong, &late, &unobs] {
        assert!(peer.original(REQ, "req-a").is_none());
    }
    assert!(run.original(REL, "req-a").is_none());
    let read = run.read_ref(TRANSFER, &c.tr[0]).ok_or("read")?;
    assert_ne!(read, wrong.read_ref(TRANSFER, &c.tr[0]).ok_or("wr")?);
    assert!(oa.commit_ref != read && run.read_ref(TRANSFER, "missing").is_none());
    assert!(run.read_ref(UNOBS, &c.tr[0]).is_none());
    for _ in 0..c.replays {
        call_in(&cell, &req, REQ, "req-a", req_in(&c.tr[0])).map_err(rerr)?;
        assert_eq!(run.original(REQ, "req-a").as_ref(), Some(&oa));
    }
    call_in(&cell, &req, REQ, "req-b", req_in(&c.tr[1])).map_err(rerr)?;
    let ob = run.original(REQ, "req-b").ok_or("ob")?;
    let ra = if c.released {
        let body =
            serde_json::json!({"input": {"transfer_id": &c.tr[0]}, "idempotencyKey": "self-rel"})
                .to_string();
        let (denied, cite) = run.observe_action(REL, &body, 0);
        assert_eq!(denied.err().ok_or("denied")?.status, 403);
        assert!(cite.is_none() && run.original(REL, "self-rel").is_none());
        let rel_in = serde_json::json!({"transfer_id": &c.tr[0]});
        call_in(&cell, &wit, REL, "rel-a", rel_in.clone()).map_err(rerr)?;
        let r = run.original(REL, "rel-a").ok_or("ra")?;
        assert_eq!(r.facts.first().ok_or("rf")?.version, 2);
        assert!(oa.actor_ref != r.actor_ref && solo.original(REL, "rel-a").is_none());
        for _ in 0..c.replays {
            call_in(&cell, &wit, REL, "rel-a", rel_in.clone()).map_err(rerr)?;
            assert_eq!(run.original(REL, "rel-a").as_ref(), Some(&r));
        }
        Some(r)
    } else {
        None
    };
    assert!(
        open(&req, &policy).is_none() && unobs.original_batch(&[]).ok_or("c")?.window.is_some()
    );
    check_oracle(&run, c, (&oa, &ob, ra.as_ref()))?;
    check_tamper(
        &cell,
        &db_path,
        &mirror,
        (&run, &unobs),
        (&req, &wit, ob.commit_seq, deadline),
    )
}

#[hegel::test(crate::hegel_cases(8))]
fn native_evidence_enforces_authority_witness_idempotency_and_window_oracle(tc: hegel::TestCase) {
    let id = |p| tc.draw(gs::from_regex(format!("{p}-[a-z]{{3,8}}").as_str()));
    let tr = |p| tc.draw(gs::from_regex(format!("{p}-[a-z0-9]{{3,8}}").as_str()));
    let u = |hi| tc.draw(crate::ints::<u8>(0, hi));
    let c = Case {
        ids: [id("req"), id("wit"), id("oth")],
        masks: [u(15), u(15)],
        modes: [u(2), u(3), u(2)],
        tr: [tr("tr-a"), tr("tr-b")],
        sku: tr("sku"),
        qty: tc.draw(crate::ints::<i64>(1, 500)),
        replays: tc.draw(crate::ints::<u8>(1, 2)),
        released: tc.draw(gs::booleans()),
        mut_kind: u(3),
    };
    check_property(&c).expect("native evidence oracle");
}
