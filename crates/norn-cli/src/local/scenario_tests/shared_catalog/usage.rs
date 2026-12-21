mod identity;

use std::collections::BTreeSet;
use std::error::Error;

use serde_json::{Map, Value, json};

use super::CATALOG_TS;
use super::catalog_proof::{ENTRY_LAWS, assert_catalog_entry_partial, assert_catalog_entry_proved};
use super::classification::{
    arr_at, assert_classification_proved, assert_sha256, object_row, str_at, u64_at,
};
use super::customization::{
    CATALOG_ENTRY, CLASSIFICATION, CLASSIFICATION_WRITERS, CODE_PRESENT, ENTRY_WRITERS,
    IDENTITY_PRESENT, INVENTORY_MATCHES_KIND, assert_not_full_grade, check_report,
    object_preservation, replace_once,
};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE_REQUEST: &str = "catalog.UsageRequest";
const USAGE_NOTE: &str = "catalog.usage_request.note_present";
const RESOURCE_OWNER: &str = "core.Resource";
const RESOURCE_ARTIFACT: &str = "core.Resource.interface";
const NON_NEGATIVE: &str = "core.resource.non_negative_quantity";
const SINGLE_MEASURE: &str = "core.resource.single_measure";
const INHERITED_LAWS: [&str; 2] = [NON_NEGATIVE, SINGLE_MEASURE];
const ALL_USAGE_LAWS: [&str; 3] = [USAGE_NOTE, NON_NEGATIVE, SINGLE_MEASURE];
const USAGE_WRITERS: [&str; 1] = ["catalog.create_usage"];
const USAGE_WRITERS_WITH_REVISE: [&str; 2] = ["catalog.create_usage", "catalog.revise_usage"];
const REKEY_WRITERS: [&str; 3] = [
    "catalog.create_category",
    "catalog.rekey_category",
    "catalog.set_category_active",
];

struct Revise<'a> {
    note_guarded: bool,
    unit: &'a str,
    currency: &'a str,
}

#[derive(Clone, Copy)]
struct ExpectedPreservation {
    note: bool,
    non_negative: bool,
    single_measure: bool,
}

struct UsageProof {
    note: String,
    non_negative: String,
    single_measure: String,
    binding_digest: String,
}

fn usage_source(revise: Option<&Revise<'_>>) -> String {
    let (extra_action, extra_grant) = if let Some(spec) = revise {
        let (refusals, note_guard) = if spec.note_guarded {
            (
                "[InactiveEntry, BlankNote]",
                ", Norn.refuseIf(E.len(E.trim(ctx.input.note)) === 0, BlankNote)",
            )
        } else {
            ("[InactiveEntry]", "")
        };
        let action = format!(
            "\nexport const reviseUsage = Norn.action(catalog, {{ id: \"revise_usage\", pins: {{ usage: UsageRequest, entry: CatalogEntry }}, refusal: {refusals}, input: {{ quantity: UsageRequest.properties.quantity, note: UsageRequest.properties.note }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.entry.status !== \"active\", InactiveEntry){note_guard}], write: {{ usage: {{ quantity: ctx.input.quantity, unit: {}, currency: {}, note: ctx.input.note }} }} }}) }})",
            spec.unit, spec.currency
        );
        (action, ", createUsage, reviseUsage]")
    } else {
        (String::new(), ", createUsage]")
    };
    let consumer = format!(
        r#"
export const UsageRequest = Norn.object(catalog, {{
  name: "UsageRequest",
  implements: ["core.Resource"],
  properties: {{
    resource_code: T.named("core.code", T.text({{ maxBytes: 36 }})),
    quantity: T.named("core.quantity", T.decimal({{ scale: 6, lo: "0.000000", hi: "100.000000", additivity: {{ kind: "semi_additive" }} }})),
    unit: T.option(T.named("ucum.unit_code", T.text({{ maxBytes: 16 }}))),
    currency: T.option(T.named("core.code", T.currency())),
    valuation_method: T.option(T.enum(["fifo", "moving_average"])),
    note: T.text({{ maxBytes: 48 }}),
  }},
  links: {{ entry: T.link(CatalogEntry, "one") }},
  invariants: {{
    note_present: (usage) => E.len(E.trim(usage.note)) > 0,
  }},
}})
export const BlankNote = Norn.refusal(catalog, {{ code: "blank_note" }})
export const InactiveEntry = Norn.refusal(catalog, {{ code: "inactive_entry" }})
export const createUsage = Norn.action(catalog, {{
  id: "create_usage",
  pins: {{ entry: CatalogEntry }},
  produces: {{ usage: UsageRequest }},
  refusal: [InactiveEntry, BlankNote],
  input: {{
    resource_code: UsageRequest.properties.resource_code,
    quantity: UsageRequest.properties.quantity,
    note: UsageRequest.properties.note,
  }},
  decide: (ctx) => ({{
    refuse: [
      Norn.refuseIf(ctx.entry.status !== "active", InactiveEntry),
      Norn.refuseIf(E.len(E.trim(ctx.input.note)) === 0, BlankNote),
    ],
    write: {{
      usage: {{
        resource_code: ctx.input.resource_code,
        quantity: ctx.input.quantity,
        unit: "g",
        currency: null,
        valuation_method: null,
        note: ctx.input.note,
        entry: ctx.entry,
      }},
    }},
  }}),
}}){extra_action}
export const editor = "#
    );
    let added = replace_once(CATALOG_TS, "export const editor = ", &consumer);
    replace_once(
        &added,
        ", activateEntry]",
        &format!(", activateEntry{extra_grant}"),
    )
}

