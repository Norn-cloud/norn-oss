//! Fast static architectural guards enforcing soundness boundaries across
//! actor link reads, kernel precondition error handling, subtype-aware
//! obligation writer matching, and the 1-to-1 Verus proof manifest.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use proc_macro2::Span;
use serde::Deserialize;
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, ExprBinary, ExprMethodCall, ExprPath, ExprStruct};

use crate::production_ast::{production, production_members, production_node};
use crate::workspace_files::Entry;
use crate::workspace_policy::read;
use crate::{Violation, violation};

/// Forbids raw `HostReader` link reads in actor-facing `norn-api` modules outside
/// `object_links.rs` and `privacy/`.
pub(crate) const ACTOR_LINK_READ_GUARD: &str = "actor-link-read-boundary";

/// Forbids coercing evaluation/environment errors into `ActionRefusal::PreconditionFailed`
/// inside `.map_err(...)` in kernel action precondition modules.
pub(crate) const NO_PRECONDITION_COERCION_GUARD: &str = "no-precondition-error-coercion";

/// Forbids raw `object_kind == subject` / `object_kind != subject` equality in
/// `norn-checker` obligations writer filters.
pub(crate) const OBLIGATIONS_SUBTYPE_GUARD: &str = "obligations-subtype-writer-match";

/// Enforces 1-to-1 sync between `verus-manifest.json` and all `verus!` modules under `crates/`.
pub(crate) const VERUS_MANIFEST_GUARD: &str = "verus-manifest";

/// Checked-in named manifest of all inline Verus proof modules.
pub(crate) const VERUS_MANIFEST_PATH: &str = "crates/norn-skeleton-guard/verus-manifest.json";

const RAW_LINK_METHODS: [&str; 4] = [
    "links",
    "links_touching",
    "links_touching_page",
    "links_touching_page_with_budget",
];

const PRECONDITION_FILES: [&str; 2] = [
    "crates/norn-kernel/src/action_commit/preconditions.rs",
    "crates/norn-kernel/src/action_commit/owned_rows.rs",
];

fn read_if_file(root: &Path, rel: &str) -> Result<Option<String>, String> {
    let abs = root.join(rel);
    match abs.symlink_metadata() {
        Ok(meta) if meta.is_file() => read(&abs).map(Some),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{rel}: {err}")),
    }
}

fn is_test_source_path(path: &str) -> bool {
    path.ends_with("/tests.rs") || path.ends_with("_tests.rs") || path.contains("/tests/")
}

fn loc(span: Span) -> (usize, usize) {
    let start = span.start();
    (start.line, start.column.saturating_add(1))
}

struct LinkReadScan<'a> {
    path: &'a str,
    findings: &'a mut Vec<Violation>,
}

impl<'ast> Visit<'ast> for LinkReadScan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        if let Some(method) = RAW_LINK_METHODS
            .iter()
            .copied()
            .find(|name| call.method == name)
        {
            let (line, col) = loc(call.method.span());
            self.findings.push(violation(
                ACTOR_LINK_READ_GUARD,
                format!(
                    "{}:{line}:{col}: raw store link read `.{method}()` outside `object_links.rs`/`privacy/`; route through `object_links` actor-visible boundary",
                    self.path
                ),
            ));
        }
        visit::visit_expr_method_call(self, call);
    }
}

fn scan_actor_link_reads(path: &str, text: &str, findings: &mut Vec<Violation>) {
    if !text.contains(".links") {
        return;
    }
    let Ok(syntax) = syn::parse_file(text) else {
        return;
    };
    if !production(&syntax.attrs) {
        return;
    }
    LinkReadScan { path, findings }.visit_file(&syntax);
}

fn is_rust_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
}

/// Forbid actor-facing modules in `crates/norn-api/src/` (outside `object_links.rs` and
/// `privacy/`) from calling raw `reader.links*(` methods directly.
pub(crate) fn check_actor_link_read_boundary(
    root: &Path,
    files: &[Entry],
) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for entry in files {
        let path = entry.path.as_str();
        if !path.starts_with("crates/norn-api/src/")
            || !is_rust_path(path)
            || is_test_source_path(path)
            || path == "crates/norn-api/src/object_links.rs"
            || path == "crates/norn-api/src/privacy.rs"
            || path.starts_with("crates/norn-api/src/privacy/")
        {
            continue;
        }
        if let Some(text) = read_if_file(root, path)? {
            scan_actor_link_reads(path, &text, &mut findings);
        }
    }
    Ok(findings)
}

struct PreconditionFailedFinder<'a> {
    path: &'a str,
    findings: &'a mut Vec<Violation>,
}

impl PreconditionFailedFinder<'_> {
    fn check_path(&mut self, path: &syn::Path) {
        if let Some(last) = path.segments.last()
            && last.ident == "PreconditionFailed"
        {
            let (line, col) = loc(last.ident.span());
            self.findings.push(violation(
                NO_PRECONDITION_COERCION_GUARD,
                format!(
                    "{}:{line}:{col}: `ActionRefusal::PreconditionFailed` constructed inside `.map_err(...)`; preserve expression/environment errors instead of coercing to precondition failure",
                    self.path
                ),
            ));
        }
    }
}

