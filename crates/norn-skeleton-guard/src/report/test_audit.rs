//! Structured test paradigm detection and enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;

use proc_macro2::{TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use syn::parse::Parser;
use syn::visit::{self, Visit};

use super::Location;
use crate::config::{Paradigm, Tests};
use crate::norn_style::{TEST_MODE, TestMode};

#[derive(Default)]
struct Markers {
    paradigms: BTreeSet<Paradigm>,
    tables: Vec<BTreeMap<String, bool>>,
}

impl Markers {
    fn mark_path(&mut self, path: &syn::Path) {
        let mut has_testkit = false;
        for segment in &path.segments {
            let ident = &segment.ident;
            if ident == "norn_testkit" {
                has_testkit = true;
            }
            self.mark_segment(ident);
        }
        if has_testkit
            && path.segments.last().is_some_and(|segment| {
                matches!(segment.ident.to_string().as_str(), "run" | "check")
            })
        {
            self.paradigms.insert(Paradigm::Proptest);
        }
    }

    fn mark_segment(&mut self, ident: &syn::Ident) {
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

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.mark_path(path);
        visit::visit_path(self, path);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*call.func
            && crate::examples::oracle_call(&p.path)
        {
            self.paradigms.insert(Paradigm::Oracle);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if node
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "assert_oracle")
        {
            self.paradigms.insert(Paradigm::Oracle);
        }
        if node
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "allow_duplicates")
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
    pub(super) fn measure(
        attrs: &[syn::Attribute],
        signature: &syn::Signature,
        body: &syn::Block,
    ) -> Self {
        let mut markers = Markers::default();
        if attrs.iter().any(crate::ratchet::is_hegel_test) {
            markers.paradigms.insert(Paradigm::Hegel);
        }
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
pub(super) struct TestAudit {
    total_tests: usize,
    plain_examples: usize,
    by_paradigm: BTreeMap<Paradigm, usize>,
    disallowed_tests: Vec<Finding>,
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

    pub(super) fn fails(&self) -> bool {
        match TEST_MODE {
            TestMode::Deny => !self.disallowed_tests.is_empty(),
        }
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::super::{Sections, scan};
    use super::*;

    #[test]
    fn detects_markers_and_preserves_shared_scan_paradigms() {
        Hegel::new(|tc| {
            let flags = tc.draw(gs::vecs(gs::booleans()).min_size(7).max_size(7));
            let (shadowed, add_verus, add_prop) = tc.draw(hegel::tuples!(gs::booleans(), gs::booleans(), gs::booleans()));
            let snippets = [
                "hegel::Hegel::new(f).run();",
                "norn_testkit::check(&s, m);",
                "insta::allow_duplicates! { insta::assert_snapshot!(o, @\"s\"); }",
                "DporExplorer::default().explore();",
                "verus! { proof fn s() {} }",
                "let t = [1, 2]; for x in t.iter() { assert!(x > 0); }",
                "crate::check_oracle(points, compare); support::assert_oracle!(k, actual, model);",
            ];
            let mut body: Vec<&str> = flags.iter().copied().zip(snippets).filter_map(|(on, s)| on.then_some(s)).collect();
            if shadowed {
                body.push("let c = [1]; { let c = 0..2; for n in c { assert!(n < 2); } } let _ = \"hegel proptest verus DporExplorer\";");
            }
            let mut parts = vec![format!("#[test] fn sample() {{ {} }}", body.join(" "))];
            parts.push("#[hegel::test(crate::cases(6))] fn drawn(tc: Case) { tc.draw(g); }".to_owned());
            if add_verus {
                parts.push("verus! { spec fn h(x: int) -> int { x } proof fn a() {} }".to_owned());
            }
            if add_prop {
                parts.push("proptest::proptest! { #[test] fn p(x in 0..2u32) { assert!(x < 2); } }".to_owned());
            }
            let src = parts.join("\n");
            let temp = tempfile::tempdir().unwrap();
            let (root, cache, path) = (temp.path(), temp.path().join("cache"), Path::new("crates/demo/src/lib.rs"));
            std::fs::create_dir_all(root.join("crates/demo/src")).unwrap();
            std::fs::write(root.join(path), &src).unwrap();
            let sec = Sections { tests: true, ..Sections::default() };
            let tests = scan::Scan::run(root, Some(&cache), sec).unwrap().files.remove(path).unwrap().tests;
            assert_eq!(tests, scan::test_functions(&src).unwrap());
            let (_, stats) = crate::ci::cache::scan_summaries(root, Some(&cache), None, None).unwrap();
            assert_eq!((stats.cache_hits, stats.cache_misses), (1, 0));
            let want_set: BTreeSet<Paradigm> = Paradigm::ALL.into_iter().zip(flags.iter().copied()).filter_map(|(k, on)| on.then_some(k)).collect();
            assert_eq!(tests[0].paradigms, want_set);
            assert_eq!(tests[1].paradigms, BTreeSet::from([Paradigm::Hegel]));
            assert_eq!(tests[0].is_allowed(&Tests { allowed_paradigms: vec![Paradigm::Dpor] }), flags[3]);
            let mut audit = TestAudit::new();
            audit.record(path, tests, &Tests::default());
            let plain = usize::from(want_set.is_empty());
            assert_eq!(audit.total_tests, 2_usize.saturating_add(usize::from(add_verus)).saturating_add(usize::from(add_prop)));
            assert_eq!((audit.plain_examples, audit.disallowed_tests.len()), (plain, plain));
            assert_eq!(audit.by_paradigm.get(&Paradigm::Verus).copied(), Some(usize::from(flags[4]).saturating_add(usize::from(add_verus))));
            assert_eq!(audit.by_paradigm.get(&Paradigm::Proptest).copied(), Some(usize::from(flags[1]).saturating_add(usize::from(add_prop))));
            assert_eq!(audit.fails(), plain > 0);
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
