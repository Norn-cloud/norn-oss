use std::collections::BTreeMap;
use std::path::Path;

use crate::norn_style::GUARD;
use crate::violation;
use crate::workspace_policy::{Findings, read};

pub(crate) const LIMITS: &str = "crates/norn-skeleton-guard/effect-exceptions.ts";
type Limits = BTreeMap<String, BTreeMap<String, u32>>;

fn limits(source: &str) -> Result<Limits, String> {
    let (_, json) = source
        .split_once("export const limits: Limits = ")
        .ok_or(LIMITS)?;
    serde_json::from_str(json).map_err(|error| format!("{LIMITS}: {error}"))
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    let old = limits(old)?;
    let mut findings = Vec::new();
    for (path, rules) in limits(current)? {
        for (rule, count) in rules {
            let previous = old
                .get(&path)
                .and_then(|row| row.get(&rule))
                .copied()
                .unwrap_or_default();
            if count > previous {
                findings.push(violation(
                    GUARD,
                    format!("{path}: Effect {rule} exceptions grew from {previous} to {count}"),
                ));
            }
        }
    }
    Ok(findings)
}

pub(crate) fn check(root: &Path) -> Findings {
    Ok(limits(&read(&root.join(LIMITS))?)?
        .into_keys()
        .filter(|path| !root.join(path).is_file())
        .map(|path| violation(GUARD, format!("{path}: remove obsolete Effect exceptions")))
        .collect())
}
