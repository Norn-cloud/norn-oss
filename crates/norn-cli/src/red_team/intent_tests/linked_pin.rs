use norn_checker_wasm::analyze_obligations_json;
use serde_json::{Value, json};

use super::journal::{find, s};
use super::preservation::check_row;
use super::{Result, context, fixture_envelopes};

const DIRECT: &str = "rec.item.within_limit";
const LAWS: [&str; 2] = ["rec.active_depot", DIRECT];
const WRITERS: [&str; 2] = ["rec.create", "rec.fulfill"];
const ACTION_SLOT: &str = "/payload/extensions/norn.v2~11.0.0/action";
const FULFILL_SLICES: [&str; 3] = [
    "/slice",
    "/writes/0/rule/slice",
    "/preconditions/0/rule/slice",
];

fn linked_source(guard: Option<&str>, write_expr: &str) -> String {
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
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Depot = Norn.object(rec, {{ name: "Depot", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    base: T.int({{ lo: 0, hi: 50 }}),
    amount: T.int({{ lo: 0, hi: 100 }}),
    limit: T.int({{ lo: 0, hi: 100 }}),
    note: T.text({{ maxBytes: 48 }}),
  }},
  links: {{ depot: T.link(Depot, "one") }},
  invariants: {{ within_limit: (r) => r.amount <= r.limit }},
}})
export const activeDepot = Norn.law(rec, {{ id: "active_depot", on: Item, invariant: (r) => r.depot.active }})
export const Order = Norn.object(rec, {{
  name: "Order", implements: ["core.Process"],
  properties: {{ cap: T.int({{ lo: 0, hi: 50 }}) }},
  links: {{ item: T.link(Item, "one") }},
}})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create", pins: {{ depot: Depot }}, produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ base: Item.properties.base, amount: Item.properties.amount, limit: Item.properties.limit, note: Item.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.input.amount > ctx.input.limit, overLimit)],
    write: {{ item: {{ base: ctx.input.base, amount: ctx.input.amount, limit: ctx.input.limit, note: ctx.input.note, depot: ctx.depot }} }},
  }}),
}})
export const fulfill = Norn.action(rec, {{
  id: "fulfill", pins: {{ order: Order, item: Item }},{refusal}
  input: {{ delta: T.int({{ lo: 0, hi: 50 }}) }},
  decide: (ctx) => ({{{refuse} write: {{ item: {{ amount: {write_expr} }} }} }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, fulfill] }} }})"#
    )
}

fn compile_envelopes(source: &str, ctx: &str) -> Result<Vec<Value>> {
    let raw = fixture_envelopes("rec.ts", source)?;
    let stripped = crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&raw, ctx)?;
    Ok(serde_json::from_str(&stripped)?)
}

fn action_mut<'a>(artifacts: &'a mut [Value], action_id: &str) -> Result<&'a mut Value> {
    artifacts
        .iter_mut()
        .filter_map(|artifact| artifact.pointer_mut(ACTION_SLOT))
        .find(|action| s(action, "/contract/actionId") == Some(action_id))
        .ok_or_else(|| format!("missing action {action_id}").into())
}

fn slice_entry_mut<'a>(slice: &'a mut Value, alias: &str) -> Result<&'a mut Value> {
    slice
        .as_array_mut()
        .ok_or("missing slice array")?
        .iter_mut()
        .find(|entry| s(entry, "/name") == Some(alias))
        .ok_or_else(|| format!("missing slice entry {alias}").into())
}

fn set_slice_field(
    action: &mut Value,
    pointers: &[&str],
    alias: &str,
    field: &str,
    value: &Value,
) -> Result<()> {
    for &pointer in pointers {
        let slice = action.pointer_mut(pointer).ok_or(pointer)?;
        slice_entry_mut(slice, alias)?
            .as_object_mut()
            .ok_or("slice object")?
            .insert(field.to_owned(), value.clone());
    }
    Ok(())
}

fn direct_entry(artifacts: &[Value], ctx: &str) -> Result<Value> {
    let encoded = serde_json::to_string(artifacts)?;
    let obligations: Value = serde_json::from_str(&analyze_obligations_json(&encoded, ctx)?)?;
    let row = find(&obligations, "/intent/objects", "/objectType", "rec.Item")?;
    row.pointer(&format!("/preservation/{DIRECT}"))
        .cloned()
        .ok_or_else(|| "missing direct preservation entry".into())
}

fn assert_unknown(artifacts: &[Value], ctx: &str) -> Result<()> {
    let entry = direct_entry(artifacts, ctx)?;
    assert_eq!(s(&entry, "/status"), Some("unknown"), "{entry}");
    assert!(entry.get("digest").is_none() && entry.get("writerCertificates").is_none());
    Ok(())
}

