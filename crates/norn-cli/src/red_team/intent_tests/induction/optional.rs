use serde_json::json;

use super::{Result, assert_checked_proof, assert_unproved, check, counter_object};

const NO: &[&str] = &[];
const METADATA_WRITERS: [&str; 4] = ["cap.clear", "cap.record", "cap.reprice", "cap.seed"];
const FALLBACK_WRITERS: [&str; 5] = [
    "cap.annotate",
    "cap.clear",
    "cap.raise",
    "cap.record",
    "cap.seed",
];
const PRESENCE_WRITERS: [&str; 5] = [
    "cap.annotate",
    "cap.assign",
    "cap.clear",
    "cap.seed",
    "cap.toggle",
];

const GOAL: &str = r#"
export const keepBounded = Norn.goal(cap, {
  id: "keep_bounded",
  name: "Keep counter within limit",
  priorityTier: "strategic_mission",
  scopeOwner: "ops",
})

export const boundLimit = Norn.constraint(cap, {
  id: "bound_limit",
  name: "Used stays within limit",
  goal: keepBounded,
  priorityTier: "legal_normative",
  law: bounded,
  rationale: "Every row keeps used at or below limit.",
})
"#;

fn clause(conds: &[&str], extra_prop: Option<&str>) -> (&'static str, String, String) {
    if conds.is_empty() {
        return ("", String::new(), String::new());
    }
    let extra = match extra_prop {
        Some(prop) if conds.iter().any(|c| c.contains(".other")) => {
            format!(", other: Counter.properties.{prop}")
        }
        _ => String::new(),
    };
    let list = conds
        .iter()
        .map(|c| format!("Norn.refuseIf({c}, overLimit)"))
        .collect::<Vec<_>>()
        .join(", ");
    (
        " refusal: [overLimit],",
        extra,
        format!(" refuse: [{list}],"),
    )
}

fn counter_module(
    properties: &str,
    invariant: &str,
    actions: &str,
    grants: &str,
    with_goal: bool,
) -> String {
    let goal = if with_goal { GOAL } else { "" };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"

export const cap = Norn.domain({{
  namespace: "cap",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "cap.access",
}})

export const Counter = Norn.object(cap, {{
  name: "Counter",
  implements: ["core.Process"],
  properties: {{
    {properties}
  }},
}})

export const bounded = Norn.law(cap, {{
  id: "bounded",
  on: Counter,
  invariant: {invariant},
}})

export const overLimit = Norn.refusal(cap, {{ code: "over_limit", status: "precondition" }})

{actions}

export const access = Norn.access(cap, {{
  id: "access",
  roles: ["writer"],
  grants: {{ writer: [{grants}] }},
}})
{goal}"#
    )
}

fn fallback_source(
    [seed, record, raise, clear, annotate]: [&[&str]; 5],
    with_goal: bool,
) -> String {
    let (sr, se, sf) = clause(seed, Some("limit"));
    let (rr, re, rf) = clause(record, Some("limit"));
    let (nr, ne, nf) = clause(raise, Some("limit"));
    let (cr, _, cf) = clause(clear, None);
    let (ar, _, af) = clause(annotate, None);
    let actions = format!(
        r#"export const seed = Norn.action(cap, {{
  id: "seed",
  produces: {{ row: Counter }},{sr}
  input: {{ used: Counter.properties.used, limit: Counter.properties.limit, note: Counter.properties.note{se} }},
  decide: ctx => ({{{sf} write: {{ row: {{ used: ctx.input.used, limit: ctx.input.limit, note: ctx.input.note }} }} }}),
}})

export const record = Norn.action(cap, {{
  id: "record",
  pins: {{ row: Counter }},{rr}
  input: {{ amount: Counter.properties.used{re} }},
  decide: ctx => ({{{rf} write: {{ row: {{ used: ctx.input.amount }} }} }}),
}})

export const raise = Norn.action(cap, {{
  id: "raise",
  pins: {{ row: Counter }},{nr}
  input: {{ next: Counter.properties.limit{ne} }},
  decide: ctx => ({{{nf} write: {{ row: {{ limit: ctx.input.next }} }} }}),
}})

export const clear = Norn.action(cap, {{
  id: "clear",
  pins: {{ row: Counter }},{cr}
  decide: ctx => ({{{cf} write: {{ row: {{ limit: null }} }} }}),
}})

