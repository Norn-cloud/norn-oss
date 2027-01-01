use std::path::Path;

use syn::visit::{self, Visit};

use super::super::{Calls, body, fail, is_ident, parse};
use super::{V2_COMMIT, commit_checks_method, only, same_stmt, single_segment_ident};
use crate::Violation;

const V2_EXEC: &str = "crates/norn-kernel/src/action_commit/v2_exec.rs";
const SQLITE_HOST: &str = "crates/norn-cell/src/host.rs";

fn eq(e: &syn::Expr, s: &str) -> bool {
    syn::parse_str::<syn::Expr>(s).is_ok_and(|w| e == &w)
}
fn n_calls(wanted: &str, run: impl FnOnce(&mut Calls<'_>)) -> usize {
    let mut c = Calls { wanted, found: 0 };
    run(&mut c);
    c.found
}
fn ident_of(mut p: &syn::Pat) -> Option<&syn::Ident> {
    if let syn::Pat::Type(t) = p {
        p = t.pat.as_ref();
    }
    let syn::Pat::Ident(id) = p else { return None };
    (id.by_ref.is_none() && id.subpat.is_none()).then_some(&id.ident)
}
fn pos(s: &[syn::Stmt], mut ok: impl FnMut(&syn::Stmt) -> bool) -> Option<usize> {
    only(s.iter().enumerate().filter_map(|(i, x)| ok(x).then_some(i)))
}
fn local<'a>(b: &'a syn::Block, name: &str) -> Option<(usize, &'a syn::Expr)> {
    let hit = |s: &syn::Stmt| matches!(s, syn::Stmt::Local(l) if ident_of(&l.pat).is_some_and(|x| x == name));
    let i = pos(&b.stmts, hit)?;
    let syn::Stmt::Local(l) = b.stmts.get(i)? else {
        return None;
    };
    let init = l.init.as_ref().filter(|x| x.diverge.is_none())?;
    Some((i, init.expr.as_ref()))
}
fn field_eq(s: &syn::ExprStruct, k: &str, w: &str) -> bool {
    let mut i = s
        .fields
        .iter()
        .filter(|f| matches!(&f.member, syn::Member::Named(x) if x == k));
    i.next().is_some_and(|x| eq(&x.expr, w)) && i.next().is_none()
}
fn from_proposed(mut r: &syn::Expr) -> bool {
    while let syn::Expr::Try(t) = r {
        r = &t.expr;
    }
    if let syn::Expr::MethodCall(m) = r {
        from_proposed(&m.receiver)
    } else {
        eq(r, "Proposed::new(&commit)")
    }
}

#[derive(Default)]
struct Probe(usize, usize, usize, usize);

fn probe<'a>(stmts: impl IntoIterator<Item = &'a syn::Stmt>) -> Probe {
    let mut p = Probe::default();
    stmts.into_iter().for_each(|s| p.visit_stmt(s));
    p
}

impl<'ast> Visit<'ast> for Probe {
    fn visit_expr_call(&mut self, n: &'ast syn::ExprCall) {
        if eq(&n.func, "Proposed::new") {
            self.0 = self.0.saturating_add(1);
        }
        visit::visit_expr_call(self, n);
    }
    fn visit_expr_method_call(&mut self, n: &'ast syn::ExprMethodCall) {
        if n.method == "check" && from_proposed(&n.receiver) {
            self.1 = self.1.saturating_add(1);
        }
        if n.method == "commit_guarded_submitted_with_fence"
            && eq(&n.receiver, "self.store")
            && n.args.iter().any(|a| is_ident(a, "guard"))
        {
            self.2 = self.2.saturating_add(1);
        }
        visit::visit_expr_method_call(self, n);
    }
    fn visit_expr_return(&mut self, n: &'ast syn::ExprReturn) {
        if !matches!(n.expr.as_deref(), Some(syn::Expr::Call(c)) if is_ident(&c.func, "Err")) {
            self.3 = self.3.saturating_add(1);
        }
        visit::visit_expr_return(self, n);
    }
}

