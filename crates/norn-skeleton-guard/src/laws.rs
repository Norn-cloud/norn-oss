//! Law registry and proof escape checks.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use crate::ci::cache::Summaries;
use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind};
use serde::Serialize;
use syn::visit::{self, Visit};

use crate::workspace_policy::{Findings, read};
use crate::{Violation, violation};

mod registry;

pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/src/laws/registry.rs";
/// Existing Rust admission APIs share the spelling of the proof primitive.
pub(crate) const ADMIT_BASELINE_PATH: &str = "crates/norn-skeleton-guard/law-admit-baseline.json";

#[derive(Clone, Serialize)]
pub(crate) struct Manifest {
    law: Vec<Law>,
    pub(crate) datalog_law: Vec<DatalogLaw>,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct DatalogLaw {
    pub(crate) id: &'static str,
    pub(crate) rule: &'static str,
    pub(crate) predicate: &'static str,
    pub(crate) statement: &'static str,
    pub(crate) program: &'static str,
}

#[derive(Clone, Copy, Serialize)]
struct Law {
    id: &'static str,
    statement: &'static str,
    production_symbol: &'static str,
    enforced_by: &'static [Evidence],
    max_escapes: u64,
}

#[derive(Serialize)]
struct Evidence {
    path: &'static str,
    symbol: &'static str,
}

#[derive(Default)]
struct EvidenceSearch {
    names: Vec<String>,
    mocks_policy: bool,
}

fn disabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("ignore") {
            return true;
        }
        let syn::Meta::List(list) = &attr.meta else {
            return false;
        };
        let text = list.tokens.to_string();
        let parts = tokens(&text);
        (attr.path().is_ident("cfg") && parts == ["any", "(", ")"])
            || (attr.path().is_ident("cfg_attr") && parts.contains(&"ignore"))
    })
}

impl<'ast> Visit<'ast> for EvidenceSearch {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if disabled(&item.attrs) {
            return;
        }
        if item.attrs.iter().any(|attr| {
            attr.path().segments.last().is_some_and(|segment| {
                let ident = &segment.ident;
                ident == "test" || ident == "proof"
            })
        }) {
            self.names.push(item.sig.ident.to_string());
        }
        visit::visit_item_fn(self, item);
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !disabled(&item.attrs) {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if !disabled(&item.attrs) && item.ident == "Policy" {
            self.mocks_policy = true;
        }
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if disabled(&item.attrs) {
            return;
        }
        if let Some((_, path, _)) = &item.trait_
            && path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "Authorizer")
        {
            self.mocks_policy = true;
        }
        visit::visit_item_impl(self, item);
    }
}

/// Collect direct file modules of a crate root or a suite. Explicit paths
/// are relative to the declaring file, including the library's ../tests/.
fn modules(source: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let dir = source.parent().ok_or("missing source directory")?;
    let tree = syn::parse_file(&read(source)?).map_err(|err| err.to_string())?;
    let mut files = BTreeSet::new();
    if disabled(&tree.attrs) {
        return Ok(files);
    }
    for item in tree.items {
        let syn::Item::Mod(module) = item else {
            continue;
        };
        if module.content.is_some() || disabled(&module.attrs) {
            continue;
        }
        let path = if let Some(attr) = module.attrs.iter().find(|a| a.path().is_ident("path")) {
            let syn::Meta::NameValue(meta) = &attr.meta else {
                continue;
            };
            let syn::Expr::Lit(expr) = &meta.value else {
                continue;
            };
            let syn::Lit::Str(lit) = &expr.lit else {
                continue;
            };
            dir.join(lit.value())
        } else {
            let base = if source.ends_with("src/suites.rs") {
                dir.join("suites")
            } else {
                dir.to_owned()
            };
            base.join(format!("{}.rs", module.ident))
        };
        if let Ok(path) = path.canonicalize() {
            files.insert(path);
        }
    }
    Ok(files)
}