export const annotate = Norn.action(cap, {{
  id: "annotate",
  pins: {{ row: Counter }},{ar}
  input: {{ note: Counter.properties.note }},
  decide: ctx => ({{{af} write: {{ row: {{ note: ctx.input.note }} }} }}),
}})"#
    );
    counter_module(
        "used: T.int({ lo: 0, hi: 1000000 }), limit: T.option(T.int({ lo: 0, hi: 1000000 })), note: T.option(T.text({ maxBytes: 48 })),",
        "r => r.used <= E.orElse(r.limit, 100)",
        &actions,
        "seed, record, raise, clear, annotate",
        with_goal,
    )
}

fn presence_source(
    [seed, assign, toggle, clear, annotate]: [&[&str]; 5],
    with_goal: bool,
) -> String {
    let (sr, se, sf) = clause(seed, Some("limit"));
    let (gr, _, gf) = clause(assign, None);
    let (tr, te, tf) = clause(toggle, Some("limit"));
    let (cr, _, cf) = clause(clear, None);
    let (ar, _, af) = clause(annotate, None);
    let actions = format!(
        r#"export const seed = Norn.action(cap, {{
  id: "seed",
  produces: {{ row: Counter }},{sr}
  input: {{ active: Counter.properties.active, limit: Counter.properties.limit, note: Counter.properties.note{se} }},
  decide: ctx => ({{{sf} write: {{ row: {{ active: ctx.input.active, limit: ctx.input.limit, note: ctx.input.note }} }} }}),
}})

export const assign = Norn.action(cap, {{
  id: "assign",
  pins: {{ row: Counter }},{gr}
  input: {{ next: T.int({{ lo: 0, hi: 1000000 }}) }},
  decide: ctx => ({{{gf} write: {{ row: {{ limit: ctx.input.next }} }} }}),
}})

export const toggle = Norn.action(cap, {{
  id: "toggle",
  pins: {{ row: Counter }},{tr}
  input: {{ active: Counter.properties.active, limit: Counter.properties.limit{te} }},
  decide: ctx => ({{{tf} write: {{ row: {{ active: ctx.input.active, limit: ctx.input.limit }} }} }}),
}})

export const clear = Norn.action(cap, {{
  id: "clear",
  pins: {{ row: Counter }},{cr}
  decide: ctx => ({{{cf} write: {{ row: {{ active: false, limit: null }} }} }}),
}})

export const annotate = Norn.action(cap, {{
  id: "annotate",
  pins: {{ row: Counter }},{ar}
  input: {{ note: Counter.properties.note }},
  decide: ctx => ({{{af} write: {{ row: {{ note: ctx.input.note }} }} }}),
}})"#
    );
    counter_module(
        "active: T.bool(), limit: T.option(T.int({ lo: 0, hi: 1000000 })), note: T.option(T.text({ maxBytes: 48 })),",
        "r => r.active === E.isSome(r.limit)",
        &actions,
        "seed, assign, toggle, clear, annotate",
        with_goal,
    )
}

#[test]
fn optional_fallback_induction_proves_guarded_writers_with_and_without_goals() -> Result<()> {
    let seed: &[&str] = &["ctx.input.used > E.orElse(ctx.input.limit, 100)"];
    let record: &[&str] = &["ctx.input.amount > E.orElse(ctx.row.limit, 100)"];
    let raise: &[&str] = &["ctx.row.used > E.orElse(ctx.input.next, 100)"];
    let clear: &[&str] = &["ctx.row.used > 100"];
    for with_goal in [false, true] {
        let source = fallback_source([seed, record, raise, clear, NO], with_goal);
        assert_checked_proof(&source, with_goal, &FALLBACK_WRITERS)?;
    }
    Ok(())
}

