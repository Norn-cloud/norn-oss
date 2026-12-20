use super::{body, fail, has_call, is_ident, parse, same_body};
use crate::Violation;
use std::path::Path;
use syn::parse::Parser;

const MASK_KIND: &str = "{ match policy { MaskPolicy::LastN { count } => projection_core::MaskKind::LastN(*count), MaskPolicy::Pseudonym { .. } => projection_core::MaskKind::Pseudonym(index), MaskPolicy::Redacted {} => projection_core::MaskKind::Redacted, MaskPolicy::Null {} => projection_core::MaskKind::Null, MaskPolicy::Refuse {} => projection_core::MaskKind::Refuse, } }";
const MASK_MODE: &str = "{ match mode { projection_core::MaskMode::Pseudonym => NornMaskMode::Pseudonym, projection_core::MaskMode::Redacted => NornMaskMode::Redacted, projection_core::MaskMode::Null => NornMaskMode::Null, projection_core::MaskMode::LastN => NornMaskMode::LastN, projection_core::MaskMode::Refuse => NornMaskMode::Refuse, } }";

fn expr_eq(e: &syn::Expr, s: &str) -> bool {
    syn::parse_str::<syn::Expr>(s).is_ok_and(|w| w == *e)
}
fn pat_eq(p: &syn::Pat, s: &str) -> bool {
    syn::Pat::parse_multi.parse_str(s).is_ok_and(|w| w == *p)
}
fn has_stmts(b: &syn::Block, s: &str) -> bool {
    syn::parse_str::<syn::Block>(s)
        .is_ok_and(|w| !w.stmts.is_empty() && w.stmts.iter().all(|x| b.stmts.contains(x)))
}

fn exact_block(block: &syn::Block, expected: &str) -> bool {
    syn::parse_str::<syn::Block>(expected).is_ok_and(|wanted| block == &wanted)
}

fn local_pos(b: &syn::Block, name: &str, expr: &str) -> Option<usize> {
    let mut it = b.stmts.iter().enumerate().filter_map(|(i, s)| {
        let syn::Stmt::Local(l) = s else {
            return None;
        };
        matches!(&l.pat, syn::Pat::Ident(id) if id.ident == name).then_some((i, l.init.as_ref()))
    });
    let (i, init) = it.next()?;
    let ok = init.is_some_and(|v| expr_eq(&v.expr, expr));
    (it.next().is_none() && ok).then_some(i)
}

fn match_of<'a>(b: &'a syn::Block, scrut: &str) -> Option<&'a syn::ExprMatch> {
    b.stmts.iter().find_map(|s| {
        let syn::Stmt::Expr(syn::Expr::Match(m), _) = s else {
            return None;
        };
        expr_eq(&m.expr, scrut).then_some(m)
    })
}

fn arm_block<'a>(m: &'a syn::ExprMatch, pat: &str) -> Option<&'a syn::Block> {
    let full = format!("projection_core::{pat}");
    m.arms.iter().find_map(|a| {
        let syn::Expr::Block(b) = a.body.as_ref() else {
            return None;
        };
        (a.guard.is_none() && pat_eq(&a.pat, &full)).then_some(&b.block)
    })
}

fn arm_ok(m: &syn::ExprMatch, pat: &str, stmts: &str) -> bool {
    arm_block(m, pat).is_some_and(|b| {
        if stmts.is_empty() {
            b.stmts.is_empty()
        } else {
            exact_block(b, stmts)
        }
    })
}

