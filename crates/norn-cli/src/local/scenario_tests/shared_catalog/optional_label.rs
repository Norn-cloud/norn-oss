use std::error::Error;

use super::customization::{check_report, replace_once};
use super::text_guards::{assert_proved, assert_unproved};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const ENTRY: &str = "notes.Entry";
const RULE: &str = "notes.entry.label_non_blank";
const WRITERS: [&str; 2] = ["notes.create_entry", "notes.set_active"];
const WRITERS_WITH_SET_LABEL: [&str; 3] =
    ["notes.create_entry", "notes.set_active", "notes.set_label"];
const MATCHING_GUARD: &str =
    r#"E.isSome(ctx.input.label) && E.trim(E.orElse(ctx.input.label, "")) === """#;

fn source(extra_input: &str, guard: &str, extra_writer: bool) -> String {
    let (writer_def, grants) = if extra_writer {
        (
            "\nexport const setLabel = Norn.action(notes, { id: \"set_label\", pins: { entry: Entry }, input: { label: Entry.properties.label }, decide: (ctx) => ({ write: { entry: { label: ctx.input.label } } }) })",
            "createEntry, setActive, setLabel",
        )
    } else {
        ("", "createEntry, setActive")
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const notes = Norn.domain({{ namespace: "notes", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "notes.editor" }})
export const Entry = Norn.object(notes, {{ name: "Entry", implements: ["core.Process"], properties: {{ active: T.bool(), label: T.option(T.text({{ maxBytes: 32 }})) }}, invariants: {{ label_non_blank: (r) => !E.isSome(r.label) || E.trim(E.orElse(r.label, "")) !== "" }} }})
export const BlankLabel = Norn.refusal(notes, {{ code: "blank_label", status: "precondition" }})
export const createEntry = Norn.action(notes, {{ id: "create_entry", produces: {{ entry: Entry }}, refusal: [BlankLabel], input: {{ {extra_input}active: Entry.properties.active, label: Entry.properties.label }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({guard}, BlankLabel)], write: {{ entry: {{ active: ctx.input.active, label: ctx.input.label }} }} }}) }})
export const setActive = Norn.action(notes, {{ id: "set_active", pins: {{ entry: Entry }}, input: {{ active: Entry.properties.active }}, decide: (ctx) => ({{ write: {{ entry: {{ active: ctx.input.active }} }} }}) }}){writer_def}
export const editor = Norn.access(notes, {{ id: "editor", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#
    )
}

#[test]
fn matching_optional_label_guard_proves_row_invariant_and_retaining_edit() -> Result<()> {
    assert_proved(
        &check_report(&source("", MATCHING_GUARD, false))?,
        ENTRY,
        RULE,
        &WRITERS,
    )
}

#[test]
fn optional_label_edit_requires_a_present_value_and_keeps_the_proof() -> Result<()> {
    let source = replace_once(
        &source("", MATCHING_GUARD, true),
        "decide: (ctx) => ({ write: { entry: { label: ctx.input.label } } })",
        r#"refusal: [BlankLabel], decide: (ctx) => ({ refuse: [Norn.refuseIf(!E.isSome(ctx.input.label) || E.trim(E.orElse(ctx.input.label, "")) === "", BlankLabel)], write: { entry: { label: ctx.input.label } } })"#,
    );
    assert_proved(
        &check_report(&source)?,
        ENTRY,
        RULE,
        &WRITERS_WITH_SET_LABEL,
    )
}

#[test]
fn optional_label_fallback_participates_in_the_observation() -> Result<()> {
    let literal = r#"E.trim(E.orElse(ctx.input.label, "")) === """#;
    let required = replace_once(&source("", literal, false), "!E.isSome(r.label) || ", "");
    assert_proved(&check_report(&required)?, ENTRY, RULE, &WRITERS)?;
    let changed = replace_once(
        &required,
        literal,
        r#"E.trim(E.orElse(ctx.input.label, "ok")) === """#,
    );
    assert_unproved(&check_report(&changed)?, ENTRY, RULE, &WRITERS)
}

#[test]
fn mismatched_optional_label_guards_and_unguarded_writer_lose_proof() -> Result<()> {
    let cases = [
        (
            "other: Entry.properties.label, ",
            r#"E.isSome(ctx.input.other) && E.trim(E.orElse(ctx.input.other, "")) === """#,
            false,
            WRITERS.as_slice(),
        ),
        (
            "",
            r#"!E.isSome(ctx.input.label) && E.trim(E.orElse(ctx.input.label, "")) === """#,
            false,
            WRITERS.as_slice(),
        ),
        (
            "",
            r#"E.isSome(ctx.input.label) && E.trim(E.orElse(ctx.input.label, "x")) === "x""#,
            false,
            WRITERS.as_slice(),
        ),
        ("", MATCHING_GUARD, true, WRITERS_WITH_SET_LABEL.as_slice()),
    ];
    for (extra_input, guard, extra_writer, writers) in cases {
        assert_unproved(
            &check_report(&source(extra_input, guard, extra_writer))?,
            ENTRY,
            RULE,
            writers,
        )?;
    }
    Ok(())
}
