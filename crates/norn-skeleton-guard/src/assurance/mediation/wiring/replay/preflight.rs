use std::path::Path;

use syn::visit::Visit;

use super::super::{Calls, body, fail, has_call, is_ident, parse};
use crate::Violation;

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
    let slot = local_try(run, "slot", "read_slot.resolve(ctx.host, &record, &delta)")?;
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

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let decide_msg = "decide::run must authorize before reading the slot of the action id and idempotency key, leave a record with cleared fields to the server before it is read, and resolve the slot before the plan is checked";
    if check_decide(&parse(root, "crates/norn-cell-wasm/src/decide.rs")?).is_none() {
        fail(findings, "wasm replay preflight", decide_msg);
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
            "resolve(ctx.host, &record, &delta)",
            "resolve(ctx.host, &other, &delta)",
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
