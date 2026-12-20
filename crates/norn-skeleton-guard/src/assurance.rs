use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::baseline_shrink::git;
use crate::ci::cache::scan_summaries;
use crate::production_ast::{ModuleGraph, name};
use crate::workspace_policy::read;
use crate::{Violation, proofs, route_authz, violation, workspace};

mod callers;
mod contracts;
mod domains;
mod effects;
mod explain;
mod mediation;
mod policy;
mod production;
mod surfaces;

#[cfg(test)]
mod tests;

use contracts::{Contracts, JourneyCertificate};
pub(crate) use effects::{Effect, effects};
use surfaces::Inventory;

pub(crate) const GUARD: &str = "engine-assurance";
pub(crate) const CONTRACTS: &str = "verification/engine/contracts.toml";
const CORE_LAWS: &[&str] = &[
    "admitted-initial-state",
    "positive-witness",
    "forbidden-journey",
    "eligible-completeness",
    "fair-progress",
    "refinement",
    "observation-equivalence",
    "cross-feature-composition",
];

pub struct JourneySelection<'a> {
    pub entry: &'a str,
    pub profile: &'a str,
    pub observer: &'a str,
}

#[derive(Serialize)]
struct Review {
    policy: policy::Policy,
    requirements_sha256: BTreeMap<&'static str, String>,
    contracts: Contracts,
    production_calls: callers::Index,
    network: domains::Network,
    surfaces: Inventory,
    units: BTreeMap<String, proofs::Scope>,
    findings: Vec<Violation>,
}

fn find_impl_method<'a>(
    file: &'a syn::File,
    receiver: &str,
    method: &str,
) -> Option<&'a syn::ImplItemFn> {
    file.items.iter().find_map(|item| {
        let syn::Item::Impl(implementation) = item else {
            return None;
        };
        let syn::Type::Path(ty) = &*implementation.self_ty else {
            return None;
        };
        let last = ty.path.segments.last()?;
        if name(&last.ident) != receiver {
            return None;
        }
        implementation.items.iter().find_map(|member| {
            let syn::ImplItem::Fn(func) = member else {
                return None;
            };
            (name(&func.sig.ident) == method).then_some(func)
        })
    })
}

fn is_path_eq_healthz(expr: &syn::Expr, expected_var: &str, expected_field: Option<&str>) -> bool {
    let syn::Expr::Binary(bin) = expr else {
        return false;
    };
    if !matches!(bin.op, syn::BinOp::Eq(_)) {
        return false;
    }
    let lhs_ok = match expected_field {
        Some(field_name) => matches!(
            &*bin.left,
            syn::Expr::Field(field)
                if matches!(&*field.base, syn::Expr::Path(p) if p.path.is_ident(expected_var))
                && matches!(&field.member, syn::Member::Named(id) if name(id) == field_name)
        ),
        None => matches!(&*bin.left, syn::Expr::Path(p) if p.path.is_ident(expected_var)),
    };
    let rhs_ok = matches!(
        &*bin.right,
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(lit),
            ..
        }) if lit.value() == "/healthz"
    );
    lhs_ok && rhs_ok
}

fn is_self_field(expr: &syn::Expr, field_name: &str) -> bool {
    matches!(
        expr,
        syn::Expr::Field(field)
            if matches!(&*field.base, syn::Expr::Path(p) if p.path.is_ident("self"))
            && matches!(&field.member, syn::Member::Named(id) if name(id) == field_name)
    )
}

fn is_clock_advance_stmt(stmt: &syn::Stmt) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), _) = stmt else {
        return false;
    };
    if branch.else_branch.is_some() {
        return false;
    }
    let syn::Expr::Binary(cond) = &*branch.cond else {
        return false;
    };
    if !matches!(cond.op, syn::BinOp::And(_)) || !is_self_field(&cond.left, "live_clock") {
        return false;
    }
    let syn::Expr::Let(expr_let) = &*cond.right else {
        return false;
    };
    let syn::Pat::TupleStruct(pat) = &*expr_let.pat else {
        return false;
    };
    if pat.qself.is_some() || !pat.path.is_ident("Some") || pat.elems.len() != 1 {
        return false;
    }
    let Some(syn::Pat::Ident(binding)) = pat.elems.first() else {
        return false;
    };
    if binding.subpat.is_some() {
        return false;
    }
    let clock_var = name(&binding.ident);
    let wall_call = matches!(
        &*expr_let.expr,
        syn::Expr::Call(call)
            if matches!(&*call.func, syn::Expr::Path(p) if p.path.is_ident("wall_clock_ms"))
            && call.args.is_empty()
    );
    if !wall_call {
        return false;
    }
    let [syn::Stmt::Local(local)] = branch.then_branch.stmts.as_slice() else {
        return false;
    };
    if !matches!(local.pat, syn::Pat::Ident(_) | syn::Pat::Wild(_)) {
        return false;
    }
    let Some(init) = &local.init else {
        return false;
    };
    if init.diverge.is_some() {
        return false;
    }
    let syn::Expr::MethodCall(call) = &*init.expr else {
        return false;
    };
    is_self_field(&call.receiver, "runtime")
        && name(&call.method) == "advance_clock_to"
        && call.args.len() == 1
        && matches!(call.args.first(), Some(syn::Expr::Path(p)) if p.path.is_ident(clock_var.as_str()))
}