#[test]
fn optional_fallback_induction_rejects_missing_wrong_field_and_unreachable_writers() -> Result<()> {
    let seed: &[&str] = &["ctx.input.used > E.orElse(ctx.input.limit, 100)"];
    let record: &[&str] = &["ctx.input.amount > E.orElse(ctx.row.limit, 100)"];
    let raise: &[&str] = &["ctx.row.used > E.orElse(ctx.input.next, 100)"];
    let clear: &[&str] = &["ctx.row.used > 100"];
    let wrong_seed: &[&str] = &["ctx.input.used > E.orElse(ctx.input.other, 100)"];
    let wrong_record: &[&str] = &["ctx.row.used > E.orElse(ctx.row.limit, 100)"];
    let wrong_raise: &[&str] = &["ctx.row.used > E.orElse(ctx.input.other, 100)"];
    let blocked_clear: &[&str] = &["E.isSome(ctx.row.limit)", "!E.isSome(ctx.row.limit)"];
    for guards in [
        [NO, record, raise, clear, NO],
        [seed, NO, raise, clear, NO],
        [seed, record, NO, clear, NO],
        [seed, record, raise, NO, NO],
        [wrong_seed, record, raise, clear, NO],
        [seed, wrong_record, raise, clear, NO],
        [seed, record, wrong_raise, clear, NO],
        [seed, record, raise, blocked_clear, NO],
    ] {
        assert_unproved(&fallback_source(guards, false), false)?;
    }
    assert_unproved(&fallback_source([seed, NO, raise, clear, NO], true), true)
}

#[test]
fn optional_presence_induction_proves_guarded_writers_and_rejects_gaps() -> Result<()> {
    let seed: &[&str] = &["ctx.input.active !== E.isSome(ctx.input.limit)"];
    let assign: &[&str] = &["!ctx.row.active"];
    let toggle: &[&str] = &["ctx.input.active !== E.isSome(ctx.input.limit)"];
    let wrong: &[&str] = &["ctx.input.active !== E.isSome(ctx.input.other)"];
    let inactive: &[&str] = &["ctx.input.active || E.isSome(ctx.input.limit)"];
    for with_goal in [false, true] {
        let source = presence_source([seed, assign, toggle, NO, NO], with_goal);
        assert_checked_proof(&source, with_goal, &PRESENCE_WRITERS)?;
    }
    for guards in [
        [NO, assign, toggle, NO, NO],
        [seed, NO, toggle, NO, NO],
        [seed, assign, NO, NO, NO],
        [wrong, assign, toggle, NO, NO],
        [seed, assign, wrong, NO, NO],
        [inactive, assign, inactive, NO, NO],
    ] {
        assert_unproved(&presence_source(guards, false), false)?;
    }
    Ok(())
}

#[test]
fn optional_induction_rejects_vacuously_blocked_actions() -> Result<()> {
    let block_in: &[&str] = &["E.isSome(ctx.input.limit)", "!E.isSome(ctx.input.limit)"];
    let block_next: &[&str] = &["E.isSome(ctx.input.next)", "!E.isSome(ctx.input.next)"];
    let block_row: &[&str] = &["E.isSome(ctx.row.limit)", "!E.isSome(ctx.row.limit)"];
    let record: &[&str] = &["ctx.input.amount > E.orElse(ctx.row.limit, 100)"];
    let raise: &[&str] = &["ctx.row.used > E.orElse(ctx.input.next, 100)"];
    let clear: &[&str] = &["ctx.row.used > 100"];
    for with_goal in [false, true] {
        let all_blocked = fallback_source(
            [block_in, block_row, block_next, block_row, block_row],
            with_goal,
        );
        assert_unproved(&all_blocked, with_goal)?;
    }
    let blocked_seed = fallback_source([block_in, record, raise, clear, NO], false);
    assert_unproved(&blocked_seed, false)
}

fn scalar_metadata_source([seed, record]: [&[&str]; 2], with_goal: bool) -> String {
    let (sr, _, sf) = clause(seed, None);
    let (rr, _, rf) = clause(record, None);
    let actions = format!(
        r#"export const seed = Norn.action(cap, {{
  id: "seed",
  produces: {{ row: Counter }},{sr}
  input: {{ used: Counter.properties.used, limit: Counter.properties.limit, rate: T.decimal({{ scale: 4, lo: "0.0000", hi: "1.0000" }}) }},
  decide: ctx => ({{{sf} write: {{ row: {{ used: ctx.input.used, limit: ctx.input.limit, rate: ctx.input.rate }} }} }}),
}})

export const record = Norn.action(cap, {{
  id: "record",
  pins: {{ row: Counter }},{rr}
  input: {{ amount: Counter.properties.used }},
  decide: ctx => ({{{rf} write: {{ row: {{ used: ctx.input.amount }} }} }}),
}})