impl<'ast> Visit<'ast> for PreconditionFailedFinder<'_> {
    fn visit_expr_struct(&mut self, node: &'ast ExprStruct) {
        self.check_path(&node.path);
        visit::visit_expr_struct(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast ExprPath) {
        self.check_path(&node.path);
        visit::visit_expr_path(self, node);
    }
}

struct PreconditionCoercionScan<'a> {
    path: &'a str,
    findings: &'a mut Vec<Violation>,
}

impl<'ast> Visit<'ast> for PreconditionCoercionScan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        if call.method == "map_err" {
            let mut finder = PreconditionFailedFinder {
                path: self.path,
                findings: self.findings,
            };
            for arg in &call.args {
                finder.visit_expr(arg);
            }
        }
        visit::visit_expr_method_call(self, call);
    }
}

fn scan_precondition_coercion(path: &str, text: &str, findings: &mut Vec<Violation>) {
    if !text.contains("PreconditionFailed") || !text.contains("map_err") {
        return;
    }
    let Ok(syntax) = syn::parse_file(text) else {
        return;
    };
    if !production(&syntax.attrs) {
        return;
    }
    PreconditionCoercionScan { path, findings }.visit_file(&syntax);
}

/// Forbid constructing `ActionRefusal::PreconditionFailed` inside `.map_err(...)` in
/// `crates/norn-kernel/src/action_commit/{preconditions,owned_rows}.rs`.
pub(crate) fn check_no_precondition_error_coercion(root: &Path) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for path in PRECONDITION_FILES {
        if let Some(text) = read_if_file(root, path)? {
            scan_precondition_coercion(path, &text, &mut findings);
        }
    }
    Ok(findings)
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only path, field, reference, paren, group, and as_str wrappers resolve to an identifier"
)]
fn unwrapped_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Reference(node) => unwrapped_ident(&node.expr),
        Expr::Unary(node) if matches!(node.op, syn::UnOp::Deref(_)) => unwrapped_ident(&node.expr),
        Expr::Paren(node) => unwrapped_ident(&node.expr),
        Expr::Group(node) => unwrapped_ident(&node.expr),
        Expr::MethodCall(call) if call.method == "as_str" && call.args.is_empty() => {
            unwrapped_ident(&call.receiver)
        }
        Expr::Path(node) if node.qself.is_none() => node.path.get_ident().map(ToString::to_string),
        Expr::Field(node) => match &node.member {
            syn::Member::Named(ident) => Some(ident.to_string()),
            syn::Member::Unnamed(_) => None,
        },
        _ => None,
    }
}

struct SubtypeWriterMatchScan<'a> {
    path: &'a str,
    findings: &'a mut Vec<Violation>,
}

impl<'ast> Visit<'ast> for SubtypeWriterMatchScan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_expr_binary(&mut self, expr: &'ast ExprBinary) {
        let op_span = if let BinOp::Eq(tok) = &expr.op {
            tok.spans.first().copied()
        } else if let BinOp::Ne(tok) = &expr.op {
            tok.spans.first().copied()
        } else {
            None
        };
        if let Some(span) = op_span
            && let (Some(lhs), Some(rhs)) =
                (unwrapped_ident(&expr.left), unwrapped_ident(&expr.right))
            && matches!(
                (lhs.as_str(), rhs.as_str()),
                ("object_kind", "subject") | ("subject", "object_kind")
            )
        {
            let (line, col) = loc(span);
            self.findings.push(violation(
                OBLIGATIONS_SUBTYPE_GUARD,
                format!(
                    "{}:{line}:{col}: raw `{lhs}` vs `{rhs}` string equality in obligations; use subtype-aware `is_a` / `writers` matching",
                    self.path
                ),
            ));
        }
        visit::visit_expr_binary(self, expr);
    }
}

fn scan_obligations_subtype_match(path: &str, text: &str, findings: &mut Vec<Violation>) {
    if !text.contains("object_kind") || !text.contains("subject") {
        return;
    }
    let Ok(syntax) = syn::parse_file(text) else {
        return;
    };
    if !production(&syntax.attrs) {
        return;
    }
    SubtypeWriterMatchScan { path, findings }.visit_file(&syntax);
}

/// Forbid raw `object_kind == subject` / `object_kind != subject` comparisons in
/// `crates/norn-checker/src/obligations/`.
pub(crate) fn check_obligations_subtype_writer_match(
    root: &Path,
    files: &[Entry],
) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for entry in files {
        let path = entry.path.as_str();
        if !path.starts_with("crates/norn-checker/src/obligations/")
            || !is_rust_path(path)
            || is_test_source_path(path)
        {
            continue;
        }
        if let Some(text) = read_if_file(root, path)? {
            scan_obligations_subtype_match(path, &text, &mut findings);
        }
    }
    Ok(findings)
}

#[derive(Deserialize)]
struct VerusManifestDoc {
    modules: Vec<String>,
}

