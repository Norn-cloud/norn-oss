#![allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixtures")]
use norn_checker::metric::restate::{restate_question, restatement_sha256};
use norn_ir::{MetricDefinition, QuestionIR};
use norn_testkit::hegel::generators as gs;
use serde_json::Value;
fn metrics() -> Vec<MetricDefinition> {
    use crate::core_preservation_fixtures::{read_json, repo_root};
    let path = repo_root().join("fixtures/demo/answers/scrap-yield.metrics.json");
    serde_json::from_value(read_json(&path)).expect("metric declarations")
}
mod semantic {
    use norn_testkit::hegel::{TestCase, generators as gs};
    use serde_json::{Value, json};
    pub(super) const FIELDS: [&str; 9] = [
        "name",
        "objectSet",
        "searchAround",
        "aggregate",
        "groupBy",
        "filter",
        "window",
        "freshness",
        "compare",
    ];
    const TIMESTAMPS: [&str; 6] = [
        "2025-12-29T00:00:00Z",
        "2026-07-06T00:00:00Z",
        "2026-07-06T09:30:00Z",
        "2026-07-06T09:30:15Z",
        "2026-07-06T09:30:15.5Z",
        "2026-10-26T00:00:00Z",
    ];
    fn pick<T: Clone + std::fmt::Debug + Send + Sync>(tc: &TestCase, values: Vec<T>) -> T {
        tc.draw(gs::sampled_from(values))
    }
    fn many<T>(tc: &TestCase, min: usize, max: usize, mut item: impl FnMut() -> T) -> Vec<T> {
        (0..tc.draw(crate::checker_fixture::ints::<usize>(min, max)))
            .map(|_| item())
            .collect()
    }
    fn maybe<T>(tc: &TestCase, item: impl FnOnce() -> T) -> Option<T> {
        tc.draw(gs::booleans()).then(item)
    }
    fn path(tc: &TestCase) -> Value {
        let links = many(tc, 0, 2, || pick(tc, vec!["lot", "supplier"]));
        json!({ "links": links, "property": pick(tc, vec!["occurred_at", "metal", "input"]) })
    }
    fn selection(tc: &TestCase) -> Value {
        let metric = pick(tc, vec!["demo.yield", "demo.input", "demo.recovered"]);
        match maybe(tc, || {
            let agg = pick(tc, vec!["sum", "first", "last", "min", "max"]);
            let across = many(tc, 0, 2, || path(tc));
            json!({ "aggregate": agg, "across": across, "overTime": tc.draw(gs::booleans()) })
        }) {
            None => json!({ "metric": metric }),
            Some(rollup) => json!({ "metric": metric, "reaggregate": rollup }),
        }
    }
    fn filter(tc: &TestCase) -> Value {
        let values: Vec<Value> = serde_json::from_str(
            r#"[null,true,false,5,50,"5","gold","no value",["gold"],{"a":1},{"a":"1"}]"#,
        )
        .expect("v");
        let (path, op, val) = (
            path(tc),
            pick(tc, vec!["eq", "ne", "lt", "le", "gt", "ge"]),
            pick(tc, values),
        );
        json!({ "path": path, "operator": op, "value": val })
    }
    fn freshness(tc: &TestCase) -> Value {
        match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => json!({ "kind": "live", "maxAgeMs": pick(tc, vec![1000_u64, 1500, 5000, 60000]) }),
            1 => json!({ "kind": "delayed", "maxAgeMs": pick(tc, vec![1000_u64, 5000]) }),
            _ => json!({ "kind": "as_of", "at": pick(tc, TIMESTAMPS.to_vec()) }),
        }
    }
    fn comparison(tc: &TestCase) -> Option<Value> {
        let opts: Vec<Value> = serde_json::from_str(
            r#"[{"kind":"previous_period"},{"kind":"plan","question":"demo.plan_a"},{"kind":"plan","question":"demo.plan_b"},{"kind":"forecast","question":"demo.plan_a"},{"kind":"plan","question":"demo.plan_a","mapping":[{"metric":"demo.yield","referenceMetric":"demo.input"}]}]"#,
        )
        .expect("c");
        maybe(tc, || pick(tc, opts))
    }
    pub(super) fn question(tc: &TestCase) -> Value {
        let (name, obj) = (
            pick(tc, vec!["demo.a", "demo.b"]),
            pick(tc, vec!["demo.Conversion", "demo.Lot", "plant.Conversion"]),
        );
        let sa = many(tc, 0, 2, || pick(tc, vec!["lot", "supplier"]));
        let agg = many(tc, 1, 2, || selection(tc));
        let gb: Vec<Value> = many(tc, 0, 2, || {
            let p = path(tc);
            match maybe(tc, || {
                pick(tc, vec!["day", "week", "month", "quarter", "year"])
            }) {
                None => json!({ "path": p }),
                Some(g) => json!({ "path": p, "grain": g }),
            }
        });
        let flt = many(tc, 0, 2, || filter(tc));
        let (s, e) = (pick(tc, TIMESTAMPS.to_vec()), pick(tc, TIMESTAMPS.to_vec()));
        let (fr, cmp) = (freshness(tc), comparison(tc));
        let mut q = json!({"irVersion":"0.1","name":name,"objectSet":obj,"searchAround":sa,"aggregate":agg,"groupBy":gb,"filter":flt,"window":{"start":s,"end":e},"calendar":"iso_utc","freshness":fr});
        if let (Some(c), Some(m)) = (cmp, q.as_object_mut()) {
            m.insert("compare".to_owned(), c);
        }
        q
    }
}
fn meaning(question: &QuestionIR) -> QuestionIR {
    let mut meaning = question.clone();
    meaning.name = String::new();
    meaning
}
#[test]
fn a_change_in_meaning_changes_the_words_and_the_hash() {
    let metrics = metrics();
    crate::checker_fixture::hegel(1024, |tc| {
        let (base, other) = (semantic::question(&tc), semantic::question(&tc));
        let field = tc.draw(gs::sampled_from(semantic::FIELDS.to_vec()));
        let mut changed = base.clone();
        match other.get(field) {
            Some(v) => changed[field] = v.clone(),
            None => {
                changed.as_object_mut().expect("object").remove(field);
            }
        }
        let read = |v: &Value| -> (QuestionIR, String) {
            let q: QuestionIR = serde_json::from_value(v.clone()).expect("QuestionIR");
            let text = restate_question(&q, &metrics).expect("restates");
            (q, text)
        };
        for (l, r) in [(&base, &changed), (&base, &other)] {
            let ((lq, lt), (rq, rt)) = (read(l), read(r));
            let same = meaning(&lq) == meaning(&rq);
            assert_eq!(same, lt == rt, "field {field}:\n{lt}\n{rt}");
            assert_eq!(same, restatement_sha256(&lt) == restatement_sha256(&rt));
        }
    });
}