fn with_root_rekey(source: &str, guarded: bool) -> String {
    let (refusal, refuse) = if guarded {
        (
            " refusal: [BlankCode],",
            " refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, BlankCode)],",
        )
    } else {
        ("", "")
    };
    let action = format!(
        "\nexport const rekeyCategory = Norn.action(catalog, {{ id: \"rekey_category\", pins: {{ category: Classification }},{refusal} input: {{ code: Classification.properties.code, label: Classification.properties.label }}, decide: (ctx) => ({{{refuse} write: {{ category: {{ code: ctx.input.code, label: ctx.input.label }} }} }}) }})\nexport const editor = "
    );
    let added = replace_once(source, "export const editor = ", &action);
    replace_once(&added, ", createUsage]", ", createUsage, rekeyCategory]")
}

fn assert_inherited_proved(inherited: &Map<String, Value>, law: &str) -> Result<String> {
    let entry = inherited.get(law).ok_or(law)?;
    assert_eq!(str_at(entry, "/owner"), Some(RESOURCE_OWNER), "{entry}");
    assert_eq!(
        str_at(entry, "/artifactId"),
        Some(RESOURCE_ARTIFACT),
        "{entry}"
    );
    assert_eq!(str_at(entry, "/origin"), Some("interface"), "{entry}");
    assert_eq!(str_at(entry, "/status"), Some("checked-proof"), "{entry}");
    assert!(entry.get("preservation").is_none(), "{entry}");
    let digest = str_at(entry, "/modelDigest").ok_or("missing inherited modelDigest")?;
    assert_sha256(digest);
    Ok(digest.to_owned())
}

fn assert_usage_certificates(row: &Value, writers: &[&str], laws: &[&str]) -> Result<String> {
    assert_eq!(
        str_at(row, "/analysis/method"),
        Some("affine-induction"),
        "{row}"
    );
    assert_eq!(
        u64_at(row, "/analysis/witnessedWriters"),
        Some(u64::try_from(writers.len())?),
        "{row}"
    );
    let pinned = row
        .pointer("/analysis/pinnedRecord")
        .ok_or("missing pinnedRecord")?;
    let binding_digest =
        str_at(pinned, "/bindingDigest").ok_or("missing pinnedRecord.bindingDigest")?;
    assert_sha256(binding_digest);
    assert_eq!(
        pinned,
        &json!({
            "objectType": CATALOG_ENTRY,
            "link": "entry",
            "bindingDigest": binding_digest,
        }),
        "{row}"
    );
    let certs = row
        .pointer("/analysis/writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates")?;
    assert!(
        certs.keys().map(String::as_str).eq(writers.iter().copied()),
        "{row}"
    );
    for &writer in writers {
        let map = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("missing certificate map for {writer}"))?;
        assert!(
            map.keys().map(String::as_str).eq(laws.iter().copied()),
            "{writer}: {map:?}"
        );
        for &law in laws {
            let cert = map
                .get(law)
                .ok_or_else(|| format!("missing certificate for {writer}/{law}"))?;
            assert_sha256(str_at(cert, "/certificate").ok_or("missing certificate")?);
            assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
            let observations = u64_at(cert, "/textObservations");
            assert!(observations.is_some(), "{cert}");
            if law == USAGE_NOTE {
                assert!(observations.is_some_and(|n| n > 0), "{cert}");
            }
        }
    }
    Ok(binding_digest.to_owned())
}

