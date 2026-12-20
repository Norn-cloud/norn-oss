use super::{Result, preservation::check_row};

const LAW: &str = "rec.item.non_negative";
const WRITERS: [&str; 2] = ["rec.create", "rec.fulfill"];

fn peer_pin_source(guard: Option<&str>) -> String {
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
export const Shipment = Norn.object(rec, {{
  name: "Shipment", implements: ["core.Process"],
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
export const create = Norn.action(rec, {{
  id: "create", produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ remaining: Item.properties.remaining, note: Item.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.input.remaining < 0, overLimit)],
    write: {{ item: {{ remaining: ctx.input.remaining, fulfilled: 0, note: ctx.input.note }} }},
  }}),
}})
export const fulfill = Norn.action(rec, {{
  id: "fulfill", pins: {{ item: Item, peer: Shipment }},{refusal}
  input: {{ allocation: T.int({{ lo: 0, hi: 50 }}) }},
  decide: (ctx) => ({{{refuse} write: {{ item: {{ remaining: ctx.input.allocation - ctx.peer.qty, fulfilled: ctx.peer.qty }} }} }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, fulfill] }} }})"#
    )
}

fn check_item(source: &str, proved: bool) -> Result<Option<String>> {
    check_row(source, "rec.Item", &[LAW], &WRITERS, LAW, proved)
}

#[test]
fn direct_peer_pin_reads_prove_local_law_and_decline_missing_or_weak_guard() -> Result<()> {
    let guarded = peer_pin_source(Some(
        "Norn.refuseIf(ctx.peer.qty > ctx.input.allocation, overLimit)",
    ));
    assert!(check_item(&guarded, true)?.is_some());

    for guard in [
        None,
        Some("Norn.refuseIf(ctx.peer.qty > ctx.input.allocation + 1, overLimit)"),
        Some("Norn.refuseIf(ctx.peer.forecast > ctx.input.allocation, overLimit)"),
    ] {
        let unproved = peer_pin_source(guard);
        assert!(check_item(&unproved, false)?.is_none());
    }
    Ok(())
}