fn is_req_str_binding(stmt: &syn::Stmt, var_name: &str, field_name: &str) -> bool {
    let syn::Stmt::Local(local) = stmt else {
        return false;
    };
    let syn::Pat::Ident(binding) = &local.pat else {
        return false;
    };
    if name(&binding.ident) != var_name || binding.subpat.is_some() {
        return false;
    }
    let Some(init) = &local.init else {
        return false;
    };
    if init.diverge.is_some() {
        return false;
    }
    let syn::Expr::MethodCall(call) = &*init.expr else {
        return false;
    };
    name(&call.method) == "as_str"
        && call.args.is_empty()
        && matches!(
            &*call.receiver,
            syn::Expr::Field(field)
                if matches!(&*field.base, syn::Expr::Path(p) if p.path.is_ident("req"))
                && matches!(&field.member, syn::Member::Named(id) if name(id) == field_name)
        )
}

fn is_healthz_handle_branch(stmt: &syn::Stmt) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), _) = stmt else {
        return false;
    };
    if !is_path_eq_healthz(&branch.cond, "req", Some("path")) || branch.else_branch.is_some() {
        return false;
    }
    let [syn::Stmt::Expr(syn::Expr::Return(ret), _)] = branch.then_branch.stmts.as_slice() else {
        return false;
    };
    let Some(syn::Expr::MethodCall(call)) = ret.expr.as_deref() else {
        return false;
    };
    is_self_field(&call.receiver, "runtime")
        && name(&call.method) == "dispatch"
        && call.args.len() == 2
        && matches!(call.args.first(), Some(syn::Expr::Path(p)) if p.path.is_ident("req"))
        && matches!(call.args.get(1), Some(syn::Expr::Path(p)) if p.path.is_ident("None"))
}

fn is_exact_path(expr: &syn::Expr, expected: &[&str]) -> bool {
    let syn::Expr::Path(path) = expr else {
        return false;
    };
    path.qself.is_none()
        && path.path.leading_colon.is_none()
        && path.path.segments.len() == expected.len()
        && path
            .path
            .segments
            .iter()
            .zip(expected)
            .all(|(seg, &want)| seg.arguments.is_empty() && name(&seg.ident) == want)
}

fn tokens_mention_self(tokens: proc_macro2::TokenStream) -> bool {
    tokens.into_iter().any(|tree| match tree {
        proc_macro2::TokenTree::Ident(ident) => name(&ident) == "self",
        proc_macro2::TokenTree::Group(group) => tokens_mention_self(group.stream()),
        proc_macro2::TokenTree::Punct(_) | proc_macro2::TokenTree::Literal(_) => false,
    })
}

fn expr_mentions_self(expr: &syn::Expr) -> bool {
    struct SelfFinder(bool);
    impl<'ast> syn::visit::Visit<'ast> for SelfFinder {
        fn visit_ident(&mut self, ident: &'ast syn::Ident) {
            if name(ident) == "self" {
                self.0 = true;
            }
        }
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            if tokens_mention_self(mac.tokens.clone()) {
                self.0 = true;
            }
            syn::visit::visit_macro(self, mac);
        }
    }
    let mut finder = SelfFinder(false);
    syn::visit::visit_expr(&mut finder, expr);
    finder.0
}

fn is_healthz_dispatch_branch(stmt: &syn::Stmt) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), _) = stmt else {
        return false;
    };
    if !is_path_eq_healthz(&branch.cond, "path", None) || branch.else_branch.is_some() {
        return false;
    }
    let [syn::Stmt::Expr(syn::Expr::Return(ret), _)] = branch.then_branch.stmts.as_slice() else {
        return false;
    };
    let Some(syn::Expr::If(method_branch)) = ret.expr.as_deref() else {
        return false;
    };
    let method_get = matches!(
        &*method_branch.cond,
        syn::Expr::Binary(bin)
            if matches!(bin.op, syn::BinOp::Eq(_))
            && matches!(&*bin.left, syn::Expr::Path(p) if p.path.is_ident("method"))
            && matches!(
                &*bin.right,
                syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(lit), .. })
                    if lit.value() == "GET"
            )
    );
    let then_json = matches!(
        method_branch.then_branch.stmts.as_slice(),
        [syn::Stmt::Expr(syn::Expr::Call(call), None)]
            if is_exact_path(&call.func, &["HttpResponse", "json"])
                && call.args.len() == 2
                && matches!(
                    call.args.first(),
                    Some(syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(lit), .. }))
                        if lit.base10_parse::<u16>().ok() == Some(200)
                )
                && call.args.iter().all(|arg| !expr_mentions_self(arg))
    );
    let else_405 = matches!(
        method_branch.else_branch.as_ref().map(|(_, expr)| &**expr),
        Some(syn::Expr::Block(block))
            if matches!(
                block.block.stmts.as_slice(),
                [syn::Stmt::Expr(syn::Expr::Call(call), None)]
                    if is_exact_path(&call.func, &["HttpResponse", "method_not_allowed"])
                        && call.args.len() == 1
                        && call.args.iter().all(|arg| !expr_mentions_self(arg))
            )
    );
    method_get && then_json && else_405
}