/// Verify that `crates/norn-skeleton-guard/verus-manifest.json` matches every
/// `verus!` file under `crates/` (excluding `crates/norn-skeleton-guard/`) 1-to-1.
pub(crate) fn check_verus_manifest(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let raw = read(&root.join(VERUS_MANIFEST_PATH))?;
    let doc: VerusManifestDoc =
        serde_json::from_str(&raw).map_err(|err| format!("{VERUS_MANIFEST_PATH}: {err}"))?;
    let mut findings = Vec::new();
    check_version_contract(root, &doc.modules, &mut findings)?;
    check_admission_contract(root, &doc.modules, &mut findings)?;
    if doc.modules.is_empty() {
        findings.push(violation(
            VERUS_MANIFEST_GUARD,
            format!("{VERUS_MANIFEST_PATH}: `modules` must not be empty"),
        ));
    }
    let mut manifest_set = BTreeSet::new();
    let mut prev: Option<&str> = None;
    for entry in &doc.modules {
        if let Some(last) = prev
            && entry.as_str() <= last
        {
            findings.push(violation(
                VERUS_MANIFEST_GUARD,
                format!(
                    "{VERUS_MANIFEST_PATH}: `modules` must be strictly sorted and unique (`{entry}` after `{last}`)"
                ),
            ));
        }
        prev = Some(entry.as_str());
        if !entry.starts_with("crates/")
            || !is_rust_path(entry)
            || entry.contains("..")
            || entry.starts_with("crates/norn-skeleton-guard/")
        {
            findings.push(violation(
                VERUS_MANIFEST_GUARD,
                format!("{VERUS_MANIFEST_PATH}: invalid Verus module path `{entry}`"),
            ));
        }
        manifest_set.insert(entry.clone());
    }
    let mut discovered = BTreeSet::new();
    for entry in files {
        let path = entry.path.as_str();
        if !path.starts_with("crates/")
            || path.starts_with("crates/norn-skeleton-guard/")
            || !is_rust_path(path)
        {
            continue;
        }
        if let Some(text) = read_if_file(root, path)?
            && text.contains("verus!")
        {
            discovered.insert(path.to_owned());
        }
    }
    for missing in manifest_set.difference(&discovered) {
        let detail = if root.join(missing).is_file() {
            format!("{missing}: listed in {VERUS_MANIFEST_PATH} but contains no `verus!` block")
        } else {
            format!("{missing}: listed in {VERUS_MANIFEST_PATH} but file does not exist")
        };
        findings.push(violation(VERUS_MANIFEST_GUARD, detail));
    }
    for extra in discovered.difference(&manifest_set) {
        findings.push(violation(
            VERUS_MANIFEST_GUARD,
            format!("{extra}: contains `verus!` but is not listed in {VERUS_MANIFEST_PATH}"),
        ));
    }
    Ok(findings)
}

fn admission_attached(source: &str, post: &str, symbol: &str, spec: &str) -> bool {
    let implementation =
        format!("#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures {post}, ))] fn {symbol}");
    contains_tokens(source, &implementation)
        && syn::parse_file(source).is_ok_and(|file| {
            file.items.iter().any(|item| {
                matches!(item, syn::Item::Macro(item) if item.mac.path.is_ident("verus")
                && contains_tokens(&item.mac.tokens.to_string(), spec))
            })
        })
}

