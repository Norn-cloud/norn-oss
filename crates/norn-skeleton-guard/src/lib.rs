//! Enforces the typed boundary registry, Ring-0 isolation, soundness contracts,
//! Verus/Spock proofs, and production AST rules.

mod ascent;
pub mod ast_guards;
mod baseline_shrink;
mod boundaries;
mod cli_compat;
pub mod ci {
    pub mod cache;
    pub(crate) mod facts;
    pub(crate) mod modules;
    pub mod public_api_boundary;
    pub mod rivetkit_channel;
    pub mod size_budget;
    pub(crate) mod stat_memo;
    pub mod zen_tree;
}
mod dependency_manifest;
pub use dependency_manifest::check_declared_dependencies;
mod diagnostic_registry;
mod laws;
mod production_ast;
pub mod proofs;
pub mod release;
pub mod ring0_boundary;
mod route_authz;
mod soundness_guards;
pub mod workspace;
mod workspace_policy;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cargo_metadata::{Dependency, DependencyKind, Metadata, Package};
use serde::Deserialize;
use syn::visit::Visit;

use crate::workspace_policy::{check_provenance_fields, is_plain_relative_path};
pub use ast_guards::{RAW_JSON_BYTE_FNS, RAW_JSON_BYTES_OWNER, raw_json_byte_calls};

pub const TOOLCHAIN: &str = "1.100.0";
pub const GUARD_CRATE: &str = "norn-skeleton-guard";
pub const NON_CARGO_SURFACES: &[&str] = &["tools/norn-ts", "packages/norn-sdk", "sdks"];
pub const NORN_IR_VALIDATE_ALLOWLIST: &[&str] = &[];
pub const ZEN_PIN_JSON: &str = include_str!("../zen-pin.json");
pub const RETIRED_ZEN_CRATES: &[&str] = &["zen-engine"];

const NORN_CELL_NATIVE_DEPS: &[&str] = &["rusqlite", "object_store", "tokio", "tempfile"];
const RING0_HOST_PREFIXES: &str = "tokio async-std smol mio rquickjs reqwest hyper axum tower ureq rusqlite libsqlite3-sys sqlx duckdb wasmtime helix-db getrandom";
const RING0_IO_LIST: &str = "tokio mio socket2 axum axum-core hyper hyper-util tower tower-http reqwest rusqlite libsqlite3-sys";
const RING0_EVALUATORS: &str = "zen-engine rhai cel-interpreter cel-parser boa_engine deno_core v8 mlua rlua starlark jsonlogic evalexpr";
const SINGLE_OWNER: &[(&str, &str)] = &[
    ("worker", "norn-cell-do"),
    ("rusqlite", "norn-cell"),
    ("cedar-policy", "norn-authz"),
    ("zen-expression", "norn-expr"),
    ("helix-db", "norn-retrieval"),
];

fn has_word(list: &str, name: &str) -> bool {
    list.split(' ').any(|w| w == name)
}

pub fn print_registry(name: &str) -> Result<bool, String> {
    let val = match name {
        "laws" => serde_json::to_value(laws::load()),
        "boundaries" => serde_json::to_value(boundaries::REGISTRY),
        _ => return Err(format!("unknown registry {name}; use boundaries or laws")),
    };
    let json = val.map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    writeln!(std::io::stdout().lock(), "{text}").map_err(|e| format!("output: {e}"))?;
    Ok(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Ring {
    Zero,
    One,
    Unscoped,
    TestSupport,
    Vendored,
    Tooling,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateRule {
    pub name: String,
    pub ring: Ring,
    pub allowed_norn: &'static [&'static str],
    pub dev_only_norn: &'static [&'static str],
    pub third_party: &'static [&'static str],
}

