use std::error::Error;

use serde_json::json;

use super::classification::{object_row, str_at};
use super::customization::check_report;
use super::text_guards::{assert_proved, assert_unproved};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) const UNIT: &str = "structure.Unit";
pub(super) const RULE: &str = "structure.unit.identity_non_blank";
pub(super) const WRITERS: [&str; 2] = ["structure.create_unit", "structure.set_active"];
pub(super) const WRITERS_WITH_EDIT: [&str; 3] = [
    "structure.create_unit",
    "structure.edit_unit",
    "structure.set_active",
];
pub(super) const FULL_GUARD: &str =
    "E.len(E.trim(ctx.input.display_name)) === 0 || E.len(E.trim(ctx.input.unit_code)) === 0";
pub(super) const NAME_ONLY_GUARD: &str = "E.len(E.trim(ctx.input.display_name)) === 0";
const CODE_ONLY_GUARD: &str = "E.len(E.trim(ctx.input.unit_code)) === 0";

#[derive(Clone, Copy)]
pub(super) enum EditWriter {
    Absent,
    Unguarded,
    Guarded(&'static str),
}

fn refusal_parts(guard: Option<&str>) -> (&'static str, String) {
    match guard {
        Some(expr) => (
            " refusal: [BlankIdentity],",
            format!(" refuse: [Norn.refuseIf({expr}, BlankIdentity)],"),
        ),
        None => ("", String::new()),
    }
}

pub(super) fn edit_source(edit: EditWriter) -> (String, &'static str) {
    match edit {
        EditWriter::Absent => (String::new(), "createUnit, setActive"),
        EditWriter::Unguarded => (
            "\nexport const editUnit = Norn.action(structure, { id: \"edit_unit\", pins: { unit: Unit }, input: { display_name: Unit.properties.display_name, unit_code: Unit.properties.unit_code }, decide: (ctx) => ({ write: { unit: { display_name: ctx.input.display_name, unit_code: ctx.input.unit_code } } }) })"
                .to_owned(),
            "createUnit, setActive, editUnit",
        ),
        EditWriter::Guarded(guard) => {
            let (edit_refusal, edit_refuse) = refusal_parts(Some(guard));
            (
                format!(
                    "\nexport const editUnit = Norn.action(structure, {{ id: \"edit_unit\", pins: {{ unit: Unit }},{edit_refusal} input: {{ display_name: Unit.properties.display_name, unit_code: Unit.properties.unit_code }}, decide: (ctx) => ({{{edit_refuse} write: {{ unit: {{ display_name: ctx.input.display_name, unit_code: ctx.input.unit_code }} }} }}) }})"
                ),
                "createUnit, setActive, editUnit",
            )
        }
    }
}

fn source(create_guard: Option<&str>, edit: EditWriter) -> String {
    let (create_refusal, create_refuse) = refusal_parts(create_guard);
    let (edit_def, grants) = edit_source(edit);
    let refusal_decl = if create_guard.is_some() || matches!(edit, EditWriter::Guarded(_)) {
        "\nexport const BlankIdentity = Norn.refusal(structure, { code: \"blank_identity\", status: \"precondition\" })"
    } else {
        ""
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const structure = Norn.domain({{ namespace: "structure", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "structure.editor" }})
export const Unit = Norn.object(structure, {{ name: "Unit", extends: "org.OrgUnit", properties: {{ id: T.text({{ maxBytes: 64 }}), display_name: T.named("core.display_name", T.text({{ maxBytes: 128 }})), kind: T.enum(["organization"]), unit_code: T.named("core.code", T.text({{ maxBytes: 64 }})), active: T.bool() }}, invariants: {{ identity_non_blank: (u) => E.len(E.trim(u.display_name)) > 0 && E.len(E.trim(u.unit_code)) > 0 }} }}){refusal_decl}
export const createUnit = Norn.action(structure, {{ id: "create_unit", produces: {{ unit: Unit }},{create_refusal} input: {{ id: Unit.properties.id, display_name: Unit.properties.display_name, unit_code: Unit.properties.unit_code, active: Unit.properties.active }}, decide: (ctx) => ({{{create_refuse} write: {{ unit: {{ id: ctx.input.id, display_name: ctx.input.display_name, kind: "organization", unit_code: ctx.input.unit_code, active: ctx.input.active }} }} }}) }})
export const setActive = Norn.action(structure, {{ id: "set_active", pins: {{ unit: Unit }}, input: {{ active: Unit.properties.active }}, decide: (ctx) => ({{ write: {{ unit: {{ active: ctx.input.active }} }} }}) }}){edit_def}
export const editor = Norn.access(structure, {{ id: "editor", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#
    )
}

#[test]
fn org_unit_extension_proves_nonblank_identity_across_guarded_writers() -> Result<()> {
    let digest_path = format!("/modelDigests/{RULE}");
    let base = check_report(&source(Some(FULL_GUARD), EditWriter::Absent))?;
    assert_eq!(base.get("admitted"), Some(&json!(true)), "{base}");
    assert_proved(&base, UNIT, RULE, &WRITERS)?;
    let base_digest = str_at(object_row(&base, UNIT)?, &digest_path).ok_or("modelDigest")?;

    let edited = check_report(&source(Some(FULL_GUARD), EditWriter::Guarded(FULL_GUARD)))?;
    assert_eq!(edited.get("admitted"), Some(&json!(true)), "{edited}");
    assert_proved(&edited, UNIT, RULE, &WRITERS_WITH_EDIT)?;
    let edited_digest = str_at(object_row(&edited, UNIT)?, &digest_path).ok_or("modelDigest")?;
    assert_ne!(edited_digest, base_digest);
    Ok(())
}

#[test]
fn weak_or_missing_org_unit_guards_lose_full_proof() -> Result<()> {
    let cases = [
        (None, EditWriter::Absent, WRITERS.as_slice()),
        (
            Some(NAME_ONLY_GUARD),
            EditWriter::Absent,
            WRITERS.as_slice(),
        ),
        (
            Some(CODE_ONLY_GUARD),
            EditWriter::Absent,
            WRITERS.as_slice(),
        ),
        (
            Some(FULL_GUARD),
            EditWriter::Unguarded,
            WRITERS_WITH_EDIT.as_slice(),
        ),
        (
            Some(FULL_GUARD),
            EditWriter::Guarded(NAME_ONLY_GUARD),
            WRITERS_WITH_EDIT.as_slice(),
        ),
    ];
    for (create_guard, edit, writers) in cases {
        let report = check_report(&source(create_guard, edit))?;
        assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
        assert_unproved(&report, UNIT, RULE, writers)?;
    }
    Ok(())
}