fn valid_finalize(file: &syn::File) -> Option<()> {
    let b = commit_checks_method(file, "finalize", "VersionsChecked")?;
    let aliased = local(b, "plan").is_some_and(|(_, e)| eq(e, "self.plan"));
    let direct = "Publication::capture(self.plan.record, self.plan.slot, self.plan.delta, self.plan.rows, self.plan.types).ok_or(V2Stop::DeltaDigestUnbound)?";
    let plan = "Publication::capture(plan.record, plan.slot, plan.delta, plan.rows, plan.types).ok_or(V2Stop::DeltaDigestUnbound)?";
    let captured =
        local(b, "publication").is_some_and(|(_, e)| eq(e, direct) || (aliased && eq(e, plan)));
    (probe(&b.stmts).3 == 0 && n_calls("capture", |c| c.visit_block(b)) == 1
        && matches!(b.stmts.last(), Some(syn::Stmt::Expr(syn::Expr::Call(ok), None)) if is_ident(&ok.func, "Ok") && ok.args.len() == 1
            && matches!(ok.args.first(), Some(syn::Expr::Struct(p)) if p.qself.is_none() && p.rest.is_none()
                && single_segment_ident(&p.path, "CertifiedParts")
                && ((captured && field_eq(p, "publication", "publication"))
                    || field_eq(p, "publication", direct)
                    || (aliased && field_eq(p, "publication", plan))))))
    .then_some(())
}

fn valid_v2_exec(file: &syn::File) -> Option<()> {
    let call_ok = |e: &syn::Expr| {
        matches!(e, syn::Expr::Call(c) if eq(&c.func, "super::v2_commit::check_v2_commit_with_outcome")
        && c.args.len() == 3
        && matches!(c.args.first(), Some(syn::Expr::Reference(r)) if r.mutability.is_none()
            && matches!(r.expr.as_ref(), syn::Expr::Struct(p) if p.qself.is_none() && p.rest.is_none()
                && single_segment_ident(&p.path, "V2CommitPlan") && field_eq(p, "slot", "&vacant") && field_eq(p,"delta","&delta") && field_eq(p, "record", "&record") && field_eq(p, "rows", "&snapshot.0") && field_eq(p, "types", "KeyScope::Catalog(catalog)"))))
    };
    let body_ok = |e: &syn::Expr| {
        call_ok(e)
            || matches!(e, syn::Expr::MethodCall(m) if m.method == "map_err" && call_ok(&m.receiver))
    };
    let ok = n_calls("check_v2_commit_with_outcome", |c| c.visit_file(file)) == 1
        && n_calls("check_v2_commit", |c| c.visit_file(file)) == 0
        && n_calls("check_v2_commit_with_declassify", |c| c.visit_file(file)) == 0
        && local(body(file, "commit_v2_action")?, "slot").is_some_and(|(_, e)| {
            eq(
                e,
                "CallSlot::of(&call.action.action_id, &call.idempotency_key)",
            )
        });
    (ok && matches!(local(body(file, "commit_v2_attempt")?, "plan")?, (_, syn::Expr::Closure(cl))
        if body_ok(&cl.body) || matches!(cl.body.as_ref(), syn::Expr::Block(b) if matches!(b.block.stmts.as_slice(), [syn::Stmt::Expr(e, None)] if body_ok(e)))))
    .then_some(())
}

fn sets_admission(b: &syn::Block, rhs: &str) -> Option<()> {
    let (opts, at) = (local(b, "opts")?.0, b.stmts.len().checked_sub(2)?);
    let n = b.stmts.iter().filter(|s| matches!(s, syn::Stmt::Expr(syn::Expr::Assign(a), _) if eq(&a.left, "opts.admission"))).count();
    let tail = matches!(b.stmts.last(), Some(syn::Stmt::Expr(e, None)) if eq(e, "self.commit_admitted(commit, opts)"));
    let want = format!("opts.admission = {rhs};");
    let set = b.stmts.get(at).is_some_and(|s| same_stmt(s, &want));
    (opts < at && n == 1 && tail && set && n_calls("commit_admitted", |c| c.visit_block(b)) == 1)
        .then_some(())
}

