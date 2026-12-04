//! Norn: pin temporal builtin outputs over a fixed corpus of dates, timestamps,
//! offsets, range ends and arithmetic (`temporal_corpus/corpus.rs`).

#[path = "temporal_corpus/corpus.rs"]
mod corpus;

use std::collections::BTreeMap;

use corpus::Fingerprint;
use zen_expression::{Isolate, IsolateError, Variable};

/// `(category, cases, FNV-1a)` of the outputs.
/// The original chrono baseline was updated for year-0000 support.
/// The comment counts the cases that evaluate rather than being refused.
const RECORDED: &[(&str, u64, u64)] = &[
    ("add_days", 6005, 0xae28_86e5_b339_6b4b), // 3008 evaluate
    ("add_seconds", 4490, 0xca8a_8cbe_d342_390e), // 2456 evaluate
    ("compare", 39000, 0x0a48_b758_4ee4_d0fe), // 35946 evaluate
    ("date", 50492, 0xeb06_4664_11fd_a01a),    // 37959 evaluate
    ("days_between", 3010, 0xf79f_fe1a_8ffa_0fcf), // 3008 evaluate
    ("legacy", 159, 0x773c_b628_9437_3a7f),    // 0 evaluate
    ("seconds_between", 6100, 0xef2e_c93f_3c0a_e1b0), // 6084 evaluate
    ("timestamp", 67392, 0x7746_f933_5a1a_a748), // 20230 evaluate
];

fn render(result: Result<Variable, IsolateError>) -> String {
    match result {
        Ok(Variable::Number(n)) => format!("N:{n}"),
        Ok(Variable::String(s)) => format!("S:{s}"),
        Ok(Variable::Bool(b)) => format!("B:{b}"),
        Ok(other) => format!("V:{}", other.to_value()),
        Err(error) => format!("E:{error}"),
    }
}

#[test]
fn temporal_builtins_reproduce_the_recorded_outputs() {
    let mut isolate = Isolate::new();
    let mut actual: BTreeMap<&str, Fingerprint> = BTreeMap::new();
    for (category, source) in corpus::cases() {
        let output = render(isolate.run_standard(&source));
        actual.entry(category).or_default().add(&source, &output);
    }
    let recorded: BTreeMap<&str, Fingerprint> = RECORDED
        .iter()
        .map(|&(category, cases, fnv1a)| (category, Fingerprint { cases, fnv1a }))
        .collect();
    assert_eq!(actual, recorded);
}
