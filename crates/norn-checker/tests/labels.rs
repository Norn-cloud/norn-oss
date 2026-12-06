//! LABEL-LOCALE-1: label catalogs are admitted only when well-formed, and only
//! for definitions the set or the installed base declares; a downstream
//! catalog overlays upstream labels, two candidate catalogs never compete.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration scenarios"
)]
use crate::ir_fixture as ir;
use norn_checker::check_artifact;
use norn_ir::ArtifactEnvelope;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn envelope(id: &str, kind: &str, payload: &Value) -> ArtifactEnvelope {
    let (ns, name) = id.split_once('.').expect("qualified id");
    serde_json::from_value(
        ir::Envelope::draft(id, kind, ns, name, "1.0.0").payload(payload.clone()),
    )
    .expect("envelope")
}

/// `sales.Invoice` with an inline `status` enum and a `number`.
fn invoice() -> ArtifactEnvelope {
    let props = json!([
        ir::primitive_property("number", "text"),
        ir::property("status", ir::enum_type(&["draft", "posted"]))
    ]);
    envelope(
        "sales.Invoice.entity",
        "entity",
        &ir::entity(ir::object_type("sales.Invoice", props)),
    )
}

fn labels(id: &str, entries: &Value) -> ArtifactEnvelope {
    envelope(
        id,
        "labels",
        &json!({ "labelsVersion": "0.1", "entries": entries }),
    )
}

fn codes(findings: &[norn_checker::Diagnostic]) -> BTreeSet<String> {
    findings
        .iter()
        .filter(|f| f.is_error())
        .map(|f| f.code.as_str().to_owned())
        .collect()
}

