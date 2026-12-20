use super::{Result, preservation::check_row};

const LAW: &str = "rec.item.within_limit";
const WRITERS: [&str; 3] = ["rec.annotate", "rec.create", "rec.update"];

fn item_source(guarded_update: bool) -> String {
    let (refusal, refuse) = if guarded_update {
        (
            " refusal: [overLimit],",
            " refuse: [Norn.refuseIf(ctx.input.amount > ctx.item.limit, overLimit)],",
        )
    } else {
        ("", "")
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Tag = Norn.object(rec, {{ name: "Tag", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{
    currency: T.currency(),
    amount: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00", currencySource: {{ property: "currency" }}, additivity: {{ kind: "additive" }} }}),
    limit: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00" }}),
    note: T.text({{ maxBytes: 48 }}),
  }},
  links: {{ tag: T.link(Tag, "one") }},
  invariants: {{ within_limit: (r) => r.amount <= r.limit }},
}})
export const overLimit = Norn.refusal(rec, {{ code: "over_limit", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create", pins: {{ tag: Tag }}, produces: {{ item: Item }}, refusal: [overLimit],
  input: {{ currency: Item.properties.currency, amount: Item.properties.amount, limit: Item.properties.limit, note: Item.properties.note }},
  decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.input.amount > ctx.input.limit, overLimit)], write: {{ item: {{ currency: ctx.input.currency, amount: ctx.input.amount, limit: ctx.input.limit, note: ctx.input.note, tag: ctx.tag }} }} }}),
}})
export const update = Norn.action(rec, {{
  id: "update", pins: {{ item: Item }},{refusal}
  input: {{ amount: Item.properties.amount }},
  decide: (ctx) => ({{{refuse} write: {{ item: {{ amount: ctx.input.amount }} }} }}),
}})
export const annotate = Norn.action(rec, {{
  id: "annotate", pins: {{ item: Item }},
  input: {{ note: Item.properties.note }},
  decide: (ctx) => ({{ write: {{ item: {{ note: ctx.input.note }} }} }}),
}})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, update, annotate] }} }})"#
    )
}

fn check_item(source: &str, proved: bool) -> Result<Option<String>> {
    check_row(source, "rec.Item", &[LAW], &WRITERS, LAW, proved)
}

#[test]
fn currency_decimal_preservation_covers_all_writers_and_drops_without_guard() -> Result<()> {
    assert!(check_item(&item_source(true), true)?.is_some());
    assert!(check_item(&item_source(false), false)?.is_none());
    Ok(())
}
