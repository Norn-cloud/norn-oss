use std::path::Path;

use syn::visit::{self, Visit};

use super::{fail, parse};
use crate::Violation;

mod preflight;
mod publication;
mod sources;

const V2_COMMIT: &str = "crates/norn-kernel/src/action_commit/v2_commit.rs";
const V2_REPLAY_CORE: &str = "crates/norn-kernel/src/action_commit/v2_replay_core.rs";
const V2_WITNESS: &str = "crates/norn-kernel/src/action_commit/v2_witness.rs";

const REQUIRED_IMPORTS: &[(&str, &[&str])] = &[
    ("ClaimDelta", &["norn_ir", "v2", "claims", "ClaimDelta"]),
    ("FactKey", &["crate", "cell_host", "FactKey"]),
    ("ActionCallRecord", &["super", "types", "ActionCallRecord"]),
    ("ClaimBinding", &["super", "types", "ClaimBinding"]),
    (
        "claim_delta_digest",
        &["super", "v2_claims", "claim_delta_digest"],
    ),
    ("CommitChecks", &["super", "v2_witness", "CommitChecks"]),
    ("certify", &["super", "v2_witness", "certify"]),
    ("with_snapshot", &["super", "v2_witness", "with_snapshot"]),
    ("CallIdentity", &["replay_core", "CallIdentity"]),
    ("ClaimDeltaShape", &["replay_core", "ClaimDeltaShape"]),
    ("ClaimDigest", &["replay_core", "ClaimDigest"]),
    ("ComputedDigest", &["replay_core", "ComputedDigest"]),
    ("StoredCall", &["replay_core", "StoredCall"]),
    ("TraceIdentity", &["replay_core", "TraceIdentity"]),
    ("V2ReplayDecision", &["replay_core", "V2ReplayDecision"]),
    ("claim_delta_bound", &["replay_core", "claim_delta_bound"]),
    ("decide_v2_replay", &["replay_core", "decide_v2_replay"]),
];

const CALL_IDENTITY_BODY: &str = r"{
        let FactKey { object_type, key } = &record.object;
        CallIdentity {
            action_id: record.action_id.as_str(),
            object_type: object_type.as_str(),
            object_key: key.as_str(),
            actor: record.actor.as_str(),
            rule_binding: record.attribution.rule_binding.as_deref(),
            trace: record.trace.as_ref().map(|trace| {
                let norn_ir::TraceContext {
                    trace_id,
                    intent_ref,
                    session_digest,
                } = trace;
                TraceIdentity {
                    trace_id: trace_id.as_str(),
                    intent_ref: intent_ref.as_deref(),
                    session_digest: session_digest
                        .as_ref()
                        .map(norn_ir::function::Digest::as_str),
                }
            }),
            claim_binding: match &record.claim_binding {
                ClaimBinding::Unclaimed => ClaimDigest::Unclaimed,
                ClaimBinding::Delta(digest) => ClaimDigest::Digest(digest.as_str()),
            },
        }
}";

const REPLAY_BODY: &str = r"{
    let bound = claim_delta_digest(self.plan.delta).ok();
    let computed = match &bound {
        Some(digest) => ComputedDigest::Digest(digest.as_str()),
        None => ComputedDigest::Unavailable,
    };
    let ClaimDelta {
        consume,
        produce,
        pin,
    } = self.plan.delta;
    let delta = ClaimDeltaShape {
        consume: consume.len(),
        produce: produce.len(),
        pin: pin.len(),
    };
    let call = call_identity(self.plan.record);
    if !claim_delta_bound(call.claim_binding, computed, delta) {
        return Err(V2Stop::DeltaDigestUnbound);
    }
    let digests;
    let stored = match self.plan.recorded {
        None => StoredCall::Empty,
        Some(recorded) => {
            let digest = |input| {
                norn_ir::canonical::canonical_json_exact_of(input)
                    .map(|bytes| {
                        norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes)
                    })
                    .map_err(|_error| V2Stop::ReplayMismatch)
            };
            digests = (digest(&recorded.input)?, digest(&self.plan.record.input)?);
            StoredCall::Present {
                record: recorded,
                identity: call_identity(recorded),
                payloads: (&digests.0, &digests.1),
            }
        }
    };
    match decide_v2_replay(&call, computed, delta, stored) {
        V2ReplayDecision::Fresh => Ok(()),
        V2ReplayDecision::Replayed(recorded) => {
            Err(V2Stop::Replayed(Box::new(recorded.clone())))
        }
        V2ReplayDecision::ReplayMismatch => Err(V2Stop::ReplayMismatch),
        V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),
    }
}";