fn assert_usage_goals_and_grades(
    report: &Value,
    writers: &[&str],
    member: &str,
    model_digest: &str,
) -> Result<()> {
    let goals = arr_at(report, "/obligations/goals")?;
    let subjects = [
        member.to_owned(),
        format!("{NON_NEGATIVE} on {USAGE_REQUEST}"),
        format!("{SINGLE_MEASURE} on {USAGE_REQUEST}"),
    ];
    for subject in subjects {
        let law_goals: Vec<&Value> = goals
            .iter()
            .filter(|g| str_at(g, "/subject") == Some(subject.as_str()))
            .collect();
        assert_eq!(
            law_goals.len(),
            writers.len().saturating_add(1),
            "{subject}: {law_goals:?}"
        );
        for (kind, assessment, count) in [
            ("non_vacuity", "witnessed", 1),
            ("initialization", "checked-proof", 1),
            (
                "preservation",
                "checked-proof",
                writers.len().saturating_sub(1),
            ),
        ] {
            let found = law_goals
                .iter()
                .filter(|g| {
                    str_at(g, "/kind") == Some(kind) && str_at(g, "/assessment") == Some(assessment)
                })
                .count();
            assert_eq!(found, count, "{subject}: {law_goals:?}");
        }
    }
    let grades = arr_at(report, "/grades/grades")?;
    assert!(
        grades.iter().all(|g| {
            str_at(g, "/artifactId") != Some(RESOURCE_ARTIFACT)
                && str_at(g, "/member").is_none_or(|m| !INHERITED_LAWS.contains(&m))
        }),
        "{grades:?}"
    );
    let grade = grades
        .iter()
        .find(|g| str_at(g, "/member") == Some(member))
        .ok_or_else(|| format!("missing grade for {member}"))?;
    assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
    assert_eq!(
        str_at(grade, "/evidenceKind"),
        Some("checked-proof"),
        "{grade}"
    );
    let evidence = str_at(grade, "/evidenceDigest").ok_or("missing evidenceDigest")?;
    assert_sha256(evidence);
    assert_ne!(evidence, model_digest, "{grade}");
    assert_eq!(str_at(grade, "/modelDigest"), Some(model_digest), "{grade}");
    assert_eq!(
        grade.get("meetsProofPolicy"),
        Some(&json!(false)),
        "{grade}"
    );
    Ok(())
}

fn assert_usage_proved(report: &Value, writers: &[&str]) -> Result<UsageProof> {
    assert_proved(report, writers, &[USAGE_NOTE], &ALL_USAGE_LAWS)
}

fn assert_proved(
    report: &Value,
    writers: &[&str],
    direct: &[&str],
    all: &[&str],
) -> Result<UsageProof> {
    let row = object_row(report, USAGE_REQUEST)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(direct)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing modelDigests")?;
    assert_eq!(digests.len(), direct.len(), "{row}");
    let note = digests
        .get(USAGE_NOTE)
        .and_then(Value::as_str)
        .ok_or("missing note modelDigest")?;
    assert_sha256(note);
    let inherited = row
        .get("inheritedLaws")
        .and_then(Value::as_object)
        .ok_or("missing inheritedLaws")?;
    assert_eq!(inherited.len(), INHERITED_LAWS.len(), "{row}");
    let non_negative = assert_inherited_proved(inherited, NON_NEGATIVE)?;
    let single_measure = assert_inherited_proved(inherited, SINGLE_MEASURE)?;
    let mut unique = BTreeSet::from([non_negative.as_str(), single_measure.as_str()]);
    for &member in direct {
        let digest = digests
            .get(member)
            .and_then(Value::as_str)
            .ok_or("missing model digest")?;
        assert_sha256(digest);
        unique.insert(digest);
        assert_usage_goals_and_grades(report, writers, member, digest)?;
    }
    assert_eq!(unique.len(), all.len(), "{row}");
    let binding_digest = assert_usage_certificates(row, writers, all)?;
    Ok(UsageProof {
        note: note.to_owned(),
        non_negative,
        single_measure,
        binding_digest,
    })
}