pub fn crate_table(workspace_root: &Path) -> Result<Vec<CrateRule>, String> {
    let pin = ZenPin::checked_in().map_err(|e| e.0)?;
    let (members, _) = workspace_policy::manifest_members(workspace_root)?;
    let mut out = Vec::with_capacity(members.len());
    for (name, dir) in members {
        if pin.vendor.crates.contains_key(&name) {
            out.push(CrateRule {
                name,
                ring: Ring::Vendored,
                allowed_norn: &[],
                dev_only_norn: &[],
                third_party: &[],
            });
            continue;
        }
        let src = boundaries::SOURCE;
        let b = boundaries::get(&name)
            .ok_or_else(|| format!("{src}: add `{name}` ({})", dir.display()))?;
        if matches!(b.ring, Ring::Vendored | Ring::Tooling) {
            return Err(format!("{src}: invalid ring for `{name}`"));
        }
        out.push(CrateRule {
            name,
            ring: b.ring,
            allowed_norn: b.allowed_norn,
            dev_only_norn: b.dev_only_norn,
            third_party: b.third_party,
        });
    }
    Ok(out)
}

static CRATES: OnceLock<Result<Vec<CrateRule>, String>> = OnceLock::new();

pub(crate) fn loaded_crates() -> &'static Result<Vec<CrateRule>, String> {
    CRATES.get_or_init(|| crate_table(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")))
}

pub(crate) fn crate_table_scan_error(root: &Path, err: &str) -> ScanError {
    let io_err = std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_owned());
    ScanError::Io(root.join("Cargo.toml"), io_err)
}

#[must_use]
pub fn crates() -> &'static [CrateRule] {
    loaded_crates().as_deref().unwrap_or_default()
}

pub fn load_crates(workspace_root: &Path) -> Result<(), String> {
    let table = crate_table(workspace_root);
    if *CRATES.get_or_init(|| table.clone()) == table {
        Ok(())
    } else {
        Err(format!(
            "different crate table before {}",
            workspace_root.display()
        ))
    }
}

#[must_use]
pub fn crate_rule(name: &str) -> Option<&'static CrateRule> {
    crates().iter().find(|r| r.name == name)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct Violation {
    pub rule: &'static str,
    pub message: String,
}
impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.rule, self.message)
    }
}
fn violation(rule: &'static str, message: String) -> Violation {
    Violation { rule, message }
}
fn push(out: &mut Vec<Violation>, rule: &'static str, msg: String) {
    out.push(violation(rule, msg));
}

pub(crate) fn walk_transitive_deps<F>(
    metadata: &Metadata,
    resolve: &cargo_metadata::Resolve,
    mut is_root: impl FnMut(&str) -> bool,
    mut inspect: F,
    out: &mut Vec<Violation>,
) where
    F: FnMut(&str, &str, &cargo_metadata::PackageId, &[&str]) -> Option<Violation>,
{
    let names: BTreeMap<_, _> = metadata
        .packages
        .iter()
        .map(|p| (&p.id, p.name.as_str()))
        .collect();
    let nodes: BTreeMap<_, _> = resolve.nodes.iter().map(|n| (&n.id, n)).collect();
    for root in metadata.workspace_packages() {
        let rname = root.name.as_str();
        if !is_root(rname) {
            continue;
        }
        let (mut seen, mut stack) = (BTreeSet::new(), vec![(&root.id, Vec::<&str>::new())]);
        while let Some((id, path)) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(node) = nodes.get(id) else { continue };
            for dep in &node.deps {
                let live = dep
                    .dep_kinds
                    .iter()
                    .any(|k| matches!(k.kind, DependencyKind::Normal | DependencyKind::Build));
                if !live {
                    continue;
                }
                let dname = names.get(&dep.pkg).copied().unwrap_or(dep.name.as_str());
                let mut via = path.clone();
                via.push(dname);
                if let Some(hit) = inspect(rname, dname, &dep.pkg, &via) {
                    out.push(hit);
                } else {
                    stack.push((&dep.pkg, via));
                }
            }
        }
    }
}

