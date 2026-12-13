use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;
use syn::visit::{self, Visit};

use crate::baseline_shrink::git;
use crate::workspace_files::{Entry, source};
use crate::{Violation, violation};

type Names = BTreeMap<String, usize>;

#[derive(Default)]
pub(crate) struct Audit {
    pub(crate) counts: BTreeMap<String, [usize; 2]>,
    pub(crate) findings: Vec<Violation>,
}

fn record(names: &mut Names, name: String) {
    let count = names.entry(name).or_default();
    *count = count.saturating_add(1);
}

#[derive(Default)]
struct Pillar(bool);

impl Visit<'_> for Pillar {
    fn visit_item_fn(&mut self, _: &syn::ItemFn) {}

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if let syn::Expr::Path(p) = &*call.func {
            self.0 |= p.path.segments.iter().any(|s| {
                matches!(
                    s.ident.to_string().as_str(),
                    "hegel"
                        | "Hegel"
                        | "assert_hegel"
                        | "proptest"
                        | "proptest_state_machine"
                        | "check_property"
                        | "run_property"
                        | "check_cell_host"
                        | "run_cell_host"
                        | "assert_laws"
                        | "stateright"
                        | "verus"
                        | "spock"
                        | "datafox"
                        | "assert_oracle"
                        | "check_oracle"
                        | "assert_differential"
                        | "check_differential"
                        | "check_guard"
                        | "assert_lint"
                )
            });
            self.0 |= p.path.segments.iter().any(|s| s.ident == "norn_testkit")
                && p.path
                    .segments
                    .last()
                    .is_some_and(|s| s.ident == "run" || s.ident == "check");
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &syn::ExprMethodCall) {
        self.0 |= matches!(
            call.method.to_string().as_str(),
            "check_bfs" | "check_dfs" | "spawn_bfs" | "spawn_dfs" | "assert_properties"
        );
        visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        if let Some(segment) = mac.path.segments.last() {
            let name = segment.ident.to_string();
            self.0 |= matches!(
                name.as_str(),
                "proptest"
                    | "verus"
                    | "spock"
                    | "datafox"
                    | "assert_oracle"
                    | "assert_snapshot"
                    | "assert_binary_snapshot"
                    | "assert_debug_snapshot"
                    | "assert_compact_debug_snapshot"
                    | "assert_compact_json_snapshot"
                    | "assert_json_snapshot"
                    | "assert_csv_snapshot"
                    | "assert_yaml_snapshot"
                    | "assert_ron_snapshot"
                    | "assert_toml_snapshot"
                    | "assert_display_snapshot"
            );
        }
    }
}

#[derive(Default)]
struct RustTests {
    scope: Vec<String>,
    names: Names,
}

impl<'ast> Visit<'ast> for RustTests {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.scope.push(item.ident.to_string());
        visit::visit_item_mod(self, item);
        self.scope.pop();
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if item.attrs.iter().any(crate::ratchet::is_test_attr) {
            let mut pillar = Pillar::default();
            pillar.visit_block(&item.block);
            if !pillar.0 {
                record(
                    &mut self.names,
                    format!("{}::{}", self.scope.join("::"), item.sig.ident),
                );
            }
        }
        visit::visit_item_fn(self, item);
    }
}

struct TypeScript {
    tokens: Regex,
    pillar: Regex,
}

impl TypeScript {
    fn new() -> Result<Self, String> {
        let regex = |s| Regex::new(s).map_err(|err| err.to_string());
        Ok(Self {
            tokens: regex(
                r#"(?s)//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|[\w$]+|[^\s]"#,
            )?,
            pillar: regex(
                r"\b(?:(?:fc|FastCheck)\.(?:asyncProperty|property)|hegel|assertOracle|checkOracle|assertDifferential|checkDifferential|datafox|assertLint)\(",
            )?,
        })
    }

