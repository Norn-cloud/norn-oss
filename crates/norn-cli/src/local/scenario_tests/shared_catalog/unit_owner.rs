use std::error::Error;

use serde_json::{Value, json};

use super::catalog_proof::{LinkedProof, assert_linked_proof, assert_record_proof};
use super::classification::{assert_sha256, object_row, str_at};
use super::customization::{assert_not_full_grade, check_report, object_preservation};
use super::organization::{
    EditWriter, FULL_GUARD, NAME_ONLY_GUARD, RULE as UNIT_IDENTITY_NON_BLANK, UNIT,
    WRITERS as UNIT_WRITERS, WRITERS_WITH_EDIT as UNIT_WRITERS_WITH_EDIT, edit_source,
};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const OWNER: &str = "structure.Owner";
const OWNER_CODE_NON_BLANK: &str = "structure.owner.code_non_blank";
const OWNER_CODE_MATCHES: &str = "structure.owner_code_matches";
const OWNER_LAWS: [&str; 1] = [OWNER_CODE_NON_BLANK];
const UNIT_LAWS: [&str; 2] = [OWNER_CODE_MATCHES, UNIT_IDENTITY_NON_BLANK];
const OWNER_WRITERS: [&str; 1] = ["structure.create_owner"];
fn source(create_guard: &str, owner_code: &str, edit: EditWriter) -> String {
    let (edit_def, grants) = edit_source(edit);
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const structure = Norn.domain({{ namespace: "structure", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "structure.editor" }})
export const Owner = Norn.object(structure, {{ name: "Owner", implements: ["canon.Catalog"], properties: {{ id: T.text({{ maxBytes: 64 }}), code: T.text({{ maxBytes: 64 }}), label: T.text({{ maxBytes: 128 }}) }}, invariants: {{ code_non_blank: (o) => E.len(E.trim(o.code)) > 0 }} }})
export const Unit = Norn.object(structure, {{ name: "Unit", extends: "org.OrgUnit", properties: {{ id: T.text({{ maxBytes: 64 }}), display_name: T.named("core.display_name", T.text({{ maxBytes: 128 }})), kind: T.enum(["organization"]), unit_code: T.named("core.code", T.text({{ maxBytes: 64 }})), active: T.bool(), owner_code: T.text({{ maxBytes: 64 }}) }}, links: {{ owner: T.link(Owner, "one") }}, invariants: {{ identity_non_blank: (u) => E.len(E.trim(u.display_name)) > 0 && E.len(E.trim(u.unit_code)) > 0 }} }})
export const ownerCodeMatches = Norn.law(structure, {{ id: "owner_code_matches", on: Unit, invariant: (u) => u.owner_code === u.owner.code }})
export const BlankIdentity = Norn.refusal(structure, {{ code: "blank_identity", status: "precondition" }})
export const createOwner = Norn.action(structure, {{ id: "create_owner", produces: {{ owner: Owner }}, refusal: [BlankIdentity], input: {{ id: Owner.properties.id, code: Owner.properties.code, label: Owner.properties.label }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, BlankIdentity)], write: {{ owner: {{ id: ctx.input.id, code: ctx.input.code, label: ctx.input.label }} }} }}) }})
export const createUnit = Norn.action(structure, {{ id: "create_unit", pins: {{ owner: Owner }}, produces: {{ unit: Unit }}, refusal: [BlankIdentity], input: {{ id: Unit.properties.id, display_name: Unit.properties.display_name, unit_code: Unit.properties.unit_code, active: Unit.properties.active }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({create_guard}, BlankIdentity)], write: {{ unit: {{ id: ctx.input.id, display_name: ctx.input.display_name, kind: "organization", unit_code: ctx.input.unit_code, active: ctx.input.active, owner_code: {owner_code}, owner: ctx.owner }} }} }}) }})
export const setActive = Norn.action(structure, {{ id: "set_active", pins: {{ unit: Unit }}, input: {{ active: Unit.properties.active }}, decide: (ctx) => ({{ write: {{ unit: {{ active: ctx.input.active }} }} }}) }}){edit_def}
export const editor = Norn.access(structure, {{ id: "editor", roles: ["editor"], grants: {{ editor: [createOwner, {grants}] }} }})"#
    )
}

fn assert_owner_proved(report: &Value) -> Result<String> {
    let digests = assert_record_proof(
        report,
        OWNER,
        &OWNER_WRITERS,
        &OWNER_LAWS,
        Some(OWNER_CODE_NON_BLANK),
    )?;
    let row = object_row(report, OWNER)?;
    assert!(row.pointer("/analysis/pinnedRecord").is_none(), "{row}");
    assert!(row.pointer("/analysis/linkedFields").is_none(), "{row}");
    digests
        .get(OWNER_CODE_NON_BLANK)
        .cloned()
        .ok_or_else(|| "missing Owner modelDigest".into())
}

fn assert_unit_proved(report: &Value, writers: &[&str]) -> Result<LinkedProof> {
    let proof = assert_linked_proof(
        report,
        UNIT,
        writers,
        &UNIT_LAWS,
        ("owner", OWNER),
        Some(UNIT_IDENTITY_NON_BLANK),
    )?;
    let row = object_row(report, UNIT)?;
    assert_eq!(
        row.pointer("/analysis/linkedFields"),
        Some(&json!(["code"])),
        "{row}"
    );
    Ok(proof)
}

