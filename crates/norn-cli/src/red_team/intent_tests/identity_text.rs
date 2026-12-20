use serde_json::Value;

use super::journal::find;
use super::preservation::{check_grades, check_row};
use super::{Result, check};

const LAW: &str = "idn.clean_code";
const WRITERS: [&str; 3] = ["idn.annotate", "idn.create", "idn.rename"];
const GUARD_CLEAN: &str =
    "E.len(E.trim(ctx.input.code)) === 0 || E.trim(ctx.input.code) !== ctx.input.code";
const GUARD_NOTE_LEN: &str =
    "E.len(E.trim(ctx.input.note)) === 0 || E.trim(ctx.input.code) !== ctx.input.code";
const GUARD_NOTE_CLEAN: &str =
    "E.len(E.trim(ctx.input.note)) === 0 || E.trim(ctx.input.note) !== ctx.input.note";
const GUARD_SLOT_CODE: &str =
    "E.len(E.trim(ctx.slot.code)) === 0 || E.trim(ctx.slot.code) !== ctx.slot.code";
const ALLOW_PADDED: &str = "E.len(E.trim(ctx.input.code)) === 0";
const ALLOW_EMPTY: &str = "E.trim(ctx.input.code) !== ctx.input.code";
const NO: &[&str] = &[];
const CLEAN: &[&str] = &[GUARD_CLEAN];
const INVALID_GUARDS: [(&[&str], &[&str]); 5] = [
    (&[GUARD_NOTE_LEN], CLEAN),
    (&[ALLOW_PADDED], CLEAN),
    (&[ALLOW_EMPTY], CLEAN),
    (CLEAN, &[ALLOW_PADDED]),
    (CLEAN, &[ALLOW_EMPTY]),
];

fn refuse_parts(guards: &[&str]) -> (&'static str, String) {
    if guards.is_empty() {
        return ("", String::new());
    }
    let clauses = guards
        .iter()
        .map(|cond| format!("Norn.refuseIf({cond}, invalidCode)"))
        .collect::<Vec<_>>()
        .join(", ");
    (
        " refusal: [invalidCode],",
        format!("\n    refuse: [{clauses}],"),
    )
}

