use std::fmt::Write as _;

use serde_json::{Value, json};

use super::{FORCE_WRITER, Result, assert_checked_proof, assert_unproved, check, counter_object};

const GUARD: &str = "ctx.input.amount > ctx.row.limit";
const WRITERS: [&str; 3] = ["cap.annotate", "cap.record", "cap.seed"];
const RAISE: [&str; 3] = [
    "next: Counter.properties.limit",
    "ctx.input.next < ctx.row.limit",
    "limit: ctx.input.next",
];
const EDIT: [&str; 3] = [
    "amount: Counter.properties.used",
    GUARD,
    "used: ctx.input.amount",
];
const ANNOTATE: &str = r#"
export const annotate = Norn.action(cap, { id: "annotate", pins: { row: Counter }, input: { note: Counter.properties.meta_00 }, decide: (ctx) => ({ write: { row: { meta_00: ctx.input.note } } }) })"#;

fn sum_expr(prefix: &str, count: usize, head: Option<&str>) -> Result<String> {
    let mut terms: Vec<String> = head.into_iter().map(str::to_owned).collect();
    terms.extend((0..count).map(|i| format!("{prefix}{i:02}")));
    while terms.len() > 1 {
        let mut next = Vec::new();
        let mut iter = terms.into_iter();
        while let Some(left) = iter.next() {
            next.push(match iter.next() {
                Some(right) => format!("E.add({left}, {right})"),
                None => left,
            });
        }
        terms = next;
    }
    terms.into_iter().next().ok_or_else(|| "empty sum".into())
}

fn record_action(slots: usize, meta: usize, rec_in: usize) -> Result<String> {
    let [ins, guard, wr] = if slots > 0 { RAISE } else { EDIT };
    let (mut ins, mut guard, mut wr) = (ins.to_owned(), guard.to_owned(), wr.to_owned());
    if slots == 0 && rec_in > 1 {
        ins = "p00: T.int({ lo: 0, hi: 10 })".to_owned();
        for i in 1..rec_in {
            write!(ins, ", p{i:02}: T.int({{ lo: 0, hi: 10 }})")?;
        }
        let total = sum_expr("ctx.input.p", rec_in, None)?;
        guard = format!("{total} > ctx.row.limit");
        wr = format!("used: {total}");
    }
    if slots == 0 && meta > 0 {
        ins.push_str(", note: Counter.properties.meta_00");
        wr.push_str(", meta_00: ctx.input.note");
    }
    Ok(format!(
        r#"export const record = Norn.action(cap, {{ id: "record", pins: {{ row: Counter }}, refusal: [overLimit], input: {{ {ins} }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({guard}, overLimit)], write: {{ row: {{ {wr} }} }} }}) }})"#,
    ))
}

fn src([slots, meta, extra_in, rec_in]: [usize; 4], meta_in: bool, actor: bool) -> Result<String> {
    let (mut props, mut seed_in, mut seed_wr) = (String::new(), String::new(), String::new());
    if actor {
        props.push_str(", owner: T.text({ maxBytes: 256 })");
        seed_wr.push_str(", owner: ctx.actor.id");
    }
    for i in 0..slots {
        write!(props, ", slot_{i:02}: T.int({{ lo: 0, hi: 10 }})")?;
        write!(seed_wr, ", slot_{i:02}: 0")?;
    }
    for i in 0..meta {
        let (ty, lit) = if i.is_multiple_of(2) {
            ("T.text({ maxBytes: 48 })", r#""a""#)
        } else {
            ("T.option(T.text({ maxBytes: 48 }))", "null")
        };
        write!(props, ", meta_{i:02}: {ty}")?;
        if meta_in {
            write!(seed_in, ", meta_{i:02}: Counter.properties.meta_{i:02}")?;
            write!(seed_wr, ", meta_{i:02}: ctx.input.meta_{i:02}")?;
        } else {
            write!(seed_wr, ", meta_{i:02}: {lit}")?;
        }
    }
    for i in 0..extra_in {
        write!(seed_in, ", extra_{i:02}: T.text({{ maxBytes: 32 }})")?;
    }
    let lhs = sum_expr("r.slot_", slots, Some("r.used"))?;
    let record = record_action(slots, meta, rec_in)?;
    let (annotate, grants) = if meta > 0 {
        (ANNOTATE, "seed, record, annotate")
    } else {
        ("", "seed, record")
    };
    Ok(format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const cap = Norn.domain({{ namespace: "cap", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "cap.access" }})
export const Counter = Norn.object(cap, {{ name: "Counter", implements: ["core.Process"], properties: {{ used: T.int({{ lo: 0, hi: 1000 }}), limit: T.int({{ lo: 0, hi: 1000 }}){props} }} }})
export const bounded = Norn.law(cap, {{ id: "bounded", on: Counter, invariant: (r) => {lhs} <= r.limit }})
export const overLimit = Norn.refusal(cap, {{ code: "over_limit", status: "precondition" }})
export const seed = Norn.action(cap, {{ id: "seed", produces: {{ row: Counter }}, refusal: [overLimit], input: {{ used: Counter.properties.used, limit: Counter.properties.limit{seed_in} }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.input.used > ctx.input.limit, overLimit)], write: {{ row: {{ used: ctx.input.used, limit: ctx.input.limit{seed_wr} }} }} }}) }})
{record}{annotate}
export const access = Norn.access(cap, {{ id: "access", roles: ["writer"], grants: {{ writer: [{grants}] }} }})"#,
    ))
}