/// Pin both ends of the correspondence and the executable harness. A digest
/// update cannot silently drop module selection or detach a postcondition.
fn check_admission_contract(
    root: &Path,
    modules: &[String],
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    use sha2::{Digest as _, Sha256};

    const MANIFEST: &str = "verification/kernel-v2/manifest.json";
    const CAS: &str = "crates/norn-kernel/src/commit_versions.rs";
    const REPLAY: &str = "crates/norn-kernel/src/replay_decision.rs";
    const TEST: &str = "crates/norn-kernel/tests/stateright_admission.rs";
    let manifest: serde_json::Value = serde_json::from_str(&read(&root.join(MANIFEST))?)
        .map_err(|error| format!("{MANIFEST}: {error}"))?;
    check_retained_claims(root, &manifest, findings)?;
    check_approval_contract(root, &manifest, findings)?;
    check_timer_contract(root, &manifest, modules, findings)?;
    check_federation_contract(root, &manifest, findings)?;
    check_model_replay_contract(root, &manifest, findings)?;
    let contract = manifest
        .get("commitAdmissionCorrespondence")
        .ok_or_else(|| format!("{MANIFEST}: missing commit admission correspondence"))?;
    let pins = contract
        .get("sha256")
        .ok_or_else(|| format!("{MANIFEST}: missing admission pins"))?;
    for path in [
        CAS,
        REPLAY,
        "crates/norn-kernel/src/commit/stages.rs",
        "crates/norn-kernel/src/commit/pre.rs",
        "crates/norn-kernel/src/action_commit/mod.rs",
        TEST,
        "verification/kernel-v2/models/commit-admission.spock",
    ] {
        let source = read(&root.join(path))?;
        let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
        let attached = match path {
            CAS => admission_attached(
                &source,
                "observation(key, expected, observed, r)",
                "compare_version",
                "spec fn observation<K, E>(
                    key: K, expected: u64, observed: Result<u64, E>, result: Result<Option<(K, u64, u64)>, E>,
                ) -> bool {
                    match observed {
                        Err(error) => result == Err(error),
                        Ok(current) => if current == expected { result == Ok(None) }
                            else { result == Ok(Some((key, expected, current))) },
                    }
                }",
            ),
            REPLAY => admission_attached(
                &source,
                "replay_result(recorded, same, r)",
                "disposition",
                "spec fn replay_result<R>(slot: Recorded<R>, same: bool, result: ReplayDecision<R>) -> bool {
                    match slot {
                        Recorded::Empty => result == ReplayDecision::Fresh,
                        Recorded::Unreadable => result == ReplayDecision::Conflict,
                        Recorded::Record(record) => if same { result == ReplayDecision::Replay(record) }
                            else { result == ReplayDecision::Conflict },
                    }
                }",
            ),
            _ => true,
        };
        if pins.get(path).and_then(serde_json::Value::as_str) != Some(digest.as_str())
            || !attached
            || (matches!(path, CAS | REPLAY) && !modules.iter().any(|entry| entry == path))
        {
            findings.push(violation(VERUS_MANIFEST_GUARD, format!(
                "{path}: review commit admission correspondence, refusal semantics and proof selection against {MANIFEST}"
            )));
        }
    }
    let suites = read(&root.join("crates/norn-kernel/tests/suites.rs"))?;
    if contract.get("theorem").and_then(serde_json::Value::as_str)
        != Some("admission")
        || !contains_tokens(
            &suites,
            r#"#[cfg(not(target_arch = "wasm32"))]
            #[path = "stateright_admission.rs"] mod stateright_admission;"#,
        )
    {
        findings.push(violation(
            VERUS_MANIFEST_GUARD,
            format!("{MANIFEST}: missing admission theorem or native Stateright suite"),
        ));
    }
    Ok(())
}

fn check_contract_pins(
    root: &Path,
    contract: &serde_json::Value,
    label: &str,
    paths: &[&str],
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    use sha2::{Digest as _, Sha256};
    let pins = contract
        .get("sha256")
        .ok_or_else(|| format!("missing {label} pins"))?;
    for &path in paths {
        let digest = format!("{:x}", Sha256::digest(read(&root.join(path))?.as_bytes()));
        if pins.get(path).and_then(serde_json::Value::as_str) != Some(digest.as_str()) {
            findings.push(violation(
                VERUS_MANIFEST_GUARD,
                format!(
                    "{path}: review {label} correspondence in verification/kernel-v2/manifest.json"
                ),
            ));
        }
    }
    Ok(())
}

/// Keep the obligations visible even when only some have production-linked
/// replacements. Source pins detect edits. Lean replay runs separately.
fn retained_claims_match(manifest: &serde_json::Value) -> bool {
    const CLAIMS: &[(&str, &str)] = &[
        ("kernel-l1/VersionProof.lean", "version_correspondence"),
        (
            "hosted-timers-v1/models/HostedTimersProofs.lean",
            "typeOk_holds wakeCovers_holds expiryRecoverable_holds expiryAtomic_holds timerRunsPinnedRule_holds",
        ),
        (
            "hosted-timers-v1/models/HostedTimersProgressProofs.lean",
            "dueProgress_holds healthyNotStarved_holds typeOk_holds",
        ),
        (
            "hosted-timers-v1/models/ApprovalFencingProofs.lean",
            "typeOk_holds noStaleApprovedExecution_holds",
        ),
        (
            "exact-arith-v1/DecimalProof.lean and LedgerProof.lean",
            "canonical_parts_correct canonical_parts_unique checked_pow10_correct rescale_correct checked_add_correct checked_sub_correct checked_mul_correct",
        ),
        (
            "exact-arith-v1/ScaledProof.lean and QuotientProof.lean",
            "to_decimal_correct coefficient_correct exact_result_scale_correct rescale_correct exact_compare_correct exact_binary_correct binary_correct divide_correct rounding_site_correct rounded_quotient_correct",
        ),
        (
            "exact-arith-v1/RationalProof.lean",
            "normalize_correct new_correct checked_add_correct checked_sub_correct checked_mul_correct checked_div_correct checked_neg_correct cmp_correct",
        ),
    ];
    let Some(claims) = manifest
        .get("retainedLeanClaims")
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };
    claims.len() == CLAIMS.len()
        && CLAIMS.iter().all(|&(key, expected)| {
            claims
                .get(key)
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| {
                    let names: BTreeSet<_> = text
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .collect();
                    expected.split_whitespace().all(|name| names.contains(name))
                })
        })
}

