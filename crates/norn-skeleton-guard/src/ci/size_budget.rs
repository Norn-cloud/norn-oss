#![doc = " Binary and WebAssembly artifact size budget enforcement."]

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use crate::workspace_policy::FileEntry as Entry;
use crate::{Violation, violation};

mod budgets;

pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/src/ci/size_budget/budgets.rs";
pub(crate) const FIXTURE_GUARD: &str = "fixture-byte-budget";

struct Budget {
    name: &'static str,
    max_bytes: u64,
    paths: &'static [&'static str],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BudgetEntry {
    name: String,
    max_bytes: u64,
    paths: Vec<String>,
}

fn validate(entries: &[BudgetEntry], kind: &str, label: &str) -> Result<(), String> {
    let mut names = BTreeMap::new();
    for e in entries {
        if e.name.trim().is_empty()
            || e.max_bytes == 0
            || e.paths.is_empty()
            || e.paths.iter().any(|p| p.trim().is_empty())
        {
            return Err(format!(
                "{label}: {kind} {:?} needs name, max_bytes, paths",
                e.name
            ));
        }
        if names.insert(e.name.as_str(), e.max_bytes).is_some() {
            return Err(format!("{label}: duplicate {kind} {:?}", e.name));
        }
    }
    Ok(())
}

fn typed() -> Result<(Vec<BudgetEntry>, Vec<BudgetEntry>), String> {
    let conv = |b: &Budget| BudgetEntry {
        name: b.name.to_owned(),
        max_bytes: b.max_bytes,
        paths: b.paths.iter().map(|&p| p.to_owned()).collect(),
    };
    let (a, d): (Vec<_>, Vec<_>) = (
        budgets::ARTIFACTS.iter().map(conv).collect(),
        budgets::DIRECTORIES.iter().map(conv).collect(),
    );
    validate(&a, "artifact", MANIFEST)?;
    validate(&d, "directory", MANIFEST)?;
    Ok((a, d))
}

fn collect_strings(expr: &syn::Expr, out: &mut Vec<String>) {
    if let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(t),
        ..
    }) = expr
    {
        out.push(t.value());
    } else if let syn::Expr::Reference(r) = expr {
        collect_strings(&r.expr, out);
    } else if let syn::Expr::Array(a) = expr {
        for e in &a.elems {
            collect_strings(e, out);
        }
    }
}

fn parse_manifest(text: &str, label: &str) -> Result<(Vec<BudgetEntry>, Vec<BudgetEntry>), String> {
    let file = syn::parse_file(text).map_err(|e| format!("{label}: {e}"))?;
    let (mut art, mut dir) = (Vec::new(), Vec::new());
    for item in &file.items {
        let syn::Item::Const(item) = item else {
            continue;
        };
        let mut expr = &*item.expr;
        while let syn::Expr::Reference(r) = expr {
            expr = &r.expr;
        }
        let syn::Expr::Array(arr) = expr else {
            continue;
        };
        let entries: Vec<_> = arr
            .elems
            .iter()
            .map(|e| {
                let syn::Expr::Struct(b) = e else {
                    return Err(format!("{label}: expected Budget literals"));
                };
                let mut entry = BudgetEntry {
                    name: String::new(),
                    max_bytes: 0,
                    paths: Vec::new(),
                };
                for f in &b.fields {
                    let syn::Member::Named(k) = &f.member else {
                        continue;
                    };
                    let mut strs = Vec::new();
                    collect_strings(&f.expr, &mut strs);
                    match k.to_string().as_str() {
                        "name" => entry.name = strs.concat(),
                        "paths" => entry.paths = strs,
                        "max_bytes" => {
                            if let syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Int(i),
                                ..
                            }) = &f.expr
                            {
                                entry.max_bytes = i.base10_parse().map_err(|e| e.to_string())?;
                            }
                        }
                        _ => {}
                    }
                }
                Ok(entry)
            })
            .collect::<Result<_, _>>()?;
        if item.ident == "ARTIFACTS" {
            art = entries;
        } else if item.ident == "DIRECTORIES" {
            dir = entries;
        }
    }
    validate(&art, "artifact", label)?;
    validate(&dir, "directory", label)?;
    Ok((art, dir))
}

fn directory_bytes(root: &Path, files: &[Entry], patterns: &[String]) -> Result<u64, String> {
    let globs: Vec<Vec<&str>> = patterns
        .iter()
        .map(|p| {
            let s: Vec<&str> = p.split('/').collect();
            if p.starts_with('/') || s.iter().any(|x| matches!(*x, "" | "." | "..")) {
                Err(format!("invalid directory pattern {p:?}"))
            } else {
                Ok(s)
            }
        })
        .collect::<Result<_, _>>()?;
    let mut total = 0u64;
    for file in files {
        let parts: Vec<&str> = file.path.split('/').collect();
        if !globs.iter().any(|g| {
            parts.len() > g.len() && g.iter().zip(&parts).all(|(w, p)| *w == "*" || w == p)
        }) {
            continue;
        }
        match root.join(&file.path).symlink_metadata() {
            Ok(m) if m.is_file() => total = total.saturating_add(m.len()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("stat {}: {e}", file.path)),
        }
    }
    Ok(total)
}

