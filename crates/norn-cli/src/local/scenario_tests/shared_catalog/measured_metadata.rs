use std::collections::BTreeMap;
use std::error::Error;

use serde_json::{Value, json};

use super::catalog_proof::{
    ENTRY_LAWS, assert_catalog_entry_partial, assert_catalog_entry_proved, assert_record_proof,
};
use super::classification::{
    assert_classification_proved, assert_sha256, object_row, str_at, u64_at,
};
use super::customization::{
    CLASSIFICATION, CLASSIFICATION_WRITERS, CODE_PRESENT, ENTRY_WRITERS, IDENTITY_PRESENT,
    INVENTORY_MATCHES_KIND, assert_not_full_grade, check_report, object_preservation, replace_once,
};
use super::{CATALOG_TS, act, add, call, entry, get, run_catalog};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MASS_BOUNDS: &str = "catalog.classification.mass_bounds";
const CLASSIFICATION_LAWS: [&str; 2] = [IDENTITY_PRESENT, MASS_BOUNDS];
const MEASURED_WRITERS: [&str; 3] = [
    "catalog.create_category",
    "catalog.set_category_active",
    "catalog.set_min_mass",
];
const CHECKED_FIELDS: [&str; 4] = ["code", "max_mass", "min_mass", "scheme"];
const VALID_GUARD: &str = "ctx.input.min_mass > ctx.category.max_mass";
const ALTERED_GUARD: &str = "ctx.input.min_mass < ctx.category.max_mass";
const WEAK_GUARD: &str = "ctx.input.min_mass === ctx.category.max_mass";

fn with_mass_metadata(guard: &str) -> String {
    let set_min_mass = format!(
        r#"export const setMinMass = Norn.action(catalog, {{
  id: "set_min_mass",
  pins: {{ category: Classification }},
  refusal: [InvalidMassRange],
  input: {{ min_mass: MassKg }},
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf({guard}, InvalidMassRange)],
    write: {{ category: {{ min_mass: ctx.input.min_mass }} }},
  }}),
}})

export const editor = "#
    );
    let mut source = CATALOG_TS.to_owned();
    for (from, to) in [
        (
            "export const Classification = Norn.object(catalog, {",
            "const MassKg = T.decimal({ scale: 3, lo: \"0.000\", hi: \"1000.000\", unit: { system: \"ucum\", code: \"kg\" } })\n\nexport const Classification = Norn.object(catalog, {",
        ),
        (
            "sort_order: T.option(T.int({ lo: -9007199254740991, hi: 9007199254740991 })),",
            "sort_order: T.option(T.int({ lo: -9007199254740991, hi: 9007199254740991 })),\n    min_mass: MassKg,\n    max_mass: MassKg,",
        ),
        (
            "identity_present: (category) => E.len(E.trim(category.code)) > 0 && E.len(E.trim(category.scheme)) > 0,",
            "identity_present: (category) => E.len(E.trim(category.code)) > 0 && E.len(E.trim(category.scheme)) > 0,\n    mass_bounds: (category) => category.min_mass <= category.max_mass,",
        ),
        (
            "export const BlankCode = Norn.refusal(catalog, { code: \"blank_code\" })",
            "export const InvalidMassRange = Norn.refusal(catalog, { code: \"invalid_mass_range\" })\nexport const BlankCode = Norn.refusal(catalog, { code: \"blank_code\" })",
        ),
        (
            "produces: { category: Classification },\n  refusal: [BlankCode],",
            "produces: { category: Classification },\n  refusal: [BlankCode, InvalidMassRange],",
        ),
        (
            "sort_order: Classification.properties.sort_order,",
            "sort_order: Classification.properties.sort_order,\n    min_mass: Classification.properties.min_mass,\n    max_mass: Classification.properties.max_mass,",
        ),
        (
            "Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.scheme)) === 0, BlankCode),",
            "Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.scheme)) === 0, BlankCode),\n      Norn.refuseIf(ctx.input.min_mass > ctx.input.max_mass, InvalidMassRange),",
        ),
        (
            "sort_order: ctx.input.sort_order,",
            "sort_order: ctx.input.sort_order,\n        min_mass: ctx.input.min_mass,\n        max_mass: ctx.input.max_mass,",
        ),
        ("export const editor = ", set_min_mass.as_str()),
        (
            "[createCategory, setCategoryActive, createEntry, activateEntry]",
            "[createCategory, setCategoryActive, setMinMass, createEntry, activateEntry]",
        ),
    ] {
        source = replace_once(&source, from, to);
    }
    source
}