#[must_use]
pub fn check_ring0_io_free(metadata: &Metadata) -> Vec<Violation> {
    if let Err(err) = loaded_crates() {
        return vec![violation("crate-table", err.clone())];
    }
    let Some(resolve) = &metadata.resolve else {
        return vec![violation(
            "ring0-io-unresolved",
            "no resolve graph".to_owned(),
        )];
    };
    let mut out = Vec::new();
    let is_r0 = |n: &str| crate_rule(n).is_some_and(|r| r.ring == Ring::Zero);
    walk_transitive_deps(
        metadata,
        resolve,
        is_r0,
        |root, dep, _, via| {
            if !has_word(RING0_IO_LIST, dep) {
                return None;
            }
            let m = format!("ring-0 `{root}` reaches IO `{dep}` via {}", via.join(" → "));
            Some(violation("ring0-io-transitive", m))
        },
        &mut out,
    );
    out.sort();
    out.dedup();
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinError(pub String);
impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PinError {}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ZenVendor {
    pub path: String,
    pub import_tree: String,
    pub license: ZenLicense,
    pub crates: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ZenLicense {
    pub spdx: String,
    pub file: String,
    pub copyright: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ZenFork {
    pub tag: String,
    pub commit: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ZenUpstream {
    pub base_tag: String,
    pub base_commit: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ZenTreeGate {
    pub consumers: Vec<String>,
    pub forbidden: Vec<String>,
    pub forbidden_wasm32: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ZenPin {
    pub tag: String,
    pub vendor: ZenVendor,
    pub fork: ZenFork,
    pub upstream: ZenUpstream,
    pub profile: BTreeMap<String, BTreeSet<String>>,
    pub tree_gate: ZenTreeGate,
}

impl ZenPin {
    pub fn parse(text: &str) -> Result<Self, PinError> {
        let p: Self = serde_json::from_str(text).map_err(|e| PinError(format!("zen-pin: {e}")))?;
        if p.tag != p.fork.tag {
            return Err(PinError(format!(
                "zen-pin: tag `{}` != `{}`",
                p.tag, p.fork.tag
            )));
        }
        let ids = [
            ("fork commit", p.fork.commit.as_str()),
            ("upstream base commit", p.upstream.base_commit.as_str()),
            ("vendor import tree", p.vendor.import_tree.as_str()),
        ];
        let paths = [p.vendor.path.as_str(), p.vendor.license.file.as_str()];
        let lic = [
            p.vendor.license.spdx.as_str(),
            p.vendor.license.copyright.as_str(),
        ];
        check_provenance_fields(&p.fork.tag, &p.upstream.base_tag, &ids, &paths, &lic)?;
        for (k, dir) in &p.vendor.crates {
            if !is_plain_relative_path(dir) {
                return Err(PinError(format!("zen-pin: `{k}` needs relative dir")));
            }
            if is_retired_zen_crate(k) {
                return Err(PinError(format!("zen-pin: `{k}` is retired")));
            }
        }
        if p.vendor.crates.is_empty() || !p.vendor.crates.keys().eq(p.profile.keys()) {
            return Err(PinError("zen-pin: crates must match profile".to_owned()));
        }
        let g = &p.tree_gate;
        if g.consumers.is_empty() || g.forbidden.is_empty() || g.forbidden_wasm32.is_empty() {
            return Err(PinError(
                "zen-pin: tree_gate lists must be non-empty".to_owned(),
            ));
        }
        Ok(p)
    }

    pub fn checked_in() -> Result<Self, PinError> {
        Self::parse(ZEN_PIN_JSON)
    }

    #[must_use]
    pub fn crate_dir(&self, root: &Path, krate: &str) -> Option<PathBuf> {
        self.vendor
            .crates
            .get(krate)
            .map(|d| root.join(&self.vendor.path).join(d))
    }

    #[must_use]
    pub fn is_vendored_dependency(&self, root: &Path, dep: &Dependency) -> bool {
        dep.source.is_none()
            && self
                .crate_dir(root, &dep.name)
                .zip(dep.path.as_ref())
                .is_some_and(|(e, a)| a == &e)
    }
}

fn is_zen_crate(name: &str) -> bool {
    name.starts_with("zen-") || name.starts_with("zen_")
}

fn is_retired_zen_crate(name: &str) -> bool {
    RETIRED_ZEN_CRATES.contains(&name.replace('_', "-").as_str())
}

pub fn check_zen_lock(lock: &str, pin: &ZenPin) -> Result<Vec<Violation>, PinError> {
    let root: toml::Table = lock
        .parse()
        .map_err(|e| PinError(format!("Cargo.lock: {e}")))?;
    let pkgs = root
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| PinError("Cargo.lock: no [[package]]".to_owned()))?;
    let (mut out, mut seen) = (Vec::new(), BTreeSet::new());
    for pkg in pkgs {
        let name = pkg
            .get("name")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| PinError("Cargo.lock: package without name".to_owned()))?;
        if !is_zen_crate(name) {
            continue;
        }
        if is_retired_zen_crate(name) {
            push(
                &mut out,
                "zen-retired",
                format!("Cargo.lock contains retired `{name}`"),
            );
        }
        if let Some(src) = pkg.get("source").and_then(toml::Value::as_str) {
            let m = format!("Cargo.lock `{name}` must be vendored; found {src:?}");
            push(&mut out, "zen-lock-source", m);
        }
        if !pin.profile.contains_key(name) {
            push(
                &mut out,
                "zen-profile",
                format!("Cargo.lock `{name}` not in profile"),
            );
        }
        if !seen.insert(name) {
            push(
                &mut out,
                "zen-lock-duplicate",
                format!("duplicate `{name}` in Cargo.lock"),
            );
        }
    }
    out.sort();
    Ok(out)
}

#[must_use]
pub fn check_zen_packages(metadata: &Metadata, pin: &ZenPin) -> Vec<Violation> {
    let (root, mut out) = (metadata.workspace_root.as_std_path(), Vec::new());
    for pkg in metadata.packages.iter().filter(|p| is_zen_crate(&p.name)) {
        let name = pkg.name.as_str();
        if is_retired_zen_crate(name) {
            push(
                &mut out,
                "zen-retired",
                format!("metadata contains retired `{name}`"),
            );
        }
        let exp = pin.crate_dir(root, name).map(|d| d.join("Cargo.toml"));
        if pkg.source.is_some() || exp.as_deref() != Some(pkg.manifest_path.as_std_path()) {
            let m = format!(
                "resolved `{name}` not vendored at {exp:?}: {}",
                pkg.manifest_path
            );
            push(&mut out, "zen-package-source", m);
        }
    }
    out.sort();
    out
}

#[must_use]
pub fn check_zen_vendor(root: &Path, pin: &ZenPin) -> Vec<Violation> {
    let (mut out, vendor) = (Vec::new(), root.join(&pin.vendor.path));
    let lic = vendor.join(&pin.vendor.license.file);
    match std::fs::read_to_string(&lic) {
        Ok(t)
            if t.contains(&pin.vendor.license.copyright)
                && t.contains("Permission is hereby granted, free of charge") => {}
        Ok(_) => push(
            &mut out,
            "zen-vendor-license",
            format!("{} missing MIT grant", lic.display()),
        ),
        Err(e) => push(
            &mut out,
            "zen-vendor-license",
            format!("{}: {e}", lic.display()),
        ),
    }
    for (krate, dir) in &pin.vendor.crates {
        let path = vendor.join(dir).join("Cargo.toml");
        let parsed = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| t.parse::<toml::Table>().map_err(|e| e.to_string()));
        let table = match parsed {
            Ok(t) => t,
            Err(e) => {
                push(
                    &mut out,
                    "zen-vendor-crate",
                    format!("{}: {e}", path.display()),
                );
                continue;
            }
        };
        let field = |k: &str| table.get("package")?.get(k)?.as_str();
        if field("name") != Some(krate.as_str()) {
            push(
                &mut out,
                "zen-vendor-crate",
                format!("{} must name `{krate}`", path.display()),
            );
        }
        if field("license") != Some(pin.vendor.license.spdx.as_str()) {
            push(
                &mut out,
                "zen-vendor-license",
                format!("{} missing SPDX license", path.display()),
            );
        }
    }
    out.sort();
    out
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive DependencyKind"
)]
fn kind_label(kind: DependencyKind) -> &'static str {
    match kind {
        DependencyKind::Development => "dev",
        DependencyKind::Build => "build",
        _ => "normal",
    }
}

fn matches_prefix(dep: &str, p: &str) -> bool {
    dep == p
        || dep
            .strip_prefix(p)
            .is_some_and(|r| r.starts_with('-') || r.starts_with('_'))
}

#[must_use]
pub fn check_dependencies(metadata: &Metadata) -> Vec<Violation> {
    let members: Vec<&Package> = metadata.workspace_packages();
    let member_names: BTreeSet<&str> = members.iter().map(|p| p.name.as_str()).collect();
    let (mut out, root) = (Vec::new(), metadata.workspace_root.as_std_path());
    let pin = match ZenPin::checked_in() {
        Ok(p) => {
            out.extend(check_zen_vendor(root, &p));
            Some(p)
        }
        Err(e) => {
            push(&mut out, "zen-pin-file", e.0);
            None
        }
    };
    if let Err(err) = loaded_crates() {
        push(&mut out, "crate-table", err.clone());
    }
    for pkg in &members {
        let name = pkg.name.as_str();
        let Some(rule) = crate_rule(name) else {
            push(
                &mut out,
                "crate-unclassified",
                format!("`{name}` has no crate rule"),
            );
            continue;
        };
        if name == "norn-cell" {
            check_norn_cell_native_feature(pkg, &mut out);
        }
        for dep in &pkg.dependencies {
            let d = dep.name.as_str();
            if d == GUARD_CRATE {
                push(
                    &mut out,
                    "guard-dependency",
                    format!("`{name}` depends on `{d}`"),
                );
                continue;
            }
            if dep.kind != DependencyKind::Development {
                if name == "norn-expr" && d == "jiff" {
                    if dep.uses_default_features || dep.features != ["std"] {
                        let m = "`norn-expr` jiff must disable defaults and enable only std".into();
                        push(&mut out, "norn-expr-temporal-features", m);
                    }
                    if dep.req.to_string() != "=0.2.37" {
                        push(
                            &mut out,
                            "norn-expr-timezone-features",
                            "pin jiff = 0.2.37".into(),
                        );
                    }
                }
                if (name == "norn-expr" || name == "zen-expression") && d == "jiff-tzdb" {
                    let m = format!("`{name}` must not depend on runtime `jiff-tzdb`");
                    push(&mut out, "norn-expr-timezone-features", m);
                }
            }
            if d == name {
                continue;
            }
            if member_names.contains(d) && !is_zen_crate(d) {
                check_norn_edge(rule, d, dep.kind, &mut out);
            } else {
                if is_zen_crate(d)
                    && let Some(p) = pin.as_ref()
                {
                    check_zen_dependency(name, dep, kind_label(dep.kind), p, root, &mut out);
                }
                check_third_party(rule, d, dep.kind, pin.as_ref(), &mut out);
            }
        }
    }
    out.sort();
    out
}

fn check_norn_cell_native_feature(pkg: &Package, out: &mut Vec<Violation>) {
    const R: &str = "norn-cell-native-feature";
    if pkg.features.get("default").map(Vec::as_slice) != Some(&["native".to_owned()]) {
        push(
            out,
            R,
            "`norn-cell` must set default = [\"native\"]".to_owned(),
        );
    }
    let exp: BTreeSet<String> = NORN_CELL_NATIVE_DEPS
        .iter()
        .map(|d| format!("dep:{d}"))
        .collect();
    let native = pkg.features.get("native");
    let act: BTreeSet<String> = native.into_iter().flatten().cloned().collect();
    if act != exp || native.is_some_and(|f| f.len() != act.len()) {
        push(out, R, format!("`norn-cell` native feature != {exp:?}"));
    }
    for &dep in NORN_CELL_NATIVE_DEPS {
        let mut ms = pkg
            .dependencies
            .iter()
            .filter(|d| d.name == dep && d.kind == DependencyKind::Normal);
        if ms.next().is_none_or(|d| !d.optional) || ms.next().is_some() {
            push(
                out,
                R,
                format!("`norn-cell` `{dep}` must be one optional normal dep"),
            );
        }
        if pkg.features.contains_key(dep) {
            push(
                out,
                R,
                format!("`norn-cell` `{dep}` must not have implicit feature"),
            );
        }
        for (feat, list) in pkg.features.iter().filter(|(f, _)| f.as_str() != "native") {
            let leaks = list
                .iter()
                .any(|f| f.strip_prefix("dep:").unwrap_or(f).split(['/', '?']).next() == Some(dep));
            if leaks {
                push(
                    out,
                    R,
                    format!("`norn-cell` feature `{feat}` exposes `{dep}`"),
                );
            }
        }
    }
}

fn check_norn_edge(rule: &CrateRule, dep: &str, kind: DependencyKind, out: &mut Vec<Violation>) {
    let (name, kl) = (rule.name.as_str(), kind_label(kind));
    if crate_rule(dep).is_some_and(|t| t.ring == Ring::TestSupport) {
        if kind != DependencyKind::Development {
            push(
                out,
                "test-support-dev-only",
                format!("`{name}` → `{dep}` ({kl})"),
            );
        }
    } else if rule.allowed_norn.contains(&dep) {
    } else if rule.dev_only_norn.contains(&dep) {
        if kind != DependencyKind::Development {
            push(
                out,
                "norn-dev-only-edge",
                format!("`{name}` → `{dep}` ({kl})"),
            );
        }
    } else {
        push(
            out,
            "norn-edge",
            format!("`{name}` → `{dep}` ({kl}) not allowed"),
        );
    }
}

fn check_third_party(
    rule: &CrateRule,
    dep: &str,
    kind: DependencyKind,
    pin: Option<&ZenPin>,
    out: &mut Vec<Violation>,
) {
    let (name, kl) = (rule.name.as_str(), kind_label(kind));
    if let Some((_, owner)) = SINGLE_OWNER.iter().find(|(k, _)| *k == dep)
        && *owner != name
        && !(rule.ring == Ring::Vendored && is_zen_crate(dep))
    {
        push(
            out,
            "single-owner",
            format!("only `{owner}` may use `{dep}`; found `{name}`"),
        );
    }
    let non_dev = kind != DependencyKind::Development;
    match rule.ring {
        Ring::Vendored if non_dev => {
            let banned = pin.is_some_and(|p| {
                p.tree_gate
                    .forbidden
                    .iter()
                    .chain(&p.tree_gate.forbidden_wasm32)
                    .any(|k| k == dep)
            });
            if banned || has_word(RING0_EVALUATORS, dep) {
                push(
                    out,
                    "vendored-forbidden",
                    format!("vendored `{name}` uses `{dep}`"),
                );
            }
        }
        Ring::TestSupport if non_dev && !rule.third_party.contains(&dep) => {
            push(
                out,
                "test-support-unlisted",
                format!("test-support `{name}` uses `{dep}`"),
            );
        }
        Ring::Zero => {
            if let Some(p) = RING0_HOST_PREFIXES
                .split(' ')
                .find(|p| matches_prefix(dep, p))
            {
                push(
                    out,
                    "ring0-host",
                    format!("ring-0 `{name}` uses host `{dep}` ({p})"),
                );
            }
            if has_word(RING0_EVALUATORS, dep) {
                push(
                    out,
                    "ring0-evaluator",
                    format!("ring-0 `{name}` uses evaluator `{dep}`"),
                );
            }
            if non_dev && !rule.third_party.contains(&dep) {
                push(
                    out,
                    "ring0-unlisted",
                    format!("ring-0 `{name}` uses unlisted `{dep}` ({kl})"),
                );
            }
        }
        Ring::Vendored | Ring::TestSupport | Ring::One | Ring::Unscoped | Ring::Tooling => {}
    }
}

fn check_zen_dependency(
    name: &str,
    dep: &Dependency,
    kl: &str,
    pin: &ZenPin,
    root: &Path,
    out: &mut Vec<Violation>,
) {
    let d = dep.name.as_str();
    if !pin.is_vendored_dependency(root, dep) {
        push(
            out,
            "zen-source",
            format!("`{name}` → `{d}` must be vendored path"),
        );
    }
    let Some(prof) = pin.profile.get(d) else {
        push(
            out,
            "zen-profile",
            format!("`{name}` → `{d}` ({kl}) not in zen profile"),
        );
        return;
    };
    if dep.uses_default_features {
        push(
            out,
            "zen-profile",
            format!("`{name}` → `{d}` must set default-features=false"),
        );
    }
    let extra: Vec<_> = dep
        .features
        .iter()
        .filter(|f| !prof.contains(f.as_str()))
        .collect();
    if !extra.is_empty() {
        push(
            out,
            "zen-profile",
            format!("`{name}` → `{d}` enables extra {extra:?}"),
        );
    }
}

#[derive(Debug)]
pub enum ScanError {
    Walk(walkdir::Error),
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, syn::Error),
}
impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Walk(e) => write!(f, "walk failed: {e}"),
            Self::Io(p, e) => write!(f, "read {} failed: {e}", p.display()),
            Self::Parse(p, e) => write!(f, "parse {} failed: {e}", p.display()),
        }
    }
}
impl std::error::Error for ScanError {}

