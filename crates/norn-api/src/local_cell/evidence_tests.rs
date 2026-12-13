use super::*;
use crate::local_cell::evidence::{Evidence, OriginalBinding as Binding, RunPolicy};
use crate::{clock::ManualClock, source_acl::SourceAclMirror};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_checker::completeness::compare;
use norn_ir::completeness::{Grade::*, Origin::Synthetic, Reason::*, Verdict::*};

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn original_versions_and_independent_decisions(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let dir = tempfile::tempdir()?;
            let spec = include_str!("../../../../fixtures/completeness/patch.json");
            let docs = raw_docs(&lineage_documents("evidence", true)?)?;
            for (name, twice) in [("one", false), ("two", true)] {
                let path = &dir.path().join(name);
                let cell = &open_scoped_file(path, &docs)?;
                let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
                let mut pins: RunPolicy = serde_json::from_str(spec)?;
                pins.run_ref = name.into();
                pins.assertion.deadline_commit = head
                    .checked_add(4_u64.saturating_add(u64::from(twice)))
                    .ok_or("end")?;
                let [who, peer] = &["reader", "other"].map(|id| actor(id, &["admin", "member"]));
                let start = |a: &LocalActor| cell.evidence(&scope_query(), a, &pins);
                for role in ["member", "admin"] {
                    assert!(start(&actor("reader", &[role])).is_none());
                }
                let (run, wrong) = (start(who).ok_or("run")?, start(peer).ok_or("other")?);
                assert_eq!(run.scope_ref(), wrong.scope_ref());
                assert_ne!(run.run_ref(), wrong.run_ref());
                let mut empty = pins.clone();
                empty.assertion.sources = BTreeSet::from(["demo.Other".into()]);
                let unobserved = cell.evidence(&scope_query(), who, &empty).ok_or("empty")?;
                assert!(cell.evidence(&ScopeQuery::default(), who, &pins).is_none());
                let [mut name, mut profile, mut binding] = [(); 3].map(|()| pins.clone());
                name.run_ref.push('2');
                profile.profile_revision.push('2');
                binding.binding_revision.push('2');
                for changed in [name, profile, binding] {
                    let alt = cell.evidence(&scope_query(), who, &changed).ok_or("pin")?;
                    assert_ne!(alt.run_ref(), run.run_ref());
                }
                let invoke = |op, input| call_in(cell, who, &format!("demo.{op}"), op, input).map_err(rerr);
                let input = json!({"item_id":"person","active":true,"email":generated.as_str()});
                let seed = || invoke("seed", input.clone());
                assert!(run.original("demo.seed", "seed").is_none());
                seed()?;
                let original = run.original("demo.seed", "seed").ok_or("original")?;
                for candidate in [&wrong, &start(who).ok_or("late")?, &unobserved] {
                    assert!(candidate.original("demo.seed", "seed").is_none());
                }
                assert!(run.original("demo.link", "seed").is_none());
                let read = run.read_ref("demo.Item", "person").ok_or("read")?;
                assert_ne!(read, wrong.read_ref("demo.Item", "person").ok_or("peer")?);
                assert!(run.read_ref("demo.Item", "missing").is_none());
                assert_ne!(original.commit_ref, read);
                let empty_batch = || unobserved.original_batch(&[]).ok_or("empty");
                assert!(empty_batch()?.window.is_none());
                let other = json!({"item_id":"other","active":true,"email":"other"});
                call_in(cell, who, "demo.seed", "second", other).map_err(rerr)?;
                let child = json!({"item_id":"child","active":true,"parent_id":"person"});
                invoke("link", child)?;
                let link = run.original("demo.link", "link").ok_or("link")?;
                assert_eq!((link.links.len(), link.facts.len()), (1, 1));
                let writes = [("first", true), ("patch", false), ("patch", false)];
                for (key, active) in writes.into_iter().skip(usize::from(!twice)) {
                    let patch = json!({"item_id":"person","active":active});
                    call_in(cell, who, "demo.patch", key, patch).map_err(rerr)?;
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
                let sql = "DELETE FROM _norn_receipt WHERE commit_seq=";
                db.execute(&format!("{sql}{}", link.commit_seq), &[])?;
                assert!(empty_batch()?.window.is_none());
                let mut denied_cell = open_scoped_file(&path.with_extension("acl"), &docs)?;
                let mirror = Arc::new(SourceAclMirror::new(Arc::new(ManualClock::at(0))));
                denied_cell.host.source_acl = Some(Arc::clone(&mirror));
                let capture = || denied_cell.evidence(&scope_query(), who, &pins);
                let retained = capture().ok_or("before source ACL")?;
                assert!(retained.original_batch(&[]).is_some());
                let mapping = serde_json::from_str(
                    r#"{"connectorId":"fixture","sourceSystem":"fixture","dataset":"fixture","freshnessTtlMs":60000,"sourceObjectIdField":"id","aclVersionField":"version","syncedAtField":"syncedAt","bindings":[]}"#,
                )?;
                mirror.govern("demo.Item", &mapping).map_err(rerr)?;
                assert!(retained.original_batch(&[]).is_none());
                assert!(capture().is_none());
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn commerce_history(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            use crate::local_cell::ScenarioCell;
            let reserve = include_str!("../../../../fixtures/completeness/owned-lines.json");
            let pay = include_str!("../../../../fixtures/completeness/commerce-settlement.json");
            let cancel = include_str!("../../../../fixtures/completeness/commerce-release.json");
            let template = serde_json::to_string(&crate::actions::tests::rows_docs())?.replace("label", "unit");
            let (mut docs, mut stages) = (Vec::new(), Vec::new());
            for (spec, unit, n) in [(reserve, "each", 2), (pay, "USD", 2), (cancel, "each", 1)] {
                let pins: RunPolicy = serde_json::from_str(spec)?;
                let rows = pins.rows.as_ref().ok_or("mapping")?;
                let a = &pins.assertion;
                for (row, action) in [(&rows.trigger, &a.trigger), (&rows.effect, &a.effect)] {
                    let model = template.replace("test.Order", &row.parent_type).replace("test.order.edit", action);
                    docs.extend(serde_json::from_str::<Vec<Value>>(&model)?);
                }
                stages.push((pins, unit, n));
            }
            let docs = raw_docs(&docs)?;
            let app = packs(&docs);
            for principal in ["human", "agent"] {
                let cell = ScenarioCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &app).map_err(rerr)?;
                let who = actor(principal, &["admin", "member"]);
                for (mut pins, unit, n) in stages.iter().cloned() {
                    let ((head, _), _) = cell.prepare_read().map_err(rerr)?;
                    pins.assertion.deadline_commit = head.checked_add(2).ok_or("deadline")?;
                    let service = actor("settlement-service", &["admin", "member"]);
                    let peer = (unit == "USD").then_some(&service);
                    let (scope, mut foreign, mut solo) = (scope_query(), scope_query(), pins.clone());
                    let start = |a: &_, b: Option<&_>| cell.evidence_with_witness(&scope, a, &pins, b);
                    foreign.org_id = Some(generated.as_str().into());
                    let outside = cell.evidence_with_witness(&foreign, &who, &pins, peer);
                    assert!(outside.is_none());
                    assert!(start(&actor(principal, &["member"]), peer).is_none());
                    if let Some(signer) = peer {
                        let restricted = actor(&signer.user_id, &["member"]);
                        assert!(start(signer, peer).is_none());
                        for witness in [None, Some(&restricted), Some(&who)] {
                            assert!(start(&who, witness).is_none());
                        }
                    }
                    let run = start(&who, peer).ok_or("order")?;
                    solo.independent_effect_actor = None;
                    let solo = cell.evidence(&scope, &who, &solo).ok_or("solo")?;
                    let a = &pins.assertion;
                    let (trigger, effect) = (a.trigger.as_str(), a.effect.as_str());
                    let rows = ["line-a","line-b"].map(|id| json!({"collection":"lines","op":"add","rowId":id,"expectedVersion":"0","values":{"unit":unit,"quantity":2}}));
                    let input = |n: usize| json!({"parentId":"private-order","parentValues":{"title":"First"},"parentVersion":"0","rowOps":rows.get(..n)});
                    let submit = |writer, action, n| call_in(&cell, writer, action, "new", input(n)).map_err(rerr);
                    submit(&who, trigger, 2)?;
                    for _ in 0..2 {
                        submit(peer.unwrap_or(&who), effect, n)?;
                    }
                    let order = run.original(trigger, "new").ok_or("trigger")?;
                    let stock = run.original(effect, "new").ok_or("effect")?;
                    assert_eq!(order.actor_ref != stock.actor_ref, peer.is_some());
                    assert_eq!(solo.original(effect, "new").is_none(), peer.is_some());
                    let line = |id: &str| RuntimeValue::String(id.into());
                    let role = if unit == "USD" { "currency" } else { "unit" };
                    assert!(run.select_row(&order, role, &line(unit)).is_none());
                    let row = |id| run.select_row(&order, "line", &line(id)).ok_or("row");
                    let (a, b) = (row("line-a")?, row("line-b")?);
                    let [first, second] = [a, b].map(|fact| Binding::new(trigger, "new", fact, None));
                    let end = |fact, cause| Binding::new(effect, "new", fact, cause);
                    let x = run.select_row(&stock, "line", &line("line-a")).ok_or("a")?;
                    let matched = end(x, Some(a));
                    let mut cases = vec![(vec![first, second], MissingEvidence)];
                    let mut full = vec![second, first, matched, matched];
                    if n == 2 {
                        let y = run.select_row(&stock, "line", &line("line-b")).ok_or("b")?;
                        full.push(end(y, Some(b)));
                        let (left, right) = (end(x, Some(b)), end(y, Some(a)));
                        cases.push((vec![first, second, matched], MissingEvidence));
                        cases.push((vec![first, second, matched, end(y, None)], MissingEvidence));
                        cases.push((vec![first, second, left, right], Counterexample));
                    }
                    cases.push((full, Satisfied));
                    for (bindings, expected) in cases {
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
                            let second = f.trigger_ref.as_ref() == Some(&b.evidence_ref);
                            let absent = n == 1 && second && expected == Satisfied;
                            assert_eq!(f.verdict, if absent { ProvenAbsence } else { expected });
                        }
                    }
                    if n == 1 {
                        seed_approval_gate(&cell, "gate.edit", trigger)?;
                        assert!(run.original(trigger, "new").is_none());
                    }
                }
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
fn compare_history(run: &Evidence<'_>, twice: bool) -> TestResult {
    let get = |op, key| run.original(op, key).ok_or("receipt");
    let (original, second) = (get("demo.seed", "seed")?, get("demo.seed", "second")?);
    let (linked, update) = (get("demo.link", "link")?, get("demo.patch", "patch")?);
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
    let (single, duplicate) = ((Satisfied, Matched), (Counterexample, DuplicateCommit));
    let full = if twice { duplicate } else { single };
    let gap = (MissingEvidence, UnlinkedEffect);
    let partial = (MissingEvidence, IncompleteWindow);
    for (bindings, left, right) in [
        (all, full, (ProvenAbsence, CompleteWindow)),
        (vec![seed, other, edit], partial, gap),
        (vec![seed, other, link, wrong], gap, gap),
        (vec![seed, other, link, unbound], gap, gap),
    ] {
        let mut probe = run.original_probe(&bindings).ok_or("projection")?;
        let report = compare(&probe)?;
        let batch = probe.evidence.first_mut().ok_or("batch")?;
        assert_eq!(batch.window.is_some(), right.0 == ProvenAbsence);
        batch.observations.reverse();
        assert_eq!(compare(&probe)?, report);
        assert_eq!(report.findings.len(), 2);
        for (t, r, outcome) in [(seed_fact, &original, left), (other_fact, &second, right)] {
            let mut rows = report.findings.iter();
            let hit = rows.find(|f| f.trigger_ref.as_ref() == Some(&t.evidence_ref));
            let f = hit.ok_or("trigger")?;
            let matched = t == seed_fact && outcome != gap;
            let mut expected = BTreeSet::new();
            let edits = std::iter::once(&update).chain(first.iter().filter(|_| left == duplicate));
            for item in std::iter::once(r).chain(edits.filter(|_| matched)) {
                expected.insert((&item.commit_ref, Sampled, Synthetic));
                let fact = item.facts.first().ok_or("version")?;
                expected.insert((&fact.evidence_ref, Sampled, Synthetic));
            }
            if matches!(outcome.0, Satisfied | ProvenAbsence) {
                expected.insert((&probe.pins.window_ref, Structural, Synthetic));
            }
            assert_eq!((f.verdict, f.reason), outcome);
            let actual = f.evidence.iter().map(|c| (&c.reference, c.grade, c.origin));
            assert_eq!(actual.collect::<BTreeSet<_>>(), expected);
        }
    }
    Ok(())
}
