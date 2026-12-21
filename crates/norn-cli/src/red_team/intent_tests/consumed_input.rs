use serde_json::{Value, json};

use super::journal::find;
use super::preservation::{check_grades, check_row};
use super::{Result, check};

const LAW: &str = "rec.item.non_negative";
const PINNED_WRITERS: [&str; 2] = ["rec.create", "rec.fulfill"];
const PRODUCED_WRITERS: [&str; 1] = ["rec.issue"];
const CONSUMED_TARGET_WRITERS: [&str; 2] = ["rec.close", "rec.create"];
const GUARD_ALLOWANCE: &str = "Norn.refuseIf(ctx.peer.qty > ctx.input.allowance, overLimit)";
const WEAK_GUARDS: [Option<&str>; 3] = [
    None,
    Some("Norn.refuseIf(ctx.peer.qty > ctx.input.allowance + 1, overLimit)"),
    Some("Norn.refuseIf(ctx.peer.forecast > ctx.input.allowance, overLimit)"),
];

const CONSUMED_TARGET_SOURCE: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const rec = Norn.domain({ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" })
export const Item = Norn.object(rec, {
  name: "Item", implements: ["core.Process"], consumption: "affine",
  properties: {
    remaining: T.int({ lo: -50, hi: 50 }),
    note: T.text({ maxBytes: 48 }),
  },
  lifecycle: { states: ["open", "spent"], initial: "open" },
  invariants: { non_negative: (r) => r.remaining >= 0 },
})
export const alreadySpent = Norn.refusal(rec, { code: "already_spent", status: "conflict" })
export const overLimit = Norn.refusal(rec, { code: "over_limit", status: "precondition" })
export const create = Norn.action(rec, {
  id: "create", produces: { item: Item }, refusal: [overLimit],
  input: { remaining: Item.properties.remaining, note: Item.properties.note },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.remaining < 0, overLimit)],
    write: { item: { remaining: ctx.input.remaining, note: ctx.input.note, status: "open" } },
  }),
})
export const close = Norn.action(rec, {
  id: "close", consumes: { item: Item }, refusal: [alreadySpent, overLimit],
  input: { remaining: Item.properties.remaining },
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.item.status !== "open", alreadySpent),
      Norn.refuseIf(ctx.input.remaining < 0, overLimit),
    ],
    write: { item: { remaining: ctx.input.remaining, status: "spent" } },
  }),
})
export const access = Norn.access(rec, { id: "access", roles: ["editor"], grants: { editor: [create, close] } })"#;

fn pinned_target_source(guard: Option<&str>) -> String {
    let (refusal, refuse) = match guard {
        Some(expr) => ("alreadySpent, overLimit", format!(", {expr}")),
        None => ("alreadySpent", String::new()),
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Ticket = Norn.object(rec, {{
  name: "Ticket", implements: ["core.Process"], consumption: "affine",
  properties: {{ qty: T.int({{ lo: 1, hi: 50 }}), forecast: T.int({{ lo: 1, hi: 50 }}) }},
  lifecycle: {{ states: ["open", "spent"], initial: "open" }},
}})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    remaining: T.int({{ lo: -50, hi: 50 }}),
    fulfilled: T.int({{ lo: 0, hi: 50 }}),
    note: T.text({{ maxBytes: 48 }}),
  }},
  invariants: {{ non_negative: (r) => r.remaining >= 0 }},
}})
export const alreadySpent = Norn.refusal(rec, {{ code: "already_spent", status: "conflict" }})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create", produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ remaining: Item.properties.remaining, note: Item.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.input.remaining < 0, overLimit)],
    write: {{ item: {{ remaining: ctx.input.remaining, fulfilled: 0, note: ctx.input.note }} }},
  }}),
}})
export const fulfill = Norn.action(rec, {{
  id: "fulfill", consumes: {{ peer: Ticket }}, pins: {{ item: Item }}, refusal: [{refusal}],
  input: {{ allowance: T.int({{ lo: 0, hi: 50 }}) }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.peer.status !== "open", alreadySpent){refuse}],
    write: {{
      peer: {{ status: "spent" }},
      item: {{ remaining: ctx.input.allowance - ctx.peer.qty, fulfilled: ctx.peer.qty }},
    }},
  }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, fulfill] }} }})"#
    )
}

