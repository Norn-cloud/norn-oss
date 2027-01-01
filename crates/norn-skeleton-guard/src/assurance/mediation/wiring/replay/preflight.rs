use std::path::Path;

use syn::visit::Visit;

use super::super::{Calls, body, fail, has_call, is_ident, parse};
use super::{imports_shipped_module, required_imports, same_block, sources, top_fn};
use crate::Violation;

const RESOLVE: &str = "crates/norn-kernel/src/action_commit/resolve.rs";
const V2_EXEC: &str = "crates/norn-kernel/src/action_commit/v2_exec.rs";

const IMPORTS: &[(&str, &[&str])] = &[
    (
        "CallRequest",
        &["super", "super", "v2_commit", "replay_core", "CallRequest"],
    ),
    (
        "GeneratedCall",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "GeneratedCall",
        ],
    ),
    (
        "NamedCall",
        &["super", "super", "v2_commit", "replay_core", "NamedCall"],
    ),
    (
        "ReplaySlot",
        &["super", "super", "v2_commit", "replay_core", "ReplaySlot"],
    ),
    (
        "StoredCall",
        &["super", "super", "v2_commit", "replay_core", "StoredCall"],
    ),
    (
        "V2ReplayDecision",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "V2ReplayDecision",
        ],
    ),
    (
        "classify_replay_slot",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "classify_replay_slot",
        ],
    ),
    (
        "decide_v2_replay",
        &[
            "super",
            "super",
            "v2_commit",
            "replay_core",
            "decide_v2_replay",
        ],
    ),
    ("V2Stop", &["super", "super", "v2_commit", "V2Stop"]),
    (
        "call_identity",
        &["super", "super", "v2_commit", "call_identity"],
    ),
    (
        "delta_claim",
        &["super", "super", "v2_commit", "delta_claim"],
    ),
    (
        "trace_identity",
        &["super", "super", "v2_commit", "trace_identity"],
    ),
    (
        "claim_delta_digest",
        &["super", "super", "v2_claims", "claim_delta_digest"],
    ),
    (
        "ActionCallRecord",
        &["super", "super", "types", "ActionCallRecord"],
    ),
    (
        "ACTION_CALL_TYPE",
        &["super", "super", "types", "ACTION_CALL_TYPE"],
    ),
    ("FactVersion", &["crate", "cell_host", "FactVersion"]),
];

const FUNCTIONS: &[(&str, &[&str], &str)] = &[
    (
        "recorded_call",
        &["state"],
        r"{
    match classify_replay_slot(state.version.0, state.exists()) {
        ReplaySlot::Empty => Recorded::Empty,
        ReplaySlot::Unreadable => Recorded::Unreadable,
        ReplaySlot::Present => state
            .values
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .map_or(Recorded::Unreadable, |record| {
                Recorded::Record(Box::new(record))
            }),
    }
}",
    ),
    (
        "exact_text",
        &["input"],
        r"{
    let bytes = norn_ir::canonical::canonical_json_exact_of(input).ok()?;
    String::from_utf8(bytes).ok()
}",
    ),
    (
        "earlier_form",
        &["recorded", "delta", "as_named"],
        r"{
    if !recorded.exists() || as_named == delta {
        return Ok(None);
    }
    claim_delta_digest(as_named).map(Some)
}",
    ),
    (
        "decide",
        &["state", "asked"],
        r"{
    let recorded = recorded_call(state);
    let texts;
    let stored = match &recorded {
        Recorded::Empty => StoredCall::Empty,
        Recorded::Unreadable => StoredCall::Unreadable,
        Recorded::Record(record) => {
            texts = (exact_text(&record.input), exact_text(asked.input()));
            match &texts {
                (Some(kept), Some(incoming)) => StoredCall::Present {
                    record: record.as_ref(),
                    identity: call_identity(record),
                    effect_kind: record.effect_kind(),
                    payloads: (kept, incoming),
                },
                (None, _) | (_, None) => StoredCall::Unreadable,
            }
        }
    };
    let digest;
    let request = match *asked {
        Asked::Named {
            record,
            delta,
            earlier,
        } => {
            digest = claim_delta_digest(delta).ok();
            let (computed, delta) = delta_claim(delta, digest.as_ref());
            CallRequest::Named(NamedCall {
                identity: call_identity(record),
                computed,
                delta,
                earlier: earlier.map(norn_ir::function::Digest::as_str),
            })
        }
        Asked::Generated {
            action_id,
            trigger_type,
            fixed_trigger,
            actor,
            trace,
            ..
        } => CallRequest::Generated(GeneratedCall {
            action_id,
            object_type: trigger_type.as_str(),
            fixed_object: fixed_trigger.map(|key| (key.object_type.as_str(), key.key.as_str())),
            actor,
            trace: trace.map(trace_identity),
        }),
    };
    match decide_v2_replay(&request, stored) {
        V2ReplayDecision::Fresh => V2ReplayDecision::Fresh,
        V2ReplayDecision::Replayed(record) => V2ReplayDecision::Replayed(record.clone()),
        V2ReplayDecision::ReplayMismatch => V2ReplayDecision::ReplayMismatch,
        V2ReplayDecision::DeltaDigestUnbound => V2ReplayDecision::DeltaDigestUnbound,
    }
}",
    ),
];

