//! Structured test paradigm detection and enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use proc_macro2::{TokenStream, TokenTree};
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
        let mut has_testkit = false;
        let mut prev: Option<&syn::Ident> = None;
        for segment in &path.segments {
            let ident = &segment.ident;
            if ident == "norn_testkit" {
                has_testkit = true;
            }
            self.mark_segment(ident, prev);
            prev = Some(ident);
        }
        if has_testkit
            && path.segments.last().is_some_and(|segment| {
                matches!(segment.ident.to_string().as_str(), "run" | "check")
            })
        {
            self.paradigms.insert(Paradigm::Proptest);
        }
    }

    fn mark_segment(&mut self, ident: &syn::Ident, prev: Option<&syn::Ident>) {
        match ident.to_string().as_str() {
            "hegel" | "Hegel" | "assert_hegel" => {
                self.paradigms.insert(Paradigm::Hegel);
            }
            "proptest"
            | "proptest_state_machine"
            | "check_property"
            | "run_property"
            | "check_cell_host"
            | "run_cell_host" => {
                self.paradigms.insert(Paradigm::Proptest);
            }
            "DporExplorer" => {
                self.paradigms.insert(Paradigm::Dpor);
            }
            "stateright" | "check_bfs" | "check_dfs" | "spawn_bfs" | "spawn_dfs"
            | "assert_properties" => {
                self.paradigms.insert(Paradigm::Stateright);
            }
            "always" | "sometimes" if prev.is_some_and(|prior| prior == "Property") => {
                self.paradigms.insert(Paradigm::Stateright);
            }
            "checker" if prev.is_some_and(|prior| prior == "Model") => {
                self.paradigms.insert(Paradigm::Stateright);
            }
            "verus" | "verus_builtin" => {
                self.paradigms.insert(Paradigm::Verus);
            }
            "expect_test" | "Expect" | "ExpectFile" => {
                self.paradigms.insert(Paradigm::ExpectTest);
            }
            _ => {}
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
                    "iter" | "iter_mut" | "into_iter" | "copied" | "cloned"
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

    fn visit_expr_method_call(&mut self, expr: &'ast syn::ExprMethodCall) {
        if matches!(
            expr.method.to_string().as_str(),
            "check_bfs" | "check_dfs" | "spawn_bfs" | "spawn_dfs" | "assert_properties"
        ) {
            self.paradigms.insert(Paradigm::Stateright);
        }
        visit::visit_expr_method_call(self, expr);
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
        if node
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "proptest")
        {
            self.paradigms.insert(Paradigm::Proptest);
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

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct TestFunction {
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

    pub(super) fn from_item_macro(mac: &syn::Macro) -> Vec<Self> {
        let Some(name) = mac
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
        else {
            return Vec::new();
        };
        let line = mac.bang_token.span.start().line;
        match name.as_str() {
            "verus" => {
                let mut found = Vec::new();
                collect_verus_proofs(mac.tokens.clone(), &mut found);
                if found.is_empty() {
                    found.push(Self::macro_entry("verus!", line, Paradigm::Verus));
                }
                found
            }
            "proptest" => {
                let mut found = Vec::new();
                collect_proptest_fns(mac.tokens.clone(), &mut found);
                if found.is_empty() {
                    found.push(Self::macro_entry("proptest!", line, Paradigm::Proptest));
                }
                found
            }
            _ => Vec::new(),
        }
    }

    fn macro_entry(name: impl Into<String>, line: usize, paradigm: Paradigm) -> Self {
        Self {
            name: name.into(),
            line,
            paradigms: BTreeSet::from([paradigm]),
        }
    }

    fn is_allowed(&self, config: &Tests) -> bool {
        config
            .allowed_paradigms
            .iter()
            .any(|paradigm| self.paradigms.contains(paradigm))
    }
}

fn collect_verus_proofs(tokens: TokenStream, out: &mut Vec<TestFunction>) {
    let mut saw_proof = false;
    let mut saw_proof_fn = false;
    for tree in tokens {
        match tree {
            TokenTree::Ident(ident) if saw_proof_fn => {
                out.push(TestFunction::macro_entry(
                    ident.to_string(),
                    ident.span().start().line,
                    Paradigm::Verus,
                ));
                saw_proof = false;
                saw_proof_fn = false;
            }
            TokenTree::Ident(ident) if saw_proof && ident == "fn" => {
                saw_proof_fn = true;
            }
            TokenTree::Ident(ident) => {
                saw_proof = ident == "proof";
                saw_proof_fn = false;
            }
            TokenTree::Group(group) => {
                saw_proof = false;
                saw_proof_fn = false;
                collect_verus_proofs(group.stream(), out);
            }
            TokenTree::Punct(_) | TokenTree::Literal(_) => {
                saw_proof = false;
                saw_proof_fn = false;
            }
        }
    }
}

fn collect_proptest_fns(tokens: TokenStream, out: &mut Vec<TestFunction>) {
    let mut saw_fn = false;
    for tree in tokens {
        match tree {
            TokenTree::Ident(ident) if saw_fn => {
                out.push(TestFunction::macro_entry(
                    ident.to_string(),
                    ident.span().start().line,
                    Paradigm::Proptest,
                ));
                saw_fn = false;
            }
            TokenTree::Ident(ident) => {
                saw_fn = ident == "fn";
            }
            TokenTree::Group(_) | TokenTree::Punct(_) | TokenTree::Literal(_) => {
                saw_fn = false;
            }
        }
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
        for finding in self
            .disallowed_tests
            .iter()
            .take(budget.take(self.disallowed_tests.len()))
        {
            writeln!(out, "  {}", finding.location)?;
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
    fn detects_markers_and_distinguishes_example_loops() -> Result<(), Box<dyn std::error::Error>> {
        let cases = super::super::scan::test_functions(include_str!(
            "../../tests/fixtures/test_markers.rs.txt"
        ))?;
        let [structured, plain] = cases.as_slice() else {
            return Err("expected two cases".into());
        };
        assert_eq!(structured.paradigms, Paradigm::ALL.into_iter().collect());
        assert!(structured.is_allowed(&Tests {
            allowed_paradigms: vec![Paradigm::Dpor],
            ..Tests::default()
        }));
        assert!(plain.paradigms.is_empty());
        assert!(!plain.is_allowed(&Tests::default()));
        Ok(())
    }

    #[test]
    fn shared_scan_preserves_test_paradigms() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{Sections, scan};
        let source = concat!(
            "verus! { spec fn h(x: int) -> int { x } proof fn a() {} broadcast proof fn b() {} }\n",
            "verus! { spec fn s() -> bool { true } }\n",
            "proptest::proptest! { #[test] fn p(x in 0..10u32) { assert!(x < 10); } }\n",
            "#[test] fn tk() { norn_testkit::check_property(&s, &g, |_| Ok(())); norn_testkit::check(&s, m); norn_testkit::run(&s, m); check_cell_host::<C>(&s); }\n",
            "#[test] fn sr_bfs() { let _ = (Property::always(\"a\", f), Property::sometimes(\"s\", f)); M.checker().check_bfs(); }\n",
            "#[test] fn sr_dfs() { M.checker().check_dfs(); }\n",
            "#[test] fn snap() { insta::assert_snapshot!(render(), @\"ok\"); }\n",
            "#[test] fn tbl() { for (i, e) in [(1, 2), (2, 3)] { assert_eq!(i + 1, e); } }\n",
        );
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let cache = root.join("cache");
        let path = Path::new("crates/demo/src/lib.rs");
        std::fs::create_dir_all(root.join("crates/demo/src"))?;
        std::fs::write(root.join(path), source)?;
        let sections = Sections {
            tests: true,
            ..Sections::default()
        };
        let mut report = scan::Scan::run(root, Some(&cache), sections)?;
        let tests = report.files.remove(path).ok_or("missing test file")?.tests;
        assert_eq!(tests, scan::test_functions(source)?);
        let (_, stats) = crate::ci::cache::scan_summaries(root, Some(&cache), None, None)?;
        assert_eq!((stats.cache_hits, stats.cache_misses), (1, 0));
        std::fs::write(root.join(path), "#[test] fn changed() {}")?;
        let changed = scan::Scan::run(root, Some(&cache), sections)?;
        assert_eq!(changed.stats.cache_misses, 1);
        assert_eq!(
            changed.files.get(path).ok_or("missing edit")?.tests.len(),
            1
        );
        let mut audit = TestAudit::new();
        audit.record(path, tests, &Tests::default());
        assert_eq!(audit.total_tests, 9);
        assert_eq!(audit.plain_examples, 0);
        assert!(audit.disallowed_tests.is_empty());
        for (p, n) in [
            (Paradigm::Verus, 3),
            (Paradigm::Proptest, 2),
            (Paradigm::Stateright, 2),
            (Paradigm::ExpectTest, 1),
            (Paradigm::Table, 1),
        ] {
            assert_eq!(audit.by_paradigm.get(&p), Some(&n), "{p:?}");
        }
        assert!(!audit.fails(false, TestMode::Ratchet));
        Ok(())
    }
}