fn valid_sqlite_host(file: &syn::File) -> Option<()> {
    let v2 = body(file, "commit_v2")?;
    let own = body(file, "commit_v2_owned_rows")?;
    let b = body(file, "commit_admitted")?;
    let v2_ok = sets_admission(v2, "Publication::V2(admitted)").is_some()
        || matches!(v2.stmts.as_slice(),
        [syn::Stmt::Expr(syn::Expr::MethodCall(c), None)] if is_ident(&c.receiver, "self") && c.method == "commit_action_with_proofs"
            && c.args.len() == 5 && c.args.first().is_some_and(|a| is_ident(a, "commit")) && c.args.iter().nth(4).is_some_and(|a| eq(a, "Publication::V2(admitted)"))
            && body(file, "commit_action_with_proofs").and_then(|h| sets_admission(h, "admission")).is_some());
    let opt_adm = pos(&b.stmts, |s| {
        matches!(s, syn::Stmt::Local(l) if l.init.as_ref().is_some_and(|x| x.diverge.is_none() && is_ident(&x.expr, "options"))
        && matches!(&l.pat, syn::Pat::Struct(p) if p.qself.is_none() && single_segment_ident(&p.path, "CommitOptions")
            && p.fields.iter().any(|f| matches!(&f.member, syn::Member::Named(id) if id == "admission") && ident_of(&f.pat).is_some_and(|id| id == "admission"))))
    });
    let (guard_at, syn::Expr::Closure(g)) = local(b, "guard")? else {
        return None;
    };
    let syn::Expr::Block(ge) = g.body.as_ref() else {
        return None;
    };
    let gb = &ge.block;
    let commit_at = pos(&b.stmts, |s| probe([s]).2 == 1)?;
    let adm_ifs = gb.stmts.iter().filter(|s| matches!(s, syn::Stmt::Expr(syn::Expr::If(br), _) if matches!(br.cond.as_ref(), syn::Expr::Let(l) if is_ident(&l.expr, "admission")))).count();
    let admit_at = pos(&gb.stmts, |s| {
        matches!(s, syn::Stmt::Expr(syn::Expr::If(br), _) if br.else_branch.is_none()
        && matches!(br.cond.as_ref(), syn::Expr::Let(l) if is_ident(&l.expr, "admission")
            && matches!(l.pat.as_ref(), syn::Pat::TupleStruct(p) if p.qself.is_none() && syn::parse_str::<syn::Path>("Publication::V2").is_ok_and(|path| path == p.path) && p.elems.len() == 1
                && p.elems.first().and_then(ident_of).is_some_and(|adm_id| pos(&br.then_branch.stmts, |stmt|
                    matches!(stmt, syn::Stmt::Expr(syn::Expr::Try(t), Some(_)) if matches!(t.expr.as_ref(), syn::Expr::MethodCall(c)
                        if matches!(c.receiver.as_ref(), syn::Expr::Path(recv) if recv.qself.is_none() && recv.path.is_ident(adm_id))
                        && c.method == "check_publication" && c.args.len() == 2 && c.args.first().is_some_and(|a| eq(a, "&commit"))
                        && matches!(c.args.iter().nth(1), Some(syn::Expr::Closure(ver)) if ver.inputs.len() == 1
                            && ver.inputs.first().and_then(ident_of).is_some_and(|k| {
                                let v = format!("version_of(reader, {k}).map_err(CommitError::Host)");
                                if let syn::Expr::Block(x) = ver.body.as_ref() { matches!(x.block.stmts.as_slice(), [syn::Stmt::Expr(e, None)] if eq(e, &v)) } else { eq(&ver.body, &v) }
                            }))))).is_some_and(|pub_at| probe(br.then_branch.stmts.iter().take(pub_at)).3 == 0)))))
    })?;
    let check_at = pos(&gb.stmts, |s| probe([s]).1 == 1)?;
    let p = probe(&b.stmts);
    let rdr = matches!(g.inputs.first(), Some(x) if ge.label.is_none() && g.inputs.len() == 1 && ident_of(x).is_some_and(|id| id == "reader"));
    let ok = v2_ok
        && sets_admission(own, "Publication::V2(admitted)").is_some()
        && opt_adm.is_some()
        && rdr;
    let fences = n_calls("commit_guarded_submitted_with_fence", |c| c.visit_block(b));
    let pubs = n_calls("check_publication", |c| c.visit_block(b));
    let cnt = (fences, pubs, adm_ifs, p.0, p.1, p.2) == (1, 1, 1, 1, 1, 1);
    let clean = probe(gb.stmts.iter().take(admit_at)).3 == 0;
    (ok && cnt && guard_at < commit_at && admit_at < check_at && clean).then_some(())
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let cap = "Checks::finalize must capture plan.record, plan.slot, plan.delta and plan.rows via Publication::capture and native v2_exec must pass the vacant slot of the action id and idempotency key";
    let host = "SqliteCell commit_v2 and commit_v2_owned_rows must propagate admission into commit_admitted and check publication with &commit and version_of(reader, key) before Proposed::new(&commit).check";
    let (c, e) = (parse(root, V2_COMMIT)?, parse(root, V2_EXEC)?);
    if valid_finalize(&c).is_none() || valid_v2_exec(&e).is_none() {
        fail(findings, "v2 publication capture", cap);
    }
    if valid_sqlite_host(&parse(root, SQLITE_HOST)?).is_none() {
        fail(findings, "v2 sqlite publication guard", host);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn guards_v2_publication_capture_and_sqlite_handoff() {
    let parsed = super::super::parsed;
    let commit =
        include_str!("../../../../../../../crates/norn-kernel/src/action_commit/v2_commit.rs");
    let exec = include_str!("../../../../../../../crates/norn-kernel/src/action_commit/v2_exec.rs");
    let host = include_str!("../../../../../../../crates/norn-cell/src/host.rs");
    assert!(valid_finalize(&parsed(commit)).is_some() && valid_v2_exec(&parsed(exec)).is_some());
    assert!(valid_sqlite_host(&parsed(host)).is_some());
    let bad = |s: &str, old: &str, new: &str, f: fn(&syn::File) -> Option<()>| {
        let mutant = s.replacen(old, new, 1);
        assert!(mutant != s && f(&parsed(&mutant)).is_none(), "{old}");
    };
    let capture = "plan.record, plan.slot, plan.delta, plan.rows, plan.types";
    for mutant in [
        "plan.record, other.slot, plan.delta, plan.rows, plan.types",
        "plan.record, plan.slot, &ClaimDelta::default(), plan.rows, plan.types",
        "plan.record, plan.slot, plan.delta, &BTreeMap::new(), plan.types",
    ] {
        bad(commit, capture, mutant, valid_finalize);
    }
    bad(
        exec,
        "CallSlot::of(&call.action.action_id, &call.idempotency_key)",
        "CallSlot::of(&call.action.action_id, &call.actor)",
        valid_v2_exec,
    );
    bad(
        exec,
        "slot: &vacant,\n                record: &record,\n                authorize",
        "slot: &other,\n                record: &record,\n                authorize",
        valid_v2_exec,
    );
    bad(
        exec,
        "delta: &delta,\n                claim_reads",
        "delta: &ClaimDelta::default(),\n                claim_reads",
        valid_v2_exec,
    );
    let pc = "admitted.check_publication(&commit, |key| {\n                    version_of(reader, key).map_err(CommitError::Host)\n                })?;";
    let (nt, dup) = (pc.replacen("})?;", "});", 1), format!("{pc}\n{pc}"));
    let ver = "version_of(reader, key).map_err(CommitError::Host)";
    let ec = "admitted.check_publication(&CellCommit::empty(),";
    for (old, new) in [
        ("Publication::V2(admitted),", "Publication::Standard,"),
        (
            "opts.admission = admission;",
            "opts.admission = Publication::Standard;",
        ),
        (
            "opts.admission = Publication::V2(admitted);",
            "opts.admission = Publication::Standard;",
        ),
        (ver, "Ok(FactVersion::ABSENT)"),
        ("admitted.check_publication(&commit,", ec),
        (pc, nt.as_str()),
        (pc, dup.as_str()),
    ] {
        bad(host, old, new, valid_sqlite_host);
    }
    let head = "if let Publication::V2(admitted) = admission {\n                v2_commit::hold_claim_fences(reader, &commit, admitted.fences())?;";
    let adm = format!("{head}\n                {pc}\n            }}");
    let s = ".check(&CommitModel::new(&catalog), &GuardView(reader))?;";
    let mv = host.replacen(&adm, "", 1);
    let mv = mv.replacen(s, &format!("{s}\n{adm}"), 1);
    assert!(mv != host && valid_sqlite_host(&parsed(&mv)).is_none());
}
