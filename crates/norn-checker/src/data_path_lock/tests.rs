use serde_json::Value;

use super::{DataPathLockfile as Lock, derive_data_path_lockfile, diff_data_path_lockfiles};

fn lock(set: Vec<Value>) -> Lock {
    derive_data_path_lockfile(&serde_json::from_value::<Vec<_>>(Value::Array(set)).unwrap())
}

#[test]
fn deltas_are_monotone_and_lockfiles_canonical() {
    let text = include_str!("../../tests/fixtures/data_path_lock.json");
    let fixture: Value = serde_json::from_str(text).unwrap();
    let base = lock(fixture["baseline"].as_array().unwrap().clone());
    let wire = base.to_json_value().unwrap();
    assert_eq!(Lock::from_json_value(&wire), Ok(base.clone()));
    for (key, forged) in [("digest", "sha256:00"), ("format", "norn.data_path_lock/0")] {
        let mut tampered = wire.clone();
        tampered[key] = Value::from(forged);
        assert!(Lock::from_json_value(&tampered).is_err(), "{key}");
    }
    for case in fixture["cases"].as_array().unwrap() {
        let set = case["set"].as_array().unwrap();
        let candidate = lock(set.clone());
        let reversed: Vec<_> = set.iter().rev().cloned().collect();
        for order in [reversed, [&set[1..], &set[..1]].concat()] {
            assert_eq!(lock(order).digest(), candidate.digest());
        }
        let delta = diff_data_path_lockfiles(&base, &candidate).to_json_value();
        let report = format!("{}: {delta}", case["name"]);
        assert_eq!(delta["verdict"], case["verdict"], "{report}");
        let needles = case["contains"].as_array().unwrap();
        for needle in needles.iter().filter_map(Value::as_str) {
            assert!(report.contains(needle), "{needle} in {report}");
        }
    }
}