fn assert_proved(source: &str, fields: &Value) -> Result<String> {
    let digest = assert_checked_proof(source, false, &WRITERS)?;
    let report = check(source, true)?;
    let got = counter_object(&report)?.pointer("/analysis/checkedFields");
    assert_eq!(got, Some(fields));
    Ok(digest)
}

#[test]
fn wide_record_with_extra_metadata_proves_projected_fields_and_rejects_breaks() -> Result<()> {
    let base = src([0, 20, 0, 0], true, true)?;
    let fields = json!(["limit", "used"]);
    let digest = assert_proved(&base, &fields)?;
    let edited = base.replacen(
        "meta_02: T.text({ maxBytes: 48",
        "meta_02: T.text({ maxBytes: 40",
        1,
    );
    assert_ne!(edited, base);
    assert_ne!(assert_proved(&edited, &fields)?, digest);
    let rec_ref = "pins: { row: Counter }, refusal: [overLimit],";
    let guard_clause = format!("refuse: [Norn.refuseIf({GUARD}, overLimit)], ");
    let force_decl = format!("{FORCE_WRITER}\nexport const access =");
    for broken in [
        base.replace(GUARD, "ctx.input.amount < ctx.row.limit"),
        base.replacen(rec_ref, "pins: { row: Counter },", 1)
            .replace(&guard_clause, ""),
        base.replace("annotate]", "annotate, force]")
            .replace("export const access =", &force_decl),
    ] {
        assert_ne!(broken, base);
        assert_unproved(&broken, false)?;
    }
    Ok(())
}

fn assert_limit(source: &str, reason: &str) -> Result<()> {
    let report = check(source, true)?;
    let row = counter_object(&report)?;
    let why = row.pointer("/analysis/reason").and_then(Value::as_str);
    assert!(why.is_some_and(|s| s.ends_with(reason)), "{why:?}");
    assert_unproved(source, false)
}

#[test]
fn connected_projected_fields_and_inputs_enforce_sixteen_cap() -> Result<()> {
    let mut expected = vec!["limit".to_owned()];
    expected.extend((0..14).map(|i| format!("slot_{i:02}")));
    expected.push("used".to_owned());
    assert_proved(&src([14, 4, 0, 0], true, false)?, &json!(expected))?;
    let reason = "more than 16 fields in a writer condition";
    assert_limit(&src([15, 0, 0, 0], false, false)?, reason)?;
    assert_proved(&src([0, 4, 0, 16], true, false)?, &json!(["limit", "used"]))?;
    assert_limit(&src([0, 0, 0, 17], false, false)?, reason)
}

#[test]
fn raw_field_and_parameter_caps_allow_thirty_two_and_reject_thirty_three() -> Result<()> {
    assert_proved(&src([0, 29, 0, 0], true, true)?, &json!(["limit", "used"]))?;
    assert_limit(
        &src([0, 30, 0, 0], false, true)?,
        "more than 32 fields in a record declaration",
    )?;
    for over in [
        src([0, 29, 1, 0], true, true)?,
        src([0, 0, 31, 0], false, false)?,
    ] {
        assert_limit(&over, "more than 32 fields in a writer input")?;
    }
    Ok(())
}