export const reprice = Norn.action(cap, {{
  id: "reprice",
  pins: {{ row: Counter }},
  input: {{ next: T.decimal({{ scale: 4, lo: "0.0000", hi: "1.0000" }}) }},
  decide: ctx => ({{ write: {{ row: {{ rate: ctx.input.next }} }} }}),
}})

export const clear = Norn.action(cap, {{
  id: "clear",
  pins: {{ row: Counter }},
  decide: ctx => ({{ write: {{ row: {{ rate: null }} }} }}),
}})"#
    );
    counter_module(
        r#"used: T.decimal({ scale: 2, lo: "0.00", hi: "1000.00" }), limit: T.decimal({ scale: 2, lo: "0.00", hi: "1000.00" }), rate: T.option(T.decimal({ scale: 4, lo: "0.0000", hi: "1.0000" })),"#,
        "r => r.used <= r.limit",
        &actions,
        "seed, record, reprice, clear",
        with_goal,
    )
}

#[test]
fn scalar_to_optional_cross_scale_metadata_stays_outside_proof_slice() -> Result<()> {
    let seed: &[&str] = &["ctx.input.used > ctx.input.limit"];
    let record: &[&str] = &["ctx.input.amount > ctx.row.limit"];
    let wrong_record: &[&str] = &["ctx.row.used > ctx.row.limit"];
    let reversed_record: &[&str] = &["ctx.input.amount < ctx.row.limit"];
    for with_goal in [false, true] {
        let source = scalar_metadata_source([seed, record], with_goal);
        assert_checked_proof(&source, with_goal, &METADATA_WRITERS)?;
        let report = check(&source, true)?;
        assert_eq!(
            counter_object(&report)?["analysis"]["checkedFields"],
            json!(["limit", "used"])
        );
    }
    for guards in [
        [NO, record],
        [seed, NO],
        [seed, wrong_record],
        [seed, reversed_record],
    ] {
        assert_unproved(&scalar_metadata_source(guards, false), false)?;
    }
    assert_unproved(&scalar_metadata_source([seed, wrong_record], true), true)
}

const OPTIONAL_ARITH_WRITERS: [&str; 3] = ["cap.adjust", "cap.open", "cap.seed"];

fn optional_arith_source(
    used_hi: i64,
    limit_lo: i64,
    adjust_expr: &str,
    [seed, open, adjust]: [&[&str]; 3],
    with_goal: bool,
) -> String {
    let (sr, _, sf) = clause(seed, None);
    let (or, _, of) = clause(open, None);
    let (ar, _, af) = clause(adjust, None);
    let actions = format!(
        r#"export const seed = Norn.action(cap, {{
  id: "seed",
  produces: {{ row: Counter }},{sr}
  input: {{ used: Counter.properties.used, note: Counter.properties.note }},
  decide: ctx => ({{{sf} write: {{ row: {{ used: ctx.input.used, limit: null, note: ctx.input.note }} }} }}),
}})

export const open = Norn.action(cap, {{
  id: "open",
  produces: {{ row: Counter }},{or}
  input: {{ used: Counter.properties.used, base: T.int({{ lo: 5, hi: 60 }}), bonus: T.int({{ lo: 5, hi: 60 }}), note: Counter.properties.note }},
  decide: ctx => ({{{of} write: {{ row: {{ used: ctx.input.used, limit: E.add(ctx.input.base, ctx.input.bonus), note: ctx.input.note }} }} }}),
}})

export const adjust = Norn.action(cap, {{
  id: "adjust",
  pins: {{ row: Counter }},{ar}
  input: {{ step: T.int({{ lo: 1, hi: 60 }}) }},
  decide: ctx => ({{{af} write: {{ row: {{ limit: {adjust_expr} }} }} }}),
}})"#
    );
    counter_module(
        &format!(
            "used: T.int({{ lo: 0, hi: {used_hi} }}), limit: T.option(T.int({{ lo: {limit_lo}, hi: 100 }})), note: T.option(T.text({{ maxBytes: 48 }})),"
        ),
        "r => r.used <= E.orElse(r.limit, 10)",
        &actions,
        "seed, open, adjust",
        with_goal,
    )
}