/// Follow the workspace's explicit Cargo targets and both suite layouts.
/// This checks registration structurally. Feature selection remains Cargo's job.
fn registered_tests(package: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let cargo = crate::workspace_policy::manifest(&package.join("Cargo.toml"))?;
    let mut files = BTreeSet::new();
    if let Some(targets) = cargo.get("test").and_then(toml::Value::as_array) {
        for target in targets {
            let Some(name) = target.get("name").and_then(toml::Value::as_str) else {
                continue;
            };
            let path = target
                .get("path")
                .and_then(toml::Value::as_str)
                .map_or_else(
                    || package.join(format!("tests/{name}.rs")),
                    |path| package.join(path),
                );
            if path == package.join("tests/suites.rs") {
                files.extend(modules(&path)?);
            }
            files.insert(path);
        }
    }
    let lib = package.join("src/lib.rs");
    if lib.is_file()
        && cargo
            .get("lib")
            .and_then(|lib| lib.get("test"))
            .and_then(toml::Value::as_bool)
            != Some(false)
    {
        let roots = modules(&lib)?;
        let suite = package.join("src/suites.rs");
        if roots.contains(&suite) {
            files.extend(modules(&suite)?);
        }
        files.extend(roots);
    }
    Ok(files)
}

fn check_evidence(
    root: &Path,
    summaries: &Summaries,
    evidence: &Evidence,
    registrations: &mut BTreeMap<PathBuf, BTreeSet<PathBuf>>,
) -> Result<(), String> {
    let path = Path::new(evidence.path);
    if evidence.symbol.trim().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || path.extension().is_none_or(|ext| ext != "rs")
    {
        return Err("expected a repository-relative Rust path and a non-empty symbol".to_owned());
    }
    let file = root
        .join(path)
        .canonicalize()
        .map_err(|err| err.to_string())?;
    if !file.starts_with(root) {
        return Err("path resolves outside the repository".to_owned());
    }
    if let Some(dir) = file.parent().filter(|dir| dir.ends_with("tests")) {
        let package = dir.parent().ok_or("missing crate directory")?;
        if !registrations.contains_key(package) {
            registrations.insert(package.to_owned(), registered_tests(package)?);
        }
        if !registrations
            .get(package)
            .is_some_and(|paths| paths.contains(&file))
        {
            return Err("witness file is missing from the test targets and suites".to_owned());
        }
    }
    let scanned;
    let relative = file.strip_prefix(root).map_err(|err| err.to_string())?;
    let (evidence_names, mocks_policy) = if let Some(summary) = summaries.get(relative) {
        (
            &summary.facts.laws.evidence,
            summary.facts.laws.mocks_policy,
        )
    } else {
        let tree = syn::parse_file(&read(&file)?).map_err(|err| err.to_string())?;
        scanned = scan_evidence(&tree);
        (&scanned.0, scanned.1)
    };
    if evidence_names
        .binary_search_by(|name| name.as_str().cmp(evidence.symbol))
        .is_err()
    {
        return Err("enabled test or proof function not found".to_owned());
    }
    if evidence.path.starts_with("crates/norn-cell-do/") && mocks_policy {
        return Err("norn-cell-do law witness must not mock Policy/Authorizer".to_owned());
    }
    Ok(())
}

