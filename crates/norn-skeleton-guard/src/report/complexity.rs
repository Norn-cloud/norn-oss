//! Cyclomatic complexity and LCOV line coverage for Rust function bodies.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};

use super::{Location, function_order};
use crate::config::Limits;
use crate::loc_cap::normalize;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct FunctionMetrics {
    pub(super) name: String,
    pub(super) line: usize,
    pub(super) first_body_line: usize,
    pub(super) last_body_line: usize,
    pub(super) cyclomatic: u32,
}

#[derive(Default)]
struct Decisions(u32);

impl<'ast> Visit<'ast> for Decisions {
    fn visit_expr(&mut self, node: &'ast syn::Expr) {
        let count = if let syn::Expr::Match(expr) = node {
            u32::try_from(expr.arms.len().saturating_sub(1)).unwrap_or(u32::MAX)
        } else {
            u32::from(
                matches!(
                    node,
                    syn::Expr::If(_)
                        | syn::Expr::ForLoop(_)
                        | syn::Expr::While(_)
                        | syn::Expr::Loop(_)
                        | syn::Expr::Try(_)
                ) || matches!(node, syn::Expr::Binary(expr) if matches!(expr.op, syn::BinOp::And(_) | syn::BinOp::Or(_))),
            )
        };
        self.0 = self.0.saturating_add(count);
        visit::visit_expr(self, node);
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        self.0 = self.0.saturating_add(u32::from(arm.guard.is_some()));
        visit::visit_arm(self, arm);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if local
            .init
            .as_ref()
            .is_some_and(|init| init.diverge.is_some())
        {
            self.0 = self.0.saturating_add(1);
        }
        visit::visit_local(self, local);
    }

    fn visit_item(&mut self, _item: &'ast syn::Item) {}
}

impl FunctionMetrics {
    pub(super) fn measure(signature: &syn::Signature, block: &syn::Block) -> Self {
        let mut decisions = Decisions(1);
        decisions.visit_block(block);
        Self {
            name: signature.ident.to_string(),
            line: signature.fn_token.span.start().line,
            first_body_line: block.brace_token.span.open().start().line,
            last_body_line: block.brace_token.span.close().end().line,
            cyclomatic: decisions.0,
        }
    }
}

pub(super) fn as_float(count: usize) -> f64 {
    u32::try_from(count).map_or_else(
        |_| {
            count
                .to_be_bytes()
                .into_iter()
                .fold(0.0_f64, |total, byte| total.mul_add(256.0, f64::from(byte)))
        },
        f64::from,
    )
}

pub(super) fn ratio(numerator: usize, denominator: usize) -> f64 {
    as_float(numerator) / as_float(denominator)
}

fn crap(cyclomatic: u32, coverage: f64) -> f64 {
    let complexity = f64::from(cyclomatic);
    complexity.powi(2) * (1.0 - coverage).powi(3) + complexity
}

#[derive(Default)]
pub(super) struct Coverage(BTreeMap<PathBuf, BTreeMap<usize, bool>>);

impl Coverage {
    pub(super) fn load(root: &Path, path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        Self::parse(root, &text).map_err(|err| format!("{}: {err}", path.display()))
    }

    fn parse(root: &Path, text: &str) -> Result<Self, String> {
        let mut coverage = Self::default();
        let mut source = None;
        for (index, line) in text.lines().enumerate() {
            if let Some(path) = line.strip_prefix("SF:") {
                let absolute = normalize(&root.join(path));
                source = Some(absolute);
            } else if line == "end_of_record" {
                source = None;
            } else if let Some(record) = line.strip_prefix("DA:") {
                let invalid =
                    || format!("invalid LCOV DA record on line {}", index.saturating_add(1));
                let file = source.as_ref().ok_or_else(invalid)?;
                let mut fields = record.split(',');
                let number = fields
                    .next()
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(invalid)?;
                let hits = fields
                    .next()
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(invalid)?;
                if let Ok(rel) = file.strip_prefix(root) {
                    coverage
                        .0
                        .entry(rel.to_path_buf())
                        .or_default()
                        .entry(number)
                        .and_modify(|covered| *covered |= hits > 0)
                        .or_insert(hits > 0);
                }
            }
        }
        Ok(coverage)
    }