const AUTHORIZE_BODY: &str = r"{
    (self.plan.authorize)(self.plan.record).map_err(V2Stop::Unauthorized)
}";

const CHECK_OUTCOME_BODY: &str = r"{
    if !plan.host.supports_v2_commit() {
        return Err(V2Stop::Unwired);
    }
    let mut checks = Checks {
        plan,
        declassify,
        outcome,
        labels: ClearedLabels::default(),
        fences: Vec::new(),
    };
    with_snapshot(|snap| certify(snap, &mut checks))
}";

fn only<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

fn same_block(block: &syn::Block, expected: &str) -> bool {
    syn::parse_str::<syn::Block>(expected).is_ok_and(|wanted| *block == wanted)
}

fn same_stmt(stmt: &syn::Stmt, expected: &str) -> bool {
    syn::parse_str::<syn::Stmt>(expected).is_ok_and(|wanted| *stmt == wanted)
}

fn single_segment_ident(path: &syn::Path, expected: &str) -> bool {
    path.leading_colon.is_none()
        && path.segments.len() == 1
        && path
            .segments
            .first()
            .is_some_and(|segment| segment.ident == expected)
}

fn ty_is_single_segment(ty: &syn::Type, expected: &str) -> bool {
    matches!(
        ty,
        syn::Type::Path(path)
            if path.qself.is_none() && single_segment_ident(&path.path, expected)
    )
}

fn params_match(sig: &syn::Signature, names: &[&str]) -> bool {
    let inputs = sig.inputs.iter();
    inputs.len() == names.len()
        && inputs.zip(names).all(|(arg, expected)| {
            matches!(
                arg,
                syn::FnArg::Typed(pat_type)
                    if matches!(
                        pat_type.pat.as_ref(),
                        syn::Pat::Ident(ident)
                            if ident.ident == *expected
                                && ident.mutability.is_none()
                                && ident.by_ref.is_none()
                                && ident.subpat.is_none()
                    )
            )
        })
}

fn witness_method_sig(sig: &syn::Signature, witness_ty: &str) -> bool {
    let mut inputs = sig.inputs.iter();
    let Some(syn::FnArg::Receiver(receiver)) = inputs.next() else {
        return false;
    };
    if receiver.reference.is_none() || receiver.mutability.is_none() {
        return false;
    }
    let Some(syn::FnArg::Typed(param)) = inputs.next() else {
        return false;
    };
    inputs.next().is_none() && ty_is_single_segment(&param.ty, witness_ty)
}

fn top_item_fn<'a>(file: &'a syn::File, name: &str, params: &[&str]) -> Option<&'a syn::ItemFn> {
    let function = only(file.items.iter().filter_map(|item| {
        let syn::Item::Fn(function) = item else {
            return None;
        };
        (function.sig.ident == name).then_some(function)
    }))?;
    params_match(&function.sig, params).then_some(function)
}

fn top_fn<'a>(file: &'a syn::File, name: &str, params: &[&str]) -> Option<&'a syn::Block> {
    top_item_fn(file, name, params).map(|function| function.block.as_ref())
}

