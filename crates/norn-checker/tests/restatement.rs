#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! The restatement golden fixtures (`fixtures/restatement/cases.json`), byte
//! for byte, with their hashes. The same fixtures run through the WASM ABI
//! (`norn-checker-wasm/tests/restatement.rs`) and in Studio.

use norn_checker::metric::restate::{restate_question, restatement_sha256};
use norn_ir::{MetricDefinition, QuestionIR};
use norn_testkit::hegel::generators as gs;
use serde_json::Value;

fn fixtures() -> (Value, Vec<MetricDefinition>) {
    use crate::core_preservation_fixtures::{read_json, repo_root};
    let root = repo_root();
    let cases = read_json(&root.join("fixtures/restatement/cases.json"));
    let metrics = read_json(&root.join(cases["metrics"].as_str().expect("metrics path")));
    (
        cases,
        serde_json::from_value(metrics).expect("metric declarations"),
    )
}

mod semantic {
    use norn_testkit::hegel::TestCase;
    use norn_testkit::hegel::generators as gs;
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
        let len = tc.draw(gs::integers::<usize>().min_value(min).max_value(max));
        (0..len).map(|_| item()).collect()
    }

    fn maybe<T>(tc: &TestCase, item: impl FnOnce() -> T) -> Option<T> {
        tc.draw(gs::booleans()).then(item)
    }

    fn path(tc: &TestCase) -> Value {
        let links = many(tc, 0, 2, || pick(tc, vec!["lot", "supplier"]));
        let property = pick(tc, vec!["occurred_at", "metal", "input"]);
        json!({ "links": links, "property": property })
    }

    fn selection(tc: &TestCase) -> Value {
        let metric = pick(tc, vec!["demo.yield", "demo.input", "demo.recovered"]);
        match maybe(tc, || {
            let aggregate = pick(tc, vec!["sum", "first", "last", "min", "max"]);
            let across = many(tc, 0, 2, || path(tc));
            let over_time = tc.draw(gs::booleans());
            json!({ "aggregate": aggregate, "across": across, "overTime": over_time })
        }) {
            None => json!({ "metric": metric }),
            Some(rollup) => json!({ "metric": metric, "reaggregate": rollup }),
        }
    }

    fn filter(tc: &TestCase) -> Value {
        let values = vec![
            json!(null),
            json!(true),
            json!(false),
            json!(5),
            json!(50),
            json!("5"),
            json!("gold"),
            json!("no value"),
            json!(["gold"]),
            json!({ "a": 1 }),
            json!({ "a": "1" }),
        ];
        let path = path(tc);
        let operator = pick(tc, vec!["eq", "ne", "lt", "le", "gt", "ge"]);
        let value = pick(tc, values);
        json!({ "path": path, "operator": operator, "value": value })
    }

    fn freshness(tc: &TestCase) -> Value {
        match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => json!({ "kind": "live", "maxAgeMs": pick(tc, vec![1000_u64, 1500, 5000, 60000]) }),
            1 => json!({ "kind": "delayed", "maxAgeMs": pick(tc, vec![1000_u64, 5000]) }),
            _ => json!({ "kind": "as_of", "at": pick(tc, TIMESTAMPS.to_vec()) }),
        }
    }

    fn comparison(tc: &TestCase) -> Option<Value> {
        maybe(tc, || {
            pick(
                tc,
                vec![
                    json!({ "kind": "previous_period" }),
                    json!({ "kind": "plan", "question": "demo.plan_a" }),
                    json!({ "kind": "plan", "question": "demo.plan_b" }),
                    json!({ "kind": "forecast", "question": "demo.plan_a" }),
                    json!({ "kind": "plan", "question": "demo.plan_a",
                            "mapping": [{ "metric": "demo.yield", "referenceMetric": "demo.input" }] }),
                ],
            )
        })
    }

    pub(super) fn question(tc: &TestCase) -> Value {
        let name = pick(tc, vec!["demo.a", "demo.b"]);
        let object_set = pick(tc, vec!["demo.Conversion", "demo.Lot", "plant.Conversion"]);
        let search_around = many(tc, 0, 2, || pick(tc, vec!["lot", "supplier"]));
        let aggregate = many(tc, 1, 2, || selection(tc));
        let group_by: Vec<Value> = many(tc, 0, 2, || {
            let path = path(tc);
            match maybe(tc, || {
                pick(tc, vec!["day", "week", "month", "quarter", "year"])
            }) {
                None => json!({ "path": path }),
                Some(grain) => json!({ "path": path, "grain": grain }),
            }
        });
        let filters = many(tc, 0, 2, || filter(tc));
        let (start, end) = (pick(tc, TIMESTAMPS.to_vec()), pick(tc, TIMESTAMPS.to_vec()));
        let freshness = freshness(tc);
        let comparison = comparison(tc);
        let mut question = json!({
            "irVersion": "0.1",
            "name": name,
            "objectSet": object_set,
            "searchAround": search_around,
            "aggregate": aggregate,
            "groupBy": group_by,
            "filter": filters,
            "window": { "start": start, "end": end },
            "calendar": "iso_utc",
            "freshness": freshness,
        });
        if let (Some(comparison), Some(fields)) = (comparison, question.as_object_mut()) {
            fields.insert("compare".to_owned(), comparison);
        }
        question
    }
}

/// What a question means: its IR with the fields that only name it cleared.
fn meaning(question: &QuestionIR) -> QuestionIR {
    let mut meaning = question.clone();
    meaning.name = String::new();
    meaning
}

/// Two questions read alike exactly when they mean the same thing: a
/// change to any one semantic field changes the words, so the signed
/// hash. `other` supplies the changed field; it often holds the same
/// value, which must then read alike.
#[test]
fn a_change_in_meaning_changes_the_words_and_the_hash() {
    crate::checker_fixture::hegel(1024, |tc| {
        let base = semantic::question(&tc);
        let other = semantic::question(&tc);
        let field = tc.draw(gs::sampled_from(semantic::FIELDS.to_vec()));

        let (_, metrics) = fixtures();
        let mut changed = base.clone();
        match other.get(field) {
            Some(value) => {
                changed[field] = value.clone();
            }
            None => {
                changed.as_object_mut().expect("object").remove(field);
            }
        }
        let read = |value: &Value| -> (QuestionIR, String) {
            let question: QuestionIR = serde_json::from_value(value.clone()).expect("QuestionIR");
            let text = restate_question(&question, &metrics).expect("restates");
            (question, text)
        };
        for (left, right) in [(&base, &changed), (&base, &other)] {
            let (left_question, left_text) = read(left);
            let (right_question, right_text) = read(right);
            let same_meaning = meaning(&left_question) == meaning(&right_question);
            assert_eq!(
                same_meaning,
                left_text == right_text,
                "field {}:\n{}\n{}",
                field,
                left_text,
                right_text
            );
            assert_eq!(
                same_meaning,
                restatement_sha256(&left_text) == restatement_sha256(&right_text)
            );
        }
    });
}