pub(crate) fn check_directories(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let (_, dirs) = typed()?;
    let mut out = Vec::new();
    for e in &dirs {
        let bytes = directory_bytes(root, files, &e.paths)?;
        if bytes > e.max_bytes {
            out.push(violation(
                FIXTURE_GUARD,
                format!(
                    "{MANIFEST}: {} ({}): {bytes} > {} bytes",
                    e.name,
                    e.paths.join(", "),
                    e.max_bytes
                ),
            ));
        }
    }
    Ok(out)
}

pub(crate) fn monotonic(old: &str, current: &str) -> Result<Vec<Violation>, String> {
    let ((pa, pd), (na, nd)) = (
        parse_manifest(old, MANIFEST)?,
        parse_manifest(current, MANIFEST)?,
    );
    let mut out = Vec::new();
    for (kind, prev, now) in [("artifact", &pa, &na), ("directory", &pd, &nd)] {
        let by_name: BTreeMap<&str, &BudgetEntry> =
            now.iter().map(|e| (e.name.as_str(), e)).collect();
        for e in prev {
            let Some(&cur) = by_name.get(e.name.as_str()) else {
                out.push(violation(
                    "baseline-removed-entry",
                    format!("{MANIFEST}: {kind} {:?} was removed", e.name),
                ));
                continue;
            };
            if cur.max_bytes > e.max_bytes {
                out.push(violation(
                    "baseline-raised-count",
                    format!(
                        "{MANIFEST}.{}: ceiling rose {} -> {}",
                        e.name, e.max_bytes, cur.max_bytes
                    ),
                ));
            }
            for p in e.paths.iter().filter(|p| !cur.paths.contains(*p)) {
                out.push(violation(
                    "baseline-removed-entry",
                    format!("{MANIFEST}.{}: path {p:?} was removed", e.name),
                ));
            }
        }
    }
    Ok(out)
}

#[expect(
    clippy::too_many_lines,
    reason = "checks single artifact or full workspace size budgets"
)]
pub fn run(root: &Path, check: Option<&Path>) -> Result<bool, String> {
    let (artifacts, dirs) = typed()?;
    let (mut passed, mut failed) = (Vec::new(), Vec::new());
    let mut record = |e: &BudgetEntry, disp: &str, bytes: u64| {
        if bytes <= e.max_bytes {
            passed.push(format!(
                "size-budget OK: {} ({disp}): {bytes} / {} bytes",
                e.name, e.max_bytes
            ));
        } else {
            failed.push(format!(
                "size-budget FAIL: {} ({disp}): {bytes} > {} bytes",
                e.name, e.max_bytes
            ));
        }
    };
    if let Some(target) = check {
        let abs = if target.is_absolute() {
            target.to_path_buf()
        } else {
            root.join(target)
        };
        let rel = abs
            .strip_prefix(root)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        let entry = artifacts
            .iter()
            .find(|e| {
                e.paths.iter().any(|p| {
                    rel == *p
                        || rel
                            .strip_suffix(p.as_str())
                            .is_some_and(|pre| pre.ends_with('/'))
                }) || abs
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|n| n == e.name)
            })
            .ok_or_else(|| {
                format!(
                    "{MANIFEST}: no size budget entry matches {}",
                    target.display()
                )
            })?;
        let disp = target.display().to_string();
        if abs.is_file() {
            record(
                entry,
                &disp,
                std::fs::metadata(&abs)
                    .map_err(|e| format!("stat {}: {e}", abs.display()))?
                    .len(),
            );
        } else {
            passed.push(format!(
                "size-budget SKIP: {} ({disp}): not built",
                entry.name
            ));
        }
    } else {
        for e in &artifacts {
            for rel in &e.paths {
                let abs = root.join(rel);
                if abs.is_file() {
                    record(
                        e,
                        rel,
                        std::fs::metadata(&abs)
                            .map_err(|err| format!("stat {}: {err}", abs.display()))?
                            .len(),
                    );
                }
            }
        }
        if !dirs.is_empty() {
            let files = crate::workspace_policy::list_files(root)?;
            for e in &dirs {
                record(
                    e,
                    &e.paths.join(", "),
                    directory_bytes(root, &files, &e.paths)?,
                );
            }
        }
    }
    let mut stdout = io::stdout().lock();
    if passed.is_empty() && failed.is_empty() {
        writeln!(
            stdout,
            "size-budget: no budgeted artifacts built in this job"
        )
        .map_err(|e| format!("output error: {e}"))?;
    } else {
        for l in &passed {
            writeln!(stdout, "{l}").map_err(|e| format!("output error: {e}"))?;
        }
    }
    if !failed.is_empty() {
        let mut stderr = io::stderr().lock();
        for l in &failed {
            writeln!(stderr, "{l}").map_err(|e| format!("output error: {e}"))?;
        }
    }
    Ok(failed.is_empty())
}
