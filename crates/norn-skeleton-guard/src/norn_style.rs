use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, Metadata};
use std::io::{ErrorKind, Read as _};
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, Item, ItemFn, ItemImpl, ItemMod, Macro, Meta, Signature, Token};

use crate::ci::cache::Summaries;
use crate::production_ast::{has_cfg_test, name, parse_cfg_attr_metas};
use crate::workspace_policy::{FileEntry, Findings, read};
use crate::{Violation, violation};

pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/style-baseline.json";
pub(crate) const PYTHON_GUARD: &str = "no-new-python";
pub(crate) const EXAMPLE_TEST_GUARD: &str = "no-new-rust-example-tests";
pub(crate) const SUPPRESSION_GUARD: &str = "no-new-rust-suppressions";
pub(crate) const MATCHER_GUARD: &str = "no-new-syn-security-matchers";

const GUARD_CRATE_DIR: &str = "crates/norn-skeleton-guard/";
const STYLE_SCANNER: &str = "crates/norn-skeleton-guard/src/norn_style.rs";
const FROZEN_MATCHERS: [&str; 2] = [
    "crates/norn-skeleton-guard/src/assurance/mediation/wiring",
    "crates/norn-skeleton-guard/src/soundness_guards",
];
const ORACLE_RUNNERS: [&str; 7] = [
    "DporExplorer::default",
    "DporExplorer::new",
    "Hegel::new",
    "assert_hegel",
    "check_oracle",
    "check_property",
    "hegel",
];
const PYTHON_EXT: [&str; 4] = ["ipynb", "py", "pyi", "pyw"];
const MARKERS: [&str; 3] = ["allow", "expect", "test"];
const SNAPSHOT_CRATES: [&str; 2] = ["expect-test", "insta"];
const SAFETY_LINTS: [&str; 29] = [
    "clippy::all",
    "clippy::arithmetic_side_effects",
    "clippy::as_conversions",
    "clippy::await_holding_lock",
    "clippy::disallowed_methods",
    "clippy::disallowed_types",
    "clippy::expect_used",
    "clippy::indexing_slicing",
    "clippy::let_underscore_future",
    "clippy::let_underscore_must_use",
    "clippy::map_err_ignore",
    "clippy::match_wildcard_for_single_variants",
    "clippy::mem_forget",
    "clippy::missing_safety_doc",
    "clippy::multiple_unsafe_ops_per_block",
    "clippy::panic",
    "clippy::pedantic",
    "clippy::restriction",
    "clippy::string_slice",
    "clippy::style",
    "clippy::suspicious",
    "clippy::todo",
    "clippy::undocumented_unsafe_blocks",
    "clippy::unimplemented",
    "clippy::unwrap_in_result",
    "clippy::unwrap_used",
    "clippy::wildcard_enum_match_arm",
    "unsafe_code",
    "warnings",
];

type Counts = BTreeMap<String, usize>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct StyleFacts {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    example_tests: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    suppressions: Counts,
    #[serde(default)]
    visitors: usize,
    #[serde(default)]
    checks: usize,
    #[serde(default)]
    inline_modules: usize,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    matchers: Counts,
    python: BTreeSet<String>,
    suppressions: BTreeMap<String, Counts>,
    tests: BTreeMap<String, Vec<String>>,
}

fn add(counts: &mut Counts, key: String, amount: usize) {
    let count = counts.entry(key).or_default();
    *count = count.saturating_add(amount);
}

fn joined(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|segment| name(&segment.ident))
        .collect::<Vec<_>>()
        .join("::")
}

fn runs_oracle(path: &syn::Path) -> bool {
    let path = joined(path);
    ORACLE_RUNNERS.iter().any(|&runner| {
        path.strip_suffix(runner)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with("::"))
    })
}

fn each_meta(meta: &Meta, inspect: &mut dyn FnMut(&Meta)) {
    if let Meta::List(list) = meta
        && list.path.is_ident("cfg_attr")
        && let Ok(nested) = parse_cfg_attr_metas(list)
    {
        for inner in &nested {
            each_meta(inner, inspect);
        }
    } else {
        inspect(meta);
    }
}

fn is_test(meta: &Meta) -> bool {
    let mut test = false;
    each_meta(meta, &mut |meta| {
        let path = joined(meta.path());
        let leaf = path.rsplit("::").next().unwrap_or_default();
        test |= matches!(leaf, "test" | "rstest" | "test_case") || leaf.ends_with("_test");
    });
    test
}

