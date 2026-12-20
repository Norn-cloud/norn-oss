use super::journal::find;
use super::preservation::{check_grades, check_row};
use super::{Result, check};

const LAW: &str = "idn.clean_code";
const WRITERS: [&str; 3] = ["idn.annotate", "idn.create", "idn.rename"];
const GUARD_CLEAN: &str =
    "E.len(E.trim(ctx.input.code)) === 0 || E.trim(ctx.input.code) !== ctx.input.code";
const ALLOW_PADDED: &str = "E.len(E.trim(ctx.input.code)) === 0";
const ALLOW_EMPTY: &str = "E.trim(ctx.input.code) !== ctx.input.code";

fn slot_source(create_guard: &str, rename_guard: &str) -> String {
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const idn = Norn.domain({{ namespace: "idn", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "idn.access" }})
export const Slot = Norn.object(idn, {{
  name: "Slot", implements: ["core.Process"],
  properties: {{
    code: T.text({{ maxBytes: 32 }}),
    note: T.text({{ maxBytes: 32 }}),
  }},
}})
export const cleanCode = Norn.law(idn, {{
  id: "clean_code", on: Slot,
  invariant: (s) => E.len(E.trim(s.code)) > 0 && E.trim(s.code) === s.code,
}})
export const invalidCode = Norn.refusal(idn, {{ code: "invalid_code", status: "precondition" }})
export const create = Norn.action(idn, {{
  id: "create", produces: {{ slot: Slot }}, refusal: [invalidCode],
  input: {{ code: Slot.properties.code, note: Slot.properties.note }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf({create_guard}, invalidCode)],
    write: {{ slot: {{ code: ctx.input.code, note: ctx.input.note }} }},
  }}),
}})
export const rename = Norn.action(idn, {{
  id: "rename", pins: {{ slot: Slot }}, refusal: [invalidCode],
  input: {{ code: Slot.properties.code }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf({rename_guard}, invalidCode)],
    write: {{ slot: {{ code: ctx.input.code }} }},
  }}),
}})
export const annotate = Norn.action(idn, {{
  id: "annotate", pins: {{ slot: Slot }},
  input: {{ note: Slot.properties.note }},
  decide: (ctx) => ({{ write: {{ slot: {{ note: ctx.input.note }} }} }}),
}})
export const access = Norn.access(idn, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, rename, annotate] }} }})"#
    )
}

fn check_slot(source: &str, proved: bool) -> Result<Option<String>> {
    check_row(source, "idn.Slot", &[LAW], &WRITERS, LAW, proved)
}

#[test]
fn identity_text_preservation_covers_all_writers_without_grade() -> Result<()> {
    let source = slot_source(GUARD_CLEAN, GUARD_CLEAN);
    assert!(check_slot(&source, true)?.is_some());
    let report = check(&source, true)?;
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "idn.Slot",
    )?;
    for (writer, count) in [("idn.create", 2), ("idn.rename", 4), ("idn.annotate", 2)] {
        let path = format!("/preservation/{LAW}/writerCertificates/{writer}/textObservations");
        assert_eq!(
            row.pointer(&path).and_then(serde_json::Value::as_u64),
            Some(count),
            "{writer}"
        );
    }
    check_grades(&source, 1)
}

#[test]
fn identity_text_preservation_drops_when_padded_or_empty_input_is_allowed() -> Result<()> {
    for (create_guard, rename_guard) in [
        (
            "E.len(E.trim(ctx.input.note)) === 0 || E.trim(ctx.input.code) !== ctx.input.code",
            GUARD_CLEAN,
        ),
        (ALLOW_PADDED, GUARD_CLEAN),
        (ALLOW_EMPTY, GUARD_CLEAN),
        (GUARD_CLEAN, ALLOW_PADDED),
        (GUARD_CLEAN, ALLOW_EMPTY),
    ] {
        let source = slot_source(create_guard, rename_guard);
        assert_eq!(
            check_slot(&source, false)?,
            None,
            "{create_guard} | {rename_guard}"
        );
        check_grades(&source, 1)?;
    }
    Ok(())
}
