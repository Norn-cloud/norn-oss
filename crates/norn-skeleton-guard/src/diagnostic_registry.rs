//! Fast consistency checks for checker diagnostic records and CLI snapshots.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{Value, json};

use crate::{Violation, violation};

const GUARD: &str = "diagnostic-registry";
const CODES: &str = "crates/norn-checker/src/codes/declarations";
const CODES_MOD: &str = "crates/norn-checker/src/codes/declarations/mod.rs";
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
        let rel_path = file.strip_prefix(root).map_err(|error| error.to_string())?;
        if file.file_name().is_some_and(|name| name == "codes.rs") || rel_path.starts_with(CODES) {
            continue;
        }
        let source = fs::read_to_string(&file).map_err(|error| error.to_string())?;
        let relative = rel_path.display().to_string();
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

fn unwrap_ref(mut expr: &syn::Expr) -> &syn::Expr {
    while let syn::Expr::Reference(reference) = expr {
        expr = &reference.expr;
    }
    expr
}

fn path_pair(expr: &syn::Expr) -> Option<(String, String)> {
    let syn::Expr::Path(path) = expr else {
        return None;
    };
    if path.qself.is_some() || path.path.leading_colon.is_some() {
        return None;
    }
    let mut segments = path.path.segments.iter();
    let first = segments.next()?;
    let second = segments.next()?;
    if segments.next().is_some()
        || !matches!(first.arguments, syn::PathArguments::None)
        || !matches!(second.arguments, syn::PathArguments::None)
    {
        return None;
    }
    Some((first.ident.to_string(), second.ident.to_string()))
}

fn str_literal(expr: &syn::Expr) -> Option<String> {
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(text),
        ..
    }) = expr
    else {
        return None;
    };
    Some(text.value())
}

fn parse_mod_index(
    root: &Path,
    findings: &mut Vec<Violation>,
) -> Result<(BTreeSet<String>, Vec<String>), String> {
    let text = fs::read_to_string(root.join(CODES_MOD))
        .map_err(|error| format!("{CODES_MOD}: {error}"))?;
    let syntax = syn::parse_file(&text).map_err(|error| format!("{CODES_MOD}: {error}"))?;
    let mut mods = BTreeSet::new();
    let mut groups = Vec::new();
    let mut seen_groups = BTreeSet::new();
    let mut found_groups = false;
    for item in &syntax.items {
        if let syn::Item::Mod(decl) = item
            && decl.content.is_none()
        {
            mods.insert(decl.ident.to_string());
        } else if let syn::Item::Const(decl) = item
            && decl.ident == "GROUPS"
        {
            found_groups = true;
            let syn::Expr::Array(array) = unwrap_ref(&decl.expr) else {
                message(
                    findings,
                    CODES_MOD,
                    "GROUPS must be a slice of module CODES",
                );
                continue;
            };
            for elem in &array.elems {
                if let Some((module, constant)) = path_pair(elem)
                    && constant == "CODES"
                {
                    if seen_groups.insert(module.clone()) {
                        groups.push(module);
                    } else {
                        message(
                            findings,
                            CODES_MOD,
                            format!("duplicate group {module}::CODES in GROUPS"),
                        );
                    }
                } else {
                    message(
                        findings,
                        CODES_MOD,
                        "GROUPS entries must reference `<module>::CODES`",
                    );
                }
            }
        }
    }
    if !found_groups {
        message(findings, CODES_MOD, "missing GROUPS constant");
    }
    Ok((mods, groups))
}

fn declared_modules(root: &Path, findings: &mut Vec<Violation>) -> Result<Vec<String>, String> {
    let (mods, groups) = parse_mod_index(root, findings)?;
    let group_set: BTreeSet<&str> = groups.iter().map(String::as_str).collect();
    let directory = root.join(CODES);
    let mut disk = BTreeSet::new();
    for entry in
        fs::read_dir(&directory).map_err(|error| format!("{}: {error}", directory.display()))?
    {
        let path = entry.map_err(|error| error.to_string())?.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .display()
            .to_string();
        if !path.is_file() || path.extension().is_none_or(|ext| ext != "rs") {
            message(
                findings,
                &relative,
                "unexpected non-Rust entry in diagnostic declarations",
            );
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
            message(findings, &relative, "invalid diagnostic module filename");
            continue;
        };
        if stem != "mod" {
            disk.insert(stem.to_owned());
        }
    }
    for name in &disk {
        if !mods.contains(name) || !group_set.contains(name.as_str()) {
            message(
                findings,
                CODES_MOD,
                format!("declaration module {name}.rs must be declared and listed in GROUPS"),
            );
        }
    }
    for name in &mods {
        if !group_set.contains(name.as_str()) {
            message(
                findings,
                CODES_MOD,
                format!("declared module {name} is missing from GROUPS"),
            );
        }
    }
    for name in &groups {
        if !mods.contains(name) {
            message(
                findings,
                CODES_MOD,
                format!("GROUPS entry {name}::CODES has no mod {name}; declaration"),
            );
        }
    }
    Ok(groups)
}