fn verify_healthz_ast(server_file: &syn::File, runtime_file: &syn::File) -> bool {
    let Some(handle) = find_impl_method(server_file, "ServerState", "handle") else {
        return false;
    };
    let Some(dispatch) = find_impl_method(runtime_file, "CellRuntime", "dispatch") else {
        return false;
    };
    let handle_ok = handle
        .block
        .stmts
        .first()
        .is_some_and(is_clock_advance_stmt)
        && handle
            .block
            .stmts
            .get(1)
            .is_some_and(is_healthz_handle_branch);
    let dispatch_ok = dispatch
        .block
        .stmts
        .first()
        .is_some_and(|stmt| is_req_str_binding(stmt, "method", "method"))
        && dispatch
            .block
            .stmts
            .get(1)
            .is_some_and(|stmt| is_req_str_binding(stmt, "path", "path"))
        && dispatch
            .block
            .stmts
            .get(2)
            .is_some_and(is_healthz_dispatch_branch);
    handle_ok && dispatch_ok
}

fn verify_healthz_short_circuit(root: &Path) -> Result<bool, String> {
    let server_src = read(&root.join("crates/norn-api/src/http_server.rs"))?;
    let runtime_src = read(&root.join("crates/norn-api/src/runtime.rs"))?;
    let server_file = syn::parse_file(&server_src).map_err(|e| format!("http_server.rs: {e}"))?;
    let runtime_file = syn::parse_file(&runtime_src).map_err(|e| format!("runtime.rs: {e}"))?;
    Ok(verify_healthz_ast(&server_file, &runtime_file))
}

fn check_journey_certificates(
    root: &Path,
    contracts: &Contracts,
    network: &domains::Network,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    for (id, cert) in &contracts.journey_certificates {
        let feature_links = network
            .feature_links
            .get(&cert.feature)
            .ok_or_else(|| format!("journey certificate {id}: missing feature links"))?;
        let expected_links: BTreeSet<String> = network
            .links
            .iter()
            .filter(|(_, link)| {
                cert.active_layers.contains(&link.provider)
                    && cert.active_layers.contains(&link.consumer)
            })
            .map(|(edge, _)| edge.clone())
            .collect();
        if !cert.active_links.is_subset(feature_links) || cert.active_links != expected_links {
            findings.push(violation(
                GUARD,
                format!(
                    "journey certificate {id}: active_links must equal all declared handoffs between active_layers"
                ),
            ));
        }
        for site in &cert.dispatch_chain {
            let Some((path, symbol)) = site.split_once("::") else {
                findings.push(violation(
                    GUARD,
                    format!("journey certificate {id}: malformed dispatch site {site}"),
                ));
                continue;
            };
            let in_active_layer = cert.active_layers.iter().any(|layer| {
                network
                    .domains
                    .get(layer)
                    .is_some_and(|domain| domain.inputs.contains_key(path))
            });
            if !in_active_layer {
                findings.push(violation(
                    GUARD,
                    format!("journey certificate {id}: {path} absent from active_layers inputs"),
                ));
            }
            let unique_symbol = network
                .production_functions
                .get(path)
                .is_some_and(|fns| fns.iter().filter(|item| item.as_str() == symbol).count() == 1);
            if !unique_symbol {
                findings.push(violation(
                    GUARD,
                    format!(
                        "journey certificate {id}: missing or ambiguous dispatch symbol {site}"
                    ),
                ));
            }
        }
        let is_healthz_narrow = cert.feature == "health"
            && cert.entry == "GET /healthz PublicHealth Reads"
            && cert.profile == "cell"
            && cert.active_layers.len() == 1
            && cert.active_layers.contains("delivery")
            && cert.active_links.is_empty();
        if is_healthz_narrow && !verify_healthz_short_circuit(root)? {
            findings.push(violation(
                GUARD,
                format!("journey certificate {id}: GET /healthz short-circuit invariant violated"),
            ));
        }
    }
    Ok(())
}