fn set_codes(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> BTreeSet<String> {
    codes(&crate::checker_fixture::check_set(candidates, base))
}

fn invoice_labels() -> Value {
    json!([
        { "target": { "kind": "objectType", "objectType": "sales.Invoice" },
          "label": { "en": "Invoice", "ar": "فاتورة" },
          "description": { "ar": "فاتورة بيع للعميل" },
          "review": { "ar": "needs_review" } },
        { "target": { "kind": "property", "objectType": "sales.Invoice", "property": "number" },
          "label": { "en": "Number", "ar": "الرقم" } },
        { "target": { "kind": "enumValue", "objectType": "sales.Invoice", "property": "status", "value": "posted" },
          "label": { "en": "Posted", "ar-EG": "مُرحّلة" } }
    ])
}

fn one(code: &str) -> BTreeSet<String> {
    BTreeSet::from([code.to_owned()])
}

fn entry_for(label: &Value) -> Value {
    json!([{ "target": { "kind": "objectType", "objectType": "sales.Invoice" }, "label": label }])
}

#[test]
fn a_complete_catalog_is_admitted_with_its_definitions() {
    let catalog = labels("sales.labels", &invoice_labels());
    assert!(codes(&check_artifact(&catalog)).is_empty());
    assert!(set_codes(&[invoice(), catalog], &[]).is_empty());
}

#[test]
fn a_downstream_catalog_overlays_installed_labels() {
    let upstream = labels("sales.labels", &invoice_labels());
    let overlay = labels(
        "tenant.labels",
        &entry_for(&json!({ "ar": "فاتورة ضريبية" })),
    );
    assert!(set_codes(&[overlay], &[invoice(), upstream]).is_empty());
}

#[test]
fn two_candidate_catalogs_never_label_one_target_in_one_locale() {
    let c1 = labels("sales.labels", &entry_for(&json!({ "ar": "فاتورة" })));
    let c2 = labels(
        "tenant.labels",
        &entry_for(&json!({ "AR": "فاتورة ضريبية", "en": "Tax invoice" })),
    );
    assert_eq!(
        set_codes(&[invoice(), c1.clone(), c2], &[]),
        one("labels.admission.conflicting_label")
    );
    let c3 = labels("tenant.labels", &entry_for(&json!({ "en": "Tax invoice" })));
    assert!(set_codes(&[invoice(), c1, c3], &[]).is_empty());
}

#[test]
fn every_target_resolves_to_a_declared_definition() {
    let targets = [
        json!({ "kind": "objectType", "objectType": "sales.Receipt" }),
        json!({ "kind": "property", "objectType": "sales.Invoice", "property": "total" }),
        json!({ "kind": "enumValue", "objectType": "sales.Invoice", "property": "status", "value": "void" }),
        json!({ "kind": "enumValue", "objectType": "sales.Invoice", "property": "number", "value": "draft" }),
        json!({ "kind": "action", "actionId": "sales.post" }),
        json!({ "kind": "rule", "ruleId": "sales.tax" }),
        json!({ "kind": "law", "lawId": "sales.balanced" }),
        json!({ "kind": "page", "widgetId": "sales", "pageId": "home" }),
    ];
    for t in targets {
        let c = labels(
            "sales.labels",
            &json!([{ "target": t, "label": { "en": "X" } }]),
        );
        assert!(codes(&check_artifact(&c)).is_empty(), "{t}");
        assert_eq!(
            set_codes(&[invoice(), c], &[]),
            one("labels.admission.unknown_target"),
            "{t}"
        );
    }
}

#[test]
fn malformed_catalogs_refuse_with_stable_codes() {
    let t = json!({ "kind": "objectType", "objectType": "sales.Invoice" });
    let cases = [
        (
            entry_for(&json!({ "en_US": "Invoice" })),
            "labels.validation.invalid_locale",
        ),
        (
            entry_for(&json!({ "ar": "فاتورة", "AR": "فاتورة" })),
            "labels.validation.duplicate_locale",
        ),
        (entry_for(&json!({})), "labels.validation.blank_text"),
        (
            entry_for(&json!({ "ar": "  " })),
            "labels.validation.blank_text",
        ),
        (
            json!([{ "target": t, "label": { "en": "Invoice" }, "description": { "ar": "فاتورة" } }]),
            "labels.validation.unlabelled_locale",
        ),
        (
            json!([{ "target": t, "label": { "en": "Invoice" }, "review": { "ar": "needs_review" } }]),
            "labels.validation.unlabelled_locale",
        ),
        (
            json!([{ "target": t, "label": { "en": "A" } }, { "target": t, "label": { "ar": "ب" } }]),
            "labels.validation.duplicate_target",
        ),
        (
            json!([{ "target": { "kind": "type", "name": "sales.Invoice" }, "label": { "en": "Invoice" } }]),
            "labels.validation.invalid_payload",
        ),
        (
            json!([{ "target": t, "label": { "en": "Invoice" }, "note": "x" }]),
            "labels.validation.invalid_payload",
        ),
    ];
    for (entries, code) in cases {
        let c = labels("sales.labels", &entries);
        assert_eq!(codes(&check_artifact(&c)), one(code), "{entries}");
    }
}

proptest! {
    /// Any embedding, override or isolate control in a label or description
    /// refuses: stored text never reorders the ids rendered around it.
    #[test]
    fn bidi_controls_in_label_text_refuse(
        prefix in "[a-z\u{0621}-\u{064A}]{0,6}",
        control in prop::sample::select(vec!['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}']),
        suffix in "[a-z0-9\u{0621}-\u{064A}]{1,6}",
        in_description in any::<bool>(),
    ) {
        let mut entry = json!({ "target": { "kind": "objectType", "objectType": "sales.Invoice" }, "label": { "ar": "فاتورة" } });
        entry[if in_description { "description" } else { "label" }] = json!({ "ar": format!("{prefix}{control}{suffix}") });
        prop_assert_eq!(codes(&check_artifact(&labels("sales.labels", &json!([entry])))), one("labels.validation.bidi_control"));
    }

    /// A label or description is admitted exactly when its text, as sent, is
    /// NFC: a canonically equivalent spelling (a base letter and a combining
    /// mark, marks out of canonical order) refuses with its own code.
    #[test]
    fn text_is_admitted_exactly_when_it_is_nfc(
        pieces in prop::collection::vec(prop::sample::select(vec!["a", "e\u{301}", "\u{e9}", "\u{627}\u{654}", "\u{623}", "\u{62f}\u{651}\u{64e}", "\u{62f}\u{64e}\u{651}", "\u{645}", " ", "1"]), 1..6),
        in_description in any::<bool>(),
    ) {
        let text: String = pieces.concat();
        prop_assume!(!text.trim().is_empty());
        let mut entry = json!({ "target": { "kind": "objectType", "objectType": "sales.Invoice" }, "label": { "ar": "فاتورة" } });
        entry[if in_description { "description" } else { "label" }] = json!({ "ar": text });
        let found = codes(&check_artifact(&labels("sales.labels", &json!([entry]))));
        let expected = if norn_canonical::nfc(&text) == text { BTreeSet::new() } else { one("labels.validation.not_nfc") };
        prop_assert_eq!(found, expected);
    }

    /// Plain Arabic and Latin text with digits, including LRM/RLM/ALM marks
    /// (legitimate in Arabic text), is admitted in any well-formed locale.
    #[test]
    fn plain_text_in_well_formed_locales_is_admitted(
        tag in prop::sample::select(vec!["en", "ar", "ar-EG", "AR-eg", "fr-CA", "zh-Hant-TW", "x-pseudo"]),
        text in "[A-Za-z\u{0621}-\u{064A}0-9][A-Za-z\u{0621}-\u{064A}\u{0660}-\u{0669}0-9 \u{200e}\u{200f}\u{061c}]{0,20}",
    ) {
        let catalog = labels("sales.labels", &json!([{ "target": { "kind": "property", "objectType": "sales.Invoice", "property": "number" }, "label": Value::Object([(tag.to_owned(), Value::String(text))].into_iter().collect()) }]));
        prop_assert_eq!(codes(&check_artifact(&catalog)), BTreeSet::new());
        prop_assert_eq!(set_codes(&[invoice(), catalog], &[]), BTreeSet::new());
    }
}

fn invoice_targets() -> Vec<Value> {
    vec![
        json!({ "kind": "objectType", "objectType": "sales.Invoice" }),
        json!({ "kind": "property", "objectType": "sales.Invoice", "property": "number" }),
        json!({ "kind": "property", "objectType": "sales.Invoice", "property": "status" }),
        json!({ "kind": "enumValue", "objectType": "sales.Invoice", "property": "status", "value": "draft" }),
        json!({ "kind": "enumValue", "objectType": "sales.Invoice", "property": "status", "value": "posted" }),
    ]
}

fn target_key(target: &Value) -> String {
    serde_json::from_value::<norn_ir::LabelTarget>(target.clone())
        .expect("label target")
        .key()
}

fn missing_label_findings(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<norn_checker::Diagnostic> {
    crate::checker_fixture::check_set(candidates, base)
        .into_iter()
        .filter(|finding| finding.code.as_str() == "labels.lint.missing_label")
        .collect()
}

#[test]
fn required_en_and_ar_report_each_unlabelled_candidate_and_ignore_unlabelled_base() {
    let targets = invoice_targets();
    let base_entity = envelope(
        "core.base_entity",
        "entity",
        &json!({
            "entityVersion": "2.0", "objectType": { "name": "core.BaseRecord", "properties": [{ "id": "code", "type": { "kind": "text" } }], "identity": [{ "name": "pk", "properties": ["code"] }] }
        }),
    );
    let catalog = envelope(
        "tenant.labels",
        "labels",
        &json!({
            "labelsVersion": "0.1", "requiredLocales": ["en", "ar"],
            "entries": [{ "target": targets[0], "label": { "ar": "فاتورة" } }, { "target": targets[1], "label": { "en": "Number" } }]
        }),
    );
    let installed_labels: Vec<_> = targets[2..]
        .iter()
        .map(|t| json!({ "target": t, "label": { "en": "Label", "ar": "تسمية" } }))
        .collect();
    let base = [
        base_entity,
        labels("tenant.base_labels", &json!(installed_labels)),
    ];
    let findings = missing_label_findings(&[invoice(), catalog.clone()], &base);
    assert_eq!(findings.len(), 2);
    for (finding, (locale, target)) in findings
        .iter()
        .zip([("ar", &targets[1]), ("en", &targets[0])])
    {
        assert_eq!(finding.severity, norn_ir::DiagnosticSeverity::Warning);
        assert_eq!(finding.artifact_id.as_deref(), Some("tenant.labels"));
        assert_eq!(
            finding.span,
            Some(norn_checker::Span::pointer("/payload/requiredLocales"))
        );
        assert_eq!(
            finding.message,
            format!(
                "1 definitions have no {locale} label: {}",
                target_key(target)
            )
        );
    }
    let filled = labels(
        "tenant.complement",
        &json!([{ "target": targets[0], "label": { "en": "Invoice" } }, { "target": targets[1], "label": { "AR": "رقم" } }]),
    );
    assert_eq!(
        missing_label_findings(&[invoice(), filled, catalog], &base),
        []
    );
}

#[test]
fn an_installed_requirement_still_lists_new_definitions() {
    let req = labels_with_required(&["ar"]);
    let findings = missing_label_findings(&[invoice()], &[req]);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].artifact_id, None);
    assert!(
        findings[0]
            .message
            .starts_with("5 definitions have no ar label: ")
    );
}