fn output_loop_ok(fl: &syn::ExprForLoop) -> Option<()> {
    let ctx = "{ let FieldContext { property, ids, resolved, } = field.key; }";
    let pm = match_of(&fl.body, "field.projection")?;
    let msk = arm_block(
        pm,
        "FieldProjection::Masked { mut mode, value, revealable, withheld, }",
    )?;
    let vm = match_of(msk, "value")?;
    let ps = arm_block(vm, "MaskedValue::Pseudonym { subject_index, input, }")?;
    let kn = "MaskedValue::KeepNull | projection_core::MaskedValue::Null";
    let unm = "{ row.values.insert(property, value); }";
    let nul = "{ row.values.insert(property.clone(), RuntimeValue::Null); }";
    let red =
        "{ row.values.insert(property.clone(), RuntimeValue::String(REDACTED_TEXT.to_owned()),); }";
    let ln = "{ row.values.insert(property.clone(), RuntimeValue::String(mask_last_n(&input, count)),); }";
    let pseudonym = r"{
        let masked_value = if let (Some(key), Some(MaskPolicy::Pseudonym { subject })) =
            (key, resolved.get(subject_index).copied().flatten())
        {
            RuntimeValue::String(key.pseudonym(subject, &input))
        } else {
            mode = projection_core::MaskMode::Redacted;
            RuntimeValue::String(REDACTED_TEXT.to_owned())
        };
        row.values.insert(property.clone(), masked_value);
    }";
    let msk_s = "{ if withheld { projected.withheld.push(property.clone()); } projected.masked.insert(property, NornMaskedProperty { mode: mask_mode(mode), markings: ids, revealable, },); }";
    let valid_arms = pat_eq(&fl.pat, "field")
        && is_ident(&fl.expr, "projected_fields")
        && fl.body.stmts.len() == 2
        && has_stmts(&fl.body, ctx)
        && pm.arms.len() == 3
        && vm.arms.len() == 5
        && arm_ok(pm, "FieldProjection::Absent", "")
        && arm_ok(pm, "FieldProjection::Unmarked(value)", unm)
        && arm_ok(vm, "MaskedValue::Removed", "")
        && arm_ok(vm, kn, nul)
        && arm_ok(vm, "MaskedValue::Redacted", red)
        && arm_ok(vm, "MaskedValue::LastN { count, input }", ln)
        && exact_block(ps, pseudonym)
        && msk.stmts.len() == 3
        && has_stmts(msk, msk_s);
    valid_arms.then_some(())
}

fn project_wired(b: &syn::Block) -> Option<()> {
    let pf = "projection_core::project_fields(pending, key.is_some())";
    let take_i = local_pos(b, "raw_values", "std::mem::take(&mut row.values)")?;
    let pend_i = local_pos(b, "pending", "Vec::with_capacity(raw_values.len())")
        .or_else(|| local_pos(b, "pending", "Vec::new()"))?;
    let key_i = local_pos(b, "key", "host.pseudonym_key()")?;
    let proj_i = local_pos(b, "projected_fields", pf)?;
    let out_v = local_pos(b, "projected", "Projected::default()")?;
    let in_s = "{ let ids = markings.get(&property).cloned().unwrap_or_else(|| vec![\"norn.unknown-lineage\".to_owned()]); let (resolved, entries) = resolve_markings(catalog, &ids, |id| host.reveals(actor, id)); let value_is_null = matches!(value, RuntimeValue::Null); pending.push(projection_core::PendingField { key: FieldContext { property, ids, resolved, }, value: Some(value), value_is_null, markings: entries, }); }";
    let in_i = b.stmts.iter().position(|s| matches!(s, syn::Stmt::Expr(syn::Expr::ForLoop(fl), _) if pat_eq(&fl.pat, "(property, value)") && is_ident(&fl.expr, "raw_values") && exact_block(&fl.body, in_s)))?;
    let out_i = b.stmts.iter().position(
        |s| matches!(s, syn::Stmt::Expr(syn::Expr::ForLoop(fl), _) if output_loop_ok(fl).is_some()),
    )?;
    let ok_c = b.stmts.len() == 8 && take_i == 0;
    let ok_o = take_i.max(pend_i) < in_i && in_i.max(key_i) < proj_i && proj_i.max(out_v) < out_i;
    let ok_end = !has_call(b, "clear")
        && !has_call(b, "extend")
        && matches!(b.stmts.last(), Some(syn::Stmt::Expr(e, None)) if is_ident(e, "projected"));
    (ok_c && ok_o && ok_end).then_some(())
}

