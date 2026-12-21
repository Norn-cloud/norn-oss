mod presence;

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::super::classification::{arr_at, assert_sha256, object_row, str_at, u64_at};
use super::super::customization::{assert_not_full_grade, check_report, object_preservation};
use super::{Result, guard_parts};
use crate::red_team::intent_tests::check_entry;

const ASSET: &str = "synth.Asset";
const ASSET_LABEL: &str = "synth.asset.label_present";
const RESOURCE_OWNER: &str = "core.Resource";
const RESOURCE_ARTIFACT: &str = "core.Resource.interface";
const NON_NEGATIVE: &str = "core.resource.non_negative_quantity";
const SINGLE_MEASURE: &str = "core.resource.single_measure";
const WRITERS: [&str; 3] = [
    "synth.create_asset",
    "synth.relabel_asset",
    "synth.revalue_asset",
];
const INHERITED_LAWS: [&str; 2] = [NON_NEGATIVE, SINGLE_MEASURE];
const ALL_LAWS: [&str; 3] = [NON_NEGATIVE, SINGLE_MEASURE, ASSET_LABEL];

#[derive(Clone, Copy)]
enum LabelGuard {
    Both,
    CreateOnly,
    RelabelOnly,
}

#[derive(Clone, Copy)]
enum QuantityPolicy {
    Narrowed,
    UnguardedRevalue,
    UnguardedCreate,
}

struct Spec<'a> {
    label_max_bytes: u32,
    label_guard: LabelGuard,
    quantity: QuantityPolicy,
    revalue_unit: &'a str,
    revalue_currency: &'a str,
}

#[derive(Clone, Copy)]
struct ExpectedPreservation {
    label: bool,
    non_negative: bool,
    single_measure: bool,
}

struct ProvedDigests {
    label: String,
    non_negative: String,
    single_measure: String,
}

const fn base_spec() -> Spec<'static> {
    Spec {
        label_max_bytes: 48,
        label_guard: LabelGuard::Both,
        quantity: QuantityPolicy::Narrowed,
        revalue_unit: "null",
        revalue_currency: r#""USD""#,
    }
}

fn action_guards(label: bool, quantity: bool) -> (&'static str, &'static str) {
    match (label, quantity) {
        (true, true) => (
            " refusal: [BlankLabel, NegativeQuantity],",
            " refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel), Norn.refuseIf(ctx.input.quantity < E.dec(\"0.000000\"), NegativeQuantity)],",
        ),
        (true, false) => guard_parts(true),
        (false, true) => (
            " refusal: [NegativeQuantity],",
            " refuse: [Norn.refuseIf(ctx.input.quantity < E.dec(\"0.000000\"), NegativeQuantity)],",
        ),
        (false, false) => guard_parts(false),
    }
}

fn resource_source(spec: &Spec<'_>) -> String {
    let label_max = spec.label_max_bytes;
    let create_label = matches!(spec.label_guard, LabelGuard::Both | LabelGuard::CreateOnly);
    let relabel_label = matches!(spec.label_guard, LabelGuard::Both | LabelGuard::RelabelOnly);
    let (qty_lo, neg_refusal, create_qty, revalue_qty) = match spec.quantity {
        QuantityPolicy::Narrowed => ("0.000000", "", false, false),
        QuantityPolicy::UnguardedRevalue => (
            "-100.000000",
            "\nexport const NegativeQuantity = Norn.refusal(synth, { code: \"negative_quantity\", status: \"precondition\" })",
            true,
            false,
        ),
        QuantityPolicy::UnguardedCreate => (
            "-100.000000",
            "\nexport const NegativeQuantity = Norn.refusal(synth, { code: \"negative_quantity\", status: \"precondition\" })",
            false,
            true,
        ),
    };
    let (cr, cf) = action_guards(create_label, create_qty);
    let (rr, rf) = guard_parts(relabel_label);
    let (vr, vf) = action_guards(false, revalue_qty);
    let unit = spec.revalue_unit;
    let currency = spec.revalue_currency;
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const synth = Norn.domain({{ namespace: "synth", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "synth.editor" }})
export const Asset = Norn.object(synth, {{ name: "Asset", implements: ["core.Resource"], properties: {{ resource_code: T.named("core.code", T.text({{ maxBytes: 36 }})), quantity: T.named("core.quantity", T.decimal({{ scale: 6, lo: "{qty_lo}", hi: "100.000000", additivity: {{ kind: "semi_additive" }} }})), unit: T.option(T.named("ucum.unit_code", T.text({{ maxBytes: 16 }}))), currency: T.option(T.named("core.code", T.currency())), valuation_method: T.option(T.enum(["fifo", "moving_average"])), label: T.text({{ maxBytes: {label_max} }}) }}, invariants: {{ label_present: (r) => E.len(E.trim(r.label)) > 0 }} }})
export const BlankLabel = Norn.refusal(synth, {{ code: "blank_label", status: "precondition" }}){neg_refusal}
export const createAsset = Norn.action(synth, {{ id: "create_asset", produces: {{ asset: Asset }},{cr} input: {{ resource_code: Asset.properties.resource_code, quantity: Asset.properties.quantity, valuation_method: Asset.properties.valuation_method, label: Asset.properties.label }}, decide: (ctx) => ({{{cf} write: {{ asset: {{ resource_code: ctx.input.resource_code, quantity: ctx.input.quantity, unit: "g", currency: null, valuation_method: ctx.input.valuation_method, label: ctx.input.label }} }} }}) }})
export const relabelAsset = Norn.action(synth, {{ id: "relabel_asset", pins: {{ asset: Asset }},{rr} input: {{ label: Asset.properties.label }}, decide: (ctx) => ({{{rf} write: {{ asset: {{ label: ctx.input.label }} }} }}) }})
export const revalueAsset = Norn.action(synth, {{ id: "revalue_asset", pins: {{ asset: Asset }},{vr} input: {{ quantity: Asset.properties.quantity }}, decide: (ctx) => ({{{vf} write: {{ asset: {{ quantity: ctx.input.quantity, unit: {unit}, currency: {currency} }} }} }}) }})
export const editor = Norn.access(synth, {{ id: "editor", roles: ["editor"], grants: {{ editor: [createAsset, relabelAsset, revalueAsset] }} }})"#
    )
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