fn is_example_test(attrs: &[syn::Attribute]) -> bool {
    let (mut test, mut property) = (false, false);
    for attr in attrs {
        let always = !attr.path().is_ident("cfg_attr");
        test |= is_test(&attr.meta);
        each_meta(&attr.meta, &mut |meta| {
            let path = joined(meta.path());
            property |= always && (path == "hegel::test" || path.ends_with("::hegel::test"));
        });
    }
    test && !property
}

fn tests_in_macro(tokens: TokenStream) -> usize {
    let (mut found, mut attribute) = (0_usize, false);
    for token in tokens {
        match token {
            TokenTree::Punct(mark) => attribute = mark.as_char() == '#',
            TokenTree::Group(group) => {
                let test = attribute
                    && group.delimiter() == Delimiter::Bracket
                    && syn::parse2::<Meta>(group.stream()).is_ok_and(|meta| is_test(&meta));
                found = found
                    .saturating_add(usize::from(test))
                    .saturating_add(tests_in_macro(group.stream()));
                attribute = false;
            }
            TokenTree::Ident(_) | TokenTree::Literal(_) => attribute = false,
        }
    }
    found
}

#[derive(Default)]
struct StyleScan {
    facts: StyleFacts,
    oracle: bool,
}

impl StyleScan {
    fn suppression(&mut self, meta: &Meta) {
        let Meta::List(list) = meta else { return };
        if !list.path.is_ident("allow") && !list.path.is_ident("expect") {
            return;
        }
        let terminated = Punctuated::<Meta, Token![,]>::parse_terminated;
        let Ok(lints) = list.parse_args_with(terminated) else {
            return;
        };
        for lint in lints.iter().map(|lint| joined(lint.path())) {
            if SAFETY_LINTS.contains(&lint.as_str()) {
                add(&mut self.facts.suppressions, lint, 1);
            }
        }
    }
}

impl<'ast> Visit<'ast> for StyleScan {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        each_meta(&attr.meta, &mut |meta| self.suppression(meta));
    }

    fn visit_item(&mut self, item: &'ast Item) {
        let enclosing = std::mem::take(&mut self.oracle);
        visit::visit_item(self, item);
        self.oracle = enclosing;
    }

    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        if item.content.is_some() && !has_cfg_test(&item.attrs) {
            self.facts.inline_modules = self.facts.inline_modules.saturating_add(1);
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        visit::visit_item_fn(self, item);
        if !self.oracle && is_example_test(&item.attrs) {
            self.facts.example_tests.push(name(&item.sig.ident));
        }
    }

    fn visit_signature(&mut self, signature: &'ast Signature) {
        if name(&signature.ident).starts_with("check") {
            self.facts.checks = self.facts.checks.saturating_add(1);
        }
        visit::visit_signature(self, signature);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        let test = format!("{}!", joined(&mac.path));
        let tests = std::iter::repeat_n(test, tests_in_macro(mac.tokens.clone()));
        self.facts.example_tests.extend(tests);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        if let Some((_, path, _)) = &item.trait_
            && joined(path)
                .rsplit("::")
                .next()
                .is_some_and(|leaf| matches!(leaf, "Fold" | "Visit" | "VisitMut"))
        {
            self.facts.visitors = self.facts.visitors.saturating_add(1);
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(func) = &*call.func {
            self.oracle |= runs_oracle(&func.path);
        }
        visit::visit_expr_call(self, call);
    }
}

pub(crate) fn scan(syntax: &syn::File) -> StyleFacts {
    let mut scan = StyleScan::default();
    scan.visit_file(syntax);
    scan.facts.example_tests.sort_unstable();
    scan.facts
}

fn stat(root: &Path, path: &str) -> Result<Option<Metadata>, String> {
    match root.join(path).symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{path}: {err}")),
    }
}

fn parse(text: &str) -> Result<Baseline, String> {
    serde_json::from_str(text).map_err(|e| format!("{BASELINE}: {e}"))
}

fn load(root: &Path) -> Result<Baseline, String> {
    if stat(root, BASELINE)?.is_none() {
        return Ok(Baseline::default());
    }
    parse(&read(&root.join(BASELINE))?)
}