fn produced_target_source(guard: Option<&str>) -> String {
    let (refusal, refuse) = match guard {
        Some(expr) => (" refusal: [overLimit],", format!(" refuse: [{expr}],")),
        None => ("", String::new()),
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Pass = Norn.object(rec, {{
  name: "Pass", implements: ["core.Process"], consumption: "affine",
  properties: {{ qty: T.int({{ lo: 1, hi: 50 }}), forecast: T.int({{ lo: 1, hi: 50 }}) }},
}})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    remaining: T.int({{ lo: -50, hi: 50 }}),
    fulfilled: T.int({{ lo: 0, hi: 50 }}),
    note: T.text({{ maxBytes: 48 }}),
  }},
  invariants: {{ non_negative: (r) => r.remaining >= 0 }},
}})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const issue = Norn.action(rec, {{
  id: "issue", consumes: {{ peer: Pass }}, produces: {{ item: Item }},{refusal}
  input: {{ allowance: T.int({{ lo: 0, hi: 50 }}), note: Item.properties.note }},
  decide: (ctx) => ({{{refuse} write: {{ item: {{ remaining: ctx.input.allowance - ctx.peer.qty, fulfilled: ctx.peer.qty, note: ctx.input.note }} }} }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [issue] }} }})"#
    )
}

fn assert_peer_read(source: &str, writer: &str, expected: &Value) -> Result<()> {
    let report = check(source, true)?;
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "rec.Item",
    )?;
    let pointer = format!("/preservation/{LAW}/writerCertificates/{writer}/peerReads");
    let reads = row
        .pointer(&pointer)
        .and_then(Value::as_array)
        .ok_or("missing peerReads")?;
    assert!(reads.contains(expected), "{reads:?}");
    Ok(())
}

#[test]
fn consumed_peer_reads_prove_pinned_target_and_decline_weak_guards() -> Result<()> {
    let guarded = pinned_target_source(Some(GUARD_ALLOWANCE));
    assert!(check_row(&guarded, "rec.Item", &[LAW], &PINNED_WRITERS, LAW, true)?.is_some());
    assert_peer_read(&guarded, "rec.fulfill", &json!(["peer", "qty"]))?;
    check_grades(&guarded, 1)?;

    for guard in WEAK_GUARDS {
        let unproved = pinned_target_source(guard);
        assert!(check_row(&unproved, "rec.Item", &[LAW], &PINNED_WRITERS, LAW, false)?.is_none());
        check_grades(&unproved, 1)?;
    }
    Ok(())
}

#[test]
fn consumed_peer_reads_prove_produced_target_and_decline_weak_guards() -> Result<()> {
    let guarded = produced_target_source(Some(GUARD_ALLOWANCE));
    assert!(check_row(&guarded, "rec.Item", &[LAW], &PRODUCED_WRITERS, LAW, true)?.is_some());
    assert_peer_read(&guarded, "rec.issue", &json!(["peer", "qty"]))?;
    check_grades(&guarded, 1)?;

    for guard in WEAK_GUARDS {
        let unproved = produced_target_source(guard);
        assert!(check_row(&unproved, "rec.Item", &[LAW], &PRODUCED_WRITERS, LAW, false)?.is_none());
        check_grades(&unproved, 1)?;
    }
    Ok(())
}

#[test]
fn consumed_target_keeps_unknown_grade_and_checks_each_final_write() -> Result<()> {
    let source = CONSUMED_TARGET_SOURCE;
    let guard = "Norn.refuseIf(ctx.input.remaining < 0, overLimit),";
    assert_eq!(source.matches(guard).count(), 1);
    let weak = source.replace(guard, "Norn.refuseIf(ctx.input.remaining < -1, overLimit),");
    for (definition, guarded) in [(source, true), (weak.as_str(), false)] {
        let proof = check_row(
            definition,
            "rec.Item",
            &[LAW],
            &CONSUMED_TARGET_WRITERS,
            LAW,
            guarded,
        )?;
        assert_eq!(proof.is_some(), guarded);
        check_grades(definition, 1)?;
    }
    Ok(())
}
