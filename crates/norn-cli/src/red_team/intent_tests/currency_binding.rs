use super::Result;
use super::preservation::{check_grades, check_row};

const LAW: &str = "rec.item.currency_match";
const WRITERS: [&str; 4] = ["rec.annotate", "rec.create", "rec.rebind", "rec.update"];
const REBIND_GUARD: &str = "ctx.input.billing_currency !== ctx.input.settlement_currency";
const UPDATE_GUARD: &str = "ctx.input.settlement_currency !== ctx.item.billing_currency";
const WRONG_REBIND: &str = "ctx.input.billing_currency !== ctx.input.other_currency";
const WRONG_UPDATE: &str = "ctx.input.other_currency !== ctx.item.billing_currency";

fn clause(cond: Option<&str>) -> (&'static str, &'static str, String) {
    let Some(c) = cond else {
        return ("", "", String::new());
    };
    let extra = if c.contains("other_currency") {
        ", other_currency: Item.properties.settlement_currency"
    } else {
        ""
    };
    let refuse = format!(" refuse: [Norn.refuseIf({c}, mismatch)],");
    (" refusal: [mismatch],", extra, refuse)
}

fn item_source(rebind_guard: Option<&str>, update_guard: Option<&str>) -> String {
    let (r_refusal, r_extra, r_refuse) = clause(rebind_guard);
    let (u_refusal, u_extra, u_refuse) = clause(update_guard);
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Tag = Norn.object(rec, {{ name: "Tag", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Item = Norn.object(rec, {{
  name: "Item", implements: ["core.Process"],
  properties: {{ billing_currency: T.currency(), settlement_currency: T.currency(), note: T.text({{ maxBytes: 48 }}) }},
  links: {{ tag: T.link(Tag, "one") }},
  invariants: {{ currency_match: (b) => b.billing_currency === b.settlement_currency }},
}})
export const mismatch = Norn.refusal(rec, {{ code: "currency_mismatch", status: "precondition" }})
export const create = Norn.action(rec, {{
  id: "create", pins: {{ tag: Tag }}, produces: {{ item: Item }}, refusal: [mismatch],
  input: {{ billing_currency: Item.properties.billing_currency, settlement_currency: Item.properties.settlement_currency, note: Item.properties.note }},
  decide: (ctx) => ({{ refuse: [Norn.refuseIf({REBIND_GUARD}, mismatch)], write: {{ item: {{ billing_currency: ctx.input.billing_currency, settlement_currency: ctx.input.settlement_currency, note: ctx.input.note, tag: ctx.tag }} }} }}),
}})
export const rebind = Norn.action(rec, {{
  id: "rebind", pins: {{ item: Item }},{r_refusal}
  input: {{ billing_currency: Item.properties.billing_currency, settlement_currency: Item.properties.settlement_currency{r_extra} }},
  decide: (ctx) => ({{{r_refuse} write: {{ item: {{ billing_currency: ctx.input.billing_currency, settlement_currency: ctx.input.settlement_currency }} }} }}),
}})
export const update = Norn.action(rec, {{
  id: "update", pins: {{ item: Item }},{u_refusal}
  input: {{ settlement_currency: Item.properties.settlement_currency{u_extra} }},
  decide: (ctx) => ({{{u_refuse} write: {{ item: {{ settlement_currency: ctx.input.settlement_currency }} }} }}),
}})
export const annotate = Norn.action(rec, {{ id: "annotate", pins: {{ item: Item }}, input: {{ note: Item.properties.note }}, decide: (ctx) => ({{ write: {{ item: {{ note: ctx.input.note }} }} }}) }})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, rebind, update, annotate] }} }})"#
    )
}

#[test]
fn currency_binding_preservation_covers_writers_and_drops_invalid_guards() -> Result<()> {
    let valid = item_source(Some(REBIND_GUARD), Some(UPDATE_GUARD));
    assert!(check_row(&valid, "rec.Item", &[LAW], &WRITERS, LAW, true)?.is_some());
    check_grades(&valid, 1)?;
    for (rebind_guard, update_guard) in [
        (None, Some(UPDATE_GUARD)),
        (Some(WRONG_REBIND), Some(UPDATE_GUARD)),
        (Some(REBIND_GUARD), None),
        (Some(REBIND_GUARD), Some(WRONG_UPDATE)),
    ] {
        let invalid = item_source(rebind_guard, update_guard);
        assert!(check_row(&invalid, "rec.Item", &[LAW], &WRITERS, LAW, false)?.is_none());
        check_grades(&invalid, 1)?;
    }
    Ok(())
}
