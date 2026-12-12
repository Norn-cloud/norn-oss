use super::*;
use crate::local_cell::evidence::{Evidence, OriginalBinding as Binding, RunPolicy};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_checker::completeness::compare;
use norn_ir::completeness::{Batch, Grade::*, Origin::Synthetic, Probe, Reason::*, Verdict::*};

#[test]
fn original_versions_and_independent_decisions() -> TestResult {
    let dir = tempfile::tempdir()?;
    let who = actor("reader", &["admin", "member"]);
    let sq = scope_query();
    let mut pins = RunPolicy {
        run_ref: "one".into(),
        profile_revision: "p1".into(),
        binding_revision: "b1".into(),
        sources: BTreeSet::from(["demo.Item".into()]),
        requirement_id: "sample".into(),
        assertion_id: "patch".into(),
        trigger_action: "demo.seed".into(),
        effect_action: "demo.patch".into(),
        deadline_commit: 0,
    };
    let docs = raw_docs(&lineage_documents("evidence", true)?)?;
    for (name, twice) in [("one", false), ("two", true)] {
        let path = dir.path().join(name);
        let cell = open_scoped_file(&path, &docs)?;
        let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
        pins.run_ref = name.into();
        pins.deadline_commit = head.checked_add(4 + u64::from(twice)).ok_or("deadline")?;
        for role in ["member", "admin"] {
            let single = actor("reader", &[role]);
            assert!(cell.evidence(&sq, &single, &pins).is_none());
        }
        check_run(&cell, &path, &pins, twice)?;
    }
    let orders = open_cell(&crate::actions::tests::rows_docs())?;
    pins.sources = ["test.Order", "test.OrderLine"].map(String::from).into();
    pins.trigger_action = "test.order.edit".into();
    let order = orders.evidence(&sq, &who, &pins).ok_or("order")?;
    let add = json!({"collection":"lines","op":"add","rowId":"a","expectedVersion":"0","values":{"label":"A","quantity":2}});
    let input =
        json!({"parentId":"o","parentValues":{"title":"First"},"parentVersion":"0","rowOps":[add]});
    let action = "test.order.edit";
    call_in(&orders, &who, action, "new", input).map_err(rerr)?;
    let multi = order.original(action, "new").ok_or("multi")?;
    assert_eq!((multi.facts.len(), multi.links.len()), (2, 1));
    for fact in &multi.facts {
        let b = Binding::new(action, "new", fact, None);
        assert!(order.original_batch(&[b]).is_none());
    }
    seed_approval_gate(&orders, "gate.edit", action)?;
    assert!(order.original(action, "new").is_none());
    Ok(())
}
fn check_run(cell: &LocalCell, path: &Path, pins: &RunPolicy, twice: bool) -> TestResult {
    let who = &actor("reader", &["admin", "member"]);
    let sq = scope_query();
    let start = |a: &LocalActor| cell.evidence(&sq, a, pins);
    let run = start(who).ok_or("run")?;
    let wrong = start(&actor("other", &["admin", "member"])).ok_or("other")?;
    let reader_batch = run.original_batch(&[]).ok_or("reader batch")?;
    let other_batch = wrong.original_batch(&[]).ok_or("other batch")?;
    let (a, b) = (&reader_batch["pins"], &other_batch["pins"]);
    assert_eq!(a["scopeRef"], b["scopeRef"]);
    assert_ne!(a["runRef"], b["runRef"]);
    let mut empty = pins.clone();
    empty.sources = BTreeSet::from(["demo.Other".into()]);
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
    assert!(empty_batch()?.get("window").is_none());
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
    compare_history(&run, pins.deadline_commit, twice)?;
    assert!(start(who).is_none());
    assert!(empty_batch()?.get("window").is_some());
    let db = NativeEngine::open(path, norn_cell::StoreOptions::default())?;
    let sql = "DELETE FROM _norn_fact_values WHERE object_type='demo.Item' AND version=1";
    db.execute(sql, &[])?;
    assert!(run.original("demo.seed", "seed").is_none());
    let gap = linked.commit_seq;
    let sql = format!("DELETE FROM _norn_receipt WHERE commit_seq = {gap}");
    db.execute(&sql, &[])?;
    assert!(empty_batch()?.get("window").is_none());
    Ok(())
}
fn compare_history(run: &Evidence<'_>, deadline: u64, twice: bool) -> TestResult {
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
    assert!(
        run.original_batch(&[patch(link_fact, Some(seed_fact))])
            .is_none()
    );
    let other_fact = second.facts.first().ok_or("other")?;
    let other = Binding::new("demo.seed", "second", other_fact, None);
    let first = run.original("demo.patch", "first");
    assert_eq!(first.is_some(), twice);
    let mut all = vec![seed, other, edit, edit, link];
    if let Some(f) = &first {
        let fact = f.facts.first().ok_or("first")?;
        all.push(Binding::new("demo.patch", "first", fact, Some(seed_fact)));
    }
    let project = |bs: &[Binding<'_>]| run.original_batch(bs).ok_or("batch");
    let full = project(&all)?;
    let coverage = json!([{"requirementId":"sample","assertionId":"patch","kind":"original","causalLinksComplete":true}]);
    assert_eq!(full["window"]["coverage"], coverage);
    let events = full["observations"].as_array().ok_or("events")?;
    assert_eq!(events.len(), if twice { 5 } else { 4 });
    assert_eq!(patch_fact.version, if twice { 3 } else { 2 });
    let mut probe: Probe = serde_json::from_value(
        json!({"pins":full["pins"],"firstCommit":run.first_commit(),"evidence":[],
        "assertions":[{"requirementId":"sample","assertionId":"patch","trigger":"demo.seed","effect":"demo.patch",
        "source":{"locator":"demo","license":"Apache-2.0","revision":"1"},"rationale":"test","remediation":"check patch",
        "analysis":"transaction_effect","applicability":"applicable","keys":["subject"],"cardinality":"exactly_one",
        "sources":["demo.Item"],"deadlineCommit":deadline}],
        "bindings":[{"requirementId":"sample","assertionId":"patch","implementationIds":["demo.seed","demo.patch"],
        "missingBindings":[],"pathRefs":["patch"],"guardRefs":[],"policyRefs":[],"opaqueEdges":[]}]}),
    )?;
    let wrong = patch(patch_fact, Some(link_fact));
    let cases = [
        "full", "partial", "severed", "wrong", "dangling", "kind", "pin", "live",
    ];
    for case in cases.into_iter().filter(|case| !twice || *case == "full") {
        let mut raw = match case {
            "partial" => project(&[seed, other, edit])?,
            "wrong" => project(&[seed, other, link, wrong])?,
            "severed" => project(&[seed, other, link, unbound])?,
            _ => full.clone(),
        };
        let incomplete = matches!(case, "partial" | "wrong" | "severed");
        assert_eq!(raw.get("window").is_none(), incomplete);
        match case {
            "dangling" => {
                let events = raw["observations"].as_array_mut().ok_or("events")?;
                let patch = events.iter_mut().find(|e| e["action"] == "demo.patch");
                let e = patch.ok_or("edit")?;
                e["triggerRef"] = json!("missing");
            }
            "kind" => raw["window"]["coverage"][0]["kind"] = json!("point"),
            "pin" => raw["pins"]["runRef"] = json!("foreign"),
            "live" => raw["pins"]["origin"] = json!("live"),
            _ => {}
        }
        let batch: Batch = serde_json::from_value(raw)?;
        probe.pins.window_ref.clone_from(&batch.pins.window_ref);
        probe.evidence = vec![batch];
        let report = compare(&probe)?;
        assert_eq!(report.origin, Synthetic);
        let projected = probe.evidence.first_mut().ok_or("batch")?;
        projected.observations.reverse();
        assert_eq!(compare(&probe)?, report);
        if matches!(case, "pin" | "live") {
            let [f] = report.findings.as_slice() else {
                return Err("scope".into());
            };
            assert_eq!((f.verdict, f.reason), (MissingEvidence, IncompleteWindow));
            assert!(f.trigger_ref.is_none() && f.evidence.is_empty());
            continue;
        }
        assert_eq!(report.findings.len(), 2);
        for (t, r) in [(seed_fact, &original), (other_fact, &second)] {
            let mut rows = report.findings.iter();
            let row = rows.find(|f| f.trigger_ref.as_ref() == Some(&t.evidence_ref));
            let f = row.ok_or("trigger")?;
            let matched = t == seed_fact && matches!(case, "full" | "kind" | "partial");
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