fn slot_source(create_guards: &[&str], rename_guards: &[&str], linked_peer: bool) -> String {
    let (create_refusal, create_refuse) = refuse_parts(create_guards);
    let (rename_refusal, rename_refuse) = refuse_parts(rename_guards);
    let (tag_decl, slot_links, create_pins, write_tag) = if linked_peer {
        (
            "\nexport const Tag = Norn.object(idn, { name: \"Tag\", implements: [\"core.Process\"], properties: { active: T.bool() } })",
            "\n  links: { tag: T.link(Tag, \"one\") },",
            " pins: { tag: Tag },",
            ", tag: ctx.tag",
        )
    } else {
        ("", "", "", "")
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const idn = Norn.domain({{ namespace: "idn", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "idn.access" }}){tag_decl}
export const Slot = Norn.object(idn, {{
  name: "Slot", implements: ["core.Process"],
  properties: {{
    code: T.text({{ maxBytes: 32 }}),
    note: T.text({{ maxBytes: 32 }}),
  }},{slot_links}
}})
export const cleanCode = Norn.law(idn, {{
  id: "clean_code", on: Slot,
  invariant: (s) => E.len(E.trim(s.code)) > 0 && E.trim(s.code) === s.code,
}})
export const invalidCode = Norn.refusal(idn, {{ code: "invalid_code", status: "precondition" }})
export const create = Norn.action(idn, {{
  id: "create",{create_pins} produces: {{ slot: Slot }},{create_refusal}
  input: {{ code: Slot.properties.code, note: Slot.properties.note }},
  decide: (ctx) => ({{{create_refuse}
    write: {{ slot: {{ code: ctx.input.code, note: ctx.input.note{write_tag} }} }},
  }}),
}})
export const rename = Norn.action(idn, {{
  id: "rename", pins: {{ slot: Slot }},{rename_refusal}
  input: {{ code: Slot.properties.code }},
  decide: (ctx) => ({{{rename_refuse}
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

fn check_unproved_slot(source: &str, preservation_proved: bool) -> Result<()> {
    assert_eq!(
        check_slot(source, preservation_proved)?.is_some(),
        preservation_proved
    );
    check_grades(source, 1)
}

fn check_proved_slot(source: &str) -> Result<String> {
    super::preservation::check_proved_row(source, "idn.Slot", LAW, &WRITERS, true)
}

#[test]
fn identity_text_preservation_covers_all_writers_without_grade() -> Result<()> {
    let source = slot_source(CLEAN, CLEAN, true);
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
            row.pointer(&path).and_then(Value::as_u64),
            Some(count),
            "{writer}"
        );
    }
    check_grades(&source, 1)
}

#[test]
fn identity_text_preservation_drops_when_padded_or_empty_input_is_allowed() -> Result<()> {
    for (create_guards, rename_guards) in INVALID_GUARDS {
        let source = slot_source(create_guards, rename_guards, true);
        check_unproved_slot(&source, false)?;
    }
    Ok(())
}

#[test]
fn identity_text_closed_slot_proves_with_affine_induction_and_rejects_invalid_guards() -> Result<()>
{
    let source = slot_source(CLEAN, CLEAN, false);
    let digest = check_proved_slot(&source)?;
    let altered = source.replace(
        "note: T.text({ maxBytes: 32 })",
        "note: T.text({ maxBytes: 30 })",
    );
    assert_ne!(source, altered);
    assert_ne!(digest, check_proved_slot(&altered)?);
    let extra: [(&[&str], &[&str]); 3] = [(NO, CLEAN), (CLEAN, NO), (&[GUARD_NOTE_CLEAN], CLEAN)];
    for (create_guards, rename_guards) in INVALID_GUARDS.into_iter().chain(extra) {
        let invalid = slot_source(create_guards, rename_guards, false);
        check_unproved_slot(&invalid, false)?;
    }
    Ok(())
}

#[test]
fn identity_text_vacuous_rename_contradiction_stays_unknown_despite_implication() -> Result<()> {
    let guards: [&[&str]; 3] = [
        &[GUARD_CLEAN, "E.len(E.trim(ctx.input.code)) > 0"],
        &[ALLOW_PADDED, "E.len(E.trim(ctx.input.code)) > 0"],
        &[GUARD_CLEAN, "E.len(E.trim(ctx.slot.code)) > 0"],
    ];
    for rename_guards in guards {
        let source = slot_source(CLEAN, rename_guards, false);
        check_unproved_slot(&source, true)?;
    }
    Ok(())
}

#[test]
fn identity_text_never_equates_distinct_parameters_by_display_label_or_field_name() -> Result<()> {
    let base = slot_source(CLEAN, CLEAN, false);
    let plain_digest = check_proved_slot(&base)?;
    let with_same_labels = |src: String| -> String {
        let labelled = src.replace(
            r#"name: "Slot","#,
            r#"name: "Slot", fields: { code: { label: "Code" }, note: { label: "Code" } },"#,
        );
        assert_ne!(src, labelled);
        labelled
    };
    let labelled = with_same_labels(base);
    assert_ne!(plain_digest, check_proved_slot(&labelled)?);
    let cases: [(&[&str], &[&str]); 6] = [
        (&[GUARD_NOTE_CLEAN], CLEAN),
        (&[GUARD_NOTE_LEN], CLEAN),
        (CLEAN, &[GUARD_SLOT_CODE]),
        (
            CLEAN,
            &["E.len(E.trim(ctx.slot.code)) === 0 || E.trim(ctx.input.code) !== ctx.input.code"],
        ),
        (
            CLEAN,
            &["E.len(E.trim(ctx.input.code)) === 0 || E.trim(ctx.slot.code) !== ctx.slot.code"],
        ),
        (
            CLEAN,
            &["E.len(E.trim(ctx.slot.note)) === 0 || E.trim(ctx.slot.note) !== ctx.slot.note"],
        ),
    ];
    for (create_guards, rename_guards) in cases {
        let plain = slot_source(create_guards, rename_guards, false);
        check_unproved_slot(&plain, false)?;
        check_unproved_slot(&with_same_labels(plain), false)?;
    }
    Ok(())
}