fn assert_unit_partial(
    report: &Value,
    writers: &[&str],
    copy_proved: bool,
    identity_proved: bool,
) -> Result<()> {
    let row = object_row(report, UNIT)?;
    assert_eq!(row.get("laws"), Some(&json!(UNIT_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let analysis = row.get("analysis").ok_or("missing Unit analysis")?;
    assert!(
        str_at(analysis, "/reason").is_some_and(|why| !why.trim().is_empty()),
        "{row}"
    );
    for key in [
        "witnessedWriters",
        "writerCertificates",
        "pinnedRecord",
        "linkedFields",
    ] {
        assert!(analysis.get(key).is_none(), "{key} in {row}");
    }
    let preservation = object_preservation(report, UNIT)?
        .as_object()
        .ok_or("missing Unit preservation map")?;
    assert!(
        preservation
            .keys()
            .map(String::as_str)
            .eq(UNIT_LAWS.iter().copied()),
        "{preservation:?}"
    );
    let copy_entry = preservation
        .get(OWNER_CODE_MATCHES)
        .ok_or(OWNER_CODE_MATCHES)?;
    let copy_digest = check_entry(copy_entry, writers, copy_proved)?;
    assert_not_full_grade(report, OWNER_CODE_MATCHES)?;
    if copy_proved {
        assert_sha256(&copy_digest.ok_or("missing copy preservation digest")?);
        assert_eq!(
            copy_entry.get("linkedFields"),
            Some(&json!(["code"])),
            "{copy_entry}"
        );
        let pinned = copy_entry
            .get("pinnedRecord")
            .ok_or("missing copy preservation pinnedRecord")?;
        let binding = str_at(pinned, "/bindingDigest").ok_or("missing bindingDigest")?;
        assert_sha256(binding);
        assert_eq!(
            pinned,
            &json!({ "objectType": OWNER, "link": "owner", "bindingDigest": binding }),
            "{copy_entry}"
        );
    } else {
        assert!(copy_digest.is_none(), "{copy_entry}");
        assert!(
            copy_entry.get("linkedFields").is_none() && copy_entry.get("pinnedRecord").is_none(),
            "{copy_entry}"
        );
    }
    let identity_entry = preservation
        .get(UNIT_IDENTITY_NON_BLANK)
        .ok_or(UNIT_IDENTITY_NON_BLANK)?;
    let identity_digest = check_entry(identity_entry, writers, identity_proved)?;
    assert_not_full_grade(report, UNIT_IDENTITY_NON_BLANK)?;
    assert!(
        identity_entry.get("linkedFields").is_none()
            && identity_entry.get("pinnedRecord").is_none(),
        "{identity_entry}"
    );
    if identity_proved {
        assert_sha256(&identity_digest.ok_or("missing identity preservation digest")?);
    } else {
        assert!(identity_digest.is_none(), "{identity_entry}");
    }
    Ok(())
}

#[test]
fn org_unit_with_inert_inherited_links_and_local_owner_proves_copy_equality() -> Result<()> {
    let base = check_report(&source(FULL_GUARD, "ctx.owner.code", EditWriter::Absent))?;
    assert_eq!(base.get("admitted"), Some(&json!(true)), "{base}");
    let base_owner = assert_owner_proved(&base)?;
    let base_unit = assert_unit_proved(&base, &UNIT_WRITERS)?;

    let edited = check_report(&source(
        FULL_GUARD,
        "ctx.owner.code",
        EditWriter::Guarded(FULL_GUARD),
    ))?;
    assert_eq!(edited.get("admitted"), Some(&json!(true)), "{edited}");
    let edited_owner = assert_owner_proved(&edited)?;
    assert_ne!(edited_owner, base_owner);
    let edited_unit = assert_unit_proved(&edited, &UNIT_WRITERS_WITH_EDIT)?;
    assert_eq!(edited_unit.binding_digest, base_unit.binding_digest);
    for law in UNIT_LAWS {
        assert_ne!(
            edited_unit.model_digests.get(law),
            base_unit.model_digests.get(law),
            "{law}"
        );
    }
    Ok(())
}

#[test]
fn wrong_owner_copy_or_weakened_unit_guard_loses_full_grade() -> Result<()> {
    let cases = [
        (
            FULL_GUARD,
            "ctx.input.id",
            EditWriter::Absent,
            UNIT_WRITERS.as_slice(),
            false,
            true,
        ),
        (
            NAME_ONLY_GUARD,
            "ctx.owner.code",
            EditWriter::Absent,
            UNIT_WRITERS.as_slice(),
            true,
            false,
        ),
        (
            FULL_GUARD,
            "ctx.owner.code",
            EditWriter::Unguarded,
            UNIT_WRITERS_WITH_EDIT.as_slice(),
            true,
            false,
        ),
        (
            FULL_GUARD,
            "ctx.owner.code",
            EditWriter::Guarded(NAME_ONLY_GUARD),
            UNIT_WRITERS_WITH_EDIT.as_slice(),
            true,
            false,
        ),
    ];
    for (create_guard, owner_code, edit, writers, copy_proved, identity_proved) in cases {
        let report = check_report(&source(create_guard, owner_code, edit))?;
        assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
        assert_owner_proved(&report)?;
        assert_unit_partial(&report, writers, copy_proved, identity_proved)?;
    }
    Ok(())
}
