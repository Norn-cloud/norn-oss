use serde_json::{Value, json};

use super::{
    Result, check,
    journal::{find, s},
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

fn guard_clauses(guard: Option<&str>) -> (&'static str, String) {
    guard.map_or_else(
        || ("", String::new()),
        |expr| (" refusal: [overLimit],", format!(" refuse: [{expr}],")),
    )
}

fn guarded_source(spec: &Spec<'_>, guard: Option<&str>, linked_peer: bool) -> String {
    let Spec {
        total_ty,
        delta_ty,
        law_name,
        invariant,
        create_refuse,
        write_expr,
    } = spec;
    let (refusal, refuse) = guard_clauses(guard);
    let (tag_decl, item_links, create_pins, write_tag) = if linked_peer {
        (
            "\nexport const Tag = Norn.object(rec, { name: \"Tag\", implements: [\"core.Process\"], properties: { active: T.bool() } })",
            "\n  links: { tag: T.link(Tag, \"one\") },",
            " pins: { tag: Tag },",
            ", tag: ctx.tag",
        )
    } else {
        ("", "", "", "")
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }}){tag_decl}
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    total: {total_ty},
    note: T.text({{ maxBytes: 48 }}),
  }},{item_links}
  invariants: {{ {law_name}: (r) => {invariant} }},
}})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create",{create_pins} produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ total: Item.properties.total, note: Item.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf({create_refuse}, overLimit)],
    write: {{ item: {{ total: ctx.input.total, note: ctx.input.note{write_tag} }} }},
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

fn unmentioned_field_source(side_guard: Option<&str>) -> String {
    let (refusal, refuse) = guard_clauses(side_guard);
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    total: T.int({{ lo: 0, hi: 20 }}),
    side: T.int({{ lo: 0, hi: 20 }}),
    note: T.text({{ maxBytes: 48 }}),
  }},
  invariants: {{ within_cap: (r) => r.total <= 15 }},
}})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create", produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ total: Item.properties.total, side: Item.properties.side, note: Item.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.input.total > 15, overLimit)],
    write: {{ item: {{ total: ctx.input.total, side: ctx.input.side, note: ctx.input.note }} }},
  }}),
}})
export const update = Norn.action(rec, {{
  id: "update", pins: {{ item: Item }},{refusal}
  input: {{ delta: T.int({{ lo: 1, hi: 10 }}), other: T.int({{ lo: 1, hi: 10 }}) }},
  decide: (ctx) => ({{{refuse} write: {{ item: {{ side: E.add(ctx.item.side, ctx.input.delta) }} }} }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, update] }} }})"#
    )
}

fn check_proved_source(source: &str, law: &str) -> Result<String> {
    super::preservation::check_proved_row(source, "rec.Item", law, &WRITERS, false)
}

fn check_conditional_source(source: &str, law: &str, proved: bool) -> Result<()> {
    let digest = check_row(source, "rec.Item", &[law], &WRITERS, law, proved)?;
    assert_eq!(digest.is_some(), proved);
    check_grades(source, 1)
}

fn check_unknown_row(source: &str, law: &str) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "rec.Item",
    )?;
    assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([law])));
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    let goals: Vec<_> = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("missing goals")?
        .iter()
        .filter(|goal| s(goal, "/subject") == Some(law))
        .collect();
    assert!(
        !goals.is_empty()
            && goals
                .iter()
                .all(|goal| s(goal, "/assessment") == Some("unknown"))
    );
    check_grades(source, 1)
}

fn check_scenario(
    spec: &Spec<'_>,
    valid_guard: &str,
    invalid_guards: &[Option<&str>],
) -> Result<String> {
    let law = format!("rec.item.{}", spec.law_name);
    let proved = guarded_source(spec, Some(valid_guard), false);
    let digest = check_proved_source(&proved, &law)?;
    for &guard in invalid_guards {
        let invalid = guarded_source(spec, guard, false);
        check_conditional_source(&invalid, &law, false)?;
    }
    let linked = guarded_source(spec, Some(valid_guard), true);
    check_conditional_source(&linked, &law, true)?;
    for &guard in invalid_guards {
        let invalid_linked = guarded_source(spec, guard, true);
        check_conditional_source(&invalid_linked, &law, false)?;
    }
    Ok(digest)
}