fn assert_certificates(row: &Value) -> Result<()> {
    assert_eq!(
        str_at(row, "/analysis/method"),
        Some("affine-induction"),
        "{row}"
    );
    assert_eq!(
        u64_at(row, "/analysis/witnessedWriters"),
        Some(u64::try_from(WRITERS.len())?),
        "{row}"
    );
    assert!(row.pointer("/analysis/pinnedRecord").is_none(), "{row}");
    let certs = row
        .pointer("/analysis/writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS), "{row}");
    for writer in WRITERS {
        let map = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("missing certificate map for {writer}"))?;
        assert!(
            map.keys().map(String::as_str).eq(ALL_LAWS),
            "{writer}: {map:?}"
        );
        for law in ALL_LAWS {
            let cert = map
                .get(law)
                .ok_or_else(|| format!("missing certificate for {writer}/{law}"))?;
            assert_sha256(str_at(cert, "/certificate").ok_or("missing certificate")?);
            assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
            let observations = u64_at(cert, "/textObservations");
            assert!(observations.is_some(), "{cert}");
            if law == ASSET_LABEL && writer != "synth.revalue_asset" {
                assert!(observations.is_some_and(|n| n > 0), "{cert}");
            }
        }
    }
    Ok(())
}

fn assert_proved_goals_and_grades(report: &Value, label_digest: &str) -> Result<()> {
    let goals = arr_at(report, "/obligations/goals")?;
    let subjects = [
        ASSET_LABEL.to_owned(),
        format!("{NON_NEGATIVE} on {ASSET}"),
        format!("{SINGLE_MEASURE} on {ASSET}"),
    ];
    for subject in subjects {
        let law_goals: Vec<&Value> = goals
            .iter()
            .filter(|g| str_at(g, "/subject") == Some(subject.as_str()))
            .collect();
        assert_eq!(
            law_goals.len(),
            WRITERS.len().saturating_add(1),
            "{subject}: {law_goals:?}"
        );
        for (kind, assessment, count) in [
            ("non_vacuity", "witnessed", 1),
            ("initialization", "checked-proof", 1),
            (
                "preservation",
                "checked-proof",
                WRITERS.len().saturating_sub(1),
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
    assert_eq!(report.pointer("/grades/refused"), Some(&json!(false)));
    let grades = arr_at(report, "/grades/grades")?;
    assert_eq!(grades.len(), 1, "{grades:?}");
    for grade in grades {
        assert_ne!(str_at(grade, "/artifactId"), Some(RESOURCE_ARTIFACT));
        assert!(str_at(grade, "/member").is_none_or(|m| !INHERITED_LAWS.contains(&m)));
        assert_ne!(str_at(grade, "/grade"), Some("global"), "{grade}");
        assert_eq!(
            grade.get("meetsProofPolicy"),
            Some(&json!(false)),
            "{grade}"
        );
    }
    let grade = grades
        .iter()
        .find(|g| str_at(g, "/member") == Some(ASSET_LABEL))
        .ok_or("missing grade for label_present")?;
    assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
    assert_eq!(
        str_at(grade, "/evidenceKind"),
        Some("checked-proof"),
        "{grade}"
    );
    let evidence = str_at(grade, "/evidenceDigest").ok_or("missing evidenceDigest")?;
    assert_sha256(evidence);
    assert_ne!(evidence, label_digest, "{grade}");
    assert_eq!(str_at(grade, "/modelDigest"), Some(label_digest), "{grade}");
    Ok(())
}

fn assert_proved(report: &Value) -> Result<ProvedDigests> {
    let row = object_row(report, ASSET)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([ASSET_LABEL])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing modelDigests")?;
    assert_eq!(digests.len(), 1, "{row}");
    let label = digests
        .get(ASSET_LABEL)
        .and_then(Value::as_str)
        .ok_or("missing direct modelDigest")?;
    assert_sha256(label);
    let inherited = row
        .get("inheritedLaws")
        .and_then(Value::as_object)
        .ok_or("missing inheritedLaws")?;
    assert_eq!(inherited.len(), INHERITED_LAWS.len(), "{row}");
    let non_negative = assert_inherited_proved(inherited, NON_NEGATIVE)?;
    let single_measure = assert_inherited_proved(inherited, SINGLE_MEASURE)?;
    let unique = BTreeSet::from([label, non_negative.as_str(), single_measure.as_str()]);
    assert_eq!(unique.len(), 3, "{row}");
    assert_certificates(row)?;
    assert_proved_goals_and_grades(report, label)?;
    Ok(ProvedDigests {
        label: label.to_owned(),
        non_negative,
        single_measure,
    })
}

fn assert_inherited_partial(
    report: &Value,
    inherited: &Map<String, Value>,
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
    let digest = check_entry(preservation, &WRITERS, proved)?;
    assert_eq!(digest.is_some(), proved, "{law}: {entry}");
    let subject = format!("{law} on {ASSET}");
    let law_goals: Vec<&Value> = arr_at(report, "/obligations/goals")?
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(subject.as_str()))
        .collect();
    assert_eq!(
        law_goals.len(),
        WRITERS.len().saturating_add(1),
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

fn assert_partial(report: &Value, expected: ExpectedPreservation) -> Result<()> {
    let row = object_row(report, ASSET)?;
    assert_eq!(str_at(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([ASSET_LABEL])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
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
    let direct = object_preservation(report, ASSET)?
        .as_object()
        .ok_or("missing direct preservation map")?;
    assert_eq!(direct.len(), 1, "{row}");
    let label_digest = check_entry(
        direct.get(ASSET_LABEL).ok_or(ASSET_LABEL)?,
        &WRITERS,
        expected.label,
    )?;
    assert_eq!(label_digest.is_some(), expected.label, "{row}");
    assert_not_full_grade(report, ASSET_LABEL)?;
    let inherited = row
        .get("inheritedLaws")
        .and_then(Value::as_object)
        .ok_or("missing inheritedLaws")?;
    assert_eq!(inherited.len(), INHERITED_LAWS.len(), "{row}");
    assert_inherited_partial(report, inherited, NON_NEGATIVE, expected.non_negative)?;
    assert_inherited_partial(report, inherited, SINGLE_MEASURE, expected.single_measure)?;
    let grades = arr_at(report, "/grades/grades")?;
    assert_eq!(grades.len(), 1, "{grades:?}");
    assert!(
        grades.iter().all(|g| {
            str_at(g, "/artifactId") != Some(RESOURCE_ARTIFACT)
                && str_at(g, "/member").is_none_or(|m| !INHERITED_LAWS.contains(&m))
                && str_at(g, "/grade") == Some("unknown")
                && g.get("meetsProofPolicy") == Some(&json!(false))
        }),
        "{grades:?}"
    );
    Ok(())
}

#[test]
fn core_resource_checked_proof_certifies_direct_and_inherited_laws() -> Result<()> {
    let base = assert_proved(&check_report(&resource_source(&base_spec()))?)?;
    let alt = assert_proved(&check_report(&resource_source(&Spec {
        label_max_bytes: 44,
        ..base_spec()
    }))?)?;
    assert_ne!(alt.label, base.label);
    assert_ne!(alt.non_negative, base.non_negative);
    assert_ne!(alt.single_measure, base.single_measure);
    Ok(())
}

#[test]
fn one_sided_label_and_quantity_violations_withdraw_affected_proof() -> Result<()> {
    for (spec, expected) in [
        (
            Spec {
                label_guard: LabelGuard::CreateOnly,
                ..base_spec()
            },
            ExpectedPreservation {
                label: false,
                non_negative: true,
                single_measure: true,
            },
        ),
        (
            Spec {
                label_guard: LabelGuard::RelabelOnly,
                ..base_spec()
            },
            ExpectedPreservation {
                label: false,
                non_negative: true,
                single_measure: true,
            },
        ),
        (
            Spec {
                quantity: QuantityPolicy::UnguardedRevalue,
                ..base_spec()
            },
            ExpectedPreservation {
                label: true,
                non_negative: false,
                single_measure: true,
            },
        ),
        (
            Spec {
                quantity: QuantityPolicy::UnguardedCreate,
                ..base_spec()
            },
            ExpectedPreservation {
                label: true,
                non_negative: false,
                single_measure: true,
            },
        ),
    ] {
        assert_partial(&check_report(&resource_source(&spec))?, expected)?;
    }
    Ok(())
}

#[test]
fn omitting_measure_on_invalid_writer_denies_single_measure_proof() -> Result<()> {
    let spec = Spec {
        revalue_unit: "null",
        revalue_currency: "null",
        ..base_spec()
    };
    assert_partial(
        &check_report(&resource_source(&spec))?,
        ExpectedPreservation {
            label: true,
            non_negative: true,
            single_measure: false,
        },
    )
}
