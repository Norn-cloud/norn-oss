//! Shared source scan and count baselines for production AST guards.

use std::collections::BTreeMap;
use std::path::Path;

use proc_macro2::Span;
use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind, strip_shebang};
use syn::visit::Visit;

use crate::config::ProductionAst;
use crate::dead_enum_variants::{self, Variants};
use crate::production_ast::scan_crate;
use crate::runtime_reachability::read_baseline;
use crate::workspace_policy::read;
use crate::{GUARD_CRATE, Violation, no_float_money, perf_antipatterns, violation};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Allowance {
    Perf,
    Sql,
    Float,
}

pub(crate) fn allowance(comment: &str) -> Option<Allowance> {
    let directive = comment
        .strip_prefix("//")?
        .trim_start()
        .strip_prefix("norn-guard:")?;
    match directive.split_whitespace().next()? {
        "allow-perf-antipattern" => Some(Allowance::Perf),
        "allow-loop-sql" => Some(Allowance::Sql),
        "allow-float" => Some(Allowance::Float),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Allowances(Vec<(usize, Allowance)>);

impl Allowances {
    fn scan(text: &str) -> Self {
        if !text.contains("norn-guard:") {
            return Self::default();
        }
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let body = text
            .get(strip_shebang(text).unwrap_or_default()..)
            .unwrap_or(text);
        let mut cursor = Cursor::new(body, FrontmatterAllowed::Yes);
        let mut previous = text;
        let mut line = 1usize;
        let mut entries = Vec::new();
        loop {
            let remaining = cursor.as_str();
            let token = cursor.advance_token();
            if token.kind == TokenKind::Eof {
                break;
            }
            if matches!(token.kind, TokenKind::LineComment { doc_style: None })
                && let Some(directive) = remaining
                    .get(..usize::try_from(token.len).unwrap_or_default())
                    .and_then(allowance)
            {
                let consumed = previous.len().saturating_sub(remaining.len());
                if let Some(prefix) = previous.get(..consumed) {
                    line = line.saturating_add(prefix.matches('\n').count());
                }
                previous = remaining;
                entries.push((line, directive));
            }
        }
        Self(entries)
    }

    pub(crate) fn allows(&self, allowance: Allowance, line: usize) -> bool {
        self.0.binary_search(&(line, allowance)).is_ok()
            || self
                .0
                .binary_search(&(line.saturating_sub(1), allowance))
                .is_ok()
    }
}

pub(crate) type Counts = BTreeMap<String, usize>;

pub(crate) fn read_counts(root: &Path, path: &Path) -> Result<Counts, String> {
    let counts: Counts = serde_json::from_str(&read(&root.join(path))?)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    if counts.values().any(|count| *count == 0) {
        return Err(format!("{} must contain positive counts", path.display()));
    }
    Ok(counts)
}

#[derive(Default)]
struct Counted(BTreeMap<String, Vec<Violation>>);

impl Counted {
    fn check(mut self, baseline: &Counts) -> Vec<Violation> {
        let stale = baseline.iter().filter_map(|(key, limit)| {
            let measured = self.0.get(key).map_or(0, Vec::len);
            (measured < *limit).then(|| violation(
                "source-baseline-stale",
                format!("{key}: measured {measured}, baseline {limit}; lower or remove this baseline entry"),
            ))
        }).collect::<Vec<_>>();
        let mut findings = stale;
        for (key, occurrences) in &mut self.0 {
            if occurrences.len() > baseline.get(key).copied().unwrap_or_default() {
                findings.append(occurrences);
            }
        }
        findings
    }
}

pub(crate) struct Occurrences<'a> {
    file: &'a Path,
    per_rule: bool,
    counts: &'a mut Counted,
}

impl Occurrences<'_> {
    pub(crate) fn record(&mut self, span: Span, rule: &'static str, detail: &str) {
        let file = self.file.display();
        let key = if self.per_rule {
            format!("{file}:{rule}")
        } else {
            file.to_string()
        };
        let start = span.start();
        self.counts.0.entry(key).or_default().push(violation(
            rule,
            format!(
                "{file}:{}:{}: {detail}",
                start.line,
                start.column.saturating_add(1)
            ),
        ));
    }
}

pub(crate) type Checks = BTreeMap<&'static str, Vec<Violation>>;

#[derive(Default)]
struct Scans {
    perf: Option<Counted>,
    money: Option<Counted>,
    variants: Option<Variants>,
}

impl Scans {
    fn file(&mut self, krate: &str, file: &Path, text: &str, syntax: &syn::File, monetary: bool) {
        let allowances = Allowances::scan(text);
        if let Some(counts) = &mut self.perf {
            let mut occurrences = Occurrences {
                file,
                per_rule: true,
                counts,
            };
            perf_antipatterns::Scan::new(&mut occurrences, &allowances).visit_file(syntax);
        }
        if let Some(counts) = &mut self.money {
            let mut occurrences = Occurrences {
                file,
                per_rule: false,
                counts,
            };
            no_float_money::Scan::new(&mut occurrences, &allowances, monetary).visit_file(syntax);
        }
        if let Some(variants) = &mut self.variants {
            variants.scan(krate, file, syntax);
        }
    }

    fn finish(self, root: &Path, config: &ProductionAst) -> Result<Checks, String> {
        let mut checks = BTreeMap::new();
        if let Some(perf) = self.perf {
            checks.insert(
                perf_antipatterns::GUARD,
                perf.check(&read_counts(root, &config.perf_baseline)?),
            );
        }
        if let Some(money) = self.money {
            checks.insert(
                no_float_money::GUARD,
                money.check(&read_counts(root, &config.money_baseline)?),
            );
        }
        if let Some(variants) = self.variants {
            checks.insert(
                dead_enum_variants::GUARD,
                variants.check(&read_baseline(root, &config.variant_baseline)?),
            );
        }
        Ok(checks)
    }
}

pub(crate) fn check(
    root: &Path,
    config: &ProductionAst,
    chosen: &[&str],
) -> Result<Checks, String> {
    let mut scans = Scans {
        perf: chosen
            .contains(&perf_antipatterns::GUARD)
            .then(Counted::default),
        money: chosen
            .contains(&no_float_money::GUARD)
            .then(Counted::default),
        variants: chosen
            .contains(&dead_enum_variants::GUARD)
            .then(Variants::default),
    };
    if scans.perf.is_none() && scans.money.is_none() && scans.variants.is_none() {
        return Ok(BTreeMap::new());
    }
    let dir = root.join("crates");
    if dir.is_dir() {
        let entries = std::fs::read_dir(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| err.to_string())?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let src = entry.path().join("src");
            if matches!(name, GUARD_CRATE | "norn-testkit") || !src.is_dir() {
                continue;
            }
            scan_crate(
                root,
                &src,
                no_float_money::monetary,
                |file, text, syntax, scoped| {
                    scans.file(name, file, text, syntax, scoped);
                },
            )?;
        }
    }
    scans.finish(root, config)
}
