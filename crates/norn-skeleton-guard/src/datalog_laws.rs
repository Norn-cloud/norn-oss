//! Declarative Datalog architectural laws evaluated via `datafox`.
//!
//! Dogfoods `datafox` inside `norn-guard` over structured facts extracted from
//! `crates/*/boundary.toml` and `crates/*/Cargo.toml`, proving workspace
//! acyclicity, transitive Ring-0 isolation, and `allowed_norn` completeness
//! without invoking `cargo metadata`. Also exposes a reusable `datafox`
//! state-machine reachability and deadlock checker.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use datafox::{InMemoryStorage, Value, evaluate, parse_program};
use serde::Deserialize;

use crate::workspace_policy::read;
use crate::{Violation, violation};

const CRATE_LAWS: &str = r#"
reaches(A, B) :- crate_dep(A, B).
reaches(A, C) :- reaches(A, B), crate_dep(B, C).

crate_cycle(A) :- reaches(A, A).
ring_inversion(A, B) :- crate_ring(A, "Zero"), reaches(A, B), non_zero_ring(B).
undeclared_norn_dep(A, B) :- crate_dep(A, B), norn_crate(B), !allowed_norn(A, B).
"#;

const STATE_MACHINE_LAWS: &str = r"
reachable(S) :- initial(S).
reachable(To) :- reachable(From), edge(From, To).
has_exit(From) :- edge(From, _).

unreachable_state(S) :- state(S), !reachable(S).
deadlocked_state(S) :- reachable(S), !terminal(S), !has_exit(S).
";

#[derive(Deserialize)]
struct BoundaryManifest {
    name: String,
    ring: String,
    #[serde(default)]
    allowed_norn: Vec<String>,
}

fn direct_deps(manifest: &toml::Value) -> Vec<String> {
    let mut deps = BTreeSet::new();
    for section in ["dependencies", "build-dependencies"] {
        if let Some(table) = manifest.get(section).and_then(toml::Value::as_table) {
            for (key, spec) in table {
                let target = spec
                    .as_table()
                    .and_then(|t| t.get("package"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or(key.as_str());
                deps.insert(target.to_owned());
            }
        }
    }
    deps.into_iter().collect()
}

fn tuple_pair(tuple: &[Value]) -> Option<(&str, &str)> {
    Some((tuple.first()?.as_str()?, tuple.get(1)?.as_str()?))
}

/// Evaluate the workspace `boundary.toml` + `Cargo.toml` Datalog laws via `datafox`.
///
/// # Errors
///
/// Returns an error if a manifest cannot be read/parsed or the Datalog program fails.
pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let crates_dir = root.join("crates");
    let entries =
        fs::read_dir(&crates_dir).map_err(|err| format!("read {}: {err}", crates_dir.display()))?;

    let mut storage = InMemoryStorage::new();
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", crates_dir.display()))?;
        let path = entry.path();
        if path.is_dir()
            && path.join("boundary.toml").is_file()
            && path.join("Cargo.toml").is_file()
        {
            dirs.push(path);
        }
    }
    dirs.sort();

    for dir in dirs {
        let boundary_path = dir.join("boundary.toml");
        let boundary: BoundaryManifest = toml::from_str(&read(&boundary_path)?)
            .map_err(|err| format!("parse {}: {err}", boundary_path.display()))?;
        let cargo_path = dir.join("Cargo.toml");
        let manifest: toml::Value = toml::from_str(&read(&cargo_path)?)
            .map_err(|err| format!("parse {}: {err}", cargo_path.display()))?;

        let name = boundary.name;
        storage.insert("norn_crate", vec![Value::string(name.as_str())]);
        storage.insert(
            "crate_ring",
            vec![
                Value::string(name.as_str()),
                Value::string(boundary.ring.as_str()),
            ],
        );
        if boundary.ring != "Zero" {
            storage.insert("non_zero_ring", vec![Value::string(name.as_str())]);
        }
        for allowed in boundary.allowed_norn {
            storage.insert(
                "allowed_norn",
                vec![
                    Value::string(name.as_str()),
                    Value::string(allowed.as_str()),
                ],
            );
        }
        for dep in direct_deps(&manifest) {
            storage.insert(
                "crate_dep",
                vec![Value::string(name.as_str()), Value::string(dep.as_str())],
            );
        }
    }

    let program = parse_program(CRATE_LAWS).map_err(|err| format!("parse datalog laws: {err}"))?;
    let derived = evaluate(
        &program,
        &storage,
        Some(&["crate_cycle", "ring_inversion", "undeclared_norn_dep"]),
    )
    .map_err(|err| format!("evaluate datalog laws: {err}"))?;

    let mut violations = Vec::new();
    for tuple in derived.tuples("crate_cycle") {
        if let Some(name) = tuple.first().and_then(Value::as_str) {
            violations.push(violation(
                "datalog-crate-cycle",
                format!(
                    "crates/{name}/Cargo.toml: crate `{name}` participates in a dependency cycle"
                ),
            ));
        }
    }
    for tuple in derived.tuples("ring_inversion") {
        if let Some((from, to)) = tuple_pair(tuple) {
            violations.push(violation(
                "datalog-ring-inversion",
                format!(
                    "crates/{from}/boundary.toml: ring-Zero crate `{from}` transitively reaches non-Zero crate `{to}`"
                ),
            ));
        }
    }
    for tuple in derived.tuples("undeclared_norn_dep") {
        if let Some((from, to)) = tuple_pair(tuple) {
            violations.push(violation(
                "datalog-undeclared-dep",
                format!(
                    "crates/{from}/boundary.toml: `{from}` depends on `{to}` without declaring it in `allowed_norn`"
                ),
            ));
        }
    }
    Ok(violations)
}

/// Evaluate reachability and deadlock freedom for a finite state machine via `datafox`.
///
/// Returns `(unreachable_states, deadlocked_states)`.
///
/// # Errors
///
/// Returns an error if the Datalog program fails to parse or evaluate.
pub fn check_state_machine(
    states: &[&str],
    initial: &str,
    terminals: &[&str],
    edges: &[(&str, &str)],
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut storage = InMemoryStorage::new();
    storage.insert("initial", vec![Value::string(initial)]);
    for &state in states {
        storage.insert("state", vec![Value::string(state)]);
    }
    for &terminal in terminals {
        storage.insert("terminal", vec![Value::string(terminal)]);
    }
    for &(from, to) in edges {
        storage.insert("edge", vec![Value::string(from), Value::string(to)]);
    }
    let program =
        parse_program(STATE_MACHINE_LAWS).map_err(|err| format!("parse state laws: {err}"))?;
    let derived = evaluate(
        &program,
        &storage,
        Some(&["unreachable_state", "deadlocked_state"]),
    )
    .map_err(|err| format!("evaluate state laws: {err}"))?;
    let collect = |pred| {
        let mut out: Vec<String> = derived
            .tuples(pred)
            .iter()
            .filter_map(|t| t.first().and_then(Value::as_str).map(str::to_owned))
            .collect();
        out.sort();
        out
    };
    Ok((collect("unreachable_state"), collect("deadlocked_state")))
}
