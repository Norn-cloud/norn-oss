//! Soundness guards: actor link reads, precondition coercion, subtype writer
//! matching, and the 1-to-1 Verus manifest + correspondence pins.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use proc_macro2::Span;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, ExprBinary, ExprMethodCall, ExprPath, ExprStruct};

use crate::production_ast::{production, production_members, production_node};
use crate::workspace_policy::{FileEntry as Entry, read};
use crate::{Violation, violation};

mod version_contract;

pub(crate) const ACTOR_LINK_READ_GUARD: &str = "actor-link-read-boundary";
pub(crate) const NO_PRECONDITION_COERCION_GUARD: &str = "no-precondition-error-coercion";
pub(crate) const OBLIGATIONS_SUBTYPE_GUARD: &str = "obligations-subtype-writer-match";
pub(crate) const VERUS_MANIFEST_GUARD: &str = "verus-manifest";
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
const VERSION_SOURCE: &str = "crates/norn-kernel/src/version_check.rs";
const VERSION_CONTRACT: &str =
    "crates/norn-skeleton-guard/src/soundness_guards/version_contract.rs";
const APPROVAL_MODEL: &str = "verification/kernel-v2/models/approval.spock";

fn push(out: &mut Vec<Violation>, rule: &'static str, msg: String) {
    out.push(violation(rule, msg));
}

fn read_if_file(root: &Path, rel: &str) -> Result<Option<String>, String> {
    match root.join(rel).symlink_metadata() {
        Ok(m) if m.is_file() => read(&root.join(rel)).map(Some),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{rel}: {e}")),
    }
}

fn is_prod_rs(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("rs"))
        && !path.ends_with("/tests.rs")
        && !path.ends_with("_tests.rs")
        && !path.contains("/tests/")
}

fn parse_prod(root: &Path, rel: &str, needles: &[&str]) -> Result<Option<syn::File>, String> {
    let Some(text) = read_if_file(root, rel)? else {
        return Ok(None);
    };
    if needles.iter().all(|n| text.contains(n))
        && let Ok(ast) = syn::parse_file(&text)
        && production(&ast.attrs)
    {
        return Ok(Some(ast));
    }
    Ok(None)
}

fn loc(span: Span) -> (usize, usize) {
    let s = span.start();
    (s.line, s.column.saturating_add(1))
}

struct LinkReadScan<'a>(&'a str, &'a mut Vec<Violation>);
impl<'ast> Visit<'ast> for LinkReadScan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();
    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        if let Some(&m) = RAW_LINK_METHODS.iter().find(|&&m| call.method == m) {
            let (l, c) = loc(call.method.span());
            push(
                self.1,
                ACTOR_LINK_READ_GUARD,
                format!("{}:{l}:{c}: raw `.{m}()`", self.0),
            );
        }
        visit::visit_expr_method_call(self, call);
    }
}

pub(crate) fn check_actor_link_read_boundary(
    root: &Path,
    files: &[Entry],
) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    for e in files {
        let p = e.path.as_str();
        let allowed = matches!(
            p,
            "crates/norn-api/src/object_links.rs" | "crates/norn-api/src/privacy.rs"
        ) || p.starts_with("crates/norn-api/src/privacy/");
        if p.starts_with("crates/norn-api/src/")
            && is_prod_rs(p)
            && !allowed
            && let Some(ast) = parse_prod(root, p, &[".links"])?
        {
            LinkReadScan(p, &mut out).visit_file(&ast);
        }
    }
    Ok(out)
}

struct PreconditionScan<'a>(&'a str, bool, &'a mut Vec<Violation>);
impl PreconditionScan<'_> {
    fn check(&mut self, path: &syn::Path) {
        if self.1
            && let Some(last) = path.segments.last()
            && last.ident == "PreconditionFailed"
        {
            let (l, c) = loc(last.ident.span());
            push(
                self.2,
                NO_PRECONDITION_COERCION_GUARD,
                format!("{}:{l}:{c}: PreconditionFailed in map_err", self.0),
            );
        }
    }
}
impl<'ast> Visit<'ast> for PreconditionScan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();
    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        if call.method == "map_err" {
            let prev = self.1;
            self.1 = true;
            for arg in &call.args {
                self.visit_expr(arg);
            }
            self.1 = prev;
            self.visit_expr(&call.receiver);
        } else {
            visit::visit_expr_method_call(self, call);
        }
    }
    fn visit_expr_struct(&mut self, n: &'ast ExprStruct) {
        self.check(&n.path);
        visit::visit_expr_struct(self, n);
    }
    fn visit_expr_path(&mut self, n: &'ast ExprPath) {
        self.check(&n.path);
        visit::visit_expr_path(self, n);
    }
}

