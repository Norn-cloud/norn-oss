use super::*;
use crate::local_cell::evidence::{Evidence, OriginalBinding as Binding, RunPolicy};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_checker::completeness::compare;
use norn_ir::completeness::{Grade::*, Origin::Synthetic, Reason::*, Verdict::*};

#[test]
fn original_versions_and_independent_decisions() -> TestResult {
    let dir = tempfile::tempdir()?;
    let who = actor("reader", &["admin", "member"]);
    let sq = scope_query();
    let mut pins: RunPolicy =
        serde_json::from_str(include_str!("../../../../fixtures/completeness/patch.json"))?;
    let docs = raw_docs(&lineage_documents("evidence", true)?)?;
    for (name, twice) in [("one", false), ("two", true)] {
        let path = dir.path().join(name);
        let cell = open_scoped_file(&path, &docs)?;
        let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
        pins.run_ref = name.into();
        pins.assertion.deadline_commit =
            head.checked_add(4 + u64::from(twice)).ok_or("deadline")?;
        for role in ["member", "admin"] {
            let single = actor("reader", &[role]);
            assert!(cell.evidence(&sq, &single, &pins).is_none());
        }
        check_run(&cell, &path, &pins, twice)?;
    }
    let mut pins: RunPolicy = serde_json::from_str(include_str!(
        "../../../../fixtures/completeness/owned-lines.json"
    ))?;
    let template =
        serde_json::to_string(&crate::actions::tests::rows_docs())?.replace("label", "unit");
    let confirm = pins.assertion.trigger.as_str();
    let reserve = pins.assertion.effect.as_str();
    let mut docs: Vec<Value> = serde_json::from_str(&template.replace("test.order.edit", confirm))?;
    let stock = template
        .replace("Order", "Reservation")
        .replace("test.order.edit", reserve);
    docs.extend(serde_json::from_str::<Vec<Value>>(&stock)?);
    let docs = raw_docs(&docs)?;
    let cell = crate::local_cell::ScenarioCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &packs(&docs),
    )
    .map_err(rerr)?;
    let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
    pins.assertion.deadline_commit = head.checked_add(2).ok_or("deadline")?;
    let mut foreign = scope_query();
    foreign.org_id = Some("foreign".into());
    let denied = actor("reader", &["member"]);
    assert!(cell.evidence(&foreign, &who, &pins).is_none());
    assert!(cell.evidence(&sq, &denied, &pins).is_none());
    let run = cell.evidence(&sq, &who, &pins).ok_or("order")?;
    let rows = ["line-a","line-b"].map(|id| json!({"collection":"lines","op":"add","rowId":id,"expectedVersion":"0","values":{"unit":"each","quantity":2}}));
    let input = json!({"parentId":"private-order","parentValues":{"title":"First"},"parentVersion":"0","rowOps":rows});
    for action in [confirm, reserve, reserve] {
        call_in(&cell, &who, action, "new", input.clone()).map_err(rerr)?;
    }
    let order = run.original(confirm, "new").ok_or("order")?;
    let stock = run.original(reserve, "new").ok_or("reservation")?;
    let line = |id: &str| RuntimeValue::String(id.into());
    let [a, b] =
        ["line-a", "line-b"].map(|id| run.select_row(&order, "line", &line(id)).ok_or("order"));
    let [x, y] =
        ["line-a", "line-b"].map(|id| run.select_row(&stock, "line", &line(id)).ok_or("stock"));
    let (a, b, x, y) = (a?, b?, x?, y?);
    assert!(run.select_row(&order, "unit", &line("each")).is_none());
    let start = |fact| Binding::new(confirm, "new", fact, None);
    let end = |fact, trigger| Binding::new(reserve, "new", fact, trigger);
    let (first, second, effect, last) = (start(a), start(b), end(x, Some(a)), end(y, Some(b)));
    let (left, right) = (end(x, Some(b)), end(y, Some(a)));
    for (bindings, expected) in [
        (vec![last, second, first, effect, effect], Satisfied),
        (vec![second, first, effect], MissingEvidence),
        (vec![first, second, effect, end(y, None)], MissingEvidence),
        (vec![first, second, left, right], Counterexample),
    ] {
        let probe = run.original_probe(&bindings).ok_or("projection")?;
        let batch = probe.evidence.first().ok_or("batch")?;
        assert_eq!(batch.window.is_some(), expected != MissingEvidence);
        for event in &batch.observations {
            assert_eq!(event.version_refs.len(), 3);
            assert!(event.version_refs.contains(&event.instance_ref));
        }
        assert!(!serde_json::to_string(&batch)?.contains("private-order"));
        let report = compare(&probe)?;
        assert_eq!((report.origin, report.findings.len()), (Synthetic, 2));
        for f in report.findings {
            assert_eq!(f.verdict, expected);
        }
    }
    seed_approval_gate(&cell, "gate.edit", confirm)?;
    assert!(run.original(confirm, "new").is_none());
    Ok(())
}
fn check_run(cell: &LocalCell, path: &Path, pins: &RunPolicy, twice: bool) -> TestResult {
    let who = &actor("reader", &["admin", "member"]);
    let sq = scope_query();
    let start = |a: &LocalActor| cell.evidence(&sq, a, pins);
    let run = start(who).ok_or("run")?;
    let wrong = start(&actor("other", &["admin", "member"])).ok_or("other")?;
    assert_eq!(run.scope_ref(), wrong.scope_ref());
    assert_ne!(run.run_ref(), wrong.run_ref());
    let mut empty = pins.clone();
    empty.assertion.sources = BTreeSet::from(["demo.Other".into()]);
    let unobserved = cell.evidence(&sq, who, &empty).ok_or("empty")?;
    assert!(cell.evidence(&ScopeQuery::default(), who, pins).is_none());
    let [mut name, mut profile, mut binding] = [pins.clone(), pins.clone(), pins.clone()];
    name.run_ref.push('2');
    profile.profile_revision.push('2');
    binding.binding_revision.push('2');
    for changed in [name, profile, binding] {
        let alternate = cell.evidence(&sq, who, &changed).ok_or("alternate")?;
        assert_ne!(alternate.run_ref(), run.run_ref());
    }
    let invoke = |op, input| call_in(cell, who, &format!("demo.{op}"), op, input).map_err(rerr);
    let input = json!({"item_id":"person","active":true,"email":"private"});
    let seed = || invoke("seed", input.clone());
    assert!(run.original("demo.seed", "seed").is_none());
    seed()?;
    let original = run.original("demo.seed", "seed").ok_or("original")?;
    let late = start(who).ok_or("late")?;
    for candidate in [&wrong, &late, &unobserved] {
        assert!(candidate.original("demo.seed", "seed").is_none());
    }
    assert!(run.original("demo.link", "seed").is_none());
    let read = run.read_ref("demo.Item", "person").ok_or("read")?;
    assert!(run.read_ref("demo.Item", "missing").is_none());
    assert_ne!(original.commit_ref, read);
    let empty_batch = || unobserved.original_batch(&[]).ok_or("empty");
    assert!(empty_batch()?.window.is_none());
    let other = json!({"item_id":"other","active":true,"email":"other"});
    call_in(cell, who, "demo.seed", "second", other).map_err(rerr)?;
    let child = json!({"item_id":"child","active":true,"parent_id":"person"});
    invoke("link", child)?;
    let linked = run.original("demo.link", "link").ok_or("link")?;
    assert_eq!((linked.links.len(), linked.facts.len()), (1, 1));
    if twice {
        let first = json!({"item_id":"person","active":true});
        call_in(cell, who, "demo.patch", "first", first).map_err(rerr)?;
    }
    for _ in 0..2 {
        invoke("patch", json!({"item_id":"person","active":false}))?;
    }
    seed()?;
    assert_eq!(run.original("demo.seed", "seed").as_ref(), Some(&original));
    let body = r#"{"input":{"item_id":"person","active":false},"idempotencyKey":"again"}"#;
    for index in [0, 1] {
        let (result, refusal) = run.observe_action("demo.patch", body, index);
        assert_eq!(result.err().ok_or("refused")?.status, 422);
        assert_eq!(refusal.is_some(), index == 0);
        assert_ne!(refusal.as_ref(), Some(&read));
    }
    assert!(run.original("demo.patch", "again").is_none());
    compare_history(&run, twice)?;
    assert!(start(who).is_none());
    assert!(empty_batch()?.window.is_some());
    let db = NativeEngine::open(path, norn_cell::StoreOptions::default())?;
    let sql = "DELETE FROM _norn_fact_values WHERE object_type='demo.Item' AND version=1";
    db.execute(sql, &[])?;
    assert!(run.original("demo.seed", "seed").is_none());
    let gap = linked.commit_seq;
    let sql = format!("DELETE FROM _norn_receipt WHERE commit_seq = {gap}");
    db.execute(&sql, &[])?;
    assert!(empty_batch()?.window.is_none());
    Ok(())
}
fn compare_history(run: &Evidence<'_>, twice: bool) -> TestResult {
    let original = run.original("demo.seed", "seed").ok_or("seed")?;
    let second = run.original("demo.seed", "second").ok_or("second")?;
    let linked = run.original("demo.link", "link").ok_or("link")?;
    let update = run.original("demo.patch", "patch").ok_or("patch")?;
    let seed_fact = original.facts.first().ok_or("seed")?;
    let link_fact = linked.facts.first().ok_or("link")?;
    let patch_fact = update.facts.first().ok_or("patch")?;
    let seed = Binding::new("demo.seed", "seed", seed_fact, None);
    let link = Binding::new("demo.link", "link", link_fact, None);
    let patch = |fact, trigger| Binding::new("demo.patch", "patch", fact, trigger);
    let (edit, unbound) = (patch(patch_fact, Some(seed_fact)), patch(patch_fact, None));
    assert!(run.original_batch(&[seed, link, edit, unbound]).is_none());
    let forged = patch(link_fact, Some(seed_fact));
    assert!(run.original_batch(&[forged]).is_none());
    let other_fact = second.facts.first().ok_or("other")?;
    let other = Binding::new("demo.seed", "second", other_fact, None);
    let first = run.original("demo.patch", "first");
    assert_eq!(first.is_some(), twice);
    let mut all = vec![seed, other, edit, edit, link];
    if let Some(f) = &first {
        let fact = f.facts.first().ok_or("first")?;
        all.push(Binding::new("demo.patch", "first", fact, Some(seed_fact)));
    }
    assert_eq!(patch_fact.version, if twice { 3 } else { 2 });
    let wrong = patch(patch_fact, Some(link_fact));
    for (case, bindings) in [
        ("full", all),
        ("partial", vec![seed, other, edit]),
        ("wrong", vec![seed, other, link, wrong]),
        ("severed", vec![seed, other, link, unbound]),
    ] {
        if twice && case != "full" {
            continue;
        }
        let mut probe = run.original_probe(&bindings).ok_or("projection")?;
        let report = compare(&probe)?;
        let batch = probe.evidence.first_mut().ok_or("batch")?;
        assert_eq!(batch.window.is_some(), case == "full");
        batch.observations.reverse();
        assert_eq!(compare(&probe)?, report);
        assert_eq!(report.findings.len(), 2);
        for (t, r) in [(seed_fact, &original), (other_fact, &second)] {
            let mut rows = report.findings.iter();
            let f = rows
                .find(|f| f.trigger_ref.as_ref() == Some(&t.evidence_ref))
                .ok_or("trigger")?;
            let matched = t == seed_fact && matches!(case, "full" | "partial");
            let mut expected = BTreeSet::new();
            let edits = std::iter::once(&update).chain(&first);
            for item in std::iter::once(r).chain(edits.filter(|_| matched)) {
                expected.insert((&item.commit_ref, Sampled, Synthetic));
                let fact = item.facts.first().ok_or("version")?;
                expected.insert((&fact.evidence_ref, Sampled, Synthetic));
            }
            let outcome = match (case, matched, twice) {
                ("full", true, true) => (Counterexample, DuplicateCommit),
                ("full", true, false) => (Satisfied, Matched),
                ("full", false, _) => (ProvenAbsence, CompleteWindow),
                (_, true, _) => (MissingEvidence, IncompleteWindow),
                _ => (MissingEvidence, UnlinkedEffect),
            };
            if matches!(outcome.0, Satisfied | ProvenAbsence) {
                expected.insert((&probe.pins.window_ref, Structural, Synthetic));
            }
            assert_eq!((f.verdict, f.reason), outcome, "{case}");
            let actual = f
                .evidence
                .iter()
                .map(|item| (&item.reference, item.grade, item.origin));
            assert_eq!(actual.collect::<BTreeSet<_>>(), expected, "{case}");
        }
    }
    Ok(())
}