    fn for_function(&self, path: &Path, function: &FunctionMetrics) -> Option<f64> {
        let lines = self
            .0
            .get(path)?
            .range(function.first_body_line..=function.last_body_line);
        let (covered, total) = lines.fold((0_usize, 0_usize), |(covered, total), (_, &hit)| {
            (
                covered.saturating_add(usize::from(hit)),
                total.saturating_add(1),
            )
        });
        (total != 0).then(|| ratio(covered, total))
    }
}

#[derive(Serialize)]
struct FunctionFinding {
    location: Location,
    body_loc: usize,
    cyclomatic: u32,
    line_coverage: Option<f64>,
    crap: Option<f64>,
    exceeds_loc: bool,
    exceeds_complexity: bool,
    exceeds_crap: bool,
}

#[derive(Serialize)]
struct FileFinding {
    file: String,
    non_test_loc: usize,
}

#[derive(Default, Serialize)]
pub(super) struct Complexity {
    functions_analyzed: usize,
    functions_with_lcov: usize,
    functions_over_limits: Vec<FunctionFinding>,
    files_over_limit: Vec<FileFinding>,
    non_doc_comments: Vec<crate::Violation>,
}

impl Complexity {
    pub(super) fn record_file(&mut self, path: &Path, loc: usize, limits: &Limits) {
        if loc > limits.max_file_loc {
            self.files_over_limit.push(FileFinding {
                file: super::path_text(path),
                non_test_loc: loc,
            });
        }
    }

    pub(super) fn record_comment(&mut self, path: &Path, line: usize, kind: &str) {
        self.non_doc_comments.push(crate::Violation {
            rule: "non-doc-comment",
            message: format!(
                "{}:{line}: remove the non-doc {kind} comment",
                path.display()
            ),
        });
    }

    pub(super) fn record_function(
        &mut self,
        path: &Path,
        function: &FunctionMetrics,
        limits: &Limits,
        coverage: Option<&Coverage>,
    ) {
        self.functions_analyzed = self.functions_analyzed.saturating_add(1);
        let body_loc = function
            .last_body_line
            .saturating_sub(function.first_body_line)
            .saturating_add(1);
        let line_coverage = coverage.and_then(|lcov| lcov.for_function(path, function));
        self.functions_with_lcov = self
            .functions_with_lcov
            .saturating_add(usize::from(line_coverage.is_some()));
        let crap = line_coverage.map(|covered| crap(function.cyclomatic, covered));
        let exceeds_loc = body_loc > limits.max_fn_loc;
        let exceeds_complexity = function.cyclomatic > limits.max_fn_complexity;
        let exceeds_crap = crap.is_some_and(|score| score > limits.max_crap);
        if exceeds_loc || exceeds_complexity || exceeds_crap {
            self.functions_over_limits.push(FunctionFinding {
                location: Location::new(path, &function.name, function.line),
                body_loc,
                cyclomatic: function.cyclomatic,
                line_coverage,
                crap,
                exceeds_loc,
                exceeds_complexity,
                exceeds_crap,
            });
        }
    }

    pub(super) fn sort(&mut self) {
        self.functions_over_limits.sort_by(|a, b| {
            b.cyclomatic
                .cmp(&a.cyclomatic)
                .then_with(|| b.body_loc.cmp(&a.body_loc))
                .then_with(|| function_order(&a.location, &b.location))
        });
        self.files_over_limit
            .sort_by_key(|file| std::cmp::Reverse(file.non_test_loc));
    }

    pub(super) fn has_findings(&self) -> bool {
        !self.functions_over_limits.is_empty()
            || !self.files_over_limit.is_empty()
            || !self.non_doc_comments.is_empty()
    }