fn item_name(item: &syn::Item) -> Option<&syn::Ident> {
    if let syn::Item::Const(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Enum(item) = item {
        Some(&item.ident)
    } else if let syn::Item::ExternCrate(item) = item {
        Some(item.rename.as_ref().map_or(&item.ident, |(_, name)| name))
    } else if let syn::Item::Fn(item) = item {
        Some(&item.sig.ident)
    } else if let syn::Item::Mod(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Static(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Struct(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Trait(item) = item {
        Some(&item.ident)
    } else if let syn::Item::TraitAlias(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Type(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Union(item) = item {
        Some(&item.ident)
    } else {
        None
    }
}

fn imports_shipped_module(file: &syn::File, name: &str, filename: &str) -> bool {
    only(file.items.iter().filter_map(|item| {
        let syn::Item::Mod(module) = item else {
            return None;
        };
        (module.ident == name).then_some(module)
    }))
    .is_some_and(|module| {
        module.content.is_none()
            && crate::production_ast::extract_path_attrs_raw(&module.attrs).is_ok_and(
                |(direct, conditional)| {
                    matches!(direct.as_slice(), [path] if path == filename)
                        && conditional.is_empty()
                },
            )
    })
}

fn required_imports(file: &syn::File, required: &[(&str, &[&str])]) -> bool {
    let mut bindings: Vec<(String, Vec<String>)> = Vec::new();
    for item in &file.items {
        if let syn::Item::Use(use_item) = item {
            crate::production_ast::imports(&use_item.tree, &mut Vec::new(), &mut |path, alias| {
                bindings.push((alias.to_owned(), path.to_vec()));
            });
        } else if let Some(ident) = item_name(item)
            && required.iter().any(|&(alias, _)| ident == alias)
        {
            return false;
        }
    }
    required.iter().all(|&(alias, expected)| {
        let mut matched = 0usize;
        for (bound, path) in &bindings {
            if bound.as_str() == alias {
                if !path.iter().map(String::as_str).eq(expected.iter().copied()) {
                    return false;
                }
                matched = matched.saturating_add(1);
            }
        }
        matched == 1
    })
}

fn commit_checks_method<'a>(
    file: &'a syn::File,
    name: &str,
    witness_ty: &str,
) -> Option<&'a syn::Block> {
    let impl_item = only(file.items.iter().filter_map(|item| {
        let syn::Item::Impl(item) = item else {
            return None;
        };
        let Some((None, trait_path, _)) = &item.trait_ else {
            return None;
        };
        (single_segment_ident(trait_path, "CommitChecks")
            && ty_is_single_segment(&item.self_ty, "Checks"))
        .then_some(item)
    }))?;
    let method = only(impl_item.items.iter().filter_map(|member| {
        let syn::ImplItem::Fn(method) = member else {
            return None;
        };
        (method.sig.ident == name).then_some(method)
    }))?;
    witness_method_sig(&method.sig, witness_ty).then_some(&method.block)
}

fn valid_v2_commit(file: &syn::File) -> bool {
    imports_shipped_module(file, "replay_core", "v2_replay_core.rs")
        && imports_shipped_module(file, "publication", "v2_publication.rs")
        && required_imports(file, REQUIRED_IMPORTS)
        && top_fn(file, "call_identity", &["record"])
            .is_some_and(|block| same_block(block, CALL_IDENTITY_BODY))
        && commit_checks_method(file, "replay", "Snap")
            .is_some_and(|block| same_block(block, REPLAY_BODY))
        && commit_checks_method(file, "authorize", "ReplayChecked")
            .is_some_and(|block| same_block(block, AUTHORIZE_BODY))
        && top_fn(file, "check_v2_commit", &["plan"]).is_some_and(|block| {
            same_block(
                block,
                "{ check_v2_commit_with_declassify(plan, &LabelSet::default()) }",
            )
        })
        && top_fn(
            file,
            "check_v2_commit_with_declassify",
            &["plan", "declassify"],
        )
        .is_some_and(|block| {
            same_block(
                block,
                "{ check_v2_commit_with_outcome(plan, declassify, None) }",
            )
        })
        && top_fn(
            file,
            "check_v2_commit_with_outcome",
            &["plan", "declassify", "outcome"],
        )
        .is_some_and(|block| same_block(block, CHECK_OUTCOME_BODY))
}

fn has_verus_spec(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let syn::Meta::List(list) = &attr.meta else {
            return false;
        };
        list.path.is_ident("cfg_attr")
            && matches!(
                list.tokens.clone().into_iter().next(),
                Some(proc_macro2::TokenTree::Ident(cfg)) if cfg == "verus_keep_ghost"
            )
            && crate::production_ast::parse_cfg_attr_metas(list)
                .is_ok_and(|metas| metas.iter().any(|meta| meta.path().is_ident("verus_spec")))
    })
}

fn contracted_fn(file: &syn::File, name: &str, params: &[&str]) -> bool {
    top_item_fn(file, name, params).is_some_and(|function| has_verus_spec(&function.attrs))
}

fn valid_replay_core(file: &syn::File) -> bool {
    contracted_fn(file, "claim_delta_bound", &["claimed", "computed", "delta"])
        && contracted_fn(
            file,
            "decide_v2_replay",
            &["call", "computed", "delta", "stored"],
        )
}

struct StageProbe {
    replay_calls: usize,
    authorize_calls: usize,
    later_stage_calls: usize,
    returns: usize,
}

impl StageProbe {
    fn new() -> Self {
        Self {
            replay_calls: 0,
            authorize_calls: 0,
            later_stage_calls: 0,
            returns: 0,
        }
    }

    fn record_stage(&mut self, ident: &syn::Ident) {
        if ident == "replay" {
            self.replay_calls = self.replay_calls.saturating_add(1);
        } else if ident == "authorize" {
            self.authorize_calls = self.authorize_calls.saturating_add(1);
        } else if ident == "clear_ifc"
            || ident == "verify_claims"
            || ident == "check_versions"
            || ident == "finalize"
        {
            self.later_stage_calls = self.later_stage_calls.saturating_add(1);
        }
    }
}

impl<'ast> Visit<'ast> for StageProbe {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        self.record_stage(&node.method);
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = node.func.as_ref()
            && let Some(segment) = path.path.segments.last()
        {
            self.record_stage(&segment.ident);
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_return(&mut self, node: &'ast syn::ExprReturn) {
        self.returns = self.returns.saturating_add(1);
        visit::visit_expr_return(self, node);
    }
}

fn valid_witness_ordering(file: &syn::File) -> bool {
    let Some(with_snapshot) = top_fn(file, "with_snapshot", &["body"]) else {
        return false;
    };
    if !same_block(with_snapshot, "{ body(Snap(PhantomData)) }") {
        return false;
    }
    let Some(certify) = top_fn(file, "certify", &["snap", "checks"]) else {
        return false;
    };
    let Some(replay_pos) = only(
        certify
            .stmts
            .iter()
            .enumerate()
            .filter_map(|(index, stmt)| same_stmt(stmt, "checks.replay(snap)?;").then_some(index)),
    ) else {
        return false;
    };
    let Some(authz_pos) = only(
        certify
            .stmts
            .iter()
            .enumerate()
            .filter_map(|(index, stmt)| {
                same_stmt(stmt, "checks.authorize(ReplayChecked(PhantomData))?;").then_some(index)
            }),
    ) else {
        return false;
    };
    if replay_pos >= authz_pos {
        return false;
    }
    let mut before_authz = StageProbe::new();
    for stmt in certify.stmts.iter().take(authz_pos) {
        before_authz.visit_stmt(stmt);
    }
    let mut total = StageProbe::new();
    total.visit_block(certify);
    sources::forwarded(file)
        && before_authz.replay_calls == 1
        && before_authz.authorize_calls == 0
        && before_authz.later_stage_calls == 0
        && before_authz.returns == 0
        && total.replay_calls == 1
        && total.authorize_calls == 1
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    preflight::check(root, findings)?;
    publication::check(root, findings)?;
    sources::check(root, findings)?;
    let commit = parse(root, V2_COMMIT)?;
    let core = parse(root, V2_REPLAY_CORE)?;
    let witness = parse(root, V2_WITNESS)?;
    if !valid_v2_commit(&commit) || !valid_replay_core(&core) {
        fail(
            findings,
            "v2 commit replay adapter",
            "v2 commit entrypoints must extract call identity, payload equality, claim binding, computed digest, and delta shape into v2_replay_core and return the stored recorded payload on replay",
        );
    }
    if !valid_witness_ordering(&witness) {
        fail(
            findings,
            "v2 commit replay ordering",
            "v2 commit certification must propagate replay verification before invoking authorization",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{valid_replay_core, valid_v2_commit, valid_witness_ordering};

    const V2_COMMIT_SOURCE: &str =
        include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_commit.rs");
    const V2_REPLAY_CORE_SOURCE: &str =
        include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_replay_core.rs");
    const V2_WITNESS_SOURCE: &str =
        include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_witness.rs");

    fn rejects(source: &str, cases: &[(&str, &str, &str)], check: fn(&syn::File) -> bool) {
        for &(name, old, new) in cases {
            let mutant = source.replacen(old, new, 1);
            assert_ne!(source, mutant, "{name}");
            assert!(!check(&parsed(&mutant)), "{name}");
        }
    }

    #[test]
    fn v2_commit_adapter_extracts_every_identity_and_trace_field() {
        assert!(valid_v2_commit(&parsed(V2_COMMIT_SOURCE)));
        let harmless = format!(
            "{V2_COMMIT_SOURCE}\nfn unrelated_helper() {{}}\n#[cfg(test)] fn replay() {{}}"
        );
        assert!(valid_v2_commit(&parsed(&harmless)));
        let renamed_witness = V2_COMMIT_SOURCE
            .replacen("_snap: Snap<'id>", "snap: Snap<'id>", 1)
            .replacen(
                "_replay: ReplayChecked<'id>",
                "replay: ReplayChecked<'id>",
                1,
            );
        assert_ne!(V2_COMMIT_SOURCE, renamed_witness);
        assert!(valid_v2_commit(&parsed(&renamed_witness)));
        rejects(
            V2_COMMIT_SOURCE,
            &[
                (
                    "drop action_id extraction",
                    "action_id: record.action_id.as_str(),",
                    "action_id: \"\",",
                ),
                (
                    "swap object_type extraction",
                    "object_type: object_type.as_str(),",
                    "object_type: key.as_str(),",
                ),
                (
                    "swap object_key extraction",
                    "object_key: key.as_str(),",
                    "object_key: object_type.as_str(),",
                ),
                (
                    "drop actor extraction",
                    "actor: record.actor.as_str(),",
                    "actor: record.action_id.as_str(),",
                ),
                (
                    "drop rule_binding extraction",
                    "rule_binding: record.attribution.rule_binding.as_deref(),",
                    "rule_binding: None,",
                ),
                (
                    "drop trace_id extraction",
                    "trace_id: trace_id.as_str(),",
                    "trace_id: \"\",",
                ),
                (
                    "drop intent_ref extraction",
                    "intent_ref: intent_ref.as_deref(),",
                    "intent_ref: None,",
                ),
                (
                    "drop session_digest extraction",
                    "session_digest: session_digest\n                    .as_ref()\n                    .map(norn_ir::function::Digest::as_str),",
                    "session_digest: None,",
                ),
                (
                    "compare call identity against itself",
                    "identity: call_identity(recorded),",
                    "identity: call_identity(self.plan.record),",
                ),
            ],
            valid_v2_commit,
        );
    }

    #[test]
    fn v2_commit_adapter_binds_missing_unclaimed_and_computed_digest() {
        rejects(
            V2_COMMIT_SOURCE,
            &[
                (
                    "treat unclaimed call as digest",
                    "ClaimBinding::Unclaimed => ClaimDigest::Unclaimed,",
                    "ClaimBinding::Unclaimed => ClaimDigest::Digest(\"\"),",
                ),
                (
                    "treat claimed delta as unclaimed",
                    "ClaimBinding::Delta(digest) => ClaimDigest::Digest(digest.as_str()),",
                    "ClaimBinding::Delta(_) => ClaimDigest::Unclaimed,",
                ),
                (
                    "drop computed delta digest",
                    "let bound = claim_delta_digest(self.plan.delta).ok();",
                    "let bound: Option<norn_ir::function::Digest> = None;",
                ),
                (
                    "discard present computed digest",
                    "Some(digest) => ComputedDigest::Digest(digest.as_str()),",
                    "Some(_) => ComputedDigest::Unavailable,",
                ),
                (
                    "fail open on missing computed digest",
                    "None => ComputedDigest::Unavailable,",
                    "None => ComputedDigest::Digest(\"\"),",
                ),
                (
                    "drop consume delta count",
                    "consume: consume.len(),",
                    "consume: 0,",
                ),
                (
                    "drop produce delta count",
                    "produce: produce.len(),",
                    "produce: 0,",
                ),
                ("drop pin delta count", "pin: pin.len(),", "pin: 0,"),
                (
                    "skip claim_delta_bound precheck",
                    "if !claim_delta_bound(call.claim_binding, computed, delta) {",
                    "if false {",
                ),
                (
                    "accept unbound digest from decision",
                    "V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),",
                    "V2ReplayDecision::DeltaDigestUnbound => Ok(()),",
                ),
            ],
            valid_v2_commit,
        );
    }

    #[test]
    fn v2_commit_replay_returns_stored_payload_and_uses_shipped_core() {
        assert!(valid_replay_core(&parsed(V2_REPLAY_CORE_SOURCE)));
        let harmless_core = format!("{V2_REPLAY_CORE_SOURCE}\nfn unrelated_helper() {{}}");
        assert!(valid_replay_core(&parsed(&harmless_core)));
        rejects(
            V2_COMMIT_SOURCE,
            &[
                (
                    "store incoming record instead of recorded",
                    "record: recorded,",
                    "record: self.plan.record,",
                ),
                (
                    "skip input payload equality",
                    "payloads: (&digests.0, &digests.1),",
                    "payloads: (&digests.1, &digests.1),",
                ),
                (
                    "self-compare input payload",
                    "payloads: (&digests.0, &digests.1),",
                    "payloads: (&digests.0, &digests.0),",
                ),
                (
                    "compare effective_input instead of input",
                    "digest(&recorded.input)?",
                    "digest(&recorded.effective_input)?",
                ),
                (
                    "return incoming record on replay",
                    "Err(V2Stop::Replayed(Box::new(recorded.clone())))",
                    "Err(V2Stop::Replayed(Box::new(self.plan.record.clone())))",
                ),
                (
                    "allow replayed call to commit again",
                    "V2ReplayDecision::Replayed(recorded) => {\n                Err(V2Stop::Replayed(Box::new(recorded.clone())))\n            }",
                    "V2ReplayDecision::Replayed(_) => Ok(()),",
                ),
                (
                    "allow mismatched replay to commit",
                    "V2ReplayDecision::ReplayMismatch => Err(V2Stop::ReplayMismatch),",
                    "V2ReplayDecision::ReplayMismatch => Ok(()),",
                ),
                (
                    "redirect publication module path",
                    "#[path = \"v2_publication.rs\"]",
                    "#[path = \"other.rs\"]",
                ),
                (
                    "redirect replay_core module path",
                    "#[path = \"v2_replay_core.rs\"]",
                    "#[path = \"other.rs\"]",
                ),
                (
                    "replace replay_core with inline module",
                    "#[path = \"v2_replay_core.rs\"]\nmod replay_core;",
                    "mod replay_core {}",
                ),
                (
                    "shadow decide_v2_replay import",
                    "    V2ReplayDecision, claim_delta_bound, decide_v2_replay,",
                    "    V2ReplayDecision, claim_delta_bound,",
                ),
            ],
            valid_v2_commit,
        );
        rejects(
            V2_REPLAY_CORE_SOURCE,
            &[
                (
                    "drop verus_spec from decide_v2_replay",
                    "#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures\n    result == decide_replay_spec(*call, computed, delta, stored),\n))]",
                    "",
                ),
                (
                    "drop verus_spec from claim_delta_bound",
                    "#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures\n    result == delta_bound_spec(claimed, computed, delta),\n))]",
                    "",
                ),
                (
                    "swap decide_v2_replay params",
                    "pub(crate) fn decide_v2_replay<R>(\n    call: &CallIdentity<'_>,\n    computed: ComputedDigest<'_>,\n    delta: ClaimDeltaShape,\n    stored: StoredCall<'_, R>,",
                    "pub(crate) fn decide_v2_replay<R>(\n    stored: StoredCall<'_, R>,\n    computed: ComputedDigest<'_>,\n    delta: ClaimDeltaShape,\n    call: &CallIdentity<'_>,",
                ),
            ],
            valid_replay_core,
        );
    }

    #[test]
    fn replay_runs_before_authorization_in_v2_commit_certification() {
        assert!(valid_witness_ordering(&parsed(V2_WITNESS_SOURCE)));
        let staged_witness = V2_WITNESS_SOURCE.replacen(
            "checks.replay(snap)?;",
            "checks.replay(snap)?;\n    let _stage = 0;",
            1,
        );
        assert_ne!(V2_WITNESS_SOURCE, staged_witness);
        assert!(valid_witness_ordering(&parsed(&staged_witness)));
        let decoy_witness = format!("{V2_WITNESS_SOURCE}\n#[cfg(test)] fn certify() {{}}");
        assert!(valid_witness_ordering(&parsed(&decoy_witness)));
        rejects(
            V2_COMMIT_SOURCE,
            &[
                (
                    "authorize before certify in entrypoint",
                    "with_snapshot(|snap| certify(snap, &mut checks))",
                    "(plan.authorize)(plan.record).map_err(V2Stop::Unauthorized)?;\n    with_snapshot(|snap| certify(snap, &mut checks))",
                ),
                (
                    "bypass declassify entrypoint chain",
                    "check_v2_commit_with_declassify(plan, &LabelSet::default())",
                    "Err(V2Stop::Unwired)",
                ),
                (
                    "weaken authorize witness type",
                    "fn authorize(&mut self, _replay: ReplayChecked<'id>)",
                    "fn authorize(&mut self, _replay: Snap<'id>)",
                ),
                (
                    "skip authorize callback",
                    "(self.plan.authorize)(self.plan.record).map_err(V2Stop::Unauthorized)",
                    "Ok(())",
                ),
            ],
            valid_v2_commit,
        );
        rejects(
            V2_WITNESS_SOURCE,
            &[
                (
                    "skip publication at the witness",
                    "self.publication.check(commit, version)",
                    "Ok(())",
                ),
                (
                    "authorize before replay",
                    "checks.replay(snap)?;\n    checks.authorize(ReplayChecked(PhantomData))?;",
                    "checks.authorize(ReplayChecked(PhantomData))?;\n    checks.replay(snap)?;",
                ),
                (
                    "drop replay error propagation",
                    "checks.replay(snap)?;",
                    "let _ = checks.replay(snap);",
                ),
                ("delete replay stage", "checks.replay(snap)?;", ""),
                (
                    "make replay conditional",
                    "checks.replay(snap)?;",
                    "if false { checks.replay(snap)?; }",
                ),
                (
                    "early return before replay",
                    "checks.replay(snap)?;",
                    "if false { return Err(unreachable!()); }\n    checks.replay(snap)?;",
                ),
                (
                    "extra authorize before replay",
                    "checks.replay(snap)?;",
                    "checks.authorize(ReplayChecked(PhantomData))?;\n    checks.replay(snap)?;",
                ),
                (
                    "bypass with_snapshot body",
                    "body(Snap(PhantomData))",
                    "unreachable!()",
                ),
            ],
            valid_witness_ordering,
        );
    }
}