fn review(root: &Path, graph: &ModuleGraph<'_>, base: Option<&str>) -> Result<Review, String> {
    let policy = policy::Policy::load(root)?;
    let contracts = Contracts::parse(&read(&root.join(CONTRACTS))?)?;
    let units = proofs::scopes(root)?;
    contracts.validate(root, &units)?;
    let mut findings = Vec::new();
    mediation::check(root, graph, &contracts, &mut findings)?;
    let surfaces = Inventory::scan(root, graph, &mut findings)?;
    surfaces.reconcile(&contracts, &mut findings);
    let commit = base
        .map(|name| contracts.compare(root, name, graph, &surfaces, &mut findings))
        .transpose()?;
    if let Some(ref commit) = commit {
        policy.compare(root, commit, &mut findings)?;
    }
    let production_calls = callers::check(root, graph, &contracts, &units, commit.as_deref())?;
    let network =
        domains::Network::load(root, &contracts, &units, commit.as_deref(), &mut findings)?;
    check_journey_certificates(root, &contracts, &network, &mut findings)?;
    Ok(Review {
        policy,
        requirements_sha256: policy::inputs(root)?,
        production_calls,
        contracts,
        network,
        surfaces,
        units,
        findings,
    })
}

pub(crate) fn check(
    root: &Path,
    graph: &ModuleGraph<'_>,
    base: Option<&str>,
) -> Result<Vec<Violation>, String> {
    Ok(review(root, graph, base)?.findings)
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(PartialEq, Eq, Serialize)]
pub struct Binding {
    revision: String,
    tree: String,
    dirty_paths: usize,
    inputs_sha256: String,
    rust: &'static str,
}

pub fn binding(root: &Path) -> Result<Binding, String> {
    let revision = git(root, &["rev-parse", "--verify", "HEAD"])?
        .trim()
        .to_owned();
    let tree = git(root, &["rev-parse", "--verify", "HEAD^{tree}"])?
        .trim()
        .to_owned();
    let mut changed = BTreeMap::new();
    for args in [
        &["diff", "--no-renames", "--name-only", "-z", "HEAD", "--"][..],
        &["ls-files", "-z", "--others", "--exclude-standard"],
    ] {
        for name in git(root, args)?.split_terminator('\0') {
            let path = root.join(name);
            let digest = if path.is_symlink() {
                let target = std::fs::read_link(path).map_err(|e| format!("{name}: {e}"))?;
                Some(format!(
                    "link:{}",
                    hash(target.as_os_str().as_encoded_bytes())
                ))
            } else if path.exists() {
                Some(hash(
                    std::fs::read(path).map_err(|e| format!("{name}: {e}"))?,
                ))
            } else {
                None
            };
            changed.insert(name.to_owned(), digest);
        }
    }
    let inputs_sha256 = hash(proofs::canonical_json(&(&tree, &changed, CORE_LAWS))?);
    Ok(Binding {
        revision,
        tree,
        dirty_paths: changed.len(),
        inputs_sha256,
        rust: crate::TOOLCHAIN,
    })
}

#[derive(Serialize)]
struct Journey<'a> {
    feature: &'a str,
    entry: &'a str,
    profile: &'a str,
    observer: &'a str,
    layers: &'a BTreeSet<String>,
    open_layers: BTreeSet<&'a str>,
    open_links: BTreeSet<&'a str>,
    status: &'static str,
}

#[derive(Serialize)]
struct Evidence<'a> {
    kind: &'static str,
    replay: &'static str,
    result: Option<&'a proofs::UnitReport>,
}

fn evidence<'a>(id: &str, scope: &proofs::Scope, run: Option<&'a proofs::Report>) -> Evidence<'a> {
    let result = run.and_then(|r| r.units.iter().find(|u| u.id == id));
    let kind = match result.map(|r| r.outcome) {
        Some(proofs::Outcome::Proved) if scope.kind == "trace-or-script" => "sampled",
        Some(proofs::Outcome::Proved) => "checked-proof",
        Some(proofs::Outcome::Cached) => "cached-verdict",
        Some(proofs::Outcome::Failed) => "replay-failed",
        Some(proofs::Outcome::Missing) | None => "unknown",
    };
    let replay = if scope.kind == "implementation-contract" {
        "norn-gate assurance --verus --cold --json"
    } else {
        "norn-gate assurance --spock --cold --json"
    };
    Evidence {
        kind,
        replay,
        result,
    }
}

const RELEASE_COMPOSITION: &str = "per-journey-v1";
const COMPOSITION_LIMIT: &str = "Per-journey composition promotes only certified journeys with fresh cold proofs and proved active handoffs; uncertified rows remain open.";