#[test]
fn guarded_integer_addition_and_subtraction_prove_tighter_laws_with_affine_induction() -> Result<()>
{
    let add = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "within_cap",
        invariant: "r.total <= 15",
        create_refuse: "ctx.input.total > 15",
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    let add_guard = "Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 15, overLimit)";
    let digest = check_scenario(
        &add,
        add_guard,
        &[
            None,
            Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 16, overLimit)"),
            Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.other) > 15, overLimit)"),
        ],
    )?;
    let base = guarded_source(&add, Some(add_guard), false);
    let altered = base.replace("maxBytes: 48", "maxBytes: 45");
    assert_ne!(base, altered);
    assert_ne!(
        digest,
        check_proved_source(&altered, "rec.item.within_cap")?
    );

    let sub = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "above_floor",
        invariant: "r.total >= 5",
        create_refuse: "ctx.input.total < 5",
        write_expr: "E.sub(ctx.item.total, ctx.input.delta)",
    };
    check_scenario(
        &sub,
        "Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < 5, overLimit)",
        &[
            None,
            Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < 4, overLimit)"),
            Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.other) < 5, overLimit)"),
        ],
    )?;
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
    check_scenario(
        &spec,
        "Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < 0, overLimit)",
        &[
            None,
            Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < -1, overLimit)"),
            Some("Norn.refuseIf(E.sub(ctx.item.total, ctx.input.other) < 0, overLimit)"),
        ],
    )?;

    let upper_int = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "above_floor",
        invariant: "r.total >= 5",
        create_refuse: "ctx.input.total < 5",
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_scenario(
        &upper_int,
        "Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 20, overLimit)",
        &[
            None,
            Some("Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 21, overLimit)"),
        ],
    )?;

    let upper_decimal = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "above_floor",
        invariant: r#"r.total >= E.dec("3.00")"#,
        create_refuse: r#"ctx.input.total < E.dec("3.00")"#,
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_scenario(
        &upper_decimal,
        r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("10.00"), overLimit)"#,
        &[
            None,
            Some(
                r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("10.01"), overLimit)"#,
            ),
        ],
    )?;
    Ok(())
}

#[test]
fn guarded_scale_two_decimal_addition_and_subtraction_prove_tighter_laws_with_affine_induction()
-> Result<()> {
    let add = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "within_cap",
        invariant: r#"r.total <= E.dec("7.00")"#,
        create_refuse: r#"ctx.input.total > E.dec("7.00")"#,
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    check_scenario(
        &add,
        r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("7.00"), overLimit)"#,
        &[
            None,
            Some(
                r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("7.01"), overLimit)"#,
            ),
            Some(
                r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.other) > E.dec("7.00"), overLimit)"#,
            ),
        ],
    )?;

    let sub = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "above_floor",
        invariant: r#"r.total >= E.dec("3.00")"#,
        create_refuse: r#"ctx.input.total < E.dec("3.00")"#,
        write_expr: "E.sub(ctx.item.total, ctx.input.delta)",
    };
    check_scenario(
        &sub,
        r#"Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < E.dec("3.00"), overLimit)"#,
        &[
            None,
            Some(
                r#"Norn.refuseIf(E.sub(ctx.item.total, ctx.input.delta) < E.dec("2.99"), overLimit)"#,
            ),
            Some(
                r#"Norn.refuseIf(E.sub(ctx.item.total, ctx.input.other) < E.dec("3.00"), overLimit)"#,
            ),
        ],
    )?;
    Ok(())
}

#[test]
fn guarded_range_updates_with_no_reachable_transition_stay_unknown_despite_implication()
-> Result<()> {
    let add_int = Spec {
        total_ty: "T.int({ lo: 0, hi: 20 })",
        delta_ty: "T.int({ lo: 1, hi: 10 })",
        law_name: "within_cap",
        invariant: "r.total <= 15",
        create_refuse: "ctx.input.total > 15",
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    for guard in [
        "Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 15, overLimit), Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) <= 15, overLimit)",
        "Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > 15, overLimit), Norn.refuseIf(ctx.item.total <= 15, overLimit)",
    ] {
        let source = guarded_source(&add_int, Some(guard), false);
        check_conditional_source(&source, "rec.item.within_cap", true)?;
    }

    let add_dec = Spec {
        total_ty: r#"T.decimal({ scale: 2, lo: "0.00", hi: "10.00" })"#,
        delta_ty: r#"T.decimal({ scale: 2, lo: "0.01", hi: "5.00" })"#,
        law_name: "within_cap",
        invariant: r#"r.total <= E.dec("7.00")"#,
        create_refuse: r#"ctx.input.total > E.dec("7.00")"#,
        write_expr: "E.add(ctx.item.total, ctx.input.delta)",
    };
    let blocked_dec = guarded_source(
        &add_dec,
        Some(
            r#"Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) > E.dec("7.00"), overLimit), Norn.refuseIf(E.add(ctx.item.total, ctx.input.delta) <= E.dec("7.00"), overLimit)"#,
        ),
        false,
    );
    check_conditional_source(&blocked_dec, "rec.item.within_cap", true)
}

#[test]
fn guarded_range_overflow_on_unmentioned_field_blocks_row_proof() -> Result<()> {
    let guarded = unmentioned_field_source(Some(
        "Norn.refuseIf(E.add(ctx.item.side, ctx.input.delta) > 20, overLimit)",
    ));
    check_proved_source(&guarded, "rec.item.within_cap")?;
    for guard in [
        None,
        Some("Norn.refuseIf(E.add(ctx.item.side, ctx.input.delta) > 21, overLimit)"),
        Some("Norn.refuseIf(E.add(ctx.item.side, ctx.input.other) > 20, overLimit)"),
    ] {
        let source = unmentioned_field_source(guard);
        check_unknown_row(&source, "rec.item.within_cap")?;
    }
    Ok(())
}