fn tokens(source: &str) -> Vec<&str> {
    let mut cursor = Cursor::new(source, FrontmatterAllowed::No);
    let mut tokens = Vec::new();
    loop {
        let before = cursor.as_str();
        let kind = cursor.advance_token().kind;
        if kind == TokenKind::Eof {
            return tokens;
        }
        if matches!(
            kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            continue;
        }
        let text = before
            .get(..before.len().saturating_sub(cursor.as_str().len()))
            .unwrap_or_default();
        tokens.push(text.strip_prefix("r#").unwrap_or(text));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct LawFacts {
    evidence: Vec<String>,
    pub(crate) assume: usize,
    pub(crate) admit: usize,
    pub(crate) external: usize,
    #[serde(default)]
    pub(crate) mocks_policy: bool,
}

fn scan_evidence(syntax: &syn::File) -> (Vec<String>, bool) {
    let mut tests = EvidenceSearch::default();
    if !disabled(&syntax.attrs) {
        tests.visit_file(syntax);
    }
    tests.names.sort_unstable();
    tests.names.dedup();
    (tests.names, tests.mocks_policy)
}

fn is_non_escape_prefix(prev: Option<&&str>) -> bool {
    matches!(prev.copied(), Some("." | "fn"))
}

pub(crate) fn summarize(source: &str, syntax: &syn::File) -> LawFacts {
    let (evidence, mocks_policy) = scan_evidence(syntax);
    let mut facts = LawFacts {
        evidence,
        mocks_policy,
        ..LawFacts::default()
    };
    if source.contains("assume") || source.contains("admit") || source.contains("external_body") {
        let tokens = tokens(source);
        facts.assume = tokens
            .windows(2)
            .enumerate()
            .filter(|(idx, pair)| {
                *pair == ["assume", "("]
                    && !is_non_escape_prefix(idx.checked_sub(1).and_then(|i| tokens.get(i)))
            })
            .count();
        facts.admit = tokens
            .windows(3)
            .enumerate()
            .filter(|(idx, triple)| {
                *triple == ["admit", "(", ")"]
                    && !is_non_escape_prefix(idx.checked_sub(1).and_then(|i| tokens.get(i)))
            })
            .count();
        facts.external = tokens
            .windows(4)
            .filter(|part| *part == ["verifier", ":", ":", "external_body"])
            .count();
    }
    facts
}

fn check_escapes(
    root: &Path,
    summaries: &Summaries,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let baseline_path = root.join(ADMIT_BASELINE_PATH);
    let mut baseline: BTreeMap<String, usize> = if baseline_path.exists() {
        let text = read(&baseline_path)?;
        serde_json::from_str(&text).map_err(|err| err.to_string())?
    } else {
        BTreeMap::new()
    };
    for (path, summary) in summaries {
        if !path.starts_with("crates") || path.iter().any(|part| part == "node_modules") {
            continue;
        }
        let relative = path.display().to_string();
        let LawFacts {
            assume,
            admit,
            external,
            ..
        } = summary.facts.laws;
        let pinned = baseline.remove(&relative).unwrap_or_default();
        if assume != 0 || external != 0 || admit != pinned {
            findings.push(violation("law-proof-escape", format!(
                "{relative}: found {assume} assume calls, {external} external bodies, and {admit} admit occurrences (baseline {pinned}). Remove additions and shrink the baseline when existing occurrences disappear."
            )));
        }
    }
    for (path, count) in baseline {
        findings.push(violation(
            "law-proof-escape",
            format!("{path}: remove the stale baseline entry for {count} admit occurrences"),
        ));
    }
    Ok(())
}

pub(crate) fn load() -> Manifest {
    Manifest {
        law: registry::LAWS.to_vec(),
        datalog_law: registry::DATALOG_LAWS.to_vec(),
    }
}

pub(crate) fn check(root: &Path, summaries: &Summaries, manifest: &Manifest) -> Findings {
    let root = root.canonicalize().map_err(|err| err.to_string())?;
    let mut findings = Vec::new();
    let mut ids = BTreeSet::new();
    let mut registrations = BTreeMap::new();
    for law in &manifest.law {
        if law.id.trim().is_empty()
            || law.statement.trim().is_empty()
            || law.production_symbol.trim().is_empty()
            || law.enforced_by.is_empty()
            || law.max_escapes != 0
            || !ids.insert(law.id)
        {
            findings.push(violation("law-manifest", format!(
                "{MANIFEST}: {:?} needs a unique non-empty ID, statement, production symbol, evidence and zero escapes",
                law.id
            )));
        }
        for evidence in law.enforced_by {
            if let Err(err) = check_evidence(&root, summaries, evidence, &mut registrations) {
                findings.push(violation(
                    "law-evidence",
                    format!("{}: {}::{}: {err}", law.id, evidence.path, evidence.symbol),
                ));
            }
        }
    }
    for dl in &manifest.datalog_law {
        if dl.id.trim().is_empty()
            || dl.rule.trim().is_empty()
            || dl.predicate.trim().is_empty()
            || dl.statement.trim().is_empty()
            || dl.program.trim().is_empty()
            || !ids.insert(dl.id)
        {
            findings.push(violation(
                "law-manifest",
                format!(
                    "{MANIFEST}: datalog_law {:?} needs a unique non-empty ID, rule, predicate, statement, and program",
                    dl.id
                ),
            ));
        }
    }
    check_escapes(&root, summaries, &mut findings)?;
    Ok(findings)
}

/// The shrink-only clauses of a `[[datalog_law]]` program: every
/// `*_waived(..)` and `non_runtime_support_crate(..)` fact or rule.
fn waivers(program: &str) -> BTreeSet<&str> {
    program
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.split_once('(').is_some_and(|(head, _)| {
                let head = head.trim();
                head.ends_with("_waived") || head == "non_runtime_support_crate"
            })
        })
        .collect()
}