#[derive(Serialize)]
struct Report<'a> {
    format: &'static str,
    binding: Binding,
    structural_ok: bool,
    release_composition: &'static str,
    release_ready: bool,
    review: &'a Review,
    required_for_each_journey: &'static [&'static str],
    journeys: Vec<Journey<'a>>,
    proof_units: BTreeMap<&'a str, Evidence<'a>>,
    effects: BTreeMap<&'a Path, &'a [Effect]>,
    unresolved: Vec<String>,
}

fn open_edges(review: &Review) -> Vec<String> {
    let mut open: Vec<_> = review
        .contracts
        .layers
        .iter()
        .filter(|(_, l)| !l.gap.is_empty())
        .map(|(id, l)| format!("{id}: {}", l.gap))
        .collect();
    open.extend(
        review
            .network
            .links
            .keys()
            .map(|id| format!("unproved handoff {id}")),
    );
    for key in &review.surfaces.client_only {
        open.push(format!(
            "client operation without matching route metadata: {key}"
        ));
    }
    for key in &review.surfaces.server_only {
        open.push(format!("route without matching generated operation: {key}"));
    }
    for (entry, path) in &review.surfaces.entries {
        if path == route_authz::TABLE
            && let Some((route, _)) = entry
                .rsplit_once(' ')
                .and_then(|(prefix, _)| prefix.rsplit_once(' '))
            && !review.surfaces.dispatch_sites.contains_key(route)
        {
            open.push(format!("no direct syntactic dispatch witness: {route}"));
        }
    }
    open.extend([
        "Rust syntax inventory excludes opaque macro expansions, indirect dispatch and foreign code",
        "Source profiles need correspondence to the linked binaries, build flags and deployed configuration",
        "Archived SDK operations and legacy transports require separate behavioral and release evidence",
        "Base coverage for existing effect sites is unknown until checked mediation",
        "Conditional Lean theorems require executable correspondence for each journey",
    ].map(str::to_owned));
    open
}

fn route_identity(entry: &str) -> Option<String> {
    let mut parts = entry.split_whitespace();
    let method = parts.next()?;
    let path = parts.next()?;
    if !method.bytes().all(|byte| byte.is_ascii_uppercase()) || !path.starts_with('/') {
        return None;
    }
    Some(format!("{method} {path}"))
}

fn selected_journey<'a>(
    journeys: &'a [Journey<'a>],
    selection: &JourneySelection<'_>,
) -> Result<&'a Journey<'a>, String> {
    let matches: Vec<_> = journeys
        .iter()
        .filter(|journey| {
            let entry_matches = journey.entry == selection.entry
                || route_identity(journey.entry).as_deref() == Some(selection.entry);
            entry_matches
                && journey.profile == selection.profile
                && journey.observer == selection.observer
        })
        .collect();
    let [journey] = matches.as_slice() else {
        return Err(format!(
            "journey selector matched {} rows. Use an exact entry, profile and observer",
            matches.len()
        ));
    };
    Ok(journey)
}

fn candidate_units(
    review: &Review,
    journey: &Journey<'_>,
    run: Option<&proofs::Report>,
) -> Result<Vec<explain::CandidateUnit>, String> {
    let mut unit_ids = BTreeSet::new();
    for domain in journey.layers {
        if let Some(contract) = review.contracts.layers.get(domain) {
            unit_ids.extend(contract.units.iter().cloned());
        }
    }
    unit_ids
        .into_iter()
        .map(|id| {
            let scope = review
                .units
                .get(&id)
                .ok_or_else(|| format!("selected journey references missing proof unit {id}"))?;
            let result = run.and_then(|report| report.units.iter().find(|unit| unit.id == id));
            let status = match result.map(|unit| unit.outcome) {
                Some(proofs::Outcome::Proved) if scope.kind == "trace-or-script" => "sampled",
                Some(proofs::Outcome::Proved) => "checked-proof",
                Some(proofs::Outcome::Cached) => "cached-verdict",
                Some(proofs::Outcome::Failed) => "replay-failed",
                Some(proofs::Outcome::Missing) | None => "not-run",
            };
            Ok(explain::CandidateUnit {
                id,
                evidence: status,
                executable_contracts: scope.executable_names().map(str::to_owned).collect(),
                theorem_statements: scope.theorem_names().map(str::to_owned).collect(),
                relevance: "candidate-unproven",
            })
        })
        .collect()
}

fn open_domains(review: &Review, journey: &Journey<'_>) -> Vec<explain::OpenDomain> {
    journey
        .open_layers
        .iter()
        .filter_map(|name| {
            review
                .contracts
                .layers
                .get(*name)
                .map(|contract| explain::OpenDomain {
                    name: (*name).to_owned(),
                    gap: contract.gap.clone(),
                })
        })
        .collect()
}