#[test]
fn optional_arith_induction_proves_guarded_writes_and_rejects_gaps() -> Result<()> {
    let sub = "E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step)";
    let seed: &[&str] = &["ctx.input.used > 10"];
    let seed_wrong: &[&str] = &["ctx.input.used > 11"];
    let open: &[&str] = &[
        "E.add(ctx.input.base, ctx.input.bonus) > 100",
        "ctx.input.used > E.add(ctx.input.base, ctx.input.bonus)",
    ];
    let open_no_range: &[&str] = &["ctx.input.used > E.add(ctx.input.base, ctx.input.bonus)"];
    let open_wrong_hi: &[&str] = &[
        "E.add(ctx.input.base, ctx.input.bonus) > 101",
        "ctx.input.used > E.add(ctx.input.base, ctx.input.bonus)",
    ];
    let open_no_law: &[&str] = &["E.add(ctx.input.base, ctx.input.bonus) > 100"];
    let open_blocked: &[&str] = &[
        "E.add(ctx.input.base, ctx.input.bonus) > 100",
        "E.add(ctx.input.base, ctx.input.bonus) <= 100",
    ];
    let adjust: &[&str] = &[
        "E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step) < 5",
        "ctx.row.used > E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step)",
    ];
    let adjust_no_range: &[&str] =
        &["ctx.row.used > E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step)"];
    let adjust_wrong_lo: &[&str] = &[
        "E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step) < 4",
        "ctx.row.used > E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step)",
    ];
    let adjust_no_law: &[&str] = &["E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step) < 5"];
    let adjust_blocked: &[&str] = &[
        "E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step) < 5",
        "E.sub(E.orElse(ctx.row.limit, 10), ctx.input.step) >= 5",
    ];
    for with_goal in [false, true] {
        let source = optional_arith_source(100, 5, sub, [seed, open, adjust], with_goal);
        assert_checked_proof(&source, with_goal, &OPTIONAL_ARITH_WRITERS)?;
    }
    for guards in [
        [NO, open, adjust],
        [seed_wrong, open, adjust],
        [seed, NO, adjust],
        [seed, open_no_range, adjust],
        [seed, open_wrong_hi, adjust],
        [seed, open_no_law, adjust],
        [seed, open_blocked, adjust],
        [seed, open, NO],
        [seed, open, adjust_no_range],
        [seed, open, adjust_wrong_lo],
        [seed, open, adjust_no_law],
        [seed, open, adjust_blocked],
    ] {
        assert_unproved(&optional_arith_source(100, 5, sub, guards, false), false)?;
    }
    assert_unproved(
        &optional_arith_source(100, 5, sub, [seed, open_no_range, adjust], true),
        true,
    )
}

#[test]
fn optional_arith_rejects_escaping_sum_even_when_law_holds_on_all_stored_values() -> Result<()> {
    let add = "E.add(E.orElse(ctx.row.limit, 10), ctx.input.step)";
    let open: &[&str] = &["E.add(ctx.input.base, ctx.input.bonus) > 100"];
    let open_wrong_hi: &[&str] = &["E.add(ctx.input.base, ctx.input.bonus) > 101"];
    let open_blocked: &[&str] = &[
        "E.add(ctx.input.base, ctx.input.bonus) > 100",
        "E.add(ctx.input.base, ctx.input.bonus) <= 100",
    ];
    let adjust: &[&str] = &["E.add(E.orElse(ctx.row.limit, 10), ctx.input.step) > 100"];
    let adjust_wrong_hi: &[&str] = &["E.add(E.orElse(ctx.row.limit, 10), ctx.input.step) > 101"];
    let adjust_blocked: &[&str] = &[
        "E.add(E.orElse(ctx.row.limit, 10), ctx.input.step) > 100",
        "E.add(E.orElse(ctx.row.limit, 10), ctx.input.step) <= 100",
    ];
    for with_goal in [false, true] {
        let source = optional_arith_source(10, 10, add, [NO, open, adjust], with_goal);
        assert_checked_proof(&source, with_goal, &OPTIONAL_ARITH_WRITERS)?;
    }
    for guards in [
        [NO, NO, adjust],
        [NO, open_wrong_hi, adjust],
        [NO, open_blocked, adjust],
        [NO, open, NO],
        [NO, open, adjust_wrong_hi],
        [NO, open, adjust_blocked],
    ] {
        assert_unproved(&optional_arith_source(10, 10, add, guards, false), false)?;
    }
    assert_unproved(
        &optional_arith_source(10, 10, add, [NO, NO, adjust], true),
        true,
    )
}