fn check_retained_claims(
    root: &Path,
    manifest: &serde_json::Value,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    if !retained_claims_match(manifest) {
        findings.push(violation(VERUS_MANIFEST_GUARD, "verification/kernel-v2/manifest.json: retained Lean theorem inventory changed without a reviewed replacement".to_owned()));
    }
    let contract = manifest
        .get("exactArithmeticCorrespondence")
        .ok_or_else(|| "missing exact arithmetic correspondence".to_owned())?;
    check_contract_pins(
        root,
        contract,
        "exact arithmetic",
        &[
            "crates/norn-checker/src/entity_instance.rs",
            "crates/norn-core/src/num.rs",
            "crates/norn-expr/src/convert.rs",
            "crates/norn-ir/src/rounding.rs",
            "crates/norn-ir/src/runtime.rs",
            "crates/norn-ir/tests/golden/runtime-decimals.json",
            "crates/norn-checker/src/exact_rational.rs",
            "crates/norn-ir/src/quantity_ledger/decimal.rs",
            "vendor/zen/core/expression/src/scaled.rs",
            "verification/exact-arith-v1/CoreModels.lean",
            "verification/exact-arith-v1/Decimal/FunsExternal.lean",
            "verification/exact-arith-v1/DecimalProof.lean",
            "verification/exact-arith-v1/DecimalReference.lean",
            "verification/exact-arith-v1/ExactRational/FunsExternal.lean",
            "verification/exact-arith-v1/LedgerProof.lean",
            "verification/exact-arith-v1/LedgerReference.lean",
            "verification/exact-arith-v1/QuotientProof.lean",
            "verification/exact-arith-v1/RationalProof.lean",
            "verification/exact-arith-v1/RationalReference.lean",
            "verification/exact-arith-v1/RoundingMath.lean",
            "verification/exact-arith-v1/RoundingReference.lean",
            "verification/exact-arith-v1/Scaled/FunsExternal.lean",
            "verification/exact-arith-v1/Scaled/TypesExternal.lean",
            "verification/exact-arith-v1/ScaledProof.lean",
            "verification/exact-arith-v1/ScaledReference.lean",
        ],
        findings,
    )
}

fn check_model_replay_contract(
    root: &Path,
    manifest: &serde_json::Value,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let contract = manifest
        .get("modelReplayCorrespondence")
        .ok_or_else(|| "missing model replay correspondence".to_owned())?;
    for (suite, registration) in [
        (
            "crates/norn-cell/src/suites.rs",
            r#"#[path = "../tests/kernel_quint.rs"] mod kernel_quint;"#,
        ),
        ("crates/norn-checker/tests/suites.rs", "mod artifact_set;"),
    ] {
        if !contains_tokens(&read(&root.join(suite))?, registration) {
            findings.push(violation(
                VERUS_MANIFEST_GUARD,
                format!("{suite}: restore {registration}"),
            ));
        }
    }
    check_contract_pins(
        root,
        contract,
        "model replay",
        &[
            "verification/kernel-v2/admission.mjs",
            "verification/kernel-v2/models/commit-admission.spock",
            "verification/kernel-v2/models/quantity-ledger.spock",
            "verification/kernel-v2/quantity.mjs",
            "verification/kernel-v2/replay.mjs",
            "verification/kernel-v2/projection.mjs",
            "verification/kernel-v2/models/projection-trust.spock",
            "verification/kernel-v2/traces/index.json",
            "crates/norn-cell/tests/kernel_quint.rs",
            "formal/spock/handoff.spock",
            "formal/spock/reconciliation.spock",
            "formal/spock/reconciliation.mjs",
            "crates/norn-checker-wasm/examples/pack_admission.rs",
            "crates/norn-checker/tests/fixtures/composition-bindings.json",
            "formal/spock/backup.spock",
            "crates/norn-checker/src/artifact_set/bindings.rs",
            "crates/norn-checker/src/artifact_set/pack_instances.rs",
            "crates/norn-checker/tests/artifact_set.rs",
        ],
        findings,
    )
}

fn check_federation_contract(
    root: &Path,
    manifest: &serde_json::Value,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let contract = manifest
        .get("federationCorrespondence")
        .ok_or_else(|| "missing federation correspondence".to_owned())?;
    check_contract_pins(
        root,
        contract,
        "federation",
        &[
            "crates/norn-kernel/src/cell_commitment.rs",
            "crates/norn-kernel/src/escrow.rs",
            "crates/norn-cell/src/federation/mod.rs",
            "crates/norn-cell/src/federation/actor.rs",
            "crates/norn-cell/src/federation/decision.rs",
            "crates/norn-cell/src/federation/storage.rs",
            "crates/norn-cell-do/src/federation.rs",
            "crates/norn-cell-do/src/tenant.rs",
            "crates/norn-cell-do/src/tenant/dispatch.rs",
            "crates/norn-cell-rivet/src/actor.rs",
            "crates/norn-cell-rivet/src/core.rs",
            "crates/norn-cell-rivet/src/config.rs",
            "crates/norn-cell-rivet/src/actor/federation.rs",
            "crates/norn-cell-do/tests/federation.rs",
            "crates/norn-cell-do/tests/fixtures/federation.json",
            "crates/norn-cell/examples/commitment_trace.rs",
            "crates/norn-cell/examples/protocol_trace.rs",
            "crates/norn-cell/examples/protocol_trace/worker.rs",
            "crates/norn-cell/examples/protocol_trace/reactivity.rs",
            "formal/spock/trace.schema.json",
            "formal/spock/cell_fork.spock",
            "formal/spock/definitions_apply.spock",
            "formal/spock/upload_worker.spock",
            "formal/spock/commit_reactivity.spock",
            "formal/spock/commitment.spock",
            "formal/spock/native.mjs",
            "formal/spock/validate_traces.mjs",
            "verification/protocols-v1/models/cell-commitment-escrow.qnt",
        ],
        findings,
    )?;
    if !contains_tokens(
        &read(&root.join("crates/norn-cell-do/tests/suites.rs"))?,
        r#"#[path = "federation.rs"] mod federation;"#,
    ) || !contains_tokens(
        &read(&root.join("crates/norn-cell-rivet/src/actor.rs"))?,
        "mod federation;",
    ) {
        findings.push(violation(
            VERUS_MANIFEST_GUARD,
            "restore the signed federation replay suite and hosted dispatch module".to_owned(),
        ));
    }
    Ok(())
}