fn explain_journey(
    review: &Review,
    source: &Binding,
    journeys: &[Journey<'_>],
    selection: &JourneySelection<'_>,
    run: Option<&proofs::Report>,
) -> Result<explain::JourneyView, String> {
    let journey = selected_journey(journeys, selection)?;
    let feature = review
        .contracts
        .features
        .get(journey.feature)
        .ok_or("selected journey has no feature contract")?;
    let profile = review
        .contracts
        .profiles
        .get(journey.profile)
        .ok_or("selected journey has no host profile")?;
    let route = route_identity(journey.entry);
    let locations: Vec<String> = if let Some(route) = &route {
        review
            .surfaces
            .dispatch_sites
            .get(route)
            .map_or_else(Vec::new, |sites| sites.iter().cloned().collect())
    } else if let Some(declaration) = review.surfaces.entries.get(journey.entry) {
        if let Some(operation) = journey.entry.strip_prefix("sdk ") {
            let path = review
                .surfaces
                .client
                .iter()
                .find_map(|(path, id)| (id == operation).then_some(path))
                .ok_or("SDK operation has no OpenAPI route")?;
            vec![
                format!("{} ({path})", surfaces::OPENAPI),
                format!("{declaration} ({path})"),
            ]
        } else {
            vec![declaration.clone()]
        }
    } else {
        Vec::new()
    };
    let evidence = match (route.is_some(), locations.is_empty()) {
        (true, true) => "no-structural-route-dispatch-witness",
        (true, false) => "structural-route-dispatch-witness",
        (false, true) => "no-structural-entry-inventory-witness",
        (false, false) => "structural-entry-inventory-witness",
    };
    Ok(explain::JourneyView {
        revision: source.revision.clone(),
        dirty_paths: source.dirty_paths,
        identity: explain::Identity {
            feature: journey.feature.to_owned(),
            entry: journey.entry.to_owned(),
            profile: journey.profile.to_owned(),
            observer: journey.observer.to_owned(),
            status: journey.status,
        },
        observer_description: review
            .contracts
            .observers
            .get(journey.observer)
            .ok_or("selected journey has no observer definition")?
            .clone(),
        requirement: explain::Requirement {
            role: feature.role.clone(),
            when: feature.when.clone(),
            success: feature.success.clone(),
            forbidden: feature.forbid.clone(),
        },
        host: explain::Host {
            name: profile.host.clone(),
            target: profile.target.clone(),
            assumptions: profile.assumptions.iter().cloned().collect(),
        },
        dispatch: explain::Dispatch {
            route,
            evidence,
            locations,
        },
        candidate_units: candidate_units(review, journey, run)?,
        open_domains: open_domains(review, journey),
        open_handoffs: journey
            .open_links
            .iter()
            .copied()
            .map(str::to_owned)
            .collect(),
        correspondence: match journey.status {
            "checked-proof" => "Per-journey certificate verified with fresh cold proof replay.",
            "awaiting-composition" => {
                "Active path narrowed by journey certificate; awaiting proved implementation units."
            }
            _ => COMPOSITION_LIMIT,
        },
    })
}

fn matching_certificate<'a>(
    contracts: &'a Contracts,
    feature: &str,
    entry: &str,
    profile: &str,
    observer: &str,
) -> Option<&'a JourneyCertificate> {
    contracts.journey_certificates.values().find(|cert| {
        cert.feature == feature
            && cert.entry == entry
            && cert.profile == profile
            && cert.observers.contains(observer)
    })
}

fn expected_active_links<'a>(
    network: &'a domains::Network,
    cert: &JourneyCertificate,
) -> BTreeSet<&'a str> {
    network
        .links
        .iter()
        .filter(|(_, link)| {
            cert.active_layers.contains(&link.provider)
                && cert.active_layers.contains(&link.consumer)
        })
        .map(|(edge, _)| edge.as_str())
        .collect()
}