const METHODS: &[(&str, &str, &str, &str)] = &[
    (
        "CallSlot",
        "of",
        "action_id: &str, idempotency_key: &str",
        r#"{
    Self {
        action_id: action_id.to_owned(),
        key: FactKey::new(ACTION_CALL_TYPE, format!("{action_id}/{idempotency_key}")),
    }
}"#,
    ),
    (
        "CallSlot",
        "read",
        "&self, attempt: Attempt<'id>, host: &H",
        r"{
    let state = host.load(&self.key).map_err(V2Stop::Host)?;
    if matches!(recorded_call(&state), Recorded::Unreadable) {
        return Err(V2Stop::ReplayMismatch);
    }
    Ok(ReadSlot {
        slot: self,
        state,
        attempt,
    })
}",
    ),
    (
        "ReadSlot",
        "resolve",
        "self, host: &H, record: &ActionCallRecord, delta: &ClaimDelta, as_named: &ClaimDelta",
        r"{
    if !host.supports_v2_commit() {
        return Err(V2Stop::Unwired);
    }
    let older =
        earlier_form(&self.state, delta, as_named).map_err(|_err| V2Stop::DeltaDigestUnbound)?;
    let asked = Asked::Named {
        record,
        delta,
        earlier: older.as_ref(),
    };
    match decide(&self.state, &asked) {
        V2ReplayDecision::Fresh => Ok(self.slot.vacant(self.attempt, Form::Named)),
        V2ReplayDecision::Replayed(_) => Err(V2Stop::Replayed),
        V2ReplayDecision::ReplayMismatch => Err(V2Stop::ReplayMismatch),
        V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),
    }
}",
    ),
    (
        "VacantSlot",
        "first_write",
        "&self, record: &ActionCallRecord",
        r"{
    FactWrite {
        key: self.slot.key.clone(),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: record.to_values(),
        },
    }
}",
    ),
];

fn same_expr(expr: &syn::Expr, expected: &str) -> bool {
    syn::parse_str::<syn::Expr>(expected).is_ok_and(|wanted| expr == &wanted)
}

fn try_base(expr: &syn::Expr) -> Option<&syn::Expr> {
    if let syn::Expr::Try(t) = expr {
        if let syn::Expr::MethodCall(c) = t.expr.as_ref()
            && c.method == "map_err"
        {
            return Some(c.receiver.as_ref());
        }
        return Some(t.expr.as_ref());
    }
    None
}

fn try_expr(expr: &syn::Expr, expected: &str) -> bool {
    try_base(expr).is_some_and(|base| same_expr(base, expected))
}

