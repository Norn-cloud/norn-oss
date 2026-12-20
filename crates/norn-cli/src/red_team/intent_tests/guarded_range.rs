use super::{
    Result,
    preservation::{check_grades, check_row},
};

const WRITERS: [&str; 2] = ["rec.create", "rec.update"];

struct Spec<'a> {
    total_ty: &'a str,
    delta_ty: &'a str,
    law_name: &'a str,
    invariant: &'a str,
    create_refuse: &'a str,
    write_expr: &'a str,
}

fn guarded_source(spec: &Spec<'_>, guard: Option<&str>) -> String {
    let Spec {
        total_ty,
        delta_ty,
        law_name,
        invariant,
        create_refuse,
        write_expr,
    } = spec;
    let (refusal, refuse) = guard.map_or_else(
        || (String::new(), String::new()),
        |expr| {
            (
                " refusal: [overLimit],".to_owned(),
                format!(" refuse: [{expr}],"),
            )
        },
    );
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    total: {total_ty},
    note: T.text({{ maxBytes: 48 }}),
  }},
  invariants: {{ {law_name}: (r) => {invariant} }},
}})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create", produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ total: Item.properties.total, note: Item.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf({create_refuse}, overLimit)],
    write: {{ item: {{ total: ctx.input.total, note: ctx.input.note }} }},
  }}),
}})
export const update = Norn.action(rec, {{
  id: "update", pins: {{ item: Item }},{refusal}
  input: {{ delta: {delta_ty}, other: {delta_ty} }},
  decide: (ctx) => ({{{refuse} write: {{ item: {{ total: {write_expr} }} }} }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, update] }} }})"#
    )
}

fn check_case(spec: &Spec<'_>, guard: Option<&str>, proved: bool) -> Result<()> {
    let source = guarded_source(spec, guard);
    let law = format!("rec.item.{}", spec.law_name);
    let digest = check_row(&source, "rec.Item", &[law.as_str()], &WRITERS, &law, proved)?;
    assert_eq!(digest.is_some(), proved);
    check_grades(&source, 1)
}

#[test]
fn guarded_integer_addition_and_subtraction_prove_tighter_local_laws_without_grade() -> Result<()> {
    let add = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "within_cap",
        invariant: "r.total <= 15",
        create_refuse: "ctx.input.total > 15",
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &add,
        Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 15, overLimit)"),
        true,
    )?;
    for guard in [
        None,
        Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 16, overLimit)"),
        Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.other) > 15, overLimit)"),
    ] {
        check_case(&add, guard, false)?;
    }

    let sub = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "above_floor",
        invariant: "r.total >= 5",
        create_refuse: "ctx.input.total < 5",
        write_expr: "E.sub(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &sub,
        Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < 5, overLimit)"),
        true,
    )?;
    for guard in [
        None,
        Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < 4, overLimit)"),
        Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.other) < 5, overLimit)"),
    ] {
        check_case(&sub, guard, false)?;
    }
    Ok(())
}

#[test]
fn guarded_arithmetic_must_bound_field_range_even_when_local_law_holds() -> Result<()> {
    let spec = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "within_cap",
        invariant: "r.total <= 15",
        create_refuse: "ctx.input.total > 15",
        write_expr: "E.sub(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &spec,
        Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < 0, overLimit)"),
        true,
    )?;
    for guard in [
        None,
        Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < -1, overLimit)"),
        Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.other) < 0, overLimit)"),
    ] {
        check_case(&spec, guard, false)?;
    }

    let upper_int = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "above_floor",
        invariant: "r.total >= 5",
        create_refuse: "ctx.input.total < 5",
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &upper_int,
        Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 20, overLimit)"),
        true,
    )?;
    for guard in [
        None,
        Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 21, overLimit)"),
    ] {
        check_case(&upper_int, guard, false)?;
    }

    let upper_decimal = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "above_floor",
        invariant: r#"r.total >= E.dec("3.00")"#,
        create_refuse: r#"ctx.input.total < E.dec("3.00")"#,
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &upper_decimal,
        Some(
            r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("10.00"), overLimit)"#,
        ),
        true,
    )?;
    for guard in [
        None,
        Some(
            r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("10.01"), overLimit)"#,
        ),
    ] {
        check_case(&upper_decimal, guard, false)?;
    }
    Ok(())
}

#[test]
fn guarded_scale_two_decimal_addition_and_subtraction_prove_tighter_local_laws_without_grade()
-> Result<()> {
    let add = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "within_cap",
        invariant: r#"r.total <= E.dec("7.00")"#,
        create_refuse: r#"ctx.input.total > E.dec("7.00")"#,
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &add,
        Some(r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("7.00"), overLimit)"#),
        true,
    )?;
    for guard in [
        None,
        Some(r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("7.01"), overLimit)"#),
        Some(r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.other) > E.dec("7.00"), overLimit)"#),
    ] {
        check_case(&add, guard, false)?;
    }

    let sub = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "above_floor",
        invariant: r#"r.total >= E.dec("3.00")"#,
        create_refuse: r#"ctx.input.total < E.dec("3.00")"#,
        write_expr: "E.sub(ctx.item.total, ctx.input.delta)",
    };
    check_case(
        &sub,
        Some(r#"Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < E.dec("3.00"), overLimit)"#),
        true,
    )?;
    for guard in [
        None,
        Some(r#"Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < E.dec("2.99"), overLimit)"#),
        Some(r#"Norn.refuseIf(E.sub(ctx.item.total, ctx.input.other) < E.dec("3.00"), overLimit)"#),
    ] {
        check_case(&sub, guard, false)?;
    }
    Ok(())
}