fn assert_inherited_partial(
    report: &Value,
    inherited: &Map<String, Value>,
    writers: &[&str],
    law: &str,
    proved: bool,
) -> Result<()> {
    let entry = inherited.get(law).ok_or(law)?;
    assert_eq!(str_at(entry, "/owner"), Some(RESOURCE_OWNER), "{entry}");
    assert_eq!(
        str_at(entry, "/artifactId"),
        Some(RESOURCE_ARTIFACT),
        "{entry}"
    );
    assert_eq!(str_at(entry, "/origin"), Some("interface"), "{entry}");
    assert_eq!(str_at(entry, "/status"), Some("unknown"), "{entry}");
    assert!(
        entry.get("modelDigest").is_none_or(Value::is_null),
        "{entry}"
    );
    let preservation = entry.get("preservation").ok_or(law)?;
    let digest = check_entry(preservation, writers, proved)?;
    assert_eq!(digest.is_some(), proved, "{law}: {entry}");
    let subject = format!("{law} on {USAGE_REQUEST}");
    let law_goals: Vec<&Value> = arr_at(report, "/obligations/goals")?
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(subject.as_str()))
        .collect();
    assert_eq!(
        law_goals.len(),
        writers.len().saturating_add(1),
        "{subject}: {law_goals:?}"
    );
    assert!(
        law_goals
            .iter()
            .any(|g| str_at(g, "/kind") == Some("non_vacuity")),
        "missing non_vacuity goal for {law}"
    );
    assert!(
        law_goals
            .iter()
            .all(|g| str_at(g, "/assessment") == Some("unknown")),
        "{subject}: {law_goals:?}"
    );
    Ok(())
}

fn assert_usage_partial(
    report: &Value,
    writers: &[&str],
    expected: ExpectedPreservation,
) -> Result<()> {
    assert_partial(report, writers, expected, &[USAGE_NOTE])
}

fn assert_partial(
    report: &Value,
    writers: &[&str],
    expected: ExpectedPreservation,
    laws: &[&str],
) -> Result<()> {
    let row = object_row(report, USAGE_REQUEST)?;
    assert_eq!(str_at(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(laws)), "{row}");
    assert!(row.pointer("/analysis/linkedFields").is_none(), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("modelDigests"), Some(&json!({})), "{row}");
    assert!(
        str_at(row, "/analysis/reason").is_some_and(|why| !why.is_empty()),
        "{row}"
    );
    assert!(row.pointer("/analysis/witnessedWriters").is_none(), "{row}");
    assert!(
        row.pointer("/analysis/writerCertificates").is_none(),
        "{row}"
    );
    assert!(row.pointer("/analysis/pinnedRecord").is_none(), "{row}");
    let direct = object_preservation(report, USAGE_REQUEST)?
        .as_object()
        .ok_or("missing direct preservation map")?;
    assert_eq!(direct.len(), laws.len(), "{row}");
    for &law in laws {
        let preserved = law == USAGE_NOTE && expected.note;
        let digest = check_entry(direct.get(law).ok_or(law)?, writers, preserved)?;
        assert_eq!(digest.is_some(), preserved, "{row}");
        assert_not_full_grade(report, law)?;
    }
    let inherited = row
        .get("inheritedLaws")
        .and_then(Value::as_object)
        .ok_or("missing inheritedLaws")?;
    assert_eq!(inherited.len(), INHERITED_LAWS.len(), "{row}");
    assert_inherited_partial(
        report,
        inherited,
        writers,
        NON_NEGATIVE,
        expected.non_negative,
    )?;
    assert_inherited_partial(
        report,
        inherited,
        writers,
        SINGLE_MEASURE,
        expected.single_measure,
    )?;
    let grades = arr_at(report, "/grades/grades")?;
    assert!(
        grades.iter().all(|g| {
            str_at(g, "/artifactId") != Some(RESOURCE_ARTIFACT)
                && str_at(g, "/member").is_none_or(|m| !INHERITED_LAWS.contains(&m))
        }),
        "{grades:?}"
    );
    Ok(())
}