fn check_timer_contract(
    root: &Path,
    manifest: &serde_json::Value,
    modules: &[String],
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    const SCHEDULE: &str = "crates/norn-kernel/src/timer_schedule.rs";
    let contract = manifest
        .get("timerRetryCorrespondence")
        .ok_or_else(|| "missing timer retry correspondence".to_owned())?;
    check_contract_pins(
        root,
        contract,
        "timer retry",
        &[
            SCHEDULE,
            "crates/norn-cell/src/due_retry.rs",
            "crates/norn-api/src/timers.rs",
            "crates/norn-cell-do/tests/timers.rs",
            "crates/norn-kernel/tests/stateright_timer_overlay.rs",
            "verification/hosted-timers-v1/models/hosted-timers.qnt",
            "verification/hosted-timers-v1/models/HostedTimersProofs.lean",
            "verification/hosted-timers-v1/models/HostedTimersProgressProofs.lean",
        ],
        findings,
    )?;
    if !modules.iter().any(|entry| entry == SCHEDULE)
        || !contains_tokens(
            &read(&root.join("crates/norn-kernel/tests/suites.rs"))?,
            r#"#[cfg(not(target_arch = "wasm32"))]
            #[path = "stateright_timer_overlay.rs"] mod stateright_timer_overlay;"#,
        )
        || !contains_tokens(
            &read(&root.join("crates/norn-cell-do/tests/suites.rs"))?,
            r#"#[path = "timers.rs"] mod timers;"#,
        )
    {
        findings.push(violation(
            VERUS_MANIFEST_GUARD,
            "review timer proof selection and native kernel and hosted suite registration"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The hosted proof remains required. Pin its sources alongside the narrower
/// native kernel model and check both levels of suite registration.
fn check_approval_contract(
    root: &Path,
    manifest: &serde_json::Value,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    const COMMAND_REPLAY: &str = "cargo test --locked -p norn-api --features native --lib approvals::tests::a_parked_call_reads_back_its_exact_input_or_none -- --exact";
    const REPLAY: &str = "cargo test --locked -p norn-kernel --test suites action_commit::stateright_approval::stateright_approval -- --exact";
    let contract = manifest
        .get("approvalFencingCorrespondence")
        .ok_or_else(|| "missing approval fencing correspondence".to_owned())?;
    check_contract_pins(
        root,
        contract,
        "approval fencing",
        &[
            "crates/norn-kernel/src/action_commit/approval.rs",
            "crates/norn-api/src/approvals.rs",
            "crates/norn-api/tests/fixtures/parked-approval.json",
            "crates/norn-kernel/tests/stateright_approval.rs",
            "verification/hosted-timers-v1/models/approval-fencing.qnt",
            "verification/hosted-timers-v1/models/ApprovalFencingProofs.lean",
        ],
        findings,
    )?;
    let tests = root.join("crates/norn-kernel/tests");
    let replay_source = read(&tests.join("stateright_approval.rs"))?;
    if !approval_correspondence_matches(contract, &replay_source) {
        findings.push(violation(
            VERUS_MANIFEST_GUARD,
            "verification/kernel-v2/manifest.json: approval decision, retry and mutant-control claims must retain their implementation anchors"
                .to_owned(),
        ));
    }
    if contract
        .get("nativeReplay")
        .and_then(serde_json::Value::as_str)
        != Some(REPLAY)
        || contract
            .get("commandReplay")
            .and_then(serde_json::Value::as_str)
            != Some(COMMAND_REPLAY)
        || !contains_tokens(
            &read(&tests.join("suites.rs"))?,
            r#"#[path = "action_commit.rs"] mod action_commit;"#,
        )
        || !contains_tokens(
            &read(&tests.join("action_commit.rs"))?,
            r#"#[cfg(not(target_arch = "wasm32"))]
            #[path = "stateright_approval.rs"] mod stateright_approval;"#,
        )
        || !contains_tokens(
            &read(&tests.join("support.rs"))?,
            r#"fn grant(
            c: &Cell, cat: &norn_kernel::TypeCatalog<'_>, req: &mut norn_kernel::ActionCall<'_>, auth: &dyn ActionAuthorizer,
        ) -> Vec<FactWrite> {
            use norn_kernel::{Prepared, prepare_action_intent};
            let Ok(Prepared::Commit(i)) = prepare_action_intent(c, cat, req, auth) else {
                unreachable!("expected prepared commit")
            };
            req.approved_intent = Some(i.digest);
            i.writes
        }"#,
        )
    {
        findings.push(violation(VERUS_MANIFEST_GUARD,
            "review native approval suite registration, replay command and production grant binding".to_owned()));
    }
    Ok(())
}

/// Keep the prose claims attached to concrete replay hooks. Source hashes alone
/// do not detect a dropped or relabeled correspondence entry after a pin update.
fn approval_correspondence_matches(contract: &serde_json::Value, replay_source: &str) -> bool {
    let Some(correspondence) = contract.get("correspondence") else {
        return false;
    };
    let anchored_claim = |key: &str, anchors: &[&str]| {
        correspondence
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|claim| anchors.iter().all(|anchor| claim.contains(anchor)))
    };
    anchored_claim(
        "decision",
        &["independent_accountable_people", "retained_person_matches"],
    ) && anchored_claim("retry", &["prepare_action_intent", "ApprovedIntentChanged"])
        && anchored_claim(
            "controls",
            &[
                "AllowSelf must violate independent",
                "DropDigest must violate current",
            ],
        )
        && contains_tokens(
            replay_source,
            r#"#[test] fn stateright_approval() {
    use Fence::*;
    let clean = Clean.checker().threads(1).spawn_bfs().join();
    clean.assert_properties();
    assert!(clean.is_done());
    assert_eq!(clean.unique_state_count(), 52);
    for (fault, name) in [(AllowSelf, "independent"), (DropDigest, "current")] {
        let search = fault.checker().threads(1).finish_when(AnyFailures);
        assert!(search.spawn_bfs().join().discovery(name).is_some());
    }
}"#,
        )
}

const VERSION_SOURCE: &str = "crates/norn-kernel/src/version_check.rs";
const VERSION_CONTRACT: &str = "verification/kernel-l1/version-contract.toml";

/// Compare complete token groups so comments, strings and nested examples cannot
/// stand in for the proof or detach its postcondition from the executable body.
fn version_contract_matches(contract: &toml::Value, modules: &[String], source: &str) -> bool {
    const SYMBOL: &str = "checked_next_version";
    const POST: &str = "successor(version, r)";
    const UNIQUENESS: &str = "proof fn successor_injective(left: u64, right: u64, next: u64)
        requires successor(left, Some(next)), successor(right, Some(next)),
        ensures left == right,";
    const SUCCESS: &str = "Some(next) => next as int == version as int + 1";
    const EXHAUSTION: &str = "None => version == u64::MAX";
    let field = |section: &str, key: &str| contract.get(section)?.get(key)?.as_str();
    if field("production", "symbol") != Some(SYMBOL)
        || field("verus", "manifest") != Some(VERUS_MANIFEST_PATH)
        || field("verus", "postcondition") != Some(POST)
        || field("verus", "success") != Some(SUCCESS)
        || field("verus", "exhaustion") != Some(EXHAUSTION)
        || !modules.iter().any(|path| path == VERSION_SOURCE)
    {
        return false;
    }

    let implementation = format!(
        r#"
        #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
            #![verifier::proof_note("successor")]
            {POST},
        ))]
        pub(crate) const fn {SYMBOL}(version: u64) -> Option<u64> {{
            version.checked_add(1)
        }}"#
    );
    let specification = format!(
        "spec fn successor(version: u64, result: Option<u64>) -> bool {{
        match result {{ {SUCCESS}, {EXHAUSTION}, }}
    }}"
    );
    let Ok(file) = syn::parse_file(source) else {
        return false;
    };
    contains_tokens(source, &implementation)
        && file.items.iter().any(|item| {
            matches!(item, syn::Item::Macro(item) if item.mac.path.is_ident("verus")
            && contains_tokens(&item.mac.tokens.to_string(), &specification)
            && contains_tokens(&item.mac.tokens.to_string(), UNIQUENESS))
        })
}