fn evaluate_certified_journey<'a>(
    review: &'a Review,
    proof_units: &BTreeMap<&'a str, Evidence<'a>>,
    structural_ok: bool,
    dirty_paths: usize,
    cert: &'a JourneyCertificate,
) -> (BTreeSet<&'a str>, BTreeSet<&'a str>, &'static str) {
    let contracts = &review.contracts;
    let expected_links = expected_active_links(&review.network, cert);
    let links_match = cert.active_links.len() == expected_links.len()
        && cert
            .active_links
            .iter()
            .all(|edge| expected_links.contains(edge.as_str()));
    let open_links: BTreeSet<&'a str> = expected_links
        .iter()
        .copied()
        .chain(cert.active_links.iter().map(String::as_str))
        .filter(|edge| {
            review
                .network
                .links
                .get(*edge)
                .is_none_or(|link| link.status != "checked-proof")
        })
        .collect();
    let is_verified_impl = |id: &str| {
        review
            .units
            .get(id)
            .is_some_and(|scope| scope.kind == "implementation-contract")
            && proof_units
                .get(id)
                .is_some_and(|item| item.kind == "checked-proof")
    };
    let all_units_valid = contracts::layers_have_unique_units(&contracts.layers)
        && cert.proof_units.iter().all(|id| {
            review
                .units
                .get(id)
                .is_some_and(|scope| scope.kind == "implementation-contract")
                && cert.active_layers.iter().any(|layer| {
                    contracts.layers.get(layer).is_some_and(|spec| {
                        spec.units.contains(id)
                            && contracts::has_dispatch_caller(spec, id, &cert.dispatch_chain)
                    })
                })
        });
    let all_units_fresh = cert.proof_units.iter().all(|id| {
        proof_units
            .get(id.as_str())
            .is_some_and(|item| item.kind == "checked-proof")
    });
    let unclosed_layers: BTreeSet<&'a str> = cert
        .active_layers
        .iter()
        .map(String::as_str)
        .filter(|layer| {
            contracts.layers.get(*layer).is_none_or(|spec| {
                !spec.gap.is_empty()
                    || !cert.proof_units.iter().any(|id| {
                        spec.units.contains(id)
                            && contracts::has_dispatch_caller(spec, id, &cert.dispatch_chain)
                            && is_verified_impl(id.as_str())
                    })
            })
        })
        .collect();
    if structural_ok
        && dirty_paths == 0
        && links_match
        && open_links.is_empty()
        && all_units_valid
        && all_units_fresh
        && !cert.proof_units.is_empty()
        && unclosed_layers.is_empty()
    {
        return (BTreeSet::new(), open_links, "checked-proof");
    }
    let status = if links_match
        && open_links.is_empty()
        && all_units_valid
        && (cert.proof_units.is_empty() || (all_units_fresh && structural_ok && dirty_paths == 0))
    {
        "awaiting-composition"
    } else {
        "unknown"
    };
    (unclosed_layers, open_links, status)
}

fn evaluate_journey<'a>(
    review: &'a Review,
    closure: &'a BTreeSet<String>,
    feature_links: &'a BTreeSet<String>,
    proof_units: &BTreeMap<&'a str, Evidence<'a>>,
    structural_ok: bool,
    dirty_paths: usize,
    cert: Option<&'a JourneyCertificate>,
) -> (BTreeSet<&'a str>, BTreeSet<&'a str>, &'static str) {
    if let Some(cert) = cert {
        return evaluate_certified_journey(review, proof_units, structural_ok, dirty_paths, cert);
    }
    let contracts = &review.contracts;
    let open_layers: BTreeSet<&'a str> = closure
        .iter()
        .map(String::as_str)
        .filter(|layer| {
            contracts
                .layers
                .get(*layer)
                .is_none_or(|l| !l.gap.is_empty())
        })
        .collect();
    let open_links: BTreeSet<&'a str> = feature_links
        .iter()
        .map(String::as_str)
        .filter(|edge| {
            review
                .network
                .links
                .get(*edge)
                .is_none_or(|link| link.status != "checked-proof")
        })
        .collect();
    let status = if open_layers.is_empty() && open_links.is_empty() {
        "awaiting-composition"
    } else {
        "unknown"
    };
    (open_layers, open_links, status)
}

fn report<'a>(
    review: &'a Review,
    layers: &'a BTreeMap<&str, BTreeSet<String>>,
    graph: &'a ModuleGraph<'_>,
    binding: Binding,
    run: Option<&'a proofs::Report>,
) -> Result<Report<'a>, String> {
    let mut journeys = Vec::new();
    let contracts = &review.contracts;
    let structural_ok = review.findings.is_empty();
    let proof_units: BTreeMap<&'a str, Evidence<'a>> = review
        .units
        .iter()
        .map(|(id, scope)| (id.as_str(), evidence(id, scope, run)))
        .collect();
    for (feature, f) in &contracts.features {
        let closure = layers
            .get(feature.as_str())
            .ok_or("missing feature closure")?;
        let feature_links = review
            .network
            .feature_links
            .get(feature)
            .ok_or("missing handoffs")?;
        for entry in &f.entries {
            for profile in &f.profiles {
                for observer in contracts.observers.keys() {
                    let cert = matching_certificate(contracts, feature, entry, profile, observer);
                    let (open_layers, open_links, status) = evaluate_journey(
                        review,
                        closure,
                        feature_links,
                        &proof_units,
                        structural_ok,
                        binding.dirty_paths,
                        cert,
                    );
                    journeys.push(Journey {
                        feature,
                        entry,
                        profile,
                        observer,
                        layers: closure,
                        open_layers,
                        open_links,
                        status,
                    });
                }
            }
        }
    }
    let effects = graph
        .production_files()
        .keys()
        .copied()
        .filter_map(|path| {
            let effects = graph.file(path)?.facts.effects.as_slice();
            (!effects.is_empty()).then_some((path, effects))
        })
        .collect();
    let unresolved = open_edges(review);
    let release_ready = structural_ok
        && !journeys.is_empty()
        && binding.dirty_paths == 0
        && unresolved.is_empty()
        && journeys.iter().all(|j| j.status == "checked-proof")
        && run.is_some_and(|r| {
            r.ok && !r.units.is_empty()
                && r.units.iter().all(|u| u.outcome == proofs::Outcome::Proved)
        });
    Ok(Report {
        format: "norn/engine-assurance@1",
        binding,
        structural_ok,
        release_composition: RELEASE_COMPOSITION,
        release_ready,
        review,
        required_for_each_journey: CORE_LAWS,
        journeys,
        proof_units,
        effects,
        unresolved,
    })
}

