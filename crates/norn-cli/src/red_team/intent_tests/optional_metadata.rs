use super::Result;
use super::preservation::{check_grades, check_row};

const WRITERS: [&str; 4] = ["rec.annotate", "rec.assign", "rec.clear", "rec.create"];
const NO: &[&str] = &[];

fn clause(conds: &[&str], prop: &str) -> (&'static str, String, String) {
    if conds.is_empty() {
        return ("", String::new(), String::new());
    }
    let extra = if conds.iter().any(|c| c.contains(".other")) {
        format!(", other: Item.properties.{prop}")
    } else {
        String::new()
    };
    let list = conds
        .iter()
        .map(|c| format!("Norn.refuseIf({c}, bad)"))
        .collect::<Vec<_>>()
        .join(", ");
    (" refusal: [bad],", extra, format!(" refuse: [{list}],"))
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

fn check_presence([create, attach]: [&[&str]; 2], fields: Option<&str>, ok: bool) -> Result<()> {
    let ((cr, ce, cf), (ar, _, af)) = (clause(create, "note"), clause(attach, "note"));
    let prefix = if fields.is_some() {
        ""
    } else {
        "enabled: Item.properties.enabled, note: Item.properties.note, "
    };
    let write = fields.unwrap_or("enabled: ctx.input.enabled, note: ctx.input.note");
    let actions = format!(
        r#"export const create = Norn.action(rec, {{ id: "create", pins: {{ tag: Tag }}, produces: {{ item: Item }},{cr} input: {{ {prefix}memo: Item.properties.memo{ce} }}, decide: (ctx) => ({{{cf} write: {{ item: {{ {write}, memo: ctx.input.memo, tag: ctx.tag }} }} }}) }})
export const assign = Norn.action(rec, {{ id: "assign", pins: {{ item: Item }},{ar} input: {{ text: Item.properties.memo }}, decide: (ctx) => ({{{af} write: {{ item: {{ note: ctx.input.text }} }} }}) }})
export const clear = Norn.action(rec, {{ id: "clear", pins: {{ item: Item }}, decide: (ctx) => ({{ write: {{ item: {{ enabled: false, note: null }} }} }}) }})"#
    );
    let props = "enabled: T.bool(), note: T.option(T.text({ maxBytes: 48 }))";
    let inv = "note_presence: (r) => r.enabled === E.isSome(r.note)";
    verify(props, inv, &actions, "rec.item.note_presence", ok)
}

fn check_cap([create, assign, clear]: [&[&str]; 3], ok: bool) -> Result<()> {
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

fn check_option_eq(eq: bool, [create, assign]: [&[&str]; 2], backup: &str, ok: bool) -> Result<()> {
    let ((cr, ce, cf), (ar, _, af)) = (clause(create, "backup"), clause(assign, "backup"));
    let actions = format!(
        r#"export const create = Norn.action(rec, {{ id: "create", pins: {{ tag: Tag }}, produces: {{ item: Item }},{cr} input: {{ primary: Item.properties.primary, backup: Item.properties.backup, memo: Item.properties.memo{ce} }}, decide: (ctx) => ({{{cf} write: {{ item: {{ primary: ctx.input.primary, backup: ctx.input.backup, memo: ctx.input.memo, tag: ctx.tag }} }} }}) }})
export const assign = Norn.action(rec, {{ id: "assign", pins: {{ item: Item }},{ar} input: {{ value: T.int({{ lo: 0, hi: 20 }}) }}, decide: (ctx) => ({{{af} write: {{ item: {{ primary: ctx.input.value }} }} }}) }})
export const clear = Norn.action(rec, {{ id: "clear", pins: {{ item: Item }}, decide: (ctx) => ({{ write: {{ item: {{ primary: null, backup: {backup} }} }} }}) }})"#
    );
    let props =
        "primary: T.option(T.int({ lo: 0, hi: 20 })), backup: T.option(T.int({ lo: 0, hi: 20 }))";
    let (name, op) = if eq {
        ("synced", "===")
    } else {
        ("distinct", "!==")
    };
    verify(
        props,
        &format!("{name}: (r) => r.primary {op} r.backup"),
        &actions,
        &format!("rec.item.{name}"),
        ok,
    )
}

#[test]
fn optional_presence_preservation_covers_writers_and_drops_invalid_guards() -> Result<()> {
    let c: &[&str] = &["ctx.input.enabled !== E.isSome(ctx.input.note)"];
    let w: &[&str] = &["ctx.input.enabled !== E.isSome(ctx.input.other)"];
    let a: &[&str] = &["!ctx.item.enabled"];
    check_presence([c, a], None, true)?;
    check_presence([NO, a], Some("enabled: false, note: null"), true)?;
    check_presence([NO, a], Some("enabled: false"), false)?;
    for guards in [[NO, a], [w, a], [c, NO]] {
        check_presence(guards, None, false)?;
    }
    Ok(())
}

#[test]
fn optional_fallback_preservation_covers_writers_and_drops_invalid_guards() -> Result<()> {
    let create_test = "ctx.input.used > E.orElse(ctx.input.cap, 10)";
    let unsupported_test = "E.isSome(ctx.input.used > 5 ? ctx.input.cap : null)";
    let create: &[&str] = &[create_test];
    let unsupported: &[&str] = &[unsupported_test];
    let both: &[&str] = &[create_test, unsupported_test];
    let wrong: &[&str] = &["ctx.input.used > E.orElse(ctx.input.other, 10)"];
    let adjust: &[&str] = &["ctx.item.used > ctx.input.cap"];
    let clear: &[&str] = &["ctx.item.used > 10"];
    check_cap([create, adjust, clear], true)?;
    check_cap([both, adjust, clear], true)?;
    for guards in [
        [NO, adjust, clear],
        [wrong, adjust, clear],
        [unsupported, adjust, clear],
        [create, NO, clear],
        [create, adjust, NO],
    ] {
        check_cap(guards, false)?;
    }
    Ok(())
}

#[test]
fn optional_equality_preservation_handles_none_and_present_payloads() -> Result<()> {
    let eq_c: &[&str] = &["ctx.input.primary !== ctx.input.backup"];
    let eq_a: &[&str] =
        &["ctx.item.backup === null || ctx.input.value !== E.orElse(ctx.item.backup, 0)"];
    let eq_presence: &[&str] = &["E.isSome(ctx.input.primary) !== E.isSome(ctx.input.backup)"];
    let eq_other: &[&str] = &["ctx.input.primary !== ctx.input.other"];
    let null_only: &[&str] = &["ctx.item.backup === null"];
    check_option_eq(true, [eq_c, eq_a], "null", true)?;
    for guards in [
        [NO, eq_a],
        [eq_presence, eq_a],
        [eq_other, eq_a],
        [eq_c, null_only],
    ] {
        check_option_eq(true, guards, "null", false)?;
    }
    let ne_c: &[&str] = &["ctx.input.primary === ctx.input.backup"];
    let ne_a: &[&str] =
        &["ctx.item.backup !== null && ctx.input.value === E.orElse(ctx.item.backup, 0)"];
    let ne_skip_none: &[&str] =
        &["ctx.input.primary !== null && ctx.input.primary === ctx.input.backup"];
    let ne_only_none: &[&str] = &["ctx.input.primary === null && ctx.input.backup === null"];
    check_option_eq(false, [ne_c, ne_a], "0", true)?;
    check_option_eq(false, [ne_c, ne_a], "null", false)?;
    for guards in [
        [ne_skip_none, ne_a],
        [ne_only_none, ne_a],
        [ne_c, null_only],
    ] {
        check_option_eq(false, guards, "0", false)?;
    }
    Ok(())
}