fn each_source(
    root: &Path,
    files: &[FileEntry],
    summaries: &Summaries,
    mut inspect: impl FnMut(&str, &StyleFacts),
) -> Result<(), String> {
    for file in files {
        let path = file.path.as_str();
        let rel = Path::new(path);
        if rel
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("rs"))
        {
            continue;
        }
        if let Some(summary) = summaries.get(rel) {
            inspect(path, &summary.facts.style);
        } else if stat(root, path)?.is_some_and(|meta| meta.is_file()) {
            let text = read(&root.join(rel))?;
            if !path.starts_with(GUARD_CRATE_DIR)
                && !MARKERS.iter().any(|&marker| text.contains(marker))
            {
                continue;
            }
            let syntax = syn::parse_file(&text).map_err(|e| format!("{path}: {e}"))?;
            inspect(path, &scan(&syntax));
        }
    }
    Ok(())
}

fn compare(rule: &'static str, listed: &Counts, found: &Counts, remedy: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    for (key, &count) in found {
        let allowed = listed.get(key).copied();
        if allowed.is_none_or(|allowed| count > allowed) {
            out.push(violation(
                rule,
                format!(
                    "{key}: {count} found, {} listed; {remedy}",
                    allowed.unwrap_or_default()
                ),
            ));
        }
    }
    for (key, &allowed) in listed {
        let count = found.get(key).copied();
        if count.is_none_or(|count| count < allowed) {
            out.push(violation(
                "baseline-stale-entry",
                format!(
                    "{key}: {allowed} listed, {} found; shrink {BASELINE}",
                    count.unwrap_or_default()
                ),
            ));
        }
    }
    out
}

fn is_python(root: &Path, path: &str) -> Result<bool, String> {
    let Some(meta) = stat(root, path)? else {
        return Ok(false);
    };
    let ext = Path::new(path).extension().unwrap_or_default();
    if PYTHON_EXT.iter().any(|&e| ext.eq_ignore_ascii_case(e)) {
        return Ok(true);
    }
    if !meta.is_file() {
        return Ok(false);
    }
    let mut head = Vec::new();
    File::open(root.join(path))
        .and_then(|file| file.take(128).read_to_end(&mut head))
        .map_err(|e| format!("{path}: {e}"))?;
    let head = String::from_utf8_lossy(&head);
    let first = head.lines().next().unwrap_or_default();
    Ok(first.starts_with("#!") && first.contains("python"))
}

pub(crate) fn check_python(root: &Path, files: &[FileEntry]) -> Findings {
    let listed = load(root)?.python.into_iter().map(|p| (p, 1)).collect();
    let mut found = Counts::new();
    for file in files {
        if is_python(root, &file.path)? {
            found.insert(file.path.clone(), 1);
        }
    }
    Ok(compare(
        PYTHON_GUARD,
        &listed,
        &found,
        "write tooling in Rust or Bun TypeScript",
    ))
}

pub(crate) fn check_suppressions(
    root: &Path,
    files: &[FileEntry],
    summaries: &Summaries,
) -> Findings {
    let mut listed = Counts::new();
    for (lint, paths) in load(root)?.suppressions {
        for (path, count) in paths {
            add(&mut listed, format!("{path}: {lint}"), count);
        }
    }
    let mut found = Counts::new();
    each_source(root, files, summaries, |path, facts| {
        for (lint, &count) in &facts.suppressions {
            add(&mut found, format!("{path}: {lint}"), count);
        }
    })?;
    Ok(compare(
        SUPPRESSION_GUARD,
        &listed,
        &found,
        "handle the case or seal it in a type",
    ))
}

pub(crate) fn check_example_tests(
    root: &Path,
    files: &[FileEntry],
    summaries: &Summaries,
) -> Findings {
    let mut listed = Counts::new();
    for (path, tests) in load(root)?.tests {
        for test in tests {
            add(&mut listed, format!("{path}: {test}"), 1);
        }
    }
    let mut found = Counts::new();
    each_source(root, files, summaries, |path, facts| {
        if !path.starts_with(GUARD_CRATE_DIR) {
            for test in &facts.example_tests {
                add(&mut found, format!("{path}: {test}"), 1);
            }
        }
    })?;
    let mut out = compare(
        EXAMPLE_TEST_GUARD,
        &listed,
        &found,
        "prove it or call a Hegel, finite-domain or DPOR runner",
    );
    for file in files.iter().filter(|f| f.path.ends_with("Cargo.lock")) {
        if stat(root, &file.path)?.is_none() {
            continue;
        }
        let lock = read(&root.join(&file.path))?;
        for krate in SNAPSHOT_CRATES {
            let entry = format!("name = \"{krate}\"");
            if lock.lines().any(|line| line == entry) {
                out.push(violation(
                    EXAMPLE_TEST_GUARD,
                    format!("{}: snapshot crate `{krate}` is banned", file.path),
                ));
            }
        }
    }
    Ok(out)
}

