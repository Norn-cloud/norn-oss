use super::Result;
use super::preservation::{check_grades, check_row};

const WRITERS: [&str; 4] = ["rec.annotate", "rec.assign", "rec.clear", "rec.create"];

fn clause(cond: Option<&str>, prop: &str) -> (&'static str, String, String) {
    let Some(c) = cond else {
        return ("", String::new(), String::new());
    };
    let extra = if c.contains(".other") {
        format!(", other: Item.properties.{prop}")
    } else {
        String::new()
    };
    let refuse = format!(" refuse: [Norn.refuseIf({c}, bad)],");
    (" refusal: [bad],", extra, refuse)
}

fn verify(props: &str, inv: &str, actions: &str, law: &str, ok: bool) -> Result<()> {
    let src = format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const rec = Norn.domain({{ namespace: "rec", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "rec.access" }})
export const Tag = Norn.object(rec, {{ name: "Tag", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Item = Norn.object(rec, {{ name: "Item", implements: ["core.Process"], properties: {{ {props}, memo: T.text({{ maxBytes: 48 }}) }}, links: {{ tag: T.link(Tag, "one") }}, invariants: {{ {inv} }} }})
export const bad = Norn.refusal(rec, {{ code: "invalid_metadata", status: "precondition" }})
{actions}
export const annotate = Norn.action(rec, {{ id: "annotate", pins: {{ item: Item }}, input: {{ memo: Item.properties.memo }}, decide: (ctx) => ({{ write: {{ item: {{ memo: ctx.input.memo }} }} }}) }})
export const access = Norn.access(rec, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, assign, clear, annotate] }} }})"#
    );
    assert_eq!(
        check_row(&src, "rec.Item", &[law], &WRITERS, law, ok)?.is_some(),
        ok
    );
    check_grades(&src, 1)
}

fn check_presence([create, attach]: [Option<&str>; 2], ok: bool) -> Result<()> {
    let ((cr, ce, cf), (ar, _, af)) = (clause(create, "note"), clause(attach, "note"));
    let actions = format!(
        r#"export const create = Norn.action(rec, {{ id: "create", pins: {{ tag: Tag }}, produces: {{ item: Item }},{cr} input: {{ enabled: Item.properties.enabled, note: Item.properties.note, memo: Item.properties.memo{ce} }}, decide: (ctx) => ({{{cf} write: {{ item: {{ enabled: ctx.input.enabled, note: ctx.input.note, memo: ctx.input.memo, tag: ctx.tag }} }} }}) }})
export const assign = Norn.action(rec, {{ id: "assign", pins: {{ item: Item }},{ar} input: {{ text: Item.properties.memo }}, decide: (ctx) => ({{{af} write: {{ item: {{ note: ctx.input.text }} }} }}) }})
export const clear = Norn.action(rec, {{ id: "clear", pins: {{ item: Item }}, decide: (ctx) => ({{ write: {{ item: {{ enabled: false, note: null }} }} }}) }})"#
    );
    let props = "enabled: T.bool(), note: T.option(T.text({ maxBytes: 48 }))";
    let inv = "note_presence: (r) => r.enabled === E.isSome(r.note)";
    verify(props, inv, &actions, "rec.item.note_presence", ok)
}

fn check_cap([create, assign, clear]: [Option<&str>; 3], ok: bool) -> Result<()> {
    let (cr, ce, cf) = clause(create, "cap");
    let ((ar, _, af), (lr, _, lf)) = (clause(assign, "cap"), clause(clear, "cap"));
    let actions = format!(
        r#"export const create = Norn.action(rec, {{ id: "create", pins: {{ tag: Tag }}, produces: {{ item: Item }},{cr} input: {{ used: Item.properties.used, cap: Item.properties.cap, memo: Item.properties.memo{ce} }}, decide: (ctx) => ({{{cf} write: {{ item: {{ used: ctx.input.used, cap: ctx.input.cap, memo: ctx.input.memo, tag: ctx.tag }} }} }}) }})
export const assign = Norn.action(rec, {{ id: "assign", pins: {{ item: Item }},{ar} input: {{ cap: Item.properties.used }}, decide: (ctx) => ({{{af} write: {{ item: {{ cap: ctx.input.cap }} }} }}) }})
export const clear = Norn.action(rec, {{ id: "clear", pins: {{ item: Item }},{lr} decide: (ctx) => ({{{lf} write: {{ item: {{ cap: null }} }} }}) }})"#
    );
    let props = "used: T.int({ lo: 0, hi: 20 }), cap: T.option(T.int({ lo: 0, hi: 20 }))";
    let inv = "within_cap: (r) => r.used <= E.orElse(r.cap, 10)";
    verify(props, inv, &actions, "rec.item.within_cap", ok)
}

#[test]
fn optional_presence_preservation_covers_writers_and_drops_invalid_guards() -> Result<()> {
    let c = Some("ctx.input.enabled !== E.isSome(ctx.input.note)");
    let w = Some("ctx.input.enabled !== E.isSome(ctx.input.other)");
    let a = Some("!ctx.item.enabled");
    check_presence([c, a], true)?;
    for guards in [[None, a], [w, a], [c, None]] {
        check_presence(guards, false)?;
    }
    Ok(())
}

#[test]
fn optional_fallback_preservation_covers_writers_and_drops_invalid_guards() -> Result<()> {
    let c = Some("ctx.input.used > E.orElse(ctx.input.cap, 10)");
    let w = Some("ctx.input.used > E.orElse(ctx.input.other, 10)");
    let a = Some("ctx.item.used > ctx.input.cap");
    let l = Some("ctx.item.used > 10");
    check_cap([c, a, l], true)?;
    for guards in [[None, a, l], [w, a, l], [c, None, l], [c, a, None]] {
        check_cap(guards, false)?;
    }
    Ok(())
}