pub(crate) fn check_no_precondition_error_coercion(root: &Path) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    for p in PRECONDITION_FILES {
        if let Some(ast) = parse_prod(root, p, &["PreconditionFailed", "map_err"])? {
            PreconditionScan(p, false, &mut out).visit_file(&ast);
        }
    }
    Ok(out)
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only simple ident/field wrappers resolve"
)]
fn unwrapped_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Reference(n) => unwrapped_ident(&n.expr),
        Expr::Unary(n) if matches!(n.op, syn::UnOp::Deref(_)) => unwrapped_ident(&n.expr),
        Expr::Paren(n) => unwrapped_ident(&n.expr),
        Expr::Group(n) => unwrapped_ident(&n.expr),
        Expr::MethodCall(c) if c.method == "as_str" && c.args.is_empty() => {
            unwrapped_ident(&c.receiver)
        }
        Expr::Path(n) if n.qself.is_none() => n.path.get_ident().map(ToString::to_string),
        Expr::Field(n) => {
            if let syn::Member::Named(id) = &n.member {
                Some(id.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

struct SubtypeScan<'a>(&'a str, &'a mut Vec<Violation>);
impl<'ast> Visit<'ast> for SubtypeScan<'_> {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();
    fn visit_expr_binary(&mut self, expr: &'ast ExprBinary) {
        let span = if let BinOp::Eq(t) = &expr.op {
            t.spans.first().copied()
        } else if let BinOp::Ne(t) = &expr.op {
            t.spans.first().copied()
        } else {
            None
        };
        if let Some(span) = span
            && let (Some(l), Some(r)) = (unwrapped_ident(&expr.left), unwrapped_ident(&expr.right))
            && matches!(
                (l.as_str(), r.as_str()),
                ("object_kind", "subject") | ("subject", "object_kind")
            )
        {
            let (ln, col) = loc(span);
            push(
                self.1,
                OBLIGATIONS_SUBTYPE_GUARD,
                format!("{}:{ln}:{col}: raw `{l}` vs `{r}`", self.0),
            );
        }
        visit::visit_expr_binary(self, expr);
    }
}

pub(crate) fn check_obligations_subtype_writer_match(
    root: &Path,
    files: &[Entry],
) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    for e in files {
        let p = e.path.as_str();
        if p.starts_with("crates/norn-checker/src/obligations/")
            && is_prod_rs(p)
            && let Some(ast) = parse_prod(root, p, &["object_kind", "subject"])?
        {
            SubtypeScan(p, &mut out).visit_file(&ast);
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
struct VerusManifestDoc {
    modules: Vec<String>,
}

pub(crate) fn check_verus_manifest(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let doc: VerusManifestDoc = serde_json::from_str(&read(&root.join(VERUS_MANIFEST_PATH))?)
        .map_err(|e| format!("{VERUS_MANIFEST_PATH}: {e}"))?;
    let mut out = Vec::new();
    check_version_contract(root, &doc.modules, &mut out)?;
    check_correspondence_contracts(root, &doc.modules, &mut out)?;
    if doc.modules.is_empty() {
        push(
            &mut out,
            VERUS_MANIFEST_GUARD,
            format!("{VERUS_MANIFEST_PATH}: empty modules"),
        );
    }
    let (mut manifest_set, mut prev) = (BTreeSet::new(), None::<&str>);
    for entry in &doc.modules {
        if prev.is_some_and(|last| entry.as_str() <= last) {
            push(
                &mut out,
                VERUS_MANIFEST_GUARD,
                format!("{VERUS_MANIFEST_PATH}: unsorted `{entry}`"),
            );
        }
        prev = Some(entry.as_str());
        let bad = !entry.starts_with("crates/")
            || !Path::new(entry)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rs"))
            || entry.contains("..")
            || entry.starts_with("crates/norn-skeleton-guard/");
        if bad {
            push(
                &mut out,
                VERUS_MANIFEST_GUARD,
                format!("{VERUS_MANIFEST_PATH}: bad `{entry}`"),
            );
        }
        manifest_set.insert(entry.clone());
    }
    let mut discovered = BTreeSet::new();
    for e in files {
        let p = e.path.as_str();
        if p.starts_with("crates/")
            && !p.starts_with("crates/norn-skeleton-guard/")
            && Path::new(p)
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("rs"))
            && read_if_file(root, p)?.is_some_and(|t| t.contains("verus!"))
        {
            discovered.insert(p.to_owned());
        }
    }
    for m in manifest_set.difference(&discovered) {
        push(
            &mut out,
            VERUS_MANIFEST_GUARD,
            format!("{m}: missing `verus!` block"),
        );
    }
    for e in discovered.difference(&manifest_set) {
        push(
            &mut out,
            VERUS_MANIFEST_GUARD,
            format!("{e}: unlisted `verus!` block"),
        );
    }
    Ok(out)
}

fn contains_tokens(source: &str, pattern: &str) -> bool {
    let tok = |s: &str| {
        s.parse::<proc_macro2::TokenStream>()
            .ok()
            .map(|st| st.into_iter().map(|t| t.to_string()).collect::<Vec<_>>())
    };
    matches!((tok(source), tok(pattern)), (Some(a), Some(e)) if !e.is_empty() && a.windows(e.len()).any(|w| w == e))
}

fn admission_attached(source: &str, post: &str, symbol: &str, spec: &str) -> bool {
    let imp =
        format!("#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures {post}, ))] fn {symbol}");
    contains_tokens(source, &imp)
        && syn::parse_file(source).is_ok_and(|file| {
            file.items.iter().any(|item| {
                matches!(item, syn::Item::Macro(m) if m.mac.path.is_ident("verus") && contains_tokens(&m.mac.tokens.to_string(), spec))
            })
        })
}

const PIN_CONTRACTS: &[(&str, &str, &str)] = &[
    (
        "exactArithmeticCorrespondence",
        "exact arithmetic",
        "crates/norn-checker/src/entity_instance.rs crates/norn-core/src/num.rs crates/norn-expr/src/convert.rs crates/norn-ir/src/rounding.rs crates/norn-ir/src/runtime.rs crates/norn-ir/tests/golden/runtime-decimals.json crates/norn-checker/src/exact_rational.rs crates/norn-ir/src/quantity_ledger/decimal.rs vendor/zen/core/expression/src/scaled.rs verification/exact-arith-v1/CoreModels.lean verification/exact-arith-v1/Decimal/FunsExternal.lean verification/exact-arith-v1/DecimalProof.lean verification/exact-arith-v1/DecimalReference.lean verification/exact-arith-v1/ExactRational/FunsExternal.lean verification/exact-arith-v1/LedgerProof.lean verification/exact-arith-v1/LedgerReference.lean verification/exact-arith-v1/QuotientProof.lean verification/exact-arith-v1/RationalProof.lean verification/exact-arith-v1/RationalReference.lean verification/exact-arith-v1/RoundingMath.lean verification/exact-arith-v1/RoundingReference.lean verification/exact-arith-v1/Scaled/FunsExternal.lean verification/exact-arith-v1/Scaled/TypesExternal.lean verification/exact-arith-v1/ScaledProof.lean verification/exact-arith-v1/ScaledReference.lean",
    ),
    (
        "modelReplayCorrespondence",
        "model replay",
        "verification/kernel-v2/admission.mjs verification/kernel-v2/models/commit-admission.spock verification/kernel-v2/models/approval.spock verification/kernel-v2/models/visibility.spock verification/kernel-v2/models/timers.spock verification/kernel-v2/models/overlay.spock verification/kernel-v2/models/outbox.spock verification/kernel-v2/models/quantity-ledger.spock verification/kernel-v2/quantity.mjs verification/kernel-v2/replay.mjs verification/kernel-v2/projection.mjs verification/kernel-v2/models/projection-trust.spock verification/kernel-v2/traces/index.json crates/norn-cell/tests/kernel_quint.rs formal/spock/handoff.spock formal/spock/reconciliation.spock formal/spock/reconciliation.mjs crates/norn-checker-wasm/examples/pack_admission.rs crates/norn-checker/tests/fixtures/composition-bindings.json formal/spock/backup.spock crates/norn-checker/src/artifact_set/bindings.rs crates/norn-checker/src/artifact_set/pack_instances.rs crates/norn-checker/tests/artifact_set.rs",
    ),
    (
        "federationCorrespondence",
        "federation",
        "crates/norn-kernel/src/cell_commitment.rs crates/norn-kernel/src/escrow.rs crates/norn-cell/src/federation/mod.rs crates/norn-cell/src/federation/actor.rs crates/norn-cell/src/federation/decision.rs crates/norn-cell/src/federation/storage.rs crates/norn-checker/src/partition_analysis/graph.rs crates/norn-checker/src/partition_analysis/paths.rs crates/norn-checker/src/partition_analysis/proposal.rs crates/norn-checker/src/partition_analysis/scorer.rs crates/norn-checker/src/partition_analysis/topology.rs crates/norn-cell-do/src/federation.rs crates/norn-cell-do/src/tenant.rs crates/norn-cell-do/src/tenant/dispatch.rs crates/norn-cell-rivet/src/actor.rs crates/norn-cell-rivet/src/core.rs crates/norn-cell-rivet/src/config.rs crates/norn-cell-rivet/src/actor/federation.rs crates/norn-cell-do/tests/federation.rs crates/norn-cell-do/tests/fixtures/federation.json crates/norn-cell/examples/commitment_trace.rs crates/norn-cell/examples/protocol_trace.rs crates/norn-cell/examples/protocol_trace/worker.rs crates/norn-cell/examples/protocol_trace/reactivity.rs formal/spock/trace.schema.json formal/spock/cell_fork.spock formal/spock/definitions_apply.spock formal/spock/upload_worker.spock formal/spock/commit_reactivity.spock formal/spock/commitment.spock formal/spock/native.mjs formal/spock/validate_traces.mjs verification/protocols-v1/models/cell-commitment-escrow.qnt",
    ),
    (
        "timerRetryCorrespondence",
        "timer retry",
        "crates/norn-kernel/src/timer_schedule.rs crates/norn-cell/src/due_retry.rs crates/norn-api/src/timers.rs crates/norn-cell-do/tests/timers.rs crates/norn-kernel/tests/host_parity.rs verification/hosted-timers-v1/models/hosted-timers.qnt verification/hosted-timers-v1/models/HostedTimersProofs.lean verification/hosted-timers-v1/models/HostedTimersProgressProofs.lean",
    ),
    (
        "approvalFencingCorrespondence",
        "approval fencing",
        "crates/norn-kernel/src/action_commit/approval.rs crates/norn-api/src/approvals.rs crates/norn-api/tests/fixtures/parked-approval.json verification/kernel-v2/drivers/approval.rs verification/kernel-v2/models/approval.spock verification/hosted-timers-v1/models/approval-fencing.qnt verification/hosted-timers-v1/models/ApprovalFencingProofs.lean",
    ),
];

const RETAINED_CLAIMS: &str = "\
kernel-l1/VersionProof.lean|version_correspondence
hosted-timers-v1/models/HostedTimersProofs.lean|typeOk_holds wakeCovers_holds expiryRecoverable_holds expiryAtomic_holds timerRunsPinnedRule_holds
hosted-timers-v1/models/HostedTimersProgressProofs.lean|dueProgress_holds healthyNotStarved_holds typeOk_holds
hosted-timers-v1/models/ApprovalFencingProofs.lean|typeOk_holds noStaleApprovedExecution_holds
exact-arith-v1/DecimalProof.lean and LedgerProof.lean|canonical_parts_correct canonical_parts_unique checked_pow10_correct rescale_correct checked_add_correct checked_sub_correct checked_mul_correct
exact-arith-v1/ScaledProof.lean and QuotientProof.lean|to_decimal_correct coefficient_correct exact_result_scale_correct rescale_correct exact_compare_correct exact_binary_correct binary_correct divide_correct rounding_site_correct rounded_quotient_correct
exact-arith-v1/RationalProof.lean|normalize_correct new_correct checked_add_correct checked_sub_correct checked_mul_correct checked_div_correct checked_neg_correct cmp_correct";

const ANCHORS: &str = "\
crates/norn-cell/tests/kernel_quint.rs|#[test] fn commit_admission_quint_traces()
crates/norn-cell/src/suites.rs|#[path = \"../tests/kernel_quint.rs\"] mod kernel_quint;
crates/norn-checker/tests/suites.rs|mod artifact_set;
crates/norn-cell-do/tests/suites.rs|#[path = \"federation.rs\"] mod federation;
crates/norn-cell-do/tests/suites.rs|#[path = \"timers.rs\"] mod timers;
crates/norn-cell-rivet/src/actor.rs|mod federation;
crates/norn-kernel/tests/suites.rs|#[cfg(not(target_arch = \"wasm32\"))] mod host_parity;
crates/norn-kernel/tests/suites.rs|#[path = \"action_commit.rs\"] mod action_commit;
crates/norn-kernel/tests/action_commit.rs|#[cfg(kernel_trace)] #[path = \"../../../verification/kernel-v2/drivers/approval.rs\"] mod approval_trace;";

fn check_correspondence_contracts(
    root: &Path,
    modules: &[String],
    out: &mut Vec<Violation>,
) -> Result<(), String> {
    const MANIFEST: &str = "verification/kernel-v2/manifest.json";
    let manifest: serde_json::Value = serde_json::from_str(&read(&root.join(MANIFEST))?)
        .map_err(|e| format!("{MANIFEST}: {e}"))?;
    let expected_claims: Vec<(&str, &str)> = RETAINED_CLAIMS
        .lines()
        .filter_map(|l| l.split_once('|'))
        .collect();
    let claims_ok = manifest
        .get("retainedLeanClaims")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|claims| {
            claims.len() == expected_claims.len()
                && expected_claims.iter().all(|&(k, exp)| {
                    claims
                        .get(k)
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|text| {
                            let names: BTreeSet<_> = text
                                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                                .collect();
                            exp.split_whitespace().all(|n| names.contains(n))
                        })
                })
        });
    if !claims_ok {
        push(
            out,
            VERUS_MANIFEST_GUARD,
            format!("{MANIFEST}: retained Lean claims changed"),
        );
    }
    for &(key, label, paths) in PIN_CONTRACTS {
        let pins = manifest
            .get(key)
            .and_then(|c| c.get("sha256"))
            .ok_or_else(|| format!("missing {key}"))?;
        for path in paths.split_whitespace() {
            let digest = format!("{:x}", Sha256::digest(read(&root.join(path))?.as_bytes()));
            if pins.get(path).and_then(serde_json::Value::as_str) != Some(digest.as_str()) {
                push(
                    out,
                    VERUS_MANIFEST_GUARD,
                    format!("{path}: review {label} pin"),
                );
            }
        }
    }
    check_admission_and_anchors(root, &manifest, modules, out)
}

fn check_admission_and_anchors(
    root: &Path,
    manifest: &serde_json::Value,
    modules: &[String],
    out: &mut Vec<Violation>,
) -> Result<(), String> {
    const CAS: &str = "crates/norn-kernel/src/commit_versions.rs";
    const REPLAY: &str = "crates/norn-kernel/src/replay_decision.rs";
    let pins = manifest
        .get("commitAdmissionCorrespondence")
        .and_then(|c| c.get("sha256"))
        .ok_or("missing commitAdmissionCorrespondence pins")?;
    let files = [
        CAS,
        REPLAY,
        "crates/norn-kernel/src/commit/stages.rs",
        "crates/norn-kernel/src/commit/pre.rs",
        "crates/norn-kernel/src/action_commit/mod.rs",
        "verification/kernel-v2/models/commit-admission.spock",
    ];
    for path in files {
        let source = read(&root.join(path))?;
        let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
        let attached = if path == CAS {
            admission_attached(
                &source,
                "observation(key, expected, observed, r)",
                "compare_version",
                "spec fn observation<K, E>(key: K, expected: u64, observed: Result<u64, E>, result: Result<Option<(K, u64, u64)>, E>,) -> bool { match observed { Err(error) => result == Err(error), Ok(current) => if current == expected { result == Ok(None) } else { result == Ok(Some((key, expected, current))) }, } }",
            )
        } else if path == REPLAY {
            admission_attached(
                &source,
                "replay_result(recorded, same, r)",
                "disposition",
                "spec fn replay_result<R>(slot: Recorded<R>, same: bool, result: ReplayDecision<R>) -> bool { match slot { Recorded::Empty => result == ReplayDecision::Fresh, Recorded::Unreadable => result == ReplayDecision::Conflict, Recorded::Record(record) => if same { result == ReplayDecision::Replay(record) } else { result == ReplayDecision::Conflict }, } }",
            )
        } else {
            true
        };
        if pins.get(path).and_then(serde_json::Value::as_str) != Some(digest.as_str())
            || !attached
            || ((path == CAS || path == REPLAY) && !modules.iter().any(|e| e == path))
        {
            push(
                out,
                VERUS_MANIFEST_GUARD,
                format!("{path}: review commit admission pin"),
            );
        }
    }
    for (path, token) in ANCHORS.lines().filter_map(|l| l.split_once('|')) {
        if !contains_tokens(&read(&root.join(path))?, token) {
            push(
                out,
                VERUS_MANIFEST_GUARD,
                format!("{path}: missing verification anchor"),
            );
        }
    }
    if !modules
        .iter()
        .any(|m| m == "crates/norn-kernel/src/timer_schedule.rs")
    {
        push(
            out,
            VERUS_MANIFEST_GUARD,
            "missing timer_schedule.rs in verus-manifest".into(),
        );
    }
    let model = read(&root.join(APPROVAL_MODEL))?;
    for ctrl in [
        "model self_approval { ..approval; const SELF_APPROVAL = true; expect = invariant(State::independent); }",
        "model stale_approval { ..approval; const DROP_DIGEST = true; expect = invariant(State::current); }",
    ] {
        if !model.contains(ctrl) {
            push(
                out,
                VERUS_MANIFEST_GUARD,
                format!("{APPROVAL_MODEL}: missing mutant control"),
            );
        }
    }
    Ok(())
}

fn check_version_contract(
    root: &Path,
    modules: &[String],
    out: &mut Vec<Violation>,
) -> Result<(), String> {
    use version_contract::{EVIDENCE, EXHAUSTION, PINS, POSTCONDITION as POST, SUCCESS, SYMBOL};
    const UNIQUENESS: &str = "proof fn successor_injective(left: u64, right: u64, next: u64) requires successor(left, Some(next)), successor(right, Some(next)), ensures left == right,";
    let texts = [
        EVIDENCE.claim,
        EVIDENCE.theorem,
        EVIDENCE.definition,
        EVIDENCE.grade,
        EVIDENCE.run,
        EVIDENCE.verifier,
        EVIDENCE.assumptions,
        EVIDENCE.negative_control,
        EVIDENCE.retirement,
    ];
    let bad = texts.iter().any(|t| t.trim().is_empty())
        || EVIDENCE.bits != 64
        || EVIDENCE.boundary_cases.is_empty()
        || EVIDENCE.revision.len() != 40
        || !EVIDENCE.revision.bytes().all(|b| b.is_ascii_hexdigit());
    if bad {
        push(
            out,
            VERUS_MANIFEST_GUARD,
            format!("{VERSION_CONTRACT}: incomplete evidence"),
        );
    }
    for pin in &PINS {
        let source = read(&root.join(pin.path))?;
        if pin.key == "production" {
            let imp = format!(
                "#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures #![verifier::proof_note(\"successor\")] {POST}, ))] pub(crate) const fn {SYMBOL}(version: u64) -> Option<u64> {{ version.checked_add(1) }}"
            );
            let spec = format!(
                "spec fn successor(version: u64, result: Option<u64>) -> bool {{ match result {{ {SUCCESS}, {EXHAUSTION}, }} }}"
            );
            let ok = modules.iter().any(|p| p == VERSION_SOURCE)
                && contains_tokens(&source, &imp)
                && syn::parse_file(&source).is_ok_and(|f| {
                    f.items.iter().any(|i| matches!(i, syn::Item::Macro(m) if m.mac.path.is_ident("verus") && contains_tokens(&m.mac.tokens.to_string(), &spec) && contains_tokens(&m.mac.tokens.to_string(), UNIQUENESS)))
                });
            if !ok {
                push(
                    out,
                    VERUS_MANIFEST_GUARD,
                    format!("{VERSION_CONTRACT}: version proof drifted"),
                );
            }
        }
        let digest = format!("{:x}", Sha256::digest(source.as_bytes()));
        if digest != pin.sha256
            || pin.required.is_empty()
            || pin
                .required
                .iter()
                .any(|a| a.is_empty() || !source.contains(a))
        {
            push(
                out,
                VERUS_MANIFEST_GUARD,
                format!("{}: version evidence drifted", pin.path),
            );
        }
    }
    Ok(())
}