fn frozen_matcher(path: &str) -> bool {
    FROZEN_MATCHERS.iter().any(|&prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest == ".rs" || rest.starts_with('/'))
    })
}

pub(crate) fn check_matchers(root: &Path, files: &[FileEntry], summaries: &Summaries) -> Findings {
    let mut found = Counts::new();
    each_source(root, files, summaries, |path, facts| {
        if frozen_matcher(path) {
            let count = facts
                .visitors
                .saturating_add(facts.checks)
                .saturating_add(facts.inline_modules);
            found.insert(path.to_owned(), count);
        } else if path.starts_with(GUARD_CRATE_DIR) {
            let own = usize::from(path == STYLE_SCANNER);
            let count = facts.visitors.saturating_sub(own);
            if count > 0 {
                found.insert(path.to_owned(), count);
            }
        }
    })?;
    Ok(compare(
        MATCHER_GUARD,
        &load(root)?.matchers,
        &found,
        "seal the boundary with a private-constructor witness type",
    ))
}

fn grown(old: &Counts, current: &Counts, out: &mut Vec<Violation>) {
    for (key, &count) in current {
        let before = old.get(key).copied();
        if before.is_none_or(|before| count > before) {
            out.push(violation(
                "baseline-raised-count",
                format!(
                    "{BASELINE}: {key} rose {} -> {count}",
                    before.unwrap_or_default()
                ),
            ));
        }
    }
}

fn lint_totals(baseline: &Baseline) -> Counts {
    baseline
        .suppressions
        .iter()
        .map(|(lint, paths)| (lint.clone(), paths.values().sum()))
        .collect()
}

