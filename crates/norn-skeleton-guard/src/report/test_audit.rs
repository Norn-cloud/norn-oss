//! Structured test paradigm detection and enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use syn::parse::Parser;
use syn::visit::{self, Visit};

use super::Location;
use crate::config::{Paradigm, TestMode, Tests};

#[derive(Default)]
struct Markers {
    paradigms: BTreeSet<Paradigm>,
    tables: Vec<BTreeMap<String, bool>>,
}

impl Markers {
    fn mark_path(&mut self, path: &syn::Path) {
        for segment in &path.segments {
            let ident = &segment.ident;
            if ident == "hegel" || ident == "Hegel" || ident == "assert_hegel" {
                self.paradigms.insert(Paradigm::Hegel);
            } else if ident == "DporExplorer" {
                self.paradigms.insert(Paradigm::Dpor);
            } else if ident == "verus" || ident == "verus_builtin" {
                self.paradigms.insert(Paradigm::Verus);
            } else if ident == "expect_test" || ident == "Expect" || ident == "ExpectFile" {
                self.paradigms.insert(Paradigm::ExpectTest);
            }
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only finite table expressions qualify"
    )]
    fn is_table(&self, expr: &syn::Expr) -> bool {
        match expr {
            syn::Expr::Array(_) => true,
            syn::Expr::Reference(expr) => self.is_table(&expr.expr),
            syn::Expr::Paren(expr) => self.is_table(&expr.expr),
            syn::Expr::Group(expr) => self.is_table(&expr.expr),
            syn::Expr::MethodCall(expr)
                if matches!(
                    expr.method.to_string().as_str(),
                    "iter" | "iter_mut" | "into_iter"
                ) =>
            {
                self.is_table(&expr.receiver)
            }
            syn::Expr::Macro(expr) => expr
                .mac
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "vec"),
            syn::Expr::Path(expr) => expr.path.get_ident().is_some_and(|name| {
                let name = name.to_string();
                self.tables
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(&name))
                    .copied()
                    .unwrap_or_default()
            }),
            _ => false,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only standalone named bindings refer to tables"
)]
fn binding(pattern: &syn::Pat) -> Option<&syn::Ident> {
    match pattern {
        syn::Pat::Ident(pattern) => Some(&pattern.ident),
        syn::Pat::Type(pattern) => binding(&pattern.pat),
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Markers {
    fn visit_block(&mut self, block: &'ast syn::Block) {
        self.tables.push(BTreeMap::new());
        visit::visit_block(self, block);
        self.tables.pop();
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        visit::visit_local(self, local);
        let is_table = local
            .init
            .as_ref()
            .is_some_and(|init| self.is_table(&init.expr));
        if let Some(name) = binding(&local.pat)
            && let Some(scope) = self.tables.last_mut()
        {
            scope.insert(name.to_string(), is_table);
        }
    }

    fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
        if self.is_table(&expr.expr) {
            self.paradigms.insert(Paradigm::Table);
        }
        visit::visit_expr_for_loop(self, expr);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.mark_path(path);
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if node
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "allow_duplicates")
            && let Ok(stmts) = syn::Block::parse_within.parse2(node.tokens.clone())
        {
            self.visit_block(&syn::Block {
                brace_token: syn::token::Brace::default(),
                stmts,
            });
        }
        if node.path.segments.last().is_some_and(|segment| {
            matches!(
                segment.ident.to_string().as_str(),
                "expect"
                    | "expect_file"
                    | "assert_snapshot"
                    | "assert_binary_snapshot"
                    | "assert_compact_debug_snapshot"
                    | "assert_compact_json_snapshot"
                    | "assert_csv_snapshot"
                    | "assert_debug_snapshot"
                    | "assert_display_snapshot"
                    | "assert_json_snapshot"
                    | "assert_ron_snapshot"
                    | "assert_toml_snapshot"
                    | "assert_yaml_snapshot"
            )
        }) {
            self.paradigms.insert(Paradigm::ExpectTest);
        }
        visit::visit_macro(self, node);
    }

    fn visit_item_fn(&mut self, _item: &'ast syn::ItemFn) {}
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct TestFunction {
    pub(super) name: String,
    pub(super) line: usize,
    paradigms: BTreeSet<Paradigm>,
}

impl TestFunction {
    pub(super) fn measure(signature: &syn::Signature, body: &syn::Block) -> Self {
        let mut markers = Markers::default();
        markers.visit_block(body);
        Self {
            name: signature.ident.to_string(),
            line: signature.fn_token.span.start().line,
            paradigms: markers.paradigms,
        }
    }

    fn is_allowed(&self, config: &Tests) -> bool {
        config
            .allowed_paradigms
            .iter()
            .any(|paradigm| self.paradigms.contains(paradigm))
    }
}

#[derive(Serialize)]
struct Finding {
    location: Location,
    paradigms: BTreeSet<Paradigm>,
}

#[derive(Serialize)]
struct Growth {
    file: String,
    base_findings: usize,
    current_findings: usize,
}

#[derive(Serialize)]
pub(super) struct TestAudit {
    total_tests: usize,
    plain_examples: usize,
    by_paradigm: BTreeMap<Paradigm, usize>,
    disallowed_tests: Vec<Finding>,
    ratchet_growth: Vec<Growth>,
}

impl TestAudit {
    pub(super) fn new() -> Self {
        Self {
            total_tests: 0,
            plain_examples: 0,
            by_paradigm: Paradigm::ALL
                .into_iter()
                .map(|paradigm| (paradigm, 0))
                .collect(),
            disallowed_tests: Vec::new(),
            ratchet_growth: Vec::new(),
        }
    }

    pub(super) fn record(&mut self, path: &Path, tests: Vec<TestFunction>, config: &Tests) {
        for test in tests {
            self.total_tests = self.total_tests.saturating_add(1);
            self.plain_examples = self
                .plain_examples
                .saturating_add(usize::from(test.paradigms.is_empty()));
            for paradigm in &test.paradigms {
                if let Some(count) = self.by_paradigm.get_mut(paradigm) {
                    *count = count.saturating_add(1);
                }
            }
            if !test.is_allowed(config) {
                self.disallowed_tests.push(Finding {
                    location: Location::new(path, &test.name, test.line),
                    paradigms: test.paradigms,
                });
            }
        }
    }

    pub(super) fn apply_ratchet(
        &mut self,
        root: &Path,
        base: &str,
        config: &Tests,
    ) -> Result<(), String> {
        let base = git_text(
            root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ],
        )?;
        let base = base.trim();
        let tracked = git_text(
            root,
            &["ls-tree", "-r", "-z", "--name-only", base, "--", "crates"],
        )?;
        let tracked: BTreeSet<&str> = tracked.split_terminator('\0').collect();
        let changed = git_text(
            root,
            &[
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                base,
                "--",
                "crates",
            ],
        )?;
        let changed: BTreeSet<&str> = changed.split_terminator('\0').collect();
        let mut current = BTreeMap::<&str, usize>::new();
        for finding in &self.disallowed_tests {
            let count = current.entry(&finding.location.file).or_default();
            *count = count.saturating_add(1);
        }
        for (file, current_findings) in current {
            let base_findings = if !tracked.contains(file) {
                0
            } else if changed.contains(file) {
                let text = git_text(root, &["show", &format!("{base}:{file}")])?;
                super::scan::test_functions(&text)
                    .map_err(|err| format!("parse {base}:{file}: {err}"))?
                    .iter()
                    .filter(|test| !test.is_allowed(config))
                    .count()
            } else {
                current_findings
            };
            if current_findings > base_findings {
                self.ratchet_growth.push(Growth {
                    file: file.to_owned(),
                    base_findings,
                    current_findings,
                });
            }
        }
        Ok(())
    }

    pub(super) fn fails(&self, strict: bool, mode: TestMode) -> bool {
        ((strict || mode == TestMode::Deny) && !self.disallowed_tests.is_empty())
            || !self.ratchet_growth.is_empty()
    }

    pub(super) fn render(
        &self,
        out: &mut impl Write,
        budget: &mut super::OutputBudget,
    ) -> io::Result<()> {
        writeln!(
            out,
            "Tests: {} total, {} plain example(s), {} outside the allowed paradigms",
            self.total_tests,
            self.plain_examples,
            self.disallowed_tests.len()
        )?;
        for (paradigm, count) in &self.by_paradigm {
            writeln!(out, "  {paradigm:?}: {count}")?;
        }
        for finding in self
            .disallowed_tests
            .iter()
            .take(budget.take(self.disallowed_tests.len()))
        {
            writeln!(out, "  {}", finding.location)?;
        }
        for growth in self
            .ratchet_growth
            .iter()
            .take(budget.take(self.ratchet_growth.len()))
        {
            writeln!(
                out,
                "  {}  findings increased from {} to {}",
                growth.file, growth.base_findings, growth.current_findings
            )?;
        }
        Ok(())
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "test ratchet reads source from a selected local Git revision"
)]
fn git_text(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|err| format!("run git for test ratchet: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "test ratchet Git error: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| format!("decode Git output for test ratchet: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_markers_and_distinguishes_example_loops() -> syn::Result<()> {
        let syntax = syn::parse_str::<syn::ItemFn>(
            r#"fn patterns() {
            hegel::Hegel::new(check).run();
            insta::allow_duplicates! { insta::assert_snapshot!(output, @"snapshot"); }
            DporExplorer::default().explore();
            verus! { proof fn sample() {} }
            let cases: [_; 2] = [(1, 2), (3, 4)];
            for (input, expected) in cases.iter() { assert_eq!(calculate(input), expected); }
        }"#,
        )?;
        let structured = TestFunction::measure(&syntax.sig, &syntax.block);
        assert_eq!(structured.paradigms, Paradigm::ALL.into_iter().collect());
        assert!(structured.is_allowed(&Tests {
            allowed_paradigms: vec![Paradigm::Dpor],
            ..Tests::default()
        }));
        let syntax = syn::parse_str::<syn::ItemFn>(
            r#"fn example() {
            let cases = [1];
            { let cases = 0..5; for n in cases { assert!(n < 5); } }
            assert_eq!("DporExplorer hegel assert_snapshot! verus", message());
        }"#,
        )?;
        let plain = TestFunction::measure(&syntax.sig, &syntax.block);
        assert!(plain.paradigms.is_empty());
        assert!(!plain.is_allowed(&Tests::default()));
        Ok(())
    }
}