fn imports_ok(file: &syn::File, req: &[&str]) -> bool {
    let mut found = Vec::new();
    for item in &file.items {
        if let syn::Item::Use(u) = item {
            crate::production_ast::imports(&u.tree, &mut Vec::new(), &mut |p, a| {
                found.push((a.to_owned(), p.join("::")));
            });
        } else if req.iter().filter_map(|p| p.rsplit("::").next()).any(|a| {
            matches!(item, syn::Item::Fn(f) if f.sig.ident == a)
                || matches!(item, syn::Item::Const(c) if c.ident == a)
                || matches!(item, syn::Item::Struct(s) if s.ident == a)
                || matches!(item, syn::Item::Type(t) if t.ident == a)
        }) {
            return false;
        }
    }
    req.iter().all(|&e| {
        e.rsplit("::").next().is_some_and(|a| {
            let mut hits = found.iter().filter(|(n, _)| n.as_str() == a);
            hits.next().is_some_and(|(_, p)| p.as_str() == e) && hits.next().is_none()
        })
    })
}

fn local(block: &syn::Block, name: &str, ok: impl FnOnce(&syn::Expr) -> bool) -> Option<usize> {
    let mut hit = None;
    for (i, s) in block.stmts.iter().enumerate() {
        if let syn::Stmt::Local(l) = s {
            let pat = if let syn::Pat::Type(t) = &l.pat {
                t.pat.as_ref()
            } else {
                &l.pat
            };
            if let syn::Pat::Ident(id) = pat
                && id.ident == name
            {
                let init = l.init.as_ref().filter(|x| x.diverge.is_none())?;
                let plain = matches!((&id.mutability, &id.by_ref, &id.subpat), (None, None, None));
                if !plain || hit.replace((i, init.expr.as_ref())).is_some() {
                    return None;
                }
            }
        }
    }
    hit.filter(|&(_, e)| ok(e)).map(|(i, _)| i)
}

fn local_try(block: &syn::Block, name: &str, expected: &str) -> Option<usize> {
    local(block, name, |e| try_expr(e, expected))
}

fn check_decide(file: &syn::File) -> Option<()> {
    let imports = [
        "norn_kernel::action_commit::v2_commit::V2CommitPlan",
        "norn_kernel::action_commit::v2_commit::check_v2_commit_with_declassify",
        "norn_kernel::action_commit::v2_exec::resolve::CallSlot",
    ];
    let run = imports_ok(file, &imports)
        .then(|| body(file, "run"))
        .flatten()?;
    let record_pos = local(run, "record", |_| true)?;
    let authz = local(
        run,
        "authorize",
        |e| matches!(e, syn::Expr::Closure(c) if matches!(c.body.as_ref(), syn::Expr::Block(b) if has_call(&b.block, "authorize")) || matches!(c.body.as_ref(), syn::Expr::MethodCall(m) if m.method == "authorize")),
    )?;
    let mut gate_iter = run.stmts.iter().enumerate().filter_map(|(i, s)| {
        matches!(s, syn::Stmt::Expr(e, Some(_)) if try_expr(e, "authorize(&record)")).then_some(i)
    });
    let gate = gate_iter.next().filter(|_| gate_iter.next().is_none())?;
    let key = local(run, "call_slot", |e| {
        same_expr(e, "CallSlot::of(&msg.action_id, &msg.idempotency_key)")
    })?;
    let load = local_try(run, "read_slot", "call_slot.read(attempt, ctx.host)")?;
    let slot = local_try(
        run,
        "slot",
        "read_slot.resolve(ctx.host, &record, &delta, &as_named)",
    )?;
    let plan = local(
        run,
        "plan",
        |e| matches!(e, syn::Expr::Struct(p) if p.qself.is_none() && p.path.is_ident("V2CommitPlan") && [("host", "ctx.host"), ("slot", "&slot"), ("record", "&record"), ("authorize", "&authorize")].into_iter().all(|(f, v)| p.fields.iter().any(|x| matches!(&x.member, syn::Member::Named(id) if id == f) && same_expr(&x.expr, v)))),
    )?;
    let commit = run.stmts.iter().position(|s| {
        matches!(s, syn::Stmt::Expr(e, Some(_)) if try_base(e).is_some_and(|x| matches!(x, syn::Expr::Call(c) if is_ident(&c.func, "check_v2_commit_with_declassify") && c.args.first().is_some_and(|a| same_expr(a, "&plan")))))
    })?;
    let withheld = run.stmts.iter().position(|s| {
        matches!(s, syn::Stmt::Expr(syn::Expr::If(i), _) if same_expr(&i.cond, "(ctx.withheld)(call_slot.key())") && i.else_branch.is_none() && matches!(i.then_branch.stmts.as_slice(), [syn::Stmt::Expr(syn::Expr::Return(_), _)]))
    })?;
    let ord = record_pos < gate && authz < gate && gate < withheld && key < withheld;
    let early = ["load", "read", "resolve", "check_v2_commit_with_declassify"]
        .into_iter()
        .any(|wanted| {
            let mut calls = Calls { wanted, found: 0 };
            for statement in run.stmts.iter().take(withheld) {
                calls.visit_stmt(statement);
            }
            calls.found > 0
        });
    (ord && [withheld, load, slot, plan, commit].is_sorted_by(|a, b| a < b) && !early).then_some(())
}