fn valid(file: &syn::File) -> bool {
    let mut mods = file
        .items
        .iter()
        .filter(|i| matches!(i, syn::Item::Mod(m) if m.ident == "projection_core"));
    let real_mod = matches!((mods.next(), mods.next()), (Some(syn::Item::Mod(m)), None) if m.content.is_none() && m.attrs.is_empty());
    let res_s = "{ let policy = catalog.get(id).map(|marking| &marking.mask); resolved.push(policy); entries.push(projection_core::MarkingEvidence { policy: policy.map(|mask| mask_kind(mask, index)), reveal_granted: id != \"norn.unknown-lineage\" && reveal_check(id), }); }";
    real_mod && same_body(file, "mask_kind", MASK_KIND) && same_body(file, "mask_mode", MASK_MODE)
        && body(file, "resolve_markings").is_some_and(|b| b.stmts.len() == 4 && b.stmts.iter().any(|s| matches!(s, syn::Stmt::Expr(syn::Expr::ForLoop(fl), _) if pat_eq(&fl.pat, "(index, id)") && expr_eq(&fl.expr, "markings.iter().enumerate()") && exact_block(&fl.body, res_s))) && matches!(b.stmts.last(), Some(syn::Stmt::Expr(e, None)) if expr_eq(e, "(resolved, entries)")))
        && body(file, "project").and_then(project_wired).is_some()
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let privacy = parse(root, "crates/norn-api/src/privacy.rs")?;
    let core = parse(root, "crates/norn-api/src/privacy/projection_core.rs")?;
    let msg = "privacy::project must route through projection_core::project_fields with paired evidence, withholding, key and masked modes";
    if !valid(&privacy) || body(&core, "project_fields").is_none() {
        fail(findings, "field projection wiring", msg);
    }
    Ok(())
}

#[test]
fn privacy_project_routes_through_projection_core() {
    let src = include_str!("../../../../../../crates/norn-api/src/privacy.rs");
    assert!(valid(&super::parsed(src)));
    let refactor = src.replacen(
        "let mut pending = Vec::with_capacity(raw_values.len());",
        "let mut pending = Vec::new();",
        1,
    );
    assert_ne!(src, refactor);
    assert!(valid(&super::parsed(&refactor)));
    for (old, new) in [
        ("std::mem::take(&mut row.values)", "row.values.clone()"),
        ("RuntimeValue::String(mask_last_n(&input, count))", "input"),
        ("projection_core::project_fields", "local_project_fields"),
        ("key.is_some()", "true"),
        ("if withheld {", "if false {"),
        (
            "row.values.insert(property.clone(), masked_value);",
            "row.values.insert(property.clone(), input);",
        ),
        (
            "(key, resolved.get(subject_index)",
            "(None, resolved.get(subject_index)",
        ),
        (
            "let key = host.pseudonym_key();",
            "pending.clear(); let key = host.pseudonym_key();",
        ),
        ("mode: mask_mode(mode),", "mode: NornMaskMode::LastN,"),
        ("markings.get(&property)", "markings.get(actor)"),
        (
            ".unwrap_or_else(|| vec![\"norn.unknown-lineage\".to_owned()])",
            ".unwrap_or_default()",
        ),
        (
            "id != \"norn.unknown-lineage\" && reveal_check(id)",
            "reveal_check(id)",
        ),
        ("pub(crate) mod projection_core;", "mod projection_core {}"),
    ] {
        let mutant = src.replacen(old, new, 1);
        assert_ne!(src, mutant, "{old}");
        assert!(!valid(&super::parsed(&mutant)), "{old}");
    }
}
