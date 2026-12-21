use serde_json::{Value, json};

use super::{
    CATALOG_ENTRY, CLASSIFICATION, CLASSIFICATION_WRITERS, ENTRY_LAWS, ENTRY_WRITERS,
    ExpectedPreservation, NON_NEGATIVE, Result, Revise, SINGLE_MEASURE, USAGE_NOTE, USAGE_REQUEST,
    USAGE_WRITERS, USAGE_WRITERS_WITH_REVISE, UsageProof, assert_catalog_entry_proved,
    assert_classification_proved, assert_partial, assert_proved, check_report, object_row,
    replace_once, usage_source,
};

const USAGE_ENTRY_CODE: &str = "catalog.entry_code_matches";
const DIRECT_LAWS: [&str; 2] = [USAGE_ENTRY_CODE, USAGE_NOTE];
const ALL_LAWS: [&str; 4] = [USAGE_ENTRY_CODE, USAGE_NOTE, NON_NEGATIVE, SINGLE_MEASURE];
const ENTRY_WRITERS_WITH_REKEY: [&str; 3] = [
    "catalog.activate_entry",
    "catalog.create_entry",
    "catalog.rekey_entry",
];
const SAFE_REVISE: Revise<'static> = Revise {
    note_guarded: true,
    unit: "null",
    currency: r#""USD""#,
};

fn identity_source(revise: Option<&Revise<'_>>, created_code: &str) -> String {
    let mut source = usage_source(revise);
    source = replace_once(
        &source,
        "    note: T.text({ maxBytes: 48 }),",
        "    note: T.text({ maxBytes: 48 }),\n    entry_code: T.text({ maxBytes: 64 }),",
    );
    source = replace_once(
        &source,
        "export const BlankNote = ",
        "export const entryCodeMatches = Norn.law(catalog, {\n  id: \"entry_code_matches\",\n  on: UsageRequest,\n  invariant: (usage) => usage.entry_code === usage.entry.code,\n})\nexport const BlankNote = ",
    );
    source = replace_once(
        &source,
        "  pins: { entry: CatalogEntry },",
        "  pins: { item: CatalogEntry },",
    );
    source = replace_once(
        &source,
        "      Norn.refuseIf(ctx.entry.status !== \"active\", InactiveEntry),",
        "      Norn.refuseIf(ctx.item.status !== \"active\", InactiveEntry),",
    );
    source = replace_once(
        &source,
        "        entry: ctx.entry,",
        &format!("        entry_code: {created_code},\n        entry: ctx.item,"),
    );
    if revise.is_some() {
        source = replace_once(
            &source,
            "pins: { usage: UsageRequest, entry: CatalogEntry },",
            "pins: { usage: UsageRequest, item: CatalogEntry },",
        );
        source = replace_once(
            &source,
            "[Norn.refuseIf(ctx.entry.status !== \"active\", InactiveEntry)",
            "[Norn.refuseIf(ctx.item.status !== \"active\", InactiveEntry)",
        );
    }
    source
}

fn with_entry_rekey(source: &str) -> String {
    let action = r#"
export const rekeyEntry = Norn.action(catalog, {
  id: "rekey_entry",
  pins: { entry: CatalogEntry },
  refusal: [BlankCode],
  input: { code: CatalogEntry.properties.code },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, BlankCode)],
    write: { entry: { code: ctx.input.code } },
  }),
})
export const editor = "#;
    let added = replace_once(source, "export const editor = ", action);
    replace_once(&added, ", createUsage]", ", createUsage, rekeyEntry]")
}

fn assert_usage_identity_proved(report: &Value, writers: &[&str]) -> Result<UsageProof> {
    let row = object_row(report, USAGE_REQUEST)?;
    assert_eq!(
        row.pointer("/analysis/linkedFields"),
        Some(&json!(["code"])),
        "{row}"
    );
    assert_proved(report, writers, &DIRECT_LAWS, &ALL_LAWS)
}

fn assert_usage_identity_partial(report: &Value, writers: &[&str]) -> Result<()> {
    let expected = ExpectedPreservation {
        note: true,
        non_negative: true,
        single_measure: true,
    };
    assert_partial(report, writers, expected, &DIRECT_LAWS)
}

#[test]
fn usage_linked_entry_code_proves_and_updates_commitments_on_safe_edit() -> Result<()> {
    let base = check_report(&identity_source(None, "ctx.item.code"))?;
    assert_classification_proved(&base, &CLASSIFICATION_WRITERS)?;
    let base_entry = assert_catalog_entry_proved(&base, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    assert!(
        object_row(&base, CLASSIFICATION)?
            .pointer("/analysis/linkedFields")
            .is_none()
    );
    assert!(
        object_row(&base, CATALOG_ENTRY)?
            .pointer("/analysis/linkedFields")
            .is_none()
    );
    let base_usage = assert_usage_identity_proved(&base, &USAGE_WRITERS)?;
    assert_ne!(base_usage.binding_digest, base_entry.binding_digest);

    let revised = check_report(&identity_source(Some(&SAFE_REVISE), "ctx.item.code"))?;
    assert_classification_proved(&revised, &CLASSIFICATION_WRITERS)?;
    let revised_entry = assert_catalog_entry_proved(&revised, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    let revised_usage = assert_usage_identity_proved(&revised, &USAGE_WRITERS_WITH_REVISE)?;
    assert_eq!(revised_entry.binding_digest, base_entry.binding_digest);
    assert_eq!(revised_usage.binding_digest, base_usage.binding_digest);
    let key = format!("/modelDigests/{USAGE_ENTRY_CODE}");
    assert_ne!(
        object_row(&base, USAGE_REQUEST)?.pointer(&key),
        object_row(&revised, USAGE_REQUEST)?.pointer(&key)
    );
    assert_ne!(revised_usage.note, base_usage.note);
    assert_ne!(revised_usage.non_negative, base_usage.non_negative);
    assert_ne!(revised_usage.single_measure, base_usage.single_measure);
    Ok(())
}

#[test]
fn wrong_entry_code_copy_denies_linked_proof_without_breaking_upstream() -> Result<()> {
    let wrong_create = identity_source(None, "ctx.item.id");
    let wrong_update = replace_once(
        &identity_source(Some(&SAFE_REVISE), "ctx.item.code"),
        "note: ctx.input.note } } }) })",
        "note: ctx.input.note, entry_code: ctx.item.id } } }) })",
    );
    for (source, writers) in [
        (wrong_create, &USAGE_WRITERS[..]),
        (wrong_update, &USAGE_WRITERS_WITH_REVISE[..]),
    ] {
        let report = check_report(&source)?;
        assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
        assert_catalog_entry_proved(&report, &ENTRY_WRITERS, &ENTRY_LAWS)?;
        assert_usage_identity_partial(&report, writers)?;
    }
    Ok(())
}

#[test]
fn modifying_catalog_entry_code_alone_denies_usage_linked_proof() -> Result<()> {
    let report = check_report(&with_entry_rekey(&identity_source(None, "ctx.item.code")))?;
    assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
    assert_catalog_entry_proved(&report, &ENTRY_WRITERS_WITH_REKEY, &ENTRY_LAWS)?;
    assert!(
        object_row(&report, CATALOG_ENTRY)?
            .pointer("/analysis/linkedFields")
            .is_none()
    );
    assert_usage_identity_partial(&report, &USAGE_WRITERS)
}