fn valid_resolver(file: &syn::File) -> bool {
    required_imports(file, IMPORTS)
        && FUNCTIONS.iter().all(|&(name, params, body)| {
            top_fn(file, name, params).is_some_and(|block| same_block(block, body))
        })
        && METHODS.iter().all(|&(owner, name, params, body)| {
            sources::method(file, owner, None, name, params)
                .is_some_and(|block| same_block(block, body))
        })
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let decide_msg = "decide::run must authorize before reading the slot of the action id and idempotency key, leave a record with cleared fields to the server before it is read, and resolve the slot before the plan is checked";
    if check_decide(&parse(root, "crates/norn-cell-wasm/src/decide.rs")?).is_none() {
        fail(findings, "wasm replay preflight", decide_msg);
    }
    if !imports_shipped_module(&parse(root, V2_EXEC)?, "resolve", "resolve.rs")
        || !valid_resolver(&parse(root, RESOLVE)?)
    {
        fail(
            findings,
            "v2 call resolver",
            "resolve.rs must classify the slot, extract the stored and the incoming identity, input text and effect kind into v2_replay_core, map every decision without failing open, and publish only into a slot that was never used",
        );
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn guards_wasm_replay_preflight_order_and_fields() {
    let parsed = super::super::parsed;
    let decide = include_str!("../../../../../../../crates/norn-cell-wasm/src/decide.rs");
    let ok_d: fn(&syn::File) -> bool = |f| check_decide(f).is_some();
    assert!(ok_d(&parsed(decide)));
    let auth = "authorize(&record).map_err(unauthorized)?;";
    let load = "let read_slot = call_slot.read(attempt, ctx.host).map_err(slot_refusal)?;";
    let swap = decide
        .replacen(auth, "", 1)
        .replacen(load, &format!("{load}\n    {auth}"), 1);
    assert!(swap != decide && !ok_d(&parsed(&swap)));
    let peek = decide.replacen(
        auth,
        &format!("{auth}\n    ctx.host.load(&record.object);"),
        1,
    );
    assert!(peek != decide && !ok_d(&parsed(&peek)));
    let gap = "if (ctx.withheld)";
    let late = decide
        .replacen(load, "", 1)
        .replacen(gap, &format!("{load}\n    {gap}"), 1);
    assert!(late != decide && !ok_d(&parsed(&late)));
    let bad = |source: &str, old: &str, new: &str, f: fn(&syn::File) -> bool| {
        let mutated = source.replacen(old, new, 1);
        assert!(mutated != source && !f(&parsed(&mutated)), "{old}");
    };
    for (old, new) in [
        ("&msg.idempotency_key)", "&record.turn)"),
        (
            "resolve(ctx.host, &record, &delta, &as_named)",
            "resolve(ctx.host, &other, &delta, &as_named)",
        ),
        (
            "resolve(ctx.host, &record, &delta, &as_named)",
            "resolve(ctx.host, &record, &delta, &delta)",
        ),
        ("slot: &slot,", "slot: &other,"),
        (
            "(ctx.withheld)(call_slot.key())",
            "(ctx.withheld)(&record.object)",
        ),
        (
            "return Err(Box::new(only_the_server_decides(&msg.action_id)));",
            "",
        ),
    ] {
        bad(decide, old, new, ok_d);
    }
}

#[cfg(test)]
#[test]
fn guards_the_resolver_adapter() {
    let parsed = super::super::parsed;
    let source =
        include_str!("../../../../../../../crates/norn-kernel/src/action_commit/resolve.rs");
    assert!(valid_resolver(&parsed(source)));
    for (old, new) in [
        (
            "identity: call_identity(record),\n                    effect_kind",
            "identity: other,\n                    effect_kind",
        ),
        ("effect_kind: record.effect_kind(),", "effect_kind: None,"),
        ("payloads: (kept, incoming),", "payloads: (kept, kept),"),
        (
            "payloads: (kept, incoming),",
            "payloads: (incoming, incoming),",
        ),
        (
            "exact_text(&record.input), exact_text(asked.input())",
            "exact_text(&record.input), exact_text(&record.input)",
        ),
        (
            "(None, _) | (_, None) => StoredCall::Unreadable",
            "(None, _) | (_, None) => StoredCall::Empty",
        ),
        (
            "Recorded::Unreadable => StoredCall::Unreadable",
            "Recorded::Unreadable => StoredCall::Empty",
        ),
        ("digest = claim_delta_digest(delta).ok();", "digest = None;"),
        (
            "earlier: earlier.map(norn_ir::function::Digest::as_str),",
            "earlier: None,",
        ),
        ("earlier: older.as_ref(),", "earlier: None,"),
        ("|| as_named == delta", "|| as_named != delta"),
        (
            "fixed_object: fixed_trigger.map(|key| (key.object_type.as_str(), key.key.as_str())),",
            "fixed_object: None,",
        ),
        ("trace: trace.map(trace_identity),", "trace: None,"),
        (
            "V2ReplayDecision::ReplayMismatch => V2ReplayDecision::ReplayMismatch,",
            "V2ReplayDecision::ReplayMismatch => V2ReplayDecision::Fresh,",
        ),
        (
            "V2ReplayDecision::DeltaDigestUnbound => Err(V2Stop::DeltaDigestUnbound),",
            "V2ReplayDecision::DeltaDigestUnbound => Ok(self.slot.vacant(self.attempt, Form::Named)),",
        ),
        (
            "ReplaySlot::Unreadable => Recorded::Unreadable",
            "ReplaySlot::Unreadable => Recorded::Empty",
        ),
        (
            "map_or(Recorded::Unreadable, |record|",
            "map_or(Recorded::Empty, |record|",
        ),
        (
            "classify_replay_slot(state.version.0, state.exists())",
            "classify_replay_slot(0, false)",
        ),
        ("canonical_json_exact_of(input)", "canonical_json_of(input)"),
        (
            "expected: FactVersion::ABSENT,",
            "expected: FactVersion(1),",
        ),
        (
            "format!(\"{action_id}/{idempotency_key}\")",
            "format!(\"{action_id}/\")",
        ),
    ] {
        let mutant = source.replacen(old, new, 1);
        assert!(
            mutant != source && !valid_resolver(&parsed(&mutant)),
            "{old}"
        );
    }
}
