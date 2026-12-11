use super::*;
use crate::local_cell::evidence::{OriginalBinding as Binding, RunPolicy};
use norn_cell::engine::{NativeEngine, SqlEngine as _};

#[test]
fn original_versions_and_independent_decisions() -> TestResult {
    let dir = tempfile::tempdir()?;
    let database = dir.path().join("cell.db");
    let cell = fixture(&database)?;
    let who = actor("reader", &["admin", "member"]);
    let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
    let pins = RunPolicy {
        run_ref: "one".into(),
        profile_revision: "p1".into(),
        binding_revision: "b1".into(),
        sources: BTreeSet::from(["demo.Item".into()]),
        requirement_id: "sample".into(),
        assertion_id: "patch".into(),
        trigger_action: "demo.seed".into(),
        effect_action: "demo.patch".into(),
        deadline_commit: head.checked_add(3).ok_or("deadline")?,
    };
    for role in ["member", "admin"] {
        let single = actor("reader", &[role]);
        assert!(cell.evidence(&scope_query(), &single, &pins).is_none());
    }
    check_run(&cell, &database, &who, &pins)?;
    let orders = open_cell(&crate::actions::tests::rows_docs())?;
    let mut order_pins = pins;
    order_pins.sources = ["test.Order", "test.OrderLine"].map(String::from).into();
    order_pins.trigger_action = "test.order.edit".into();
    let order = orders
        .evidence(&scope_query(), &who, &order_pins)
        .ok_or("order")?;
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
fn fixture(path: &std::path::Path) -> Result<LocalCell, Box<dyn Error>> {
    let mut docs = lineage_documents("public", true)?;
    let [entity, catalog, ..] = docs.as_mut_slice() else {
        return Err("fixtures".into());
    };
    let email = &mut entity["payload"]["objectType"]["properties"][2];
    email.as_object_mut().ok_or("property")?.remove("markings");
    let mut other = sample_entity_json();
    other["artifactId"] = json!("demo.Other.entity");
    other["name"] = json!("Other");
    other["payload"]["objectType"]["name"] = json!("demo.Other");
    *catalog = other;
    open_scoped_file(path, &raw_docs(&docs)?)
}
fn check_run(
    cell: &LocalCell,
    path: &std::path::Path,
    who: &LocalActor,
    pins: &RunPolicy,
) -> TestResult {
    let sq = scope_query();
    let start = |a: &LocalActor| cell.evidence(&sq, a, pins);
    let run = start(who).ok_or("run")?;
    let wrong = start(&actor("other", &["admin", "member"])).ok_or("other")?;
    let mut empty = pins.clone();
    empty.sources = BTreeSet::from(["demo.Other".into()]);
    let unobserved = cell.evidence(&sq, who, &empty).ok_or("empty")?;
    assert!(cell.evidence(&ScopeQuery::default(), who, pins).is_none());
    for field in 0..3 {
        let mut changed = pins.clone();
        match field {
            0 => changed.run_ref.push('2'),
            1 => changed.profile_revision.push('2'),
            _ => changed.binding_revision.push('2'),
        }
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
    let child = json!({"item_id":"child","active":true,"parent_id":"person"});
    invoke("link", child)?;
    let linked = run.original("demo.link", "link").ok_or("link")?;
    assert_eq!((linked.links.len(), linked.facts.len()), (1, 1));
    invoke("patch", json!({"item_id":"person","active":false}))?;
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
    let update = run.original("demo.patch", "patch").ok_or("patch")?;
    let a = original.facts.first().ok_or("seed")?;
    let b = linked.facts.first().ok_or("link")?;
    let c = update.facts.first().ok_or("patch")?;
    let seed = Binding::new("demo.seed", "seed", a, None);
    let link = Binding::new("demo.link", "link", b, None);
    let patch = |fact, trigger| Binding::new("demo.patch", "patch", fact, trigger);
    let (edit, unbound) = (patch(c, Some(a)), patch(c, None));
    assert!(run.original_batch(&[seed, link, edit, unbound]).is_none());
    assert!(run.original_batch(&[patch(b, Some(a))]).is_none());
    let wrong = patch(c, Some(b));
    for inputs in [
        vec![seed, edit],
        vec![seed, link, unbound],
        vec![seed, link, wrong],
    ] {
        let partial = run.original_batch(&inputs).ok_or("partial")?;
        assert!(partial.get("window").is_none());
    }
    let all = [seed, link, edit, seed];
    let batch = run.original_batch(&all).ok_or("batch")?;
    assert_eq!(batch["window"]["gapFree"], true);
    let events = batch["observations"].as_array().ok_or("observations")?;
    assert_eq!(events.len(), 3);
    assert_eq!(
        batch["window"]["coverage"],
        json!([{"requirementId":"sample","assertionId":"patch","kind":"original","causalLinksComplete":true}])
    );
    assert_eq!(edit.fact.version, 2);
    assert!(start(who).is_none());
    assert!(empty_batch()?.get("window").is_some());
    let db = NativeEngine::open(path, norn_cell::StoreOptions::default())?;
    db.execute(
        "DELETE FROM _norn_fact_values WHERE object_type='demo.Item' AND version=1",
        &[],
    )?;
    assert!(run.original("demo.seed", "seed").is_none());
    let sql = format!(
        "DELETE FROM _norn_receipt WHERE commit_seq = {}",
        linked.commit_seq
    );
    db.execute(&sql, &[])?;
    assert!(empty_batch()?.get("window").is_none());
    Ok(())
}
