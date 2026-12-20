use serde_json::{Map, Value, json};

use super::super::customization::{assert_not_full_grade, check_report};
use super::{ASSET_WRITERS, Result, foundation_source};
use crate::red_team::intent_tests::check_entry;

const ASSET: &str = "synth.Asset";
const ASSET_LABEL: &str = "synth.asset.label_present";
const ASSET_OWNER: &str = "synth.active_owner";
const RESOURCE_OWNER: &str = "core.Resource";
const RESOURCE_ARTIFACT: &str = "core.Resource.interface";
const NON_NEGATIVE: &str = "core.resource.non_negative_quantity";
const SINGLE_MEASURE: &str = "core.resource.single_measure";
const ASSET_WRITERS_WITH_REVALUE: [&str; 4] = [
    "synth.annotate_asset",
    "synth.create_asset",
    "synth.relabel_asset",
    "synth.revalue_asset",
];

struct Revalue<'a> {
    loosen_quantity: bool,
    with_input: bool,
    quantity: &'a str,
    unit: &'a str,
    currency: &'a str,
}

struct AssetDigests {
    label: Option<String>,
    non_negative: Option<String>,
    single_measure: Option<String>,
}

fn replace_once(source: &str, from: &str, to: &str) -> String {
    assert_eq!(source.matches(from).count(), 1, "expected one {from:?}");
    source.replacen(from, to, 1)
}