#[test]
fn usage_chain_proves_direct_inherited_and_pinned_links() -> Result<()> {
    let report = check_report(&usage_source(None))?;
    assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
    let entry = assert_catalog_entry_proved(&report, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    let usage = assert_usage_proved(&report, &USAGE_WRITERS)?;
    assert_ne!(usage.binding_digest, entry.binding_digest);
    Ok(())
}

#[test]
fn local_usage_workflow_edits_reprove_or_deny_proof() -> Result<()> {
    let base = check_report(&usage_source(None))?;
    assert_classification_proved(&base, &CLASSIFICATION_WRITERS)?;
    let base_entry = assert_catalog_entry_proved(&base, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    let base_usage = assert_usage_proved(&base, &USAGE_WRITERS)?;

    let valid = check_report(&usage_source(Some(&Revise {
        note_guarded: true,
        unit: "null",
        currency: r#""USD""#,
    })))?;
    assert_classification_proved(&valid, &CLASSIFICATION_WRITERS)?;
    let valid_entry = assert_catalog_entry_proved(&valid, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    let valid_usage = assert_usage_proved(&valid, &USAGE_WRITERS_WITH_REVISE)?;
    assert_eq!(valid_entry.binding_digest, base_entry.binding_digest);
    assert_eq!(valid_usage.binding_digest, base_usage.binding_digest);
    assert_ne!(valid_usage.note, base_usage.note);
    assert_ne!(valid_usage.non_negative, base_usage.non_negative);
    assert_ne!(valid_usage.single_measure, base_usage.single_measure);

    for (spec, expected) in [
        (
            Revise {
                note_guarded: false,
                unit: "null",
                currency: r#""USD""#,
            },
            ExpectedPreservation {
                note: false,
                non_negative: true,
                single_measure: true,
            },
        ),
        (
            Revise {
                note_guarded: true,
                unit: r#""g""#,
                currency: r#""USD""#,
            },
            ExpectedPreservation {
                note: true,
                non_negative: true,
                single_measure: false,
            },
        ),
    ] {
        let report = check_report(&usage_source(Some(&spec)))?;
        assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
        assert_catalog_entry_proved(&report, &ENTRY_WRITERS, &ENTRY_LAWS)?;
        assert_usage_partial(&report, &USAGE_WRITERS_WITH_REVISE, expected)?;
    }
    Ok(())
}

#[test]
fn valid_root_change_updates_listener_binding_digest_without_editing_middle() -> Result<()> {
    let source = usage_source(None);
    let base = check_report(&source)?;
    let base_class = assert_classification_proved(&base, &CLASSIFICATION_WRITERS)?;
    let base_entry = assert_catalog_entry_proved(&base, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    let base_usage = assert_usage_proved(&base, &USAGE_WRITERS)?;

    let rekeyed = check_report(&with_root_rekey(&source, true))?;
    let rekey_class = assert_classification_proved(&rekeyed, &REKEY_WRITERS)?;
    assert_ne!(rekey_class, base_class);
    let rekey_entry = assert_catalog_entry_proved(&rekeyed, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    assert_ne!(rekey_entry.binding_digest, base_entry.binding_digest);
    for law in ENTRY_LAWS {
        assert_ne!(
            rekey_entry.model_digests.get(law),
            base_entry.model_digests.get(law),
            "{law}"
        );
    }
    let rekey_usage = assert_usage_proved(&rekeyed, &USAGE_WRITERS)?;
    assert_ne!(rekey_usage.binding_digest, base_usage.binding_digest);
    assert_ne!(rekey_usage.binding_digest, rekey_entry.binding_digest);
    assert_ne!(rekey_usage.note, base_usage.note);
    assert_ne!(rekey_usage.non_negative, base_usage.non_negative);
    assert_ne!(rekey_usage.single_measure, base_usage.single_measure);

    let broken = check_report(&with_root_rekey(&source, false))?;
    assert_eq!(
        object_row(&broken, CLASSIFICATION)?.get("writers"),
        Some(&json!(REKEY_WRITERS))
    );
    let rules = object_preservation(&broken, CLASSIFICATION)?;
    let identity = rules.get(IDENTITY_PRESENT).ok_or(IDENTITY_PRESENT)?;
    assert!(check_entry(identity, &REKEY_WRITERS, false)?.is_none());
    assert_not_full_grade(&broken, IDENTITY_PRESENT)?;
    assert_catalog_entry_partial(
        &broken,
        &ENTRY_WRITERS,
        &[(CODE_PRESENT, true), (INVENTORY_MATCHES_KIND, true)],
    )?;
    assert_usage_partial(
        &broken,
        &USAGE_WRITERS,
        ExpectedPreservation {
            note: true,
            non_negative: true,
            single_measure: true,
        },
    )
}