    pub(super) fn render(
        &self,
        out: &mut impl std::io::Write,
        budget: &mut super::OutputBudget,
    ) -> std::io::Result<()> {
        writeln!(
            out,
            "Complexity: {} function(s) exceed limits out of {}",
            self.functions_over_limits.len(),
            self.functions_analyzed
        )?;
        for finding in self
            .functions_over_limits
            .iter()
            .take(budget.take(self.functions_over_limits.len()))
        {
            write!(
                out,
                "  {}  CC={} LOC={}",
                finding.location, finding.cyclomatic, finding.body_loc
            )?;
            if let Some(score) = finding.crap {
                write!(out, " CRAP={score:.2}")?;
            }
            writeln!(out)?;
        }
        for file in self
            .files_over_limit
            .iter()
            .take(budget.take(self.files_over_limit.len()))
        {
            writeln!(
                out,
                "  {}  {} non-test LOC exceeds the file limit",
                file.file, file.non_test_loc
            )?;
        }
        for comment in self
            .non_doc_comments
            .iter()
            .take(budget.take(self.non_doc_comments.len()))
        {
            writeln!(out, "  {comment}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::*;

    #[test]
    fn measures_body_decisions_and_merges_lcov() {
        Hegel::new(|tc| {
            let stmts = tc.draw(gs::vecs(gs::integers::<u8>().max_value(6)).max_size(6));
            let nested = tc.draw(gs::booleans());
            let pair = hegel::tuples!(gs::booleans(), gs::booleans());
            let hits = tc.draw(gs::vecs(pair).max_size(6));
            let (mut lines, mut cc) = (vec!["fn f() -> Result<(), ()> {"], 1_u32);
            for k in stmts {
                let (s, d) = match k {
                    0 => ("if a && b { work()?; }", 3_u32),
                    1 => ("match c { 1 if d => {}, _ => {} }", 2),
                    2 => ("for i in items { visit(i); }", 1),
                    3 => ("while ok { step(); }", 1),
                    4 => ("loop { break; }", 1),
                    5 => ("let Some(x) = input else { return Ok(()); };", 1),
                    _ => ("let _ = a || b;", 1),
                };
                lines.push(s);
                cc = cc.saturating_add(d);
            }
            if nested {
                lines.push("fn nested() { if a || b {} }");
            }
            lines.extend(["Ok(())", "}"]);
            let total = lines.len();
            let syntax = syn::parse_str::<syn::ItemFn>(&lines.join("\n")).unwrap();
            let func = FunctionMetrics::measure(&syntax.sig, &syntax.block);
            assert_eq!(func.cyclomatic, cc);
            assert_eq!(func.first_body_line..=func.last_body_line, 1..=total);
            let mut lcov = vec!["SF:./a.rs".to_owned(), "DA:99,1".to_owned()];
            for (i, &(a, _)) in hits.iter().enumerate() {
                lcov.push(format!("DA:{},{}", i.saturating_add(2), u8::from(a)));
            }
            lcov.extend(["end_of_record".to_owned(), "SF:/repo/a.rs".to_owned()]);
            for (i, &(_, b)) in hits.iter().enumerate() {
                lcov.push(format!("DA:{},{},t", i.saturating_add(2), u8::from(b)));
            }
            lcov.push("end_of_record".to_owned());
            let cov = Coverage::parse(Path::new("/repo"), &lcov.join("\n")).unwrap();
            let n = hits.len().min(total.saturating_sub(1));
            let got = cov.for_function(Path::new("a.rs"), &func);
            if n == 0 {
                assert!(got.is_none());
            } else {
                let c = hits.iter().take(n).filter(|&&(a, b)| a || b).count();
                let val = got.unwrap();
                assert!((val - ratio(c, n)).abs() < 1e-12 && crap(cc, val) >= f64::from(cc));
            }
            assert_eq!(crap(cc, 1.0).to_bits(), f64::from(cc).to_bits());
            assert!(cov.for_function(Path::new("b.rs"), &func).is_none());
            assert!(Coverage::parse(Path::new("/repo"), "DA:2,1").is_err());
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
