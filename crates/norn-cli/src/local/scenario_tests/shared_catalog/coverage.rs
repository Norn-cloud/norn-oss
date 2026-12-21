use std::error::Error;

use serde_json::{Value, json};

use super::classification::{arr_at, object_row, str_at};
use super::customization::{check_report, replace_once};
use super::text_guards::{assert_proved, assert_unproved};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const ENTRY: &str = "notes.Entry";
const NOTE: &str = "notes.Note";
const RULE: &str = "notes.entry.label_non_blank";
const WRITERS: [&str; 2] = ["notes.create_entry", "notes.set_active"];
const WRITERS_WITH_SET_LABEL: [&str; 3] =
    ["notes.create_entry", "notes.set_active", "notes.set_label"];
const NOTE_WRITERS: [&str; 1] = ["notes.create_note"];

const SOURCE: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const notes = Norn.domain({ namespace: "notes", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "notes.editor" })
export const Entry = Norn.object(notes, { name: "Entry", implements: ["core.Process"], properties: { active: T.bool(), label: T.option(T.text({ maxBytes: 32 })) }, invariants: { label_non_blank: (r) => !E.isSome(r.label) || E.trim(E.orElse(r.label, "")) !== "" } })
export const Note = Norn.object(notes, { name: "Note", implements: ["core.Process"], properties: { active: T.bool() } })
export const BlankLabel = Norn.refusal(notes, { code: "blank_label", status: "precondition" })
export const createEntry = Norn.action(notes, { id: "create_entry", produces: { entry: Entry }, refusal: [BlankLabel], input: { active: Entry.properties.active, label: Entry.properties.label }, decide: (ctx) => ({ refuse: [Norn.refuseIf(E.isSome(ctx.input.label) && E.trim(E.orElse(ctx.input.label, "")) === "", BlankLabel)], write: { entry: { active: ctx.input.active, label: ctx.input.label } } }) })
export const setActive = Norn.action(notes, { id: "set_active", pins: { entry: Entry }, input: { active: Entry.properties.active }, decide: (ctx) => ({ write: { entry: { active: ctx.input.active } } }) })
export const createNote = Norn.action(notes, { id: "create_note", produces: { note: Note }, decide: (ctx) => ({ write: { note: { active: true } } }) })
export const editor = Norn.access(notes, { id: "editor", roles: ["editor"], grants: { editor: [createEntry, setActive, createNote] } })"#;

const UNGUARDED_SET_LABEL: &str = r#"export const setLabel = Norn.action(notes, { id: "set_label", pins: { entry: Entry }, input: { label: Entry.properties.label }, decide: (ctx) => ({ write: { entry: { label: ctx.input.label } } }) })
export const editor = "#;

fn assert_no_law_record(report: &Value) -> Result<()> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_eq!(
        arr_at(report, "/obligations/intent/objects")?.len(),
        2,
        "{report}"
    );
    let note = object_row(report, NOTE)?;
    assert_eq!(str_at(note, "/status"), Some("no_row_law"), "{note}");
    assert_eq!(note.get("laws"), Some(&json!([])), "{note}");
    assert_eq!(note.get("inheritedLaws"), Some(&json!({})), "{note}");
    assert_eq!(note.get("writers"), Some(&json!(NOTE_WRITERS)), "{note}");
    assert_eq!(note.get("boundaries"), Some(&json!([])), "{note}");
    assert_eq!(note.get("modelDigests"), Some(&json!({})), "{note}");
    assert!(note.get("analysis").is_some_and(Value::is_null), "{note}");
    assert!(note.get("preservation").is_none(), "{note}");
    Ok(())
}

#[test]
fn workflow_proof_coverage_counts_proved_record_without_crediting_missing_laws() -> Result<()> {
    let report = check_report(SOURCE)?;
    assert_no_law_record(&report)?;
    assert_proved(&report, ENTRY, RULE, &WRITERS)?;
    assert_eq!(
        report.pointer("/obligations/intent/coverage"),
        Some(&json!({
            "records": {
                "total": 2,
                "complete": 1,
                "withoutLaws": 1
            },
            "applications": {
                "total": 1,
                "checkedProof": 1,
                "exhaustiveFinite": 0,
                "unproved": 0,
                "conditionalPreservation": 0
            }
        })),
        "{report}"
    );
    Ok(())
}

#[test]
fn unguarded_setter_loses_checked_proof_and_updates_workflow_coverage() -> Result<()> {
    let with_setter = replace_once(SOURCE, "export const editor = ", UNGUARDED_SET_LABEL);
    let source = replace_once(
        &with_setter,
        "[createEntry, setActive, createNote]",
        "[createEntry, setActive, setLabel, createNote]",
    );
    let report = check_report(&source)?;
    assert_no_law_record(&report)?;
    assert_unproved(&report, ENTRY, RULE, &WRITERS_WITH_SET_LABEL)?;
    assert_eq!(
        report.pointer("/obligations/intent/coverage"),
        Some(&json!({
            "records": {
                "total": 2,
                "complete": 0,
                "withoutLaws": 1
            },
            "applications": {
                "total": 1,
                "checkedProof": 0,
                "exhaustiveFinite": 0,
                "unproved": 1,
                "conditionalPreservation": 0
            }
        })),
        "{report}"
    );
    Ok(())
}