#[derive(Default)]
pub(crate) struct ValidateFnVisitor {
    pub(crate) found: Vec<String>,
}
impl<'ast> Visit<'ast> for ValidateFnVisitor {
    fn visit_item_fn(&mut self, n: &'ast syn::ItemFn) {
        let name = n.sig.ident.to_string();
        if !matches!(n.vis, syn::Visibility::Inherited) && name.starts_with("validate_") {
            self.found.push(name);
        }
        syn::visit::visit_item_fn(self, n);
    }
    fn visit_impl_item_fn(&mut self, n: &'ast syn::ImplItemFn) {
        let name = n.sig.ident.to_string();
        if !matches!(n.vis, syn::Visibility::Inherited) && name.starts_with("validate_") {
            self.found.push(name);
        }
        syn::visit::visit_impl_item_fn(self, n);
    }
}

#[must_use]
pub fn check_norn_ir_validators(found: &BTreeSet<String>) -> Vec<Violation> {
    check_validators_against(found, NORN_IR_VALIDATE_ALLOWLIST)
}

#[must_use]
pub fn check_validators_against(found: &BTreeSet<String>, allowlist: &[&str]) -> Vec<Violation> {
    let allow: BTreeSet<&str> = allowlist.iter().copied().collect();
    let mut out = Vec::new();
    for item in found.iter().filter(|i| !allow.contains(i.as_str())) {
        push(
            &mut out,
            "norn-ir-validate",
            format!("new `pub fn {item}` in norn-ir"),
        );
    }
    for item in allow.into_iter().filter(|i| !found.contains(*i)) {
        push(
            &mut out,
            "stale-allowlist",
            format!("`{item}` gone from norn-ir"),
        );
    }
    out
}
