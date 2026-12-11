//! Shared source scan and count baselines for production AST guards.

use std::collections::BTreeMap;
use std::path::Path;

use proc_macro2::Span;
use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind, strip_shebang};
use syn::visit::Visit;

use crate::config::ProductionAst;
use crate::dead_enum_variants::{self, Variants};
use crate::production_ast::{ModuleGraph, source_crate};
use crate::runtime_reachability::read_baseline;
use crate::workspace_policy::read;
use crate::{
    Violation, disclosure_boundary, no_float_money, no_wire_usize, perf_antipatterns,
    stub_boundary_args, violation,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Allowance {
    Perf,
    Sql,
    Float,
    Disclosure,
    StubBoundary,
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
        "allow-raw-disclosure" => Some(Allowance::Disclosure),
        "allow-stub-boundary-arg" => Some(Allowance::StubBoundary),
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

    #[cfg(test)]
    pub(crate) fn scan_for_test(text: &str) -> Self {
        Self::scan(text)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Rule {
    Linear,
    Heavy,
    Sql,
    Float,
    Disclosure,
    StubBoundary,
    WireUsize,
}

impl Rule {
    const fn label(self) -> &'static str {
        match self {
            Self::Linear => "loop-linear-scan",
            Self::Heavy => "loop-heavy-work",
            Self::Sql => "loop-sql",
            Self::Float => no_float_money::GUARD,
            Self::Disclosure => disclosure_boundary::GUARD,
            Self::StubBoundary => stub_boundary_args::GUARD,
            Self::WireUsize => no_wire_usize::GUARD,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct Occurrence(Rule, usize, usize, String);

pub(crate) type Occurrences = Vec<Occurrence>;

pub(crate) fn occurrence(span: Span, rule: Rule, detail: String) -> Occurrence {
    let start = span.start();
    Occurrence(rule, start.line, start.column.saturating_add(1), detail)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct FileOccurrences {
    pub(crate) perf: Occurrences,
    pub(crate) money: Occurrences,
    pub(crate) inline_money: Occurrences,
    pub(crate) disclosure: Occurrences,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) stub_boundary: Occurrences,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) wire_usize: Occurrences,
}

pub(crate) fn summarize(
    krate: &str,
    text: &str,
    syntax: &syn::File,
    boundary: bool,
) -> FileOccurrences {
    let allowances = Allowances::scan(text);
    let mut facts = FileOccurrences::default();
    perf_antipatterns::Scan::new(&mut facts.perf, &allowances).visit_file(syntax);
    if text.contains("f32") || text.contains("f64") {
        no_float_money::Scan::new(&mut facts.money, &allowances, true).visit_file(syntax);
        if !facts.money.is_empty() {
            no_float_money::Scan::new(&mut facts.inline_money, &allowances, false)
                .visit_file(syntax);
        }
    }
    if boundary
        && ["ObjectRecord", "QueryResult", "NumericTrace"]
            .iter()
            .any(|name| text.contains(name))
    {
        disclosure_boundary::Scan {
            findings: &mut facts.disclosure,
            allowances: &allowances,
        }
        .visit_file(syntax);
    }
    if stub_boundary_args::scans(krate) {
        stub_boundary_args::Scan {
            findings: &mut facts.stub_boundary,
            allowances: &allowances,
        }
        .visit_file(syntax);
    }
    if no_wire_usize::scans(krate) && (text.contains("usize") || text.contains("isize")) {
        no_wire_usize::Scan {
            findings: &mut facts.wire_usize,
        }
        .visit_file(syntax);
    }
    facts
}

impl Counted {
    fn record(&mut self, path: &Path, occurrences: &[Occurrence], per_rule: bool) {
        let path = path.display();
        for Occurrence(rule, line, column, detail) in occurrences {
            let rule = rule.label();
            let key = if rule == disclosure_boundary::GUARD {
                format!("{path}:{detail}")
            } else if per_rule {
                format!("{path}:{rule}")
            } else {
                path.to_string()
            };
            self.0.entry(key).or_default().push(violation(
                rule,
                if rule == disclosure_boundary::GUARD {
                    format!("{path}:{line}:{column}: {detail} needs a sealed Disclosed type")
                } else {
                    format!("{path}:{line}:{column}: {detail}")
                },
            ));
        }
    }
}

pub(crate) type Checks = BTreeMap<&'static str, Vec<Violation>>;

#[derive(Default)]
struct Scans {
    perf: Option<Counted>,
    money: Option<Counted>,
    variants: Option<Variants>,
    disclosure: Option<Counted>,
    stub_boundary: Option<Vec<Violation>>,
    wire_usize: Option<Vec<Violation>>,
}

impl Scans {
    fn finish<'a>(
        self,
        root: &Path,
        config: &ProductionAst,
        variants_files: impl Iterator<Item = &'a dead_enum_variants::FileVariants>,
    ) -> Result<Checks, String> {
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
        if let Some(disclosure) = self.disclosure {
            checks.insert(
                disclosure_boundary::GUARD,
                disclosure.check(&read_counts(
                    root,
                    Path::new(disclosure_boundary::BASELINE),
                )?),
            );
        }
        if let Some(variants) = self.variants {
            checks.insert(
                dead_enum_variants::GUARD,
                variants.check(
                    &read_baseline(root, &config.variant_baseline)?,
                    variants_files,
                ),
            );
        }
        if let Some(stub_boundary) = self.stub_boundary {
            checks.insert(stub_boundary_args::GUARD, stub_boundary);
        }
        if let Some(wire_usize) = self.wire_usize {
            checks.insert(no_wire_usize::GUARD, wire_usize);
        }
        Ok(checks)
    }
}

pub(crate) fn check(
    root: &Path,
    config: &ProductionAst,
    chosen: &[&str],
    graph: &ModuleGraph<'_>,
) -> Result<Checks, String> {
    let mut scans = Scans {
        disclosure: chosen
            .contains(&disclosure_boundary::GUARD)
            .then(Counted::default),
        perf: chosen
            .contains(&perf_antipatterns::GUARD)
            .then(Counted::default),
        money: chosen
            .contains(&no_float_money::GUARD)
            .then(Counted::default),
        variants: chosen
            .contains(&dead_enum_variants::GUARD)
            .then(Variants::default),
        stub_boundary: chosen.contains(&stub_boundary_args::GUARD).then(Vec::new),
        wire_usize: chosen.contains(&no_wire_usize::GUARD).then(Vec::new),
    };
    if scans.perf.is_none()
        && scans.money.is_none()
        && scans.variants.is_none()
        && scans.disclosure.is_none()
        && scans.stub_boundary.is_none()
        && scans.wire_usize.is_none()
    {
        return Ok(BTreeMap::new());
    }
    let files = graph.production_files();
    if let Some(variants) = &mut scans.variants {
        for file in files.keys() {
            if let Some(krate) = source_crate(file)
                && let Some(summary) = graph.file(file)
            {
                variants.add_definitions(krate, file, &summary.facts.variants);
            }
        }
    }
    for (file, &monetary) in files {
        let Some(summary) = graph.file(file) else {
            continue;
        };
        let facts = &summary.facts.occurrences;
        if let Some(perf) = &mut scans.perf {
            perf.record(file, &facts.perf, true);
        }
        if let Some(disclosure) = &mut scans.disclosure {
            disclosure.record(file, &facts.disclosure, false);
        }
        if let Some(money) = &mut scans.money {
            let hits = if monetary {
                &facts.money
            } else {
                &facts.inline_money
            };
            money.record(file, hits, false);
        }
        if let Some(stub_boundary) = &mut scans.stub_boundary {
            let path = file.display();
            for Occurrence(rule, line, column, detail) in &facts.stub_boundary {
                stub_boundary.push(violation(
                    rule.label(),
                    format!("{path}:{line}:{column}: {detail}"),
                ));
            }
        }
        if let Some(wire_usize) = &mut scans.wire_usize {
            let path = file.display();
            for Occurrence(rule, line, column, detail) in &facts.wire_usize {
                wire_usize.push(violation(
                    rule.label(),
                    format!("{path}:{line}:{column}: {detail}"),
                ));
            }
        }
    }
    scans.finish(
        root,
        config,
        files
            .keys()
            .filter_map(|file| graph.file(file))
            .map(|summary| &summary.facts.variants),
    )
}
