use std::path::Path;

use syn::parse::Parser;
use syn::visit::Visit;

use super::super::{Calls, body, fail, has_call, is_ident, parse};
use crate::Violation;

fn same_expr(expr: &syn::Expr, expected: &str) -> bool {
    syn::parse_str::<syn::Expr>(expected).is_ok_and(|wanted| expr == &wanted)
}

fn tail_eq(path: &syn::Path, parent: &str, leaf: &str) -> bool {
    let mut rev = path.segments.iter().rev();
    rev.next().is_some_and(|s| s.ident == leaf) && rev.next().is_some_and(|s| s.ident == parent)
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
        "norn_kernel::ACTION_CALL_TYPE",
        "norn_kernel::action_commit::v2_commit::V2CommitPlan",
        "norn_kernel::action_commit::v2_commit::check_v2_commit_with_declassify",
        "norn_kernel::action_commit::v2_commit::decode_v2_replay_slot",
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
    let key = local(
        run,
        "record_key",
        |e| matches!(e, syn::Expr::Call(c) if same_expr(&c.func, "FactKey::new") && c.args.len() == 2 && c.args.first().is_some_and(|a| is_ident(a, "ACTION_CALL_TYPE")) && c.args.iter().nth(1).is_some_and(|a| same_expr(a, r#"format!("{}/{}", msg.action_id, msg.idempotency_key)"#))),
    )?;
    let load = local_try(run, "recorded_state", "ctx.host.load(&record_key)")?;
    let slot = local_try(run, "recorded", "decode_v2_replay_slot(&recorded_state)")?;
    let plan = local(
        run,
        "plan",
        |e| matches!(e, syn::Expr::Struct(p) if p.qself.is_none() && p.path.is_ident("V2CommitPlan") && [("host", "ctx.host"), ("idempotency_key", "&msg.idempotency_key"), ("recorded", "recorded.as_ref()"), ("record", "&record"), ("authorize", "&authorize")].into_iter().all(|(f, v)| p.fields.iter().any(|x| matches!(&x.member, syn::Member::Named(id) if id == f) && same_expr(&x.expr, v)))),
    )?;
    let commit = local(run, "admitted", |e| {
        try_base(e).is_some_and(|x| matches!(x, syn::Expr::Call(c) if is_ident(&c.func, "check_v2_commit_with_declassify") && c.args.first().is_some_and(|a| same_expr(a, "&plan"))))
    })?;
    let writes = local(run, "writes", |e| {
        try_base(e).is_some_and(|x| matches!(x, syn::Expr::Call(c) if is_ident(&c.func, "build_writes") && c.args.iter().nth(1).is_some_and(|a| is_ident(a, "record")) && c.args.iter().nth(3).is_some_and(|a| same_expr(a, "(record_key, FactVersion::ABSENT)"))))
    })?;
    let ord = record_pos < gate && authz < gate && gate < load && key < load;
    let early = [
        "load",
        "decode_v2_replay_slot",
        "check_v2_commit_with_declassify",
    ]
    .into_iter()
    .any(|wanted| {
        let mut calls = Calls { wanted, found: 0 };
        for statement in run.stmts.iter().take(gate) {
            calls.visit_stmt(statement);
        }
        calls.found > 0
    });
    (ord && [load, slot, plan, commit, writes].is_sorted_by(|a, b| a < b) && !early).then_some(())
}

fn match_arms<'a>(
    file: &'a syn::File,
    name: &'static str,
    scrutinee: &str,
) -> Option<&'a [syn::Arm]> {
    let [syn::Stmt::Expr(syn::Expr::Match(m), None)] = body(file, name)?.stmts.as_slice() else {
        return None;
    };
    (same_expr(&m.expr, scrutinee) && m.arms.len() == 3 && m.arms.iter().all(|a| a.guard.is_none()))
        .then_some(m.arms.as_slice())
}

fn path_arm(arms: &[syn::Arm], parent: &str, leaf: &str, expected: &str) -> bool {
    arms.iter().any(|a| {
        matches!(&a.pat, syn::Pat::Path(p) if p.qself.is_none() && tail_eq(&p.path, parent, leaf))
            && same_expr(&a.body, expected)
    })
}

fn valid_decoder(file: &syn::File) -> bool {
    match_arms(file, "decode_v2_replay_slot", "super::recorded_call(state)").is_some_and(|arms| {
        path_arm(arms, "Recorded", "Empty", "Ok(None)")
            && arms.iter().any(|a| matches!(&a.pat, syn::Pat::TupleStruct(p) if p.qself.is_none() && tail_eq(&p.path, "Recorded", "Record") && p.elems.len() == 1 && matches!(p.elems.first(), Some(syn::Pat::Ident(b)) if same_expr(&a.body, &format!("Ok(Some({}))", b.ident)))))
            && path_arm(arms, "Recorded", "Unreadable", "Err(V2Stop::ReplayMismatch)")
    })
}

fn valid_recorded(file: &syn::File) -> bool {
    let call = "classify_replay_slot(state.version.0, state.exists())";
    let present = "state.values.as_ref().and_then(ActionCallRecord::from_values).map_or(Recorded::Unreadable, Recorded::Record)";
    imports_ok(file, &["crate::replay_decision::classify_replay_slot"])
        && match_arms(file, "recorded_call", call).is_some_and(|arms| {
            path_arm(arms, "ReplaySlot", "Empty", "Recorded::Empty")
                && path_arm(arms, "ReplaySlot", "Unreadable", "Recorded::Unreadable")
                && path_arm(arms, "ReplaySlot", "Present", present)
        })
}

fn valid_classifier(file: &syn::File) -> bool {
    let pat = |p: &syn::Pat, s| syn::Pat::parse_multi.parse_str(s).is_ok_and(|w| *p == w);
    match_arms(file, "classify_replay_slot", "(version, has_values)").is_some_and(|arms| {
        [
            ("(0, false)", "ReplaySlot::Empty"),
            ("(0, true) | (_, false)", "ReplaySlot::Unreadable"),
            ("(_, true)", "ReplaySlot::Present"),
        ]
        .into_iter()
        .zip(arms)
        .all(|((p, out), a)| pat(&a.pat, p) && same_expr(&a.body, out))
    })
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let decide_msg = "decide::run must authorize before loading ACTION_CALL_TYPE action/idempotency_key, decode via decode_v2_replay_slot into V2CommitPlan::recorded, and write fresh records as FactVersion::ABSENT";
    if check_decide(&parse(root, "crates/norn-cell-wasm/src/decide.rs")?).is_none() {
        fail(findings, "wasm replay preflight", decide_msg);
    }
    let commit = parse(root, "crates/norn-kernel/src/action_commit/v2_commit.rs")?;
    let action = parse(root, "crates/norn-kernel/src/action_commit/mod.rs")?;
    let decision = parse(root, "crates/norn-kernel/src/replay_decision.rs")?;
    let classifier_message = "decode_v2_replay_slot must delegate to super::recorded_call and classify_replay_slot without failing open";
    if !valid_decoder(&commit) || !valid_recorded(&action) || !valid_classifier(&decision) {
        fail(findings, "v2 replay slot decoding", classifier_message);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn guards_wasm_replay_preflight_order_fields_and_decoder() {
    let parsed = super::super::parsed;
    let decide = include_str!("../../../../../../../crates/norn-cell-wasm/src/decide.rs");
    let decoder =
        include_str!("../../../../../../../crates/norn-kernel/src/action_commit/v2_commit.rs");
    let admission =
        include_str!("../../../../../../../crates/norn-kernel/src/action_commit/mod.rs");
    let classifier = include_str!("../../../../../../../crates/norn-kernel/src/replay_decision.rs");
    let ok_d: fn(&syn::File) -> bool = |f| check_decide(f).is_some();
    let ok = ok_d(&parsed(decide))
        && valid_decoder(&parsed(decoder))
        && valid_recorded(&parsed(admission));
    assert!(ok && valid_classifier(&parsed(classifier)));
    let auth = "authorize(&record).map_err(unauthorized)?;";
    let load = "let recorded_state = ctx.host.load(&record_key).map_err(|_error| internal())?;";
    let swap = decide
        .replacen(auth, "", 1)
        .replacen(load, &format!("{load}\n    {auth}"), 1);
    assert!(swap != decide && !ok_d(&parsed(&swap)));
    let bad = |source: &str, old: &str, new: &str, f: fn(&syn::File) -> bool| {
        let mutated = source.replacen(old, new, 1);
        assert!(mutated != source && !f(&parsed(&mutated)), "{old}");
    };
    bad(decide, "decode_v2_replay_slot(", "other(", ok_d);
    bad(
        decide,
        "idempotency_key: &msg.idempotency_key,",
        "idempotency_key: &record.turn,",
        ok_d,
    );
    bad(
        decide,
        "recorded: recorded.as_ref(),",
        "recorded: None,",
        ok_d,
    );
    bad(
        decide,
        "FactVersion::ABSENT",
        "recorded_state.version",
        ok_d,
    );
    bad(decoder, "super::recorded_call", "other", valid_decoder);
    let cls = "match classify_replay_slot(state.version.0, state.exists())";
    bad(admission, cls, "match ReplaySlot::Empty", valid_recorded);
    let unreadable = "=> ReplaySlot::Unreadable,";
    bad(
        classifier,
        unreadable,
        "=> ReplaySlot::Empty,",
        valid_classifier,
    );
}
