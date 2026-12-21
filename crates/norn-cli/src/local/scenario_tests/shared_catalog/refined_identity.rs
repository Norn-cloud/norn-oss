use std::error::Error;

use super::customization::{check_report, replace_once};
use super::text_guards::{assert_proved, assert_unproved};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PROFILE: &str = "roster.Profile";
const RULE: &str = "roster.profile.display_name_non_blank";
const WRITERS: [&str; 2] = ["roster.create_profile", "roster.set_kind"];
const WRITERS_WITH_RENAME: [&str; 3] = [
    "roster.create_profile",
    "roster.rename_profile",
    "roster.set_kind",
];
const MATCHING_GUARD: &str = "E.len(E.trim(ctx.input.display_name)) === 0";

fn source(extra_input: &str, guard: &str, extra_writer: bool) -> String {
    let (writer_def, grants) = if extra_writer {
        (
            "\nexport const renameProfile = Norn.action(roster, { id: \"rename_profile\", pins: { profile: Profile }, input: { display_name: Profile.properties.display_name }, decide: (ctx) => ({ write: { profile: { display_name: ctx.input.display_name } } }) })",
            "createProfile, setKind, renameProfile",
        )
    } else {
        ("", "createProfile, setKind")
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const roster = Norn.domain({{ namespace: "roster", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "roster.editor" }})
export const Profile = Norn.object(roster, {{ name: "Profile", extends: "canon.Party", properties: {{ kind: T.enum(["person", "organization", "system"]), display_name: T.named("core.display_name", T.text({{ maxBytes: 128 }})) }}, invariants: {{ display_name_non_blank: (p) => E.len(E.trim(p.display_name)) > 0 }} }})
export const BlankName = Norn.refusal(roster, {{ code: "blank_name", status: "precondition" }})
export const createProfile = Norn.action(roster, {{ id: "create_profile", produces: {{ profile: Profile }}, refusal: [BlankName], input: {{ {extra_input}kind: Profile.properties.kind, display_name: Profile.properties.display_name }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({guard}, BlankName)], write: {{ profile: {{ kind: ctx.input.kind, display_name: ctx.input.display_name }} }} }}) }})
export const setKind = Norn.action(roster, {{ id: "set_kind", pins: {{ profile: Profile }}, input: {{ kind: Profile.properties.kind }}, decide: (ctx) => ({{ write: {{ profile: {{ kind: ctx.input.kind }} }} }}) }}){writer_def}
export const editor = Norn.access(roster, {{ id: "editor", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#
    )
}

#[test]
fn refined_party_display_name_guard_proves_row_invariant_and_retaining_edit() -> Result<()> {
    assert_proved(
        &check_report(&source("", MATCHING_GUARD, false))?,
        PROFILE,
        RULE,
        &WRITERS,
    )
}

#[test]
fn guarded_rename_is_part_of_the_recomputed_proof() -> Result<()> {
    let source = replace_once(
        &source("", MATCHING_GUARD, true),
        "decide: (ctx) => ({ write: { profile: { display_name: ctx.input.display_name } } })",
        &format!(
            "refusal: [BlankName], decide: (ctx) => ({{ refuse: [Norn.refuseIf({MATCHING_GUARD}, BlankName)], write: {{ profile: {{ display_name: ctx.input.display_name }} }} }})"
        ),
    );
    assert_proved(&check_report(&source)?, PROFILE, RULE, &WRITERS_WITH_RENAME)
}

#[test]
fn mismatched_guards_and_unguarded_display_name_writer_lose_proof() -> Result<()> {
    let cases = [
        (
            "other: Profile.properties.display_name, ",
            "E.len(E.trim(ctx.input.other)) === 0",
            false,
        ),
        ("", "E.len(ctx.input.display_name) === 0", false),
        ("", "E.len(E.trim(ctx.input.display_name)) > 0", false),
        ("", MATCHING_GUARD, true),
    ];
    for (extra_input, guard, extra_writer) in cases {
        let writers: &[&str] = if extra_writer {
            &WRITERS_WITH_RENAME
        } else {
            &WRITERS
        };
        assert_unproved(
            &check_report(&source(extra_input, guard, extra_writer))?,
            PROFILE,
            RULE,
            writers,
        )?;
    }
    Ok(())
}
