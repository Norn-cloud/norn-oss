use super::*;
use crate::local_cell::evidence::{OriginalBinding, RunPolicy};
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
        deadline_commit: head.checked_add(3).ok_or("deadline")?,
    };
    check_run(&cell, &database, &who, &pins)?;
    let orders = open_cell(&crate::actions::tests::rows_docs())?;
    let mut order_pins = pins;
    order_pins.sources = ["test.Order", "test.OrderLine"].map(String::from).into();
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
    Ok(())
}
fn fixture(path: &std::path::Path) -> Result<LocalCell, Box<dyn Error>> {
    let mut docs = lineage_documents("public", true)?;
    let entity = docs.first_mut().ok_or("entity")?;
    let prop = "/payload/objectType/properties/2";
    let email = entity.pointer_mut(prop).ok_or("email")?;
    email.as_object_mut().ok_or("property")?.remove("markings");
    let mut other = sample_entity_json();
    other["artifactId"] = json!("demo.Other.entity");
    other["name"] = json!("Other");
    other["payload"]["objectType"]["name"] = json!("demo.Other");
    *docs.get_mut(1).ok_or("catalog")? = other;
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
    let another = actor("other", &["admin", "member"]);
    let wrong = start(&another).ok_or("other")?;
    let mut empty = pins.clone();
    empty.sources = BTreeSet::from(["demo.Other".into()]);
    let unobserved = cell.evidence(&sq, who, &empty).ok_or("empty")?;
    for role in ["member", "admin"] {
        assert!(start(&actor("reader", &[role])).is_none());
    }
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
    assert!(unobserved.window(&[]).is_none());
    let child = json!({"item_id":"child","active":true,"parent_id":"person"});
    invoke("link", child)?;
    let linked = run.original("demo.link", "link").ok_or("link")?;
    assert_eq!((linked.links.len(), linked.facts.len()), (1, 1));
    invoke("patch", json!({"item_id":"person","active":false}))?;
    seed()?;
    assert_eq!(run.original("demo.seed", "seed").as_ref(), Some(&original));
    let body = r#"{"input":{"item_id":"person","active":false},"idempotencyKey":"again"}"#;
    let (result, refusal) = run.observe_action("demo.patch", body);
    assert!(result.is_err());
    assert_ne!(refusal.ok_or("refusal")?, read);
    assert!(run.original("demo.patch", "again").is_none());
    let update = run.original("demo.patch", "patch").ok_or("patch")?;
    assert!(run.window(&[&original, &linked]).is_none());
    let binding = |action, key, trigger| OriginalBinding {
        action,
        key,
        trigger,
    };
    let seed = binding("demo.seed", "seed", None);
    let link = binding("demo.link", "link", None);
    let edit = binding("demo.patch", "patch", original.facts.first());
    let partial = run.original_batch(&[seed, edit]).ok_or("partial")?;
    assert!(partial.get("window").is_none());
    let batch = run.original_batch(&[seed, link, edit]).ok_or("batch")?;
    assert_eq!(batch["window"]["gapFree"], true);
    let events = batch["observations"].as_array().ok_or("observations")?;
    assert_eq!(events.len(), 3);
    let observed = [&update, &original, &linked, &original];
    let window = run.window(&observed).ok_or("complete")?;
    assert_eq!(window.links, linked.links);
    assert_eq!(window.facts.len(), 3);
    assert_eq!(window.facts.first(), original.facts.first());
    assert_eq!(window.facts.last().ok_or("patch")?.version, 2);
    assert!(start(who).is_none());
    let complete = unobserved.window(&[]).ok_or("empty interval")?;
    assert!(complete.facts.is_empty() && complete.links.is_empty());
    let gap = linked.commit_seq;
    let sql = format!("DELETE FROM _norn_receipt WHERE commit_seq = {gap}");
    NativeEngine::open(path, norn_cell::StoreOptions::default())?.execute(&sql, &[])?;
    assert!(unobserved.window(&[]).is_none());
    Ok(())
}