fn with_revalue(spec: &Revalue<'_>) -> String {
    let mut source = foundation_source(true, true);
    if spec.loosen_quantity {
        source = replace_once(&source, r#"lo: "0.000000""#, r#"lo: "-100.000000""#);
        source = replace_once(
            &source,
            r#"export const BlankLabel = Norn.refusal(synth, { code: "blank_label", status: "precondition" })"#,
            "export const BlankLabel = Norn.refusal(synth, { code: \"blank_label\", status: \"precondition\" })\nexport const NegativeQuantity = Norn.refusal(synth, { code: \"negative_quantity\", status: \"precondition\" })",
        );
        source = replace_once(
            &source,
            "produces: { asset: Asset }, refusal: [BlankLabel],",
            "produces: { asset: Asset }, refusal: [BlankLabel, NegativeQuantity],",
        );
        source = replace_once(
            &source,
            "refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel)], write: { asset: { resource_code:",
            r#"refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel), Norn.refuseIf(ctx.input.quantity < E.dec("0.000000"), NegativeQuantity)], write: { asset: { resource_code:"#,
        );
    }
    let input = if spec.with_input {
        " input: { quantity: Asset.properties.quantity },"
    } else {
        ""
    };
    let action = format!(
        "export const revalueAsset = Norn.action(synth, {{ id: \"revalue_asset\", pins: {{ asset: Asset }},{input} decide: (ctx) => ({{ write: {{ asset: {{ quantity: {}, unit: {}, currency: {} }} }} }}) }})\nexport const editor = ",
        spec.quantity, spec.unit, spec.currency
    );
    let added = replace_once(&source, "export const editor = ", &action);
    replace_once(&added, ", annotateAsset]", ", annotateAsset, revalueAsset]")
}

fn asset_row(report: &Value) -> Result<&Value> {
    let entries = report
        .pointer("/obligations/intent/objects")
        .and_then(Value::as_array)
        .ok_or("no intent report")?;
    let row = entries
        .iter()
        .find(|r| r.get("objectType") == Some(&json!(ASSET)))
        .ok_or("missing synth.Asset row")?;
    assert_eq!(row.get("status"), Some(&json!("unknown")), "{row}");
    assert_eq!(row.get("modelDigests"), Some(&json!({})), "{row}");
    Ok(row)
}

fn assert_inherited_not_full_grade(report: &Value, law: &str) -> Result<()> {
    let goals = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("missing obligation goals")?;
    let subject = format!("{law} on {ASSET}");
    let mut inherited = goals
        .iter()
        .filter(|g| g.get("subject").and_then(Value::as_str) == Some(subject.as_str()));
    assert!(
        inherited
            .clone()
            .any(|g| g.get("kind").and_then(Value::as_str) == Some("non_vacuity")),
        "missing inherited goals for {law}"
    );
    assert!(
        inherited.all(|g| g.get("assessment").and_then(Value::as_str) == Some("unknown")),
        "unexpected goal assessment for {law}"
    );
    let grades = report
        .pointer("/grades/grades")
        .and_then(Value::as_array)
        .ok_or("missing rule grades")?;
    for grade in grades
        .iter()
        .filter(|g| g.get("member").and_then(Value::as_str) == Some(law))
    {
        assert_eq!(grade.get("grade"), Some(&json!("unknown")), "{grade}");
        assert_eq!(
            grade.get("evidenceKind"),
            Some(&json!("unknown")),
            "{grade}"
        );
        assert!(
            grade.get("evidenceDigest").is_some_and(Value::is_null),
            "{grade}"
        );
        assert!(grade.get("modelDigest").is_none(), "{grade}");
        assert_eq!(
            grade.get("meetsProofPolicy"),
            Some(&json!(false)),
            "{grade}"
        );
    }
    Ok(())
}

fn check_inherited(
    inherited: &Map<String, Value>,
    law: &str,
    writers: &[&str],
    proved: bool,
) -> Result<Option<String>> {
    let entry = inherited.get(law).ok_or(law)?;
    assert_eq!(entry.get("owner"), Some(&json!(RESOURCE_OWNER)), "{entry}");
    assert_eq!(
        entry.get("artifactId"),
        Some(&json!(RESOURCE_ARTIFACT)),
        "{entry}"
    );
    assert_eq!(entry.get("origin"), Some(&json!("interface")), "{entry}");
    assert_eq!(entry.get("status"), Some(&json!("unknown")), "{entry}");
    let preservation = entry
        .get("preservation")
        .ok_or_else(|| format!("missing preservation for {law}"))?;
    check_entry(preservation, writers, proved)
}

fn verify_asset(
    source: &str,
    writers: &[&str],
    non_negative_ok: bool,
    single_measure_ok: bool,
) -> Result<AssetDigests> {
    let report = check_report(source)?;
    let row = asset_row(&report)?;
    assert_eq!(
        row.get("laws"),
        Some(&json!([ASSET_OWNER, ASSET_LABEL])),
        "{row}"
    );
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    let direct = row
        .get("preservation")
        .and_then(Value::as_object)
        .ok_or("missing direct preservation map")?;
    assert_eq!(direct.len(), 2, "{row}");
    let label = check_entry(direct.get(ASSET_LABEL).ok_or(ASSET_LABEL)?, writers, true)?;
    assert!(check_entry(direct.get(ASSET_OWNER).ok_or(ASSET_OWNER)?, writers, false)?.is_none());
    assert_not_full_grade(&report, ASSET_LABEL)?;
    assert_not_full_grade(&report, ASSET_OWNER)?;
    let inherited = row
        .get("inheritedLaws")
        .and_then(Value::as_object)
        .ok_or("missing inheritedLaws map")?;
    assert_eq!(inherited.len(), 2, "{row}");
    let non_negative = check_inherited(inherited, NON_NEGATIVE, writers, non_negative_ok)?;
    let single_measure = check_inherited(inherited, SINGLE_MEASURE, writers, single_measure_ok)?;
    assert_inherited_not_full_grade(&report, NON_NEGATIVE)?;
    assert_inherited_not_full_grade(&report, SINGLE_MEASURE)?;
    Ok(AssetDigests {
        label,
        non_negative,
        single_measure,
    })
}

#[test]
fn core_resource_inherited_invariants_prove_preservation_with_unknown_grade() -> Result<()> {
    let base = verify_asset(&foundation_source(true, true), &ASSET_WRITERS, true, true)?;
    assert!(base.label.is_some());
    assert!(base.non_negative.is_some());
    assert!(base.single_measure.is_some());
    assert_ne!(base.non_negative, base.single_measure);
    assert_ne!(base.non_negative, base.label);
    assert_ne!(base.single_measure, base.label);
    let custom = with_revalue(&Revalue {
        loosen_quantity: false,
        with_input: true,
        quantity: "ctx.input.quantity",
        unit: "null",
        currency: r#""USD""#,
    });
    let extended = verify_asset(&custom, &ASSET_WRITERS_WITH_REVALUE, true, true)?;
    assert!(extended.label.is_some());
    assert!(extended.non_negative.is_some());
    assert!(extended.single_measure.is_some());
    assert_ne!(extended.non_negative, base.non_negative);
    assert_ne!(extended.single_measure, base.single_measure);
    assert_ne!(extended.non_negative, extended.single_measure);
    Ok(())
}

#[test]
fn weakened_custom_asset_writer_invalidates_only_targeted_inherited_proof() -> Result<()> {
    for (spec, non_negative_ok, single_measure_ok) in [
        (
            Revalue {
                loosen_quantity: false,
                with_input: true,
                quantity: "ctx.input.quantity",
                unit: r#""g""#,
                currency: r#""USD""#,
            },
            true,
            false,
        ),
        (
            Revalue {
                loosen_quantity: false,
                with_input: true,
                quantity: "ctx.input.quantity",
                unit: "null",
                currency: "null",
            },
            true,
            false,
        ),
        (
            Revalue {
                loosen_quantity: true,
                with_input: false,
                quantity: r#"E.dec("-1.000000")"#,
                unit: "null",
                currency: r#""USD""#,
            },
            false,
            true,
        ),
    ] {
        let source = with_revalue(&spec);
        let digests = verify_asset(
            &source,
            &ASSET_WRITERS_WITH_REVALUE,
            non_negative_ok,
            single_measure_ok,
        )?;
        assert!(digests.label.is_some());
        assert_eq!(digests.non_negative.is_some(), non_negative_ok);
        assert_eq!(digests.single_measure.is_some(), single_measure_ok);
    }
    Ok(())
}
