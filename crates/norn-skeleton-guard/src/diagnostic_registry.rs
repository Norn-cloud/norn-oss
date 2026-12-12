//! Fast consistency checks for checker diagnostic records and CLI snapshots.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{Value, json};

use crate::{Violation, violation};

const GUARD: &str = "diagnostic-registry";
const CODES: &str = "crates/norn-checker/conformance/diagnostic-codes";
const GUIDANCE: &str = "crates/norn-checker/conformance/diagnostic-guidance.json";
const ENGLISH: &str = "crates/norn-checker/conformance/messages/en.json";
const ARABIC: &str = "crates/norn-checker/conformance/messages/ar.json";
const CLI_SNAPSHOT: &str = "tools/norn-ts/generated/diagnostics.json";
const NON_CODES: &str = "crates/norn-checker/tests/non_code_literals.baseline.json";

fn read_json(root: &Path, path: &str) -> Result<Value, String> {
    let text = fs::read_to_string(root.join(path)).map_err(|error| format!("{path}: {error}"))?;
    serde_json::from_str(&text).map_err(|error| format!("{path}: {error}"))
}

fn string<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

fn message(findings: &mut Vec<Violation>, path: &str, detail: impl AsRef<str>) {
    findings.push(violation(GUARD, format!("{path}: {}", detail.as_ref())));
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.is_dir() {
            rust_files(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

fn source_codes(
    root: &Path,
    non_codes: &BTreeSet<String>,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let pattern = Regex::new(r#""([a-z][a-z0-9_]*(?:\.[a-z0-9_]+){2,})""#)
        .map_err(|error| error.to_string())?;
    let mut files = Vec::new();
    for directory in ["crates/norn-checker/src", "crates/norn-ui-checker/src"] {
        rust_files(&root.join(directory), &mut files)?;
    }
    files.sort();
    let mut emitted = BTreeMap::<String, BTreeSet<String>>::new();
    for file in files {
        if file.file_name().is_some_and(|name| name == "codes.rs") {
            continue;
        }
        let source = fs::read_to_string(&file).map_err(|error| error.to_string())?;
        let relative = file
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .display()
            .to_string();
        for line in source.lines() {
            if line.starts_with("#[cfg(test)]") {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            for capture in pattern.captures_iter(line) {
                if let Some(code) = capture.get(1).map(|value| value.as_str())
                    && !non_codes.contains(code)
                {
                    emitted
                        .entry(code.to_owned())
                        .or_default()
                        .insert(relative.clone());
                }
            }
        }
    }
    Ok(emitted)
}

fn read_codes(
    root: &Path,
    findings: &mut Vec<Violation>,
) -> Result<BTreeMap<String, Value>, String> {
    let directory = root.join(CODES);
    let mut paths: Vec<_> = fs::read_dir(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?
        .map(|entry| {
            entry
                .map(|entry| entry.path())
                .map_err(|error| error.to_string())
        })
        .collect::<Result<_, _>>()?;
    paths.sort();
    let mut codes = BTreeMap::new();
    for path in paths {
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .display()
            .to_string();
        let value: Value = serde_json::from_str(
            &fs::read_to_string(&path).map_err(|error| format!("{relative}: {error}"))?,
        )
        .map_err(|error| format!("{relative}: {error}"))?;
        let Some(code) = string(&value, "code") else {
            message(findings, &relative, "missing string code");
            continue;
        };
        let valid_code = code.split('.').count() == 3
            && code.split('.').all(|segment| {
                !segment.is_empty()
                    && segment.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                    })
            });
        let valid_tier = string(&value, "tier").is_some_and(|tier| {
            matches!(tier, "T0" | "T1" | "T2" | "T3" | "T4" | "T5" | "T6" | "T7")
        });
        let valid_severity = string(&value, "severity")
            .is_some_and(|severity| matches!(severity, "error" | "warning" | "info"));
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(code) {
            message(
                findings,
                &relative,
                "filename must match the stable diagnostic code",
            );
        }
        if !valid_code
            || !valid_tier
            || !valid_severity
            || string(&value, "message").is_none_or(str::is_empty)
            || string(&value, "since").is_none_or(str::is_empty)
        {
            message(
                findings,
                &relative,
                "invalid code identity or diagnostic metadata",
            );
        }
        match codes.entry(code.to_owned()) {
            Entry::Vacant(slot) => {
                slot.insert(value);
            }
            Entry::Occupied(slot) => {
                message(
                    findings,
                    &relative,
                    format!("duplicate code {}", slot.key()),
                );
            }
        }
    }
    if codes.is_empty() {
        message(findings, CODES, "no diagnostic codes registered");
    }
    Ok(codes)
}

fn read_guidance(
    root: &Path,
    codes: &BTreeMap<String, Value>,
    findings: &mut Vec<Violation>,
) -> Result<BTreeMap<String, Value>, String> {
    let value = read_json(root, GUIDANCE)?;
    let Some(rows) = value.as_array() else {
        return Err(format!("{GUIDANCE}: expected an array"));
    };
    let mut guidance = BTreeMap::new();
    for row in rows {
        let Some(code) = string(row, "code") else {
            message(findings, GUIDANCE, "entry has no string code");
            continue;
        };
        let fix = string(row, "fix").filter(|value| !value.trim().is_empty());
        let no_fix = string(row, "no_fix").filter(|value| !value.trim().is_empty());
        if fix.is_some() == no_fix.is_some() {
            message(
                findings,
                GUIDANCE,
                format!("{code}: supply exactly one non-empty fix or no_fix"),
            );
        }
        if !codes.contains_key(code) {
            message(
                findings,
                GUIDANCE,
                format!("{code}: guidance has no diagnostic record"),
            );
        }
        if guidance.insert(code.to_owned(), row.clone()).is_some() {
            message(findings, GUIDANCE, format!("{code}: duplicate guidance"));
        }
    }
    for code in codes.keys() {
        if !guidance.contains_key(code) {
            message(
                findings,
                GUIDANCE,
                format!("{code}: diagnostic has no guidance"),
            );
        }
    }
    Ok(guidance)
}

fn check_snapshot(
    root: &Path,
    codes: &BTreeMap<String, Value>,
    guidance: &BTreeMap<String, Value>,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let expected: Vec<_> = codes
        .iter()
        .filter_map(|(code, record)| {
            let guide = guidance.get(code)?;
            Some(json!({
                "code": code,
                "tier": record.get("tier"),
                "severity": record.get("severity"),
                "message": record.get("message"),
                "fix": guide.get("fix"),
                "no_fix": guide.get("no_fix"),
            }))
        })
        .collect();
    if read_json(root, CLI_SNAPSHOT)? != json!({"codes": expected}) {
        message(
            findings,
            CLI_SNAPSHOT,
            "generated CLI diagnostics do not match registered codes and guidance",
        );
    }
    Ok(())
}

fn check_messages(
    root: &Path,
    codes: &BTreeMap<String, Value>,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let english = read_json(root, ENGLISH)?;
    let arabic = read_json(root, ARABIC)?;
    let english = english
        .get("messages")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{ENGLISH}: missing messages object"))?;
    let arabic = arabic
        .get("messages")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{ARABIC}: missing messages object"))?;
    let expected: BTreeSet<_> = codes.keys().collect();
    if english.keys().collect::<BTreeSet<_>>() != expected
        || arabic.keys().collect::<BTreeSet<_>>() != expected
    {
        message(
            findings,
            ENGLISH,
            "English and Arabic diagnostic message keys must exactly match registered codes",
        );
    }
    for (locale, messages, path) in [("en", english, ENGLISH), ("ar", arabic, ARABIC)] {
        for code in codes.keys() {
            if messages
                .get(code)
                .and_then(|record| string(record, "message"))
                .is_none_or(|text| text.trim().is_empty())
            {
                message(
                    findings,
                    path,
                    format!("{code}: missing or empty {locale} message"),
                );
            }
        }
    }
    Ok(())
}

fn check_emissions(
    root: &Path,
    codes: &BTreeMap<String, Value>,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let baseline: Value = read_json(root, NON_CODES)?;
    let non_codes: BTreeSet<String> = baseline
        .get("non_code_literals")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{NON_CODES}: missing non_code_literals array"))?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for (code, locations) in source_codes(root, &non_codes)? {
        if !codes.contains_key(&code) {
            let location = locations.iter().next().map(String::as_str).unwrap_or(CODES);
            message(
                findings,
                location,
                format!("emitted diagnostic {code} is unregistered"),
            );
        }
    }
    Ok(())
}

/// Verify that emitted checker codes, guidance, localized messages, and the CLI snapshot agree.
pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    let codes = read_codes(root, &mut findings)?;
    let guidance = read_guidance(root, &codes, &mut findings)?;
    check_snapshot(root, &codes, &guidance, &mut findings)?;
    check_messages(root, &codes, &mut findings)?;
    check_emissions(root, &codes, &mut findings)?;
    Ok(findings)
}