#[test]
fn a_malformed_required_locale_refuses() {
    let c = labels_with_required(&["ar", "en_US"]);
    assert_eq!(
        codes(&check_artifact(&c)),
        one("labels.validation.invalid_locale")
    );
}

fn labels_with_required(locales: &[&str]) -> ArtifactEnvelope {
    envelope(
        "tenant.labels",
        "labels",
        &json!({ "labelsVersion": "0.1", "requiredLocales": locales, "entries": [] }),
    )
}

proptest! {
    /// LABEL-COVERAGE-1: the warning lists exactly the declared definitions
    /// with no label in the required locale in either layer.
    #[test]
    fn the_missing_list_is_exactly_the_unlabelled_complement(
        upstream in prop::collection::vec(any::<bool>(), 5),
        overlay in prop::collection::vec(any::<bool>(), 5),
        overlay_tag in prop::sample::select(vec!["ar", "AR", "ar-EG"]),
    ) {
        let entries = |chosen: &[bool], tag: &str| -> Vec<Value> {
            invoice_targets().into_iter().zip(chosen).filter(|(_, keep)| **keep)
                .map(|(target, _)| json!({
                    "target": target,
                    "label": Value::Object([(tag.to_owned(), json!("تسمية"))].into_iter().collect()),
                })).collect()
        };
        let installed = envelope("core.labels", "labels",
            &json!({ "labelsVersion": "0.1", "entries": entries(&upstream, "ar") }));
        let candidate = envelope("tenant.labels", "labels",
            &json!({ "labelsVersion": "0.1", "requiredLocales": ["ar"], "entries": entries(&overlay, overlay_tag) }));
        let covers = overlay_tag.eq_ignore_ascii_case("ar");
        let findings = missing_label_findings(&[invoice(), candidate], &[installed]);
        let expected: Vec<String> = invoice_targets().iter().zip(upstream.iter().zip(&overlay))
            .filter(|(_, (up, over))| !(**up || (covers && **over))).map(|(target, _)| target_key(target)).collect();
        let mut expected_sorted = expected.clone();
        expected_sorted.sort();
        if expected.is_empty() {
            prop_assert!(findings.is_empty());
        } else {
            prop_assert_eq!(findings.len(), 1);
            prop_assert_eq!(
                &findings[0].message,
                &format!("{} definitions have no ar label: {}", expected.len(), expected_sorted.join(", "))
            );
        }
    }
}

#[test]
fn inline_ui_string_checks_placeholders_without_requiring_a_definition() {
    let mut entries = json!([{
        "target": { "kind": "uiString", "namespace": "sales", "contentHash": "abc" },
        "label": { "en": "{count} invoices", "ar": "{count} فاتورة" },
        "aliases": { "en": ["Invoice count"] },
        "plural": { "en": { "one": "{count} invoice" } }
    }]);
    let catalog = labels("sales.labels", &entries);
    assert_eq!(set_codes(&[catalog], &[]), BTreeSet::new());
    entries[0]["plural"]["en"]["one"] = json!("One invoice");
    let catalog = labels("sales.labels", &entries);
    assert!(codes(&check_artifact(&catalog)).contains("lexicon.validation.placeholder_mismatch"));
}