impl Report<'_> {
    fn render(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "Engine assurance at {} ({} modified paths)",
            self.binding.revision, self.binding.dirty_paths
        )?;
        writeln!(
            out,
            "Proof minimum {}. Review the five promises in verification/engine/PROMISES.md",
            self.review.policy.minimum
        )?;
        writeln!(
            out,
            "Inventory covers {} entries, {} current client operations, {} feature contracts and {} archived client operations",
            self.review.surfaces.entries.len(),
            self.review.surfaces.client.len(),
            self.review.contracts.features.len(),
            self.review.surfaces.legacy_client.len()
        )?;
        writeln!(out, "{COMPOSITION_LIMIT}")?;
        let calls = &self.review.production_calls;
        let linked = calls
            .values()
            .filter(|bindings| !bindings.is_empty())
            .count();
        writeln!(
            out,
            "Production call sites found for {linked}/{} Verus modules (structural evidence only)",
            calls.len()
        )?;
        for (path, _) in calls.iter().filter(|(_, bindings)| bindings.is_empty()) {
            writeln!(out, "  No recorded production caller for {path}")?;
        }
        writeln!(
            out,
            "Checked end-to-end journeys {}/{}. Unresolved dependencies {}",
            self.journeys
                .iter()
                .filter(|row| row.status == "checked-proof")
                .count(),
            self.journeys.len(),
            self.unresolved.len()
        )?;
        self.review.network.render(out)?;
        for (layer, requirement) in &self.review.contracts.layers {
            writeln!(out, "Open at {layer} — {}", requirement.gap)?;
        }
        for finding in &self.review.findings {
            writeln!(out, "{finding}")?;
        }
        for (id, unit) in &self.proof_units {
            if unit.result.is_some() {
                writeln!(out, "{}: {id}", unit.kind)?;
            }
        }
        writeln!(
            out,
            "End-to-end claim ready: {}. See --json for scope and dependencies.",
            self.release_ready
        )
    }
}

pub fn run(
    root: &Path,
    options: &workspace::Options<'_>,
    proof_options: Option<&proofs::Options<'_>>,
    require_complete: bool,
    json: bool,
    selection: Option<&JourneySelection<'_>>,
) -> Result<bool, String> {
    let initial = binding(root)?;
    let (summaries, _) =
        scan_summaries(root, options.cache, None, options.jobs).map_err(|e| e.to_string())?;
    let graph = ModuleGraph::new(&summaries);
    let mut review = review(root, &graph, options.base)?;
    review.findings.extend(route_authz::check(root, &graph));
    let layers = review
        .contracts
        .features
        .iter()
        .map(|(id, f)| Ok((id.as_str(), review.contracts.closure(f)?)))
        .collect::<Result<_, String>>()?;
    let replay = proof_options.map(|p| proofs::run(root, p)).transpose()?;
    if initial != binding(root)? {
        return Err("engine sources changed during assurance run".to_owned());
    }
    let assessment = report(&review, &layers, &graph, initial, replay.as_ref())?;
    let mut out = io::stdout().lock();
    if let Some(selection) = selection {
        let selected = explain_journey(
            &review,
            &assessment.binding,
            &assessment.journeys,
            selection,
            replay.as_ref(),
        )?;
        let rendered = selected.render(json)?;
        out.write_all(rendered.as_bytes())
            .map_err(|error| error.to_string())?;
        return Ok(assessment.structural_ok
            && replay.as_ref().is_none_or(|r| r.ok)
            && (!require_complete || assessment.release_ready));
    }
    if json {
        let json = serde_json::to_string_pretty(&assessment).map_err(|e| e.to_string())?;
        writeln!(out, "{json}").map_err(|e| e.to_string())?;
    } else {
        assessment.render(&mut out).map_err(|e| e.to_string())?;
    }
    Ok(assessment.structural_ok
        && replay.as_ref().is_none_or(|r| r.ok)
        && (!require_complete || assessment.release_ready))
}