type Parsed = (Vec<(String, Vec<String>)>, Vec<(String, String)>);

fn text(expr: &syn::Expr) -> Option<String> {
    if let syn::Expr::Reference(reference) = expr {
        return text(&reference.expr);
    }
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(value),
        ..
    }) = expr
    else {
        return None;
    };
    Some(value.value())
}

fn field<'a>(expr: &'a syn::Expr, name: &str) -> Option<&'a syn::Expr> {
    let syn::Expr::Struct(item) = expr else {
        return None;
    };
    item.fields.iter().find_map(|value| match &value.member {
        syn::Member::Named(ident) if ident == name => Some(&value.expr),
        syn::Member::Named(_) | syn::Member::Unnamed(_) => None,
    })
}

fn elements(expr: &syn::Expr) -> Vec<&syn::Expr> {
    if let syn::Expr::Reference(reference) = expr {
        return elements(&reference.expr);
    }
    let syn::Expr::Array(array) = expr else {
        return Vec::new();
    };
    array.elems.iter().collect()
}

fn parse(source: &str) -> Result<Parsed, String> {
    let file = syn::parse_file(source).map_err(|err| format!("{MANIFEST}: {err}"))?;
    let (mut laws, mut programs) = (Vec::new(), Vec::new());
    for item in &file.items {
        let syn::Item::Const(item) = item else {
            continue;
        };
        for law in elements(&item.expr) {
            let id = field(law, "id")
                .and_then(text)
                .ok_or_else(|| format!("{MANIFEST}: {} needs string IDs", item.ident))?;
            if item.ident == "LAWS" {
                let witnesses = field(law, "enforced_by")
                    .map(elements)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|evidence| field(evidence, "symbol").and_then(text))
                    .collect();
                laws.push((id, witnesses));
            } else if item.ident == "DATALOG_LAWS" {
                let program = field(law, "program")
                    .and_then(text)
                    .ok_or_else(|| format!("{MANIFEST}: datalog_law {id} needs a program"))?;
                programs.push((id, program));
            }
        }
    }
    Ok((laws, programs))
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    let (old_laws, old_programs) = parse(old)?;
    let (laws, programs) = parse(current)?;
    let by_id: BTreeMap<_, _> = laws
        .iter()
        .map(|(id, witnesses)| (id.as_str(), witnesses))
        .collect();
    let mut findings = Vec::new();
    for (id, old_witnesses) in &old_laws {
        let Some(witnesses) = by_id.get(id.as_str()) else {
            findings.push(violation(
                "law-removed",
                format!("{MANIFEST}: {id} was removed"),
            ));
            continue;
        };
        for witness in old_witnesses {
            if !witnesses.contains(witness) {
                findings.push(violation(
                    "law-witness-removed",
                    format!("{MANIFEST}: {id} lost witness {witness}"),
                ));
            }
        }
    }
    let programs: BTreeMap<_, _> = programs
        .iter()
        .map(|(id, program)| (id.as_str(), program.as_str()))
        .collect();
    for (id, old_program) in &old_programs {
        let Some(program) = programs.get(id.as_str()) else {
            findings.push(violation(
                "law-removed",
                format!("{MANIFEST}: datalog_law {id} was removed"),
            ));
            continue;
        };
        let before = waivers(old_program);
        for added in waivers(program).difference(&before) {
            findings.push(violation(
                "law-waiver-added",
                format!("{MANIFEST}: datalog_law {id} gained waiver {added}"),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    #[test] fn cell_do_law_witness_rejects_mock_policy_or_authorizer() -> Result<(), Box<dyn std::error::Error>> {
        for (src, want) in [("#[test] fn real() { let _ = ActionPolicy::compile(); }", false), ("struct Policy; #[test] fn f() {}", true), ("struct M; impl Authorizer for M {} #[test] fn f() {}", true), ("struct M; impl norn_api::authz::Authorizer for M {} #[test] fn f() {}", true), ("#[test] fn f() { struct Policy; }", true), ("#[test] fn f() { struct M; impl Authorizer for M {} }", true), ("#[ignore] #[test] fn f() { struct Policy; }", false)] { assert_eq!(super::summarize(src, &syn::parse_file(src)?).mocks_policy, want, "{src}"); }
        let dir = tempfile::tempdir()?; let (root, cargo) = (dir.path().canonicalize()?, "[package]\nname=\"norn-cell-do\"\nautotests=false\n[[test]]\nname=\"suites\"\npath=\"tests/suites.rs\"\n"); let package = root.join("crates/norn-cell-do");
        std::fs::create_dir_all(package.join("tests"))?; std::fs::create_dir_all(package.join("src"))?; std::fs::write(package.join("tests/delivery.rs"), "#[test] fn durable() {}")?; std::fs::write(package.join("src/suites.rs"), "#[path=\"../tests/delivery.rs\"] mod delivery;")?;
        for (suite, lib, targets, ok) in [("mod delivery;", "", "", true), ("#[path=\"delivery.rs\"] mod renamed;", "", "", true), ("// mod delivery;", "", "", false), ("#[cfg(any())] mod delivery;", "", "", false), ("mod delivery {}", "", "", false), ("#[path=\"other.rs\"] mod delivery;", "", "", false), ("", "#[cfg(test)] mod suites;", "", true), ("", "mod suites {}", "", false), ("", "", "[[test]]\nname=\"delivery\"\n", true)] {
            for (file, text) in [("tests/suites.rs", suite.to_owned()), ("src/lib.rs", lib.to_owned()), ("Cargo.toml", format!("{cargo}{targets}"))] { std::fs::write(package.join(file), text)?; }
            let found = super::check_evidence(&root, &super::Summaries::new(), &super::Evidence { path: "crates/norn-cell-do/tests/delivery.rs", symbol: "durable" }, &mut super::BTreeMap::new());
            assert_eq!(found.map_err(|err| err.contains("missing from the test targets")), if ok { Ok(()) } else { Err(true) }, "{suite} {lib} {targets}"); }
        assert!(crate::specs::spec_links(&root)?.iter().any(|v| v.message.contains("ordered_fold.rs: missing repository file \"crates/norn-expr/src/decision/fold.rs\"")));
        assert_eq!(crate::specs::spec_links(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?.len(), 0);
        Ok(()) }
}