fn parse_decl(expr: &syn::Expr, relative: &str, findings: &mut Vec<Violation>) -> Option<Value> {
    let syn::Expr::Struct(record) = expr else {
        message(findings, relative, "expected CodeDecl struct literal");
        return None;
    };
    if record.qself.is_some() || record.rest.is_some() || !record.path.is_ident("CodeDecl") {
        message(findings, relative, "expected plain CodeDecl struct literal");
        return None;
    }
    let mut code = None;
    let mut tier = None;
    let mut severity = None;
    let mut text = None;
    let mut since = None;
    let mut valid = true;
    for field in &record.fields {
        let syn::Member::Named(ident) = &field.member else {
            valid = false;
            continue;
        };
        match ident.to_string().as_str() {
            "code" if code.is_none() => code = str_literal(&field.expr),
            "tier" if tier.is_none() => {
                tier = path_pair(&field.expr)
                    .filter(|(owner, _)| owner == "Tier")
                    .map(|(_, variant)| variant);
            }
            "severity" if severity.is_none() => {
                severity = path_pair(&field.expr)
                    .filter(|(owner, _)| owner == "Severity")
                    .and_then(|(_, variant)| match variant.as_str() {
                        "Error" => Some("error"),
                        "Warning" => Some("warning"),
                        "Info" => Some("info"),
                        _ => None,
                    });
            }
            "message" if text.is_none() => text = str_literal(&field.expr),
            "since" if since.is_none() => since = str_literal(&field.expr),
            _ => valid = false,
        }
    }
    let (Some(code), Some(tier), Some(severity), Some(text), Some(since)) =
        (code, tier, severity, text, since)
    else {
        message(findings, relative, "incomplete or invalid CodeDecl fields");
        return None;
    };
    let valid_code = code.split('.').count() == 3
        && code.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        });
    let valid_tier = matches!(
        tier.as_str(),
        "T0" | "T1" | "T2" | "T3" | "T4" | "T5" | "T6" | "T7"
    );
    if !valid || !valid_code || !valid_tier || text.trim().is_empty() || since.trim().is_empty() {
        message(
            findings,
            relative,
            format!("{code}: invalid code identity or diagnostic metadata"),
        );
    }
    Some(json!({
        "code": code,
        "tier": tier,
        "severity": severity,
        "message": text,
        "since": since,
    }))
}

fn read_codes(
    root: &Path,
    findings: &mut Vec<Violation>,
) -> Result<BTreeMap<String, Value>, String> {
    let modules = declared_modules(root, findings)?;
    let mut codes = BTreeMap::new();
    for module in modules {
        let relative = format!("{CODES}/{module}.rs");
        let text = fs::read_to_string(root.join(&relative))
            .map_err(|error| format!("{relative}: {error}"))?;
        let syntax = syn::parse_file(&text).map_err(|error| format!("{relative}: {error}"))?;
        let mut found_codes = false;
        for item in &syntax.items {
            let syn::Item::Const(decl) = item else {
                continue;
            };
            if decl.ident != "CODES" {
                continue;
            }
            if found_codes {
                message(findings, &relative, "duplicate CODES constant");
                continue;
            }
            found_codes = true;
            let syn::Expr::Array(array) = unwrap_ref(&decl.expr) else {
                message(findings, &relative, "CODES must be a slice of CodeDecl");
                continue;
            };
            for elem in &array.elems {
                let Some(value) = parse_decl(elem, &relative, findings) else {
                    continue;
                };
                let Some(code) = string(&value, "code").map(str::to_owned) else {
                    continue;
                };
                match codes.entry(code) {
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
        }
        if !found_codes {
            message(findings, &relative, "missing CODES constant");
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
            let location = locations.first().map_or(CODES, String::as_str);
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