#[test]
fn linked_pin_direct_reads_prove_local_law_and_decline_cross_row_law() -> Result<()> {
    let guarded = linked_source(
        Some("Norn.refuseIf(ctx.item.base + ctx.input.delta > ctx.item.limit, overLimit)"),
        "ctx.item.base + ctx.input.delta",
    );
    let ctx = context();
    let mut envelopes = compile_envelopes(&guarded, &ctx)?;
    let fulfill = action_mut(&mut envelopes, "rec.fulfill")?;
    let expected_key = json!({"link": {"from": "order", "link": "item"}});
    for pointer in FULFILL_SLICES {
        let slice = fulfill.pointer_mut(pointer).ok_or(pointer)?;
        let entry = slice_entry_mut(slice, "item")?;
        assert_eq!(entry.get("key"), Some(&expected_key), "{pointer}: {entry}");
    }
    assert!(check_row(&guarded, "rec.Item", &LAWS, &WRITERS, DIRECT, true)?.is_some());

    let stronger = linked_source(
        Some(
            "Norn.refuseIf(!ctx.item.depot.active || ctx.item.base + ctx.input.delta > ctx.item.limit, overLimit)",
        ),
        "ctx.item.base + ctx.input.delta",
    );
    assert!(check_row(&stronger, "rec.Item", &LAWS, &WRITERS, DIRECT, true)?.is_some());
    let partial = direct_entry(&compile_envelopes(&stronger, &ctx)?, &ctx)?;
    assert_eq!(
        partial.pointer("/writerCertificates/rec.fulfill/weakenedRefusals"),
        Some(&json!(1))
    );
    assert_eq!(
        partial.pointer("/writerCertificates/rec.fulfill/omittedRefusals"),
        Some(&json!(0))
    );
    let unguarded = linked_source(None, "ctx.item.base + ctx.input.delta");
    assert!(check_row(&unguarded, "rec.Item", &LAWS, &WRITERS, DIRECT, false)?.is_none());
    Ok(())
}

#[test]
fn peer_value_used_by_both_guard_and_assignment_preserves_the_local_law() -> Result<()> {
    let source = linked_source(
        Some("Norn.refuseIf(ctx.order.cap + ctx.input.delta > ctx.item.limit, overLimit)"),
        "ctx.order.cap + ctx.input.delta",
    );
    assert!(check_row(&source, "rec.Item", &LAWS, &WRITERS, DIRECT, true)?.is_some());
    let ctx = context();
    let entry = direct_entry(&compile_envelopes(&source, &ctx)?, &ctx)?;
    assert_eq!(
        entry.pointer("/writerCertificates/rec.fulfill/peerReads"),
        Some(&json!([["order", "cap"]]))
    );
    Ok(())
}

#[test]
fn linked_pin_declines_hops_alias_substitution_and_cross_row_predicates() -> Result<()> {
    let cases = [
        (
            "Norn.refuseIf(ctx.item.base + ctx.input.delta > ctx.order.cap, overLimit)",
            "ctx.item.base + ctx.input.delta",
        ),
        (
            "Norn.refuseIf(ctx.item.base + ctx.input.delta > ctx.order.item.limit, overLimit)",
            "ctx.item.base + ctx.input.delta",
        ),
        (
            "Norn.refuseIf(!ctx.item.depot.active && ctx.item.base + ctx.input.delta > ctx.item.limit, overLimit)",
            "ctx.item.base + ctx.input.delta",
        ),
        (
            "Norn.refuseIf(ctx.item.base + ctx.input.delta > ctx.item.limit, overLimit)",
            "ctx.order.cap + ctx.input.delta",
        ),
    ];
    for (guard, write_expr) in cases {
        let source = linked_source(Some(guard), write_expr);
        assert!(check_row(&source, "rec.Item", &LAWS, &WRITERS, DIRECT, false)?.is_none());
    }
    Ok(())
}

#[test]
fn linked_pin_declines_slice_and_binding_mismatches() -> Result<()> {
    let source = linked_source(
        Some("Norn.refuseIf(ctx.item.base + ctx.input.delta > ctx.item.limit, overLimit)"),
        "ctx.item.base + ctx.input.delta",
    );
    let ctx = context();
    let base = compile_envelopes(&source, &ctx)?;
    let baseline = direct_entry(&base, &ctx)?;
    assert_eq!(
        s(&baseline, "/status"),
        Some("checked-implication"),
        "{baseline}"
    );

    for (pointers, field, replacement) in [
        (
            ["/writes/0/rule/slice"].as_slice(),
            "key",
            json!({"link": {"from": "order", "link": "other"}}),
        ),
        (
            ["/writes/0/rule/slice"].as_slice(),
            "key",
            json!("triggerObject"),
        ),
        (FULFILL_SLICES.as_slice(), "optional", json!(true)),
        (
            FULFILL_SLICES.as_slice(),
            "key",
            json!({"link": {"from": "item", "link": "item"}}),
        ),
    ] {
        let mut forged = base.clone();
        let fulfill = action_mut(&mut forged, "rec.fulfill")?;
        set_slice_field(fulfill, pointers, "item", field, &replacement)?;
        assert_unknown(&forged, &ctx)?;
    }

    let mut reversed_bindings = base.clone();
    action_mut(&mut reversed_bindings, "rec.fulfill")?
        .pointer_mut("/contract/bindings")
        .and_then(Value::as_array_mut)
        .ok_or("bindings")?
        .reverse();
    assert_unknown(&reversed_bindings, &ctx)?;

    let mut produced_slice = base;
    let create = action_mut(&mut produced_slice, "rec.create")?;
    let extra = json!({
        "name": "item",
        "objectType": "rec.Item",
        "key": {"link": {"from": "depot", "link": "item"}},
    });
    create
        .pointer_mut("/slice")
        .and_then(Value::as_array_mut)
        .ok_or("create slice")?
        .push(extra.clone());
    for write in create
        .pointer_mut("/writes")
        .and_then(Value::as_array_mut)
        .ok_or("create writes")?
    {
        write
            .pointer_mut("/rule/slice")
            .and_then(Value::as_array_mut)
            .ok_or("create write slice")?
            .push(extra.clone());
    }
    assert_unknown(&produced_slice, &ctx)?;
    Ok(())
}