fn assert_measured_classification_proved(report: &Value) -> Result<BTreeMap<String, String>> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    let row = object_row(report, CLASSIFICATION)?;
    let model_digests = assert_record_proof(
        report,
        CLASSIFICATION,
        &MEASURED_WRITERS,
        &CLASSIFICATION_LAWS,
        Some(IDENTITY_PRESENT),
    )?;
    for writer in MEASURED_WRITERS {
        let path = format!("/analysis/writerCertificates/{writer}/{MASS_BOUNDS}/textObservations");
        assert_eq!(u64_at(row, &path), Some(0), "{row}");
    }
    assert_eq!(
        row.pointer("/analysis/checkedFields"),
        Some(&json!(CHECKED_FIELDS)),
        "{row}"
    );
    assert_eq!(
        row.pointer("/analysis/omittedRefusals"),
        Some(&json!({})),
        "{row}"
    );
    Ok(model_digests)
}

fn assert_measured_classification_altered(report: &Value) -> Result<()> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    let row = object_row(report, CLASSIFICATION)?;
    assert_eq!(row.get("laws"), Some(&json!(CLASSIFICATION_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(MEASURED_WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    assert!(row.pointer("/analysis/witnessedWriters").is_none(), "{row}");
    assert!(
        row.pointer("/analysis/writerCertificates").is_none(),
        "{row}"
    );
    assert!(
        str_at(row, "/analysis/reason")
            .is_some_and(|why| why.contains("catalog.set_min_mass") && why.contains(MASS_BOUNDS)),
        "{row}"
    );
    let rules = object_preservation(report, CLASSIFICATION)?;
    let map = rules
        .as_object()
        .ok_or("missing Classification preservation map")?;
    assert_eq!(map.len(), CLASSIFICATION_LAWS.len(), "{rules}");
    let id_entry = map.get(IDENTITY_PRESENT).ok_or(IDENTITY_PRESENT)?;
    let id_digest = check_entry(id_entry, &MEASURED_WRITERS, true)?
        .ok_or("missing identity_present preservation digest")?;
    assert_sha256(&id_digest);
    assert_not_full_grade(report, IDENTITY_PRESENT)?;
    let mass_entry = map.get(MASS_BOUNDS).ok_or(MASS_BOUNDS)?;
    assert!(
        check_entry(mass_entry, &MEASURED_WRITERS, false)?.is_none(),
        "{mass_entry}"
    );
    assert_not_full_grade(report, MASS_BOUNDS)?;
    assert_catalog_entry_partial(
        report,
        &ENTRY_WRITERS,
        &[(CODE_PRESENT, true), (INVENTORY_MATCHES_KIND, true)],
    )
}

fn measured_category(id: &str, code: &str, min_mass: &str, max_mass: &str) -> Value {
    json!({
        "id": id,
        "scheme": "catalog",
        "code": code,
        "label": format!("Group {code}"),
        "active": true,
        "sort_order": 1,
        "min_mass": min_mass,
        "max_mass": max_mass,
    })
}

fn mass_create_steps(clerk: &Value, viewer: &Value) -> Vec<Value> {
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let denied = json!({ "refusalCode": "action.permission_denied" });
    let invalid_input = json!({ "refusalCode": "action.invalid_input" });
    let invalid_range = json!({ "refusalCode": "catalog.invalid_mass_range" });
    let create = |actor: &Value, key: &str, id: &str, body: &Value, expect: &Value| {
        call(
            actor,
            "create_category",
            key,
            &json!({ "category": id }),
            body,
            expect,
        )
    };
    vec![
        create(
            viewer,
            "deny-create",
            "cat-denied",
            &measured_category("cat-denied", "DENY", "1.000", "5.000"),
            &denied,
        ),
        create(
            clerk,
            "cat-parts",
            "cat-parts",
            &measured_category("cat-parts", "PARTS", "1.250", "25.500"),
            &ok,
        ),
        create(
            clerk,
            "cat-parts",
            "cat-parts",
            &measured_category("cat-parts", "PARTS", "1.250", "25.500"),
            &replay,
        ),
        get(
            clerk,
            "Classification",
            "cat-parts",
            &json!({ "version": 1, "fields": { "code": "PARTS", "min_mass": 1.25, "max_mass": 25.5 } }),
        ),
        create(
            clerk,
            "bad-range",
            "cat-bad-range",
            &measured_category("cat-bad-range", "BADR", "30.000", "25.500"),
            &invalid_range,
        ),
        create(
            clerk,
            "above-hi",
            "cat-above-hi",
            &measured_category("cat-above-hi", "BADH", "1.000", "1000.001"),
            &invalid_input,
        ),
        create(
            clerk,
            "below-lo",
            "cat-below-lo",
            &measured_category("cat-below-lo", "BADL", "-0.001", "5.000"),
            &invalid_input,
        ),
        create(
            clerk,
            "bad-scale",
            "cat-bad-scale",
            &measured_category("cat-bad-scale", "BADS", "1.2345", "5.000"),
            &invalid_input,
        ),
    ]
}

fn mass_edit_steps(clerk: &Value, viewer: &Value, guarded: bool) -> Vec<Value> {
    let ok = json!({ "assertReceipt": true });
    let replay = json!({ "replayed": true });
    let denied = json!({ "refusalCode": "action.permission_denied" });
    let invalid_input = json!({ "refusalCode": "action.invalid_input" });
    let invalid_range = json!({ "refusalCode": "catalog.invalid_mass_range" });
    let law_refused = json!({ "refusalCode": MASS_BOUNDS });
    let stock = entry("item-stock", "STK-01", "stock", "14.25");
    let set_min = |actor: &Value, key: &str, min_mass: &str, expect: &Value| {
        call(
            actor,
            "set_min_mass",
            key,
            &json!({ "category": "cat-parts" }),
            &json!({ "min_mass": min_mass }),
            expect,
        )
    };
    let valid_min = if guarded { "12.500" } else { "25.500" };
    let expected_min = if guarded { 12.5 } else { 25.5 };
    let over_max_expect = if guarded {
        &invalid_range
    } else {
        &law_refused
    };
    let mut steps = vec![
        set_min(viewer, "deny-set-min", "2.500", &denied),
        set_min(clerk, "set-min-ok", valid_min, &ok),
        set_min(clerk, "set-min-ok", valid_min, &replay),
        get(
            clerk,
            "Classification",
            "cat-parts",
            &json!({ "version": 2, "fields": { "code": "PARTS", "min_mass": expected_min, "max_mass": 25.5 } }),
        ),
        set_min(clerk, "set-min-over", "25.501", over_max_expect),
        set_min(clerk, "set-min-above-hi", "1000.001", &invalid_input),
        get(
            clerk,
            "Classification",
            "cat-parts",
            &json!({ "version": 2, "fields": { "code": "PARTS", "min_mass": expected_min, "max_mass": 25.5 } }),
        ),
    ];
    if !guarded {
        steps.push(set_min(
            clerk,
            "set-min-blocked-by-altered",
            "12.500",
            &invalid_range,
        ));
    }
    steps.extend([
        add(clerk, "stock-1", "cat-parts", "item-stock", &stock, &ok),
        act(clerk, "act-stock", "item-stock", "cat-parts", &ok),
        get(
            clerk,
            "CatalogEntry",
            "item-stock",
            &json!({ "version": 2, "fields": { "status": "active", "code": "STK-01", "unit_price": 14.25 } }),
        ),
    ]);
    steps
}

#[test]
fn fixed_ucum_mass_metadata_proves_classification_and_keeps_catalog_entry_precise() -> Result<()> {
    let baseline = check_report(CATALOG_TS)?;
    let base_classification = assert_classification_proved(&baseline, &CLASSIFICATION_WRITERS)?;
    let base_entry = assert_catalog_entry_proved(&baseline, &ENTRY_WRITERS, &ENTRY_LAWS)?;

    let guarded = check_report(&with_mass_metadata(VALID_GUARD))?;
    let measured_digests = assert_measured_classification_proved(&guarded)?;
    assert_ne!(
        measured_digests.get(IDENTITY_PRESENT).map(String::as_str),
        Some(base_classification.as_str())
    );
    let measured_entry = assert_catalog_entry_proved(&guarded, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    assert_ne!(measured_entry.binding_digest, base_entry.binding_digest);
    for law in ENTRY_LAWS {
        assert_ne!(
            measured_entry.model_digests.get(law),
            base_entry.model_digests.get(law),
            "{law}"
        );
    }

    for altered_guard in [ALTERED_GUARD, WEAK_GUARD] {
        let altered = check_report(&with_mass_metadata(altered_guard))?;
        assert_measured_classification_altered(&altered)?;
    }
    Ok(())
}

#[test]
fn measured_classification_workflow_persists_valid_and_refuses_invalid_masses() -> Result<()> {
    let clerk = json!({ "userId": "c1", "roles": ["catalog_editor"] });
    let viewer = json!({ "userId": "v1", "roles": ["viewer"] });
    for (guard, guarded) in [(VALID_GUARD, true), (ALTERED_GUARD, false)] {
        let mut steps = mass_create_steps(&clerk, &viewer);
        steps.extend(mass_edit_steps(&clerk, &viewer, guarded));
        run_catalog(&with_mass_metadata(guard), &steps)?;
    }
    Ok(())
}