fn contains_tokens(source: &str, pattern: &str) -> bool {
    let tokens = |text: &str| {
        text.parse::<proc_macro2::TokenStream>().ok().map(|stream| {
            stream
                .into_iter()
                .map(|token| token.to_string())
                .collect::<Vec<_>>()
        })
    };
    matches!((tokens(source), tokens(pattern)), (Some(actual), Some(expected))
        if !expected.is_empty() && actual.windows(expected.len()).any(|window| window == expected))
}

/// Check source correspondence pins on every guard run, including local fast checks.
/// Replaying the actual theorem remains a separate verification step.
fn check_version_contract(
    root: &Path,
    modules: &[String],
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    use sha2::{Digest as _, Sha256};

    let manifest = crate::workspace_policy::manifest(&root.join(VERSION_CONTRACT))?;
    if manifest.get("format").and_then(toml::Value::as_str) != Some("norn-proof-contract/1") {
        return Err(format!("{VERSION_CONTRACT}: unknown proof contract format"));
    }
    for (key, path) in [
        ("production", VERSION_SOURCE),
        ("publicCaller", "crates/norn-kernel/src/cell_host.rs"),
        ("formal", "verification/kernel-l1/VersionProof.lean"),
        ("reference", "verification/kernel-l1/Reference.lean"),
        ("audit", "verification/kernel-l1/Audit.lean"),
        ("leanToolchain", "verification/kernel-l1/lean-toolchain"),
    ] {
        let pin = manifest
            .get(key)
            .ok_or_else(|| format!("{VERSION_CONTRACT}: missing {key}"))?;
        let source = read(&root.join(path))?;
        if key == "production" && !version_contract_matches(&manifest, modules, &source) {
            findings.push(violation(VERUS_MANIFEST_GUARD, format!(
                "{VERSION_CONTRACT}: expected {path} in {VERUS_MANIFEST_PATH} with checked_next_version proving exact successor and MAX refusal"
            )));
        }
        let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
        if pin.get("path").and_then(toml::Value::as_str) != Some(path)
            || pin.get("sha256").and_then(toml::Value::as_str) != Some(digest.as_str())
            || pin
                .get("required")
                .and_then(toml::Value::as_array)
                .is_none_or(|anchors| {
                    anchors.is_empty()
                        || anchors.iter().any(|a| {
                            a.as_str()
                                .is_none_or(|s| s.is_empty() || !source.contains(s))
                        })
                })
        {
            findings.push(violation(VERUS_MANIFEST_GUARD, format!("{path}: version successor evidence drifted. Review exhaustion and failure semantics before updating {VERSION_CONTRACT}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_contract_rejects_drift() -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let contract = crate::workspace_policy::manifest(&root.join(VERSION_CONTRACT))?;
        let source = read(&root.join(VERSION_SOURCE))?;
        let raw = read(&root.join(VERUS_MANIFEST_PATH))?;
        let VerusManifestDoc { modules } = serde_json::from_str(&raw)?;
        assert!(version_contract_matches(&contract, &modules, &source));
        assert!(!version_contract_matches(&contract, &[], &source));
        let mut mislabeled = contract.clone();
        let pin = mislabeled.get_mut("production").ok_or("production")?;
        *pin.get_mut("symbol").ok_or("symbol")? = "has_committed_deletion".into();
        assert!(!version_contract_matches(&mislabeled, &modules, &source));
        let cases = include_str!("../tests/fixtures/version-mutations.json");
        for (original, mutation) in serde_json::from_str::<[(&str, &str); 6]>(cases)? {
            let mutant = source.replacen(original, &format!("{mutation} /* {original} */"), 1);
            assert!(!version_contract_matches(&contract, &modules, &mutant));
        }
        let text = read(&root.join("verification/kernel-v2/manifest.json"))?;
        let source = read(&root.join("crates/norn-kernel/tests/stateright_approval.rs"))?;
        let mut doc: serde_json::Value = serde_json::from_str(&text)?;
        assert!(retained_claims_match(&doc));
        for name in ["canonical_parts_unique", "typeOk_holds", "cmp_correct"] {
            let changed = serde_json::from_str(&text.replace(name, &format!("stale_{name}")))?;
            assert!(!retained_claims_match(&changed));
        }
        let pin = doc.get_mut("approvalFencingCorrespondence").ok_or("pin")?;
        let check = approval_correspondence_matches;
        assert!(check(pin, &source));
        for name in ["AllowSelf", "DropDigest"] {
            assert!(!check(pin, &source.replace(name, "Missing")));
        }
        *pin.pointer_mut("/correspondence/controls").ok_or("pin")? = "AllowSelf DropDigest".into();
        assert!(!check(pin, &source));
        assert!(!check(&serde_json::Value::Null, &source));
        Ok(())
    }

    #[rustfmt::skip]
    #[test]
    fn guards_detect_violations_without_false_positives() {
        type Scanner = fn(&str, &str, &mut Vec<Violation>);
        let cases: [(Scanner, &str, &str, usize); 3] = [
            (scan_actor_link_reads, "crates/norn-api/src/inbox.rs", "fn f() { let _ = reader.links_touching_page(a); let _ = reader.links(a); let _ = path.links.is_empty(); }", 2),
            (scan_precondition_coercion, "crates/norn-kernel/src/action_commit/preconditions.rs", "fn f() -> Result<(), E> { x.map_err(|r| ActionRefusal::PreconditionFailed { precondition: String::new(), reason: Some(r) })?; if !b { return Err(ActionRefusal::PreconditionFailed { precondition: String::new(), reason: None }); } Ok(()) }", 1),
            (scan_obligations_subtype_match, "crates/norn-checker/src/obligations/prove.rs", "fn f() -> bool { (object_kind != subject) && (object_kind == subject) && (law.subject == subject) }", 2),
        ];
        for (scan, path, src, expected) in cases {
            let mut findings = Vec::new();
            scan(path, src, &mut findings);
            assert_eq!(findings.len(), expected);
        }
    }
}
