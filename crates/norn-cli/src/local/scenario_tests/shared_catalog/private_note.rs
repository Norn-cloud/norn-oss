use std::error::Error;

use serde_json::{Value, json};

use super::classification::{object_row, str_at, u64_at};
use super::customization::{
    assert_not_full_grade, check_report, object_preservation, replace_once,
};
use super::text_guards::assert_proved;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PROFILE: &str = "roster.Profile";
const RULE: &str = "roster.profile.display_name_non_blank";
const NOTE_FIELD: &str = "private_note";
const NOTE_INPUT: &str = "note_draft";
const MARKING: &str = "roster.confidential_note";
const WRITERS: [&str; 2] = ["roster.create_profile", "roster.set_status"];
const WRITERS_WITH_EDIT: [&str; 3] = [
    "roster.annotate_profile",
    "roster.create_profile",
    "roster.set_status",
];

fn source(with_edit: bool) -> String {
    let (edit_action, grants) = if with_edit {
        (
            format!(
                "\nexport const annotateProfile = Norn.action(roster, {{ id: \"annotate_profile\", pins: {{ profile: Profile }}, input: {{ {NOTE_INPUT}: T.text({{ maxBytes: 48 }}) }}, decide: (ctx) => ({{ write: {{ profile: {{ {NOTE_FIELD}: ctx.input.{NOTE_INPUT} }} }} }}) }})"
            ),
            "createProfile, setStatus, annotateProfile",
        )
    } else {
        (String::new(), "createProfile, setStatus")
    };
    format!(
        r#"import {{ E, Norn, T, marking }} from "@norn/authoring/v2"
export const roster = Norn.domain({{ namespace: "roster", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "roster.editor" }})
export const Profile = Norn.object(roster, {{ name: "Profile", extends: "canon.Party", properties: {{ kind: T.enum(["person", "organization", "system"]), display_name: T.named("core.display_name", T.text({{ maxBytes: 128 }})), status: T.enum(["active", "archived"]), {NOTE_FIELD}: marking("{MARKING}", T.text({{ maxBytes: 48 }})) }}, invariants: {{ display_name_non_blank: (p) => E.len(E.trim(p.display_name)) > 0 }} }})
export const BlankName = Norn.refusal(roster, {{ code: "blank_name", status: "precondition" }})
export const createProfile = Norn.action(roster, {{ id: "create_profile", produces: {{ profile: Profile }}, refusal: [BlankName], input: {{ kind: Profile.properties.kind, display_name: Profile.properties.display_name, status: Profile.properties.status, {NOTE_INPUT}: T.text({{ maxBytes: 48 }}) }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.display_name)) === 0, BlankName)], write: {{ profile: {{ kind: ctx.input.kind, display_name: ctx.input.display_name, status: ctx.input.status, {NOTE_FIELD}: ctx.input.{NOTE_INPUT} }} }} }}) }})
export const setStatus = Norn.action(roster, {{ id: "set_status", pins: {{ profile: Profile }}, input: {{ status: Profile.properties.status }}, decide: (ctx) => ({{ write: {{ profile: {{ status: ctx.input.status }} }} }}) }}){edit_action}
export const editor = Norn.access(roster, {{ id: "editor", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#
    )
}

fn assert_no_hidden_or_sample(value: &Value) {
    let rendered = value.to_string();
    for hidden in [NOTE_FIELD, NOTE_INPUT, MARKING, "fuelWitness"] {
        assert!(
            !rendered.contains(hidden),
            "{hidden} leaked into {rendered}"
        );
    }
    assert!(
        !rendered.to_ascii_lowercase().contains("sample"),
        "sample leaked into {rendered}"
    );
}

fn assert_private_note_proved(src: &str, writers: &[&'static str]) -> Result<()> {
    assert!(!src.contains("reveal"));
    assert!(!src.contains(&format!("Profile.properties.{NOTE_FIELD}")));
    let report = check_report(src)?;
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_proved(&report, PROFILE, RULE, writers)?;
    let row = object_row(&report, PROFILE)?;
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert_eq!(
        u64_at(analysis, "/writeOnlyFieldCount"),
        Some(1),
        "{analysis}"
    );
    assert_eq!(
        analysis.get("checkedFields"),
        Some(&json!(["display_name"])),
        "{analysis}"
    );
    assert_eq!(
        analysis.get("omittedRefusals"),
        Some(&json!({})),
        "{analysis}"
    );
    assert!(analysis.get("fuelWitness").is_none(), "{analysis}");
    assert!(analysis.get("samples").is_none(), "{analysis}");
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_no_hidden_or_sample(row);
    Ok(())
}

#[test]
fn extended_party_private_note_create_and_edit_prove_identity_law() -> Result<()> {
    assert_private_note_proved(&source(false), &WRITERS)?;
    assert_private_note_proved(&source(true), &WRITERS_WITH_EDIT)
}

#[test]
fn computed_private_note_assignment_removes_proof_eligibility_without_disclosure() -> Result<()> {
    let cases = [
        (
            replace_once(
                &source(false),
                &format!("{NOTE_FIELD}: ctx.input.{NOTE_INPUT}"),
                &format!("{NOTE_FIELD}: E.trim(ctx.input.{NOTE_INPUT})"),
            ),
            WRITERS.as_slice(),
        ),
        (
            replace_once(
                &source(true),
                &format!("write: {{ profile: {{ {NOTE_FIELD}: ctx.input.{NOTE_INPUT} }} }}"),
                &format!(
                    "write: {{ profile: {{ {NOTE_FIELD}: E.trim(ctx.input.{NOTE_INPUT}) }} }}"
                ),
            ),
            WRITERS_WITH_EDIT.as_slice(),
        ),
    ];
    for (variant, writers) in cases {
        assert!(!variant.contains("reveal"));
        let report = check_report(&variant)?;
        assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
        let row = object_row(&report, PROFILE)?;
        assert_eq!(row.get("laws"), Some(&json!([RULE])), "{row}");
        assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
        let _ = object_preservation(&report, PROFILE)?;
        let analysis = row.get("analysis").ok_or("analysis")?;
        assert!(analysis.get("witnessedWriters").is_none(), "{analysis}");
        assert!(analysis.get("writerCertificates").is_none(), "{analysis}");
        assert!(analysis.get("writeOnlyFieldCount").is_none(), "{analysis}");
        assert!(analysis.get("fuelWitness").is_none(), "{analysis}");
        assert!(analysis.get("samples").is_none(), "{analysis}");
        assert!(
            str_at(analysis, "/reason")
                .is_some_and(|why| why.contains("marked assignments require a direct input")),
            "{analysis}"
        );
        assert_no_hidden_or_sample(analysis);
        assert_not_full_grade(&report, RULE)?;
    }
    Ok(())
}