    fn examples(&self, text: &str) -> Names {
        let tokens: Vec<_> = self
            .tokens
            .find_iter(text)
            .map(|m| m.as_str())
            .filter(|t| !t.starts_with("//") && !t.starts_with("/*"))
            .collect();
        let mut names = Names::new();
        for (i, &token) in tokens.iter().enumerate() {
            if !matches!(token, "test" | "it")
                || i.checked_sub(1).and_then(|j| tokens.get(j)) == Some(&".")
            {
                continue;
            }
            let mut rest = tokens.get(i.saturating_add(1)..).unwrap_or_default();
            while let [".", modifier, tail @ ..] = rest {
                rest = tail;
                if *modifier == "each" {
                    rest = arguments(rest).1;
                }
            }
            let (args, _) = arguments(rest);
            let Some((title, body)) = args.split_first() else {
                continue;
            };
            if !body.contains(&",") {
                continue;
            }
            let mut code = String::new();
            for &part in body {
                if part.starts_with(['"', '\'', '`']) || matches!(part, "return" | "await" | "void")
                {
                    code.push(' ');
                } else {
                    code.push_str(part);
                }
            }
            if !self.pillar.is_match(&code) {
                record(&mut names, title.trim_matches(['"', '\'', '`']).to_owned());
            }
        }
        names
    }
}

fn arguments<'a>(tokens: &'a [&'a str]) -> (&'a [&'a str], &'a [&'a str]) {
    let ["(", rest @ ..] = tokens else {
        return (&[], &[]);
    };
    let mut depth = 0usize;
    for (i, &token) in rest.iter().enumerate() {
        match token {
            "(" => depth = depth.saturating_add(1),
            ")" if depth == 0 => {
                return (
                    rest.get(..i).unwrap_or_default(),
                    rest.get(i.saturating_add(1)..).unwrap_or_default(),
                );
            }
            ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    (rest, &[])
}

fn examples(ts: &TypeScript, path: &str, text: &str) -> Result<Names, String> {
    if Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
    {
        if !text.contains("test") {
            return Ok(Names::new());
        }
        let mut tests = RustTests::default();
        tests.visit_file(&syn::parse_file(text).map_err(|err| format!("{path}: {err}"))?);
        Ok(tests.names)
    } else {
        Ok(ts.examples(text))
    }
}

fn included(path: &str) -> bool {
    crate::typed_inputs::first_party(path)
        && matches!(
            path.rsplit('.').next(),
            Some("rs" | "ts" | "tsx" | "mts" | "cts")
        )
}

impl Audit {
    fn compare(&mut self, path: &str, old: &Names, now: &Names) {
        let package = path.split('/').take(2).collect::<Vec<_>>().join("/");
        let [before, after] = self.counts.entry(package).or_default();
        *before = before.saturating_add(old.values().sum());
        *after = after.saturating_add(now.values().sum());
        for (name, count) in now {
            if *count > old.get(name).copied().unwrap_or_default() {
                self.findings.push(violation(
                    "new-example-test",
                    format!("{path}: {name} has no approved test pillar"),
                ));
            }
        }
    }
}

pub(crate) fn check(root: &Path, base: Option<&str>, entries: &[Entry]) -> Result<Audit, String> {
    let base = base.unwrap_or("HEAD");
    let tracked = git(root, &["ls-tree", "-r", "--name-only", "-z", base])?;
    let changed = git(
        root,
        &["diff", "--no-renames", "--name-only", "-z", base, "--"],
    )?;
    let changed: BTreeSet<_> = changed.split_terminator('\0').collect();
    let tracked: BTreeSet<_> = tracked
        .split_terminator('\0')
        .filter(|p| included(p))
        .collect();
    let mut paths = tracked.clone();
    paths.extend(
        entries
            .iter()
            .map(|e| e.path.as_str())
            .filter(|p| included(p)),
    );
    let ts = TypeScript::new()?;
    let mut audit = Audit::default();
    for path in paths {
        let current = source(root, path)?.unwrap_or_default();
        let now = examples(&ts, path, &current)?;
        if !tracked.contains(path) {
            audit.compare(path, &Names::new(), &now);
        } else if changed.contains(path) {
            let prior = git(root, &["show", &format!("{base}:{path}")])?;
            audit.compare(path, &examples(&ts, path, &prior)?, &now);
        } else {
            audit.compare(path, &now, &now);
        }
    }
    audit.counts.retain(|_, counts| counts != &[0, 0]);
    for (package, [before, after]) in &audit.counts {
        if after > before {
            audit.findings.push(violation(
                "example-test-count",
                format!("{package}: {after} exceeds {before} examples"),
            ));
        }
    }
    Ok(audit)
}