fn test_totals(baseline: &Baseline) -> Counts {
    let mut totals = Counts::new();
    for test in baseline.tests.values().flatten() {
        add(&mut totals, test.clone(), 1);
    }
    totals
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    let (old, current) = (parse(old)?, parse(current)?);
    let mut out = Vec::new();
    for path in current.python.difference(&old.python) {
        out.push(violation(
            "baseline-added-entry",
            format!("{BASELINE}: {path} added"),
        ));
    }
    grown(&old.matchers, &current.matchers, &mut out);
    grown(&lint_totals(&old), &lint_totals(&current), &mut out);
    grown(&test_totals(&old), &test_totals(&current), &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{
        BASELINE, Counts, EXAMPLE_TEST_GUARD, MATCHER_GUARD, PYTHON_GUARD, STYLE_SCANNER,
        SUPPRESSION_GUARD, check_example_tests, check_matchers, check_python, check_suppressions,
        monotonic, scan,
    };
    use crate::ci::cache::Summaries;
    use crate::workspace_policy::FileEntry;
    use std::path::Path;

    fn write(root: &Path, path: &str, text: &str) -> FileEntry {
        let target = root.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, text).unwrap();
        FileEntry {
            path: path.to_owned(),
        }
    }

    fn rules(findings: &[crate::Violation]) -> Vec<&'static str> {
        findings.iter().map(|v| v.rule).collect()
    }

    #[test]
    fn only_tests_that_run_an_oracle_escape_the_example_list() {
        let source = r#"
            #[test] fn plain() { assert_eq!(1, 1); }
            #[tokio::test] async fn hosted() { serve().await; }
            #[cfg_attr(all(), test)] fn hidden() {}
            #[test] fn named() { let _ = "Hegel::new"; Hegel::settings(); }
            #[test] fn property() { Hegel::new(law).run(); }
            #[test] fn wrapped() { crate::support::assert_hegel(9, |_| {}); }
            #[test] fn finite() { norn_testkit::finite::check_property(0..3, |_| {}); }
            #[test] fn schedules() { DporExplorer::default().explore(&actors, run); }
            #[hegel::test(cases(3))] fn generated(tc: TestCase) {}
            #[test] fn nested_fn() { fn law() { check_property(0..3, |_| {}); } }
            #[test] fn nested_method() {
                struct Law;
                impl Law { fn run() { check_property(0..3, |_| {}); } }
            }
            #[test] fn beside() { fn plain() {} check_property(0..3, |_| {}); }
            #[cfg_attr(any(), hegel::test)] fn never_a_property() {}
            #[test] #[cfg_attr(any(), hegel::test)] fn property_if_never() {}
            macro_rules! cases {
                ($name:ident, $(#[$meta:meta])*) => {
                    #[test] fn $name() {}
                    mod nested { #[cfg_attr(all(), tokio::test)] async fn hosted() {} }
                };
            }
            generate! { #[hegel::test] fn law() {} #[derive(Debug)] struct Test; }
            fn helper() {}
        "#;
        let facts = scan(&syn::parse_file(source).unwrap());
        assert_eq!(
            facts.example_tests,
            [
                "generate!",
                "hidden",
                "hosted",
                "macro_rules!",
                "macro_rules!",
                "named",
                "nested_fn",
                "nested_method",
                "never_a_property",
                "plain",
                "property_if_never"
            ]
            .map(str::to_owned)
        );
    }

    #[test]
    fn suppressions_count_every_safety_lint_at_every_depth() {
        let source = r#"
            #![allow(warnings)]
            #[expect(clippy::unwrap_used, clippy::panic, reason = "x")]
            fn outer() {
                #[allow(clippy::panic, clippy::too_many_lines)]
                let _ = 1;
            }
            #[cfg_attr(test, allow(clippy::restriction, clippy::string_slice))]
            struct Target;
            #[allow(clippy::pedantic, clippy::missing_safety_doc, clippy::suspicious)]
            #[expect(clippy::multiple_unsafe_ops_per_block)]
            fn raw() {}
            #[allow(clippy::await_holding_lock, clippy::let_underscore_future, clippy::map_err_ignore, clippy::match_wildcard_for_single_variants)]
            #[expect(clippy::mem_forget, clippy::unimplemented, clippy::unwrap_in_result)]
            fn denied() {}
        "#;
        let expected = [
            ("clippy::await_holding_lock", 1),
            ("clippy::let_underscore_future", 1),
            ("clippy::map_err_ignore", 1),
            ("clippy::match_wildcard_for_single_variants", 1),
            ("clippy::mem_forget", 1),
            ("clippy::unimplemented", 1),
            ("clippy::unwrap_in_result", 1),
            ("clippy::missing_safety_doc", 1),
            ("clippy::multiple_unsafe_ops_per_block", 1),
            ("clippy::panic", 2),
            ("clippy::pedantic", 1),
            ("clippy::restriction", 1),
            ("clippy::string_slice", 1),
            ("clippy::suspicious", 1),
            ("clippy::unwrap_used", 1),
            ("warnings", 1),
        ];
        assert_eq!(
            scan(&syn::parse_file(source).unwrap()).suppressions,
            expected
                .map(|(lint, count)| (lint.to_owned(), count))
                .into_iter()
                .collect::<Counts>()
        );
    }

    #[test]
    fn frozen_files_refuse_inline_modules_and_the_style_scanner_owns_one_visitor() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let none = Summaries::new();
        let frozen = "crates/norn-skeleton-guard/src/soundness_guards/extra.rs";
        write(
            root,
            BASELINE,
            &format!(
                r#"{{"matchers": {{"{frozen}": 0}}, "python": [], "suppressions": {{}}, "tests": {{}}}}"#
            ),
        );
        let visitor = "impl Visit<'_> for Scan {}\n";
        for (path, source, expected) in [
            (
                frozen,
                "mod rule { fn run() {} }\n".to_owned(),
                vec![MATCHER_GUARD],
            ),
            (
                frozen,
                "#[cfg(any(test, unix))] mod rule {}\n".to_owned(),
                vec![MATCHER_GUARD],
            ),
            (
                frozen,
                "#[cfg(test)] mod tests { fn run() {} }\n".to_owned(),
                vec![],
            ),
            (
                frozen,
                "impl Scan { fn check_exit(&self) {} fn exit(&self) {} }\n".to_owned(),
                vec![MATCHER_GUARD],
            ),
            (
                frozen,
                "trait Scan { fn check_exit(&self); }\n".to_owned(),
                vec![MATCHER_GUARD],
            ),
            (
                STYLE_SCANNER,
                visitor.to_owned(),
                vec!["baseline-stale-entry"],
            ),
            (
                STYLE_SCANNER,
                visitor.repeat(2),
                vec![MATCHER_GUARD, "baseline-stale-entry"],
            ),
        ] {
            let files = [write(root, path, &source)];
            assert_eq!(
                rules(&check_matchers(root, &files, &none).unwrap()),
                expected
            );
        }
    }

    #[test]
    fn unlisted_sources_fail_and_removed_ones_must_leave_the_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let none = Summaries::new();
        let wiring = "crates/norn-skeleton-guard/src/assurance/mediation/wiring/new.rs";
        let files = [
            write(root, "tools/new.py", "pass\n"),
            write(root, "tools/runner", "#!/usr/bin/env python3\npass\n"),
            write(root, "tools/clean", "#!/usr/bin/env bun\n"),
            write(
                root,
                "crates/a/src/lib.rs",
                "#[allow(clippy::panic)] fn f() {}\n#[test] fn plain() {}\n",
            ),
            write(root, wiring, "fn check() {}\n"),
            write(root, "Cargo.lock", "[[package]]\nname = \"insta\"\n"),
        ];
        assert_eq!(
            rules(&check_python(root, &files).unwrap()),
            [PYTHON_GUARD; 2]
        );
        assert_eq!(
            rules(&check_suppressions(root, &files, &none).unwrap()),
            [SUPPRESSION_GUARD]
        );
        assert_eq!(
            rules(&check_example_tests(root, &files, &none).unwrap()),
            [EXAMPLE_TEST_GUARD; 2]
        );
        assert_eq!(
            rules(&check_matchers(root, &files, &none).unwrap()),
            [MATCHER_GUARD]
        );
        let listed = format!(
            r#"{{
                "matchers": {{"{wiring}": 1}},
                "python": ["tools/new.py", "tools/runner"],
                "suppressions": {{"clippy::panic": {{"crates/a/src/lib.rs": 1}}}},
                "tests": {{"crates/a/src/lib.rs": ["plain"]}}
            }}"#
        );
        write(root, BASELINE, &listed);
        write(root, "Cargo.lock", "");
        for findings in [
            check_python(root, &files),
            check_suppressions(root, &files, &none),
            check_example_tests(root, &files, &none),
            check_matchers(root, &files, &none),
        ] {
            assert_eq!(findings.unwrap(), Vec::new());
        }
        for file in &files {
            std::fs::remove_file(root.join(&file.path)).unwrap();
        }
        for findings in [
            check_python(root, &files),
            check_suppressions(root, &files, &none),
            check_example_tests(root, &files, &none),
            check_matchers(root, &files, &none),
        ] {
            let findings = findings.unwrap();
            assert_ne!(findings, Vec::new());
            assert!(findings.iter().all(|v| v.rule == "baseline-stale-entry"));
        }
    }

    #[test]
    fn the_baseline_moves_entries_between_files_but_never_grows() {
        let baseline = |matcher: &str, python: &str, path: &str, count: usize, test: &str| {
            format!(
                r#"{{
                    "matchers": {{"{matcher}": 1}},
                    "python": ["{python}"],
                    "suppressions": {{"clippy::panic": {{"{path}": {count}}}}},
                    "tests": {{"{path}": ["{test}"]}}
                }}"#
            )
        };
        let old = baseline("m.rs", "a.py", "a.rs", 2, "plain");
        let grown = |current: &str| rules(&monotonic(&old, current).unwrap());
        assert_eq!(grown(&old), Vec::<&str>::new());
        let moved = baseline("m.rs", "a.py", "b.rs", 1, "plain");
        assert_eq!(grown(&moved), Vec::<&str>::new());
        assert_eq!(
            grown(&baseline("n.rs", "a.py", "a.rs", 2, "plain")),
            ["baseline-raised-count"]
        );
        assert_eq!(
            grown(&baseline("m.rs", "b.py", "a.rs", 2, "plain")),
            ["baseline-added-entry"]
        );
        assert_eq!(
            grown(&baseline("m.rs", "a.py", "a.rs", 3, "plain")),
            ["baseline-raised-count"]
        );
        assert_eq!(
            grown(&baseline("m.rs", "a.py", "a.rs", 2, "other")),
            ["baseline-raised-count"]
        );
    }
}
