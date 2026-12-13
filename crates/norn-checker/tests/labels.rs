//! LABEL-LOCALE-1: label catalogs are admitted only when well-formed, and only
//! for definitions the set or the installed base declares; a downstream
//! catalog overlays upstream labels, two candidate catalogs never compete.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration scenarios"
)]
use crate::checker_fixture::{codes, envelope, one, set_codes};
use crate::ir_fixture as ir;
use norn_checker::check_artifact;
use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;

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

/// Any embedding, override or isolate control in a label or description
/// refuses: stored text never reorders the ids rendered around it.
#[test]
fn bidi_controls_in_label_text_refuse() {
    crate::checker_fixture::hegel(256, |tc| {
        let prefix = tc.draw(gs::from_regex("[a-z\u{0621}-\u{064A}]{0,6}"));
        let control = tc.draw(gs::sampled_from(vec![
            '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}',
        ]));
        let suffix = tc.draw(gs::from_regex("[a-z0-9\u{0621}-\u{064A}]{1,6}"));
        let in_description = tc.draw(gs::booleans());

        let mut entry = json!({ "target": { "kind": "objectType", "objectType": "sales.Invoice" }, "label": { "ar": "فاتورة" } });
        entry[if in_description {
            "description"
        } else {
            "label"
        }] = json!({ "ar": format!("{prefix}{control}{suffix}") });
        assert_eq!(
            codes(&check_artifact(&labels("sales.labels", &json!([entry])))),
            one("labels.validation.bidi_control")
        );
    });
}

/// A label or description is admitted exactly when its text, as sent, is
/// NFC: a canonically equivalent spelling (a base letter and a combining
/// mark, marks out of canonical order) refuses with its own code.
#[test]
fn text_is_admitted_exactly_when_it_is_nfc() {
    crate::checker_fixture::hegel(256, |tc| {
        let pieces = tc.draw(
            gs::vecs(gs::sampled_from(vec![
                "a",
                "e\u{301}",
                "\u{e9}",
                "\u{627}\u{654}",
                "\u{623}",
                "\u{62f}\u{651}\u{64e}",
                "\u{62f}\u{64e}\u{651}",
                "\u{645}",
                " ",
                "1",
            ]))
            .min_size(1)
            .max_size(5),
        );
        let in_description = tc.draw(gs::booleans());

        let text: String = pieces.concat();
        tc.assume(!text.trim().is_empty());
        let mut entry = json!({ "target": { "kind": "objectType", "objectType": "sales.Invoice" }, "label": { "ar": "فاتورة" } });
        entry[if in_description {
            "description"
        } else {
            "label"
        }] = json!({ "ar": text });
        let found = codes(&check_artifact(&labels("sales.labels", &json!([entry]))));
        let expected = if norn_canonical::nfc(&text) == text {
            BTreeSet::new()
        } else {
            one("labels.validation.not_nfc")
        };
        assert_eq!(found, expected);
    });
}

/// Plain Arabic and Latin text with digits, including LRM/RLM/ALM marks
/// (legitimate in Arabic text), is admitted in any well-formed locale.
#[test]
fn plain_text_in_well_formed_locales_is_admitted() {
    crate::checker_fixture::hegel(256, |tc| {
        let tag = tc.draw(gs::sampled_from(vec![
            "en",
            "ar",
            "ar-EG",
            "AR-eg",
            "fr-CA",
            "zh-Hant-TW",
            "x-pseudo",
        ]));
        let text = tc.draw(gs::from_regex("[A-Za-z\u{0621}-\u{064A}0-9][A-Za-z\u{0621}-\u{064A}\u{0660}-\u{0669}0-9 \u{200e}\u{200f}\u{061c}]{0,20}"));

        let catalog = labels(
            "sales.labels",
            &json!([{ "target": { "kind": "property", "objectType": "sales.Invoice", "property": "number" }, "label": Value::Object([(tag.to_owned(), Value::String(text))].into_iter().collect()) }]),
        );
        assert_eq!(codes(&check_artifact(&catalog)), BTreeSet::new());
        assert_eq!(set_codes(&[invoice(), catalog], &[]), BTreeSet::new());
    });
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

/// LABEL-COVERAGE-1: the warning lists exactly the declared definitions
/// with no label in the required locale in either layer.
#[test]
fn the_missing_list_is_exactly_the_unlabelled_complement() {
    crate::checker_fixture::hegel(256, |tc| {
        let upstream = tc.draw(gs::vecs(gs::booleans()).min_size(5).max_size(5));
        let overlay = tc.draw(gs::vecs(gs::booleans()).min_size(5).max_size(5));
        let overlay_tag = tc.draw(gs::sampled_from(vec!["ar", "AR", "ar-EG"]));

        let entries = |chosen: &[bool], tag: &str| -> Vec<Value> {
            invoice_targets().into_iter().zip(chosen).filter(|(_, keep)| **keep)
                .map(|(target, _)| json!({
                    "target": target,
                    "label": Value::Object([(tag.to_owned(), json!("تسمية"))].into_iter().collect()),
                })).collect()
        };
        let installed = envelope(
            "core.labels",
            "labels",
            &json!({ "labelsVersion": "0.1", "entries": entries(&upstream, "ar") }),
        );
        let candidate = envelope(
            "tenant.labels",
            "labels",
            &json!({ "labelsVersion": "0.1", "requiredLocales": ["ar"], "entries": entries(&overlay, overlay_tag) }),
        );
        let covers = overlay_tag.eq_ignore_ascii_case("ar");
        let findings = missing_label_findings(&[invoice(), candidate], &[installed]);
        let expected: Vec<String> = invoice_targets()
            .iter()
            .zip(upstream.iter().zip(&overlay))
            .filter(|(_, (up, over))| !(**up || (covers && **over)))
            .map(|(target, _)| target_key(target))
            .collect();
        let mut expected_sorted = expected.clone();
        expected_sorted.sort();
        if expected.is_empty() {
            assert_eq!(findings, [] as [norn_checker::Diagnostic; 0]);
        } else {
            assert_eq!(findings.len(), 1);
            assert_eq!(
                &findings[0].message,
                &format!(
                    "{} definitions have no ar label: {}",
                    expected.len(),
                    expected_sorted.join(", ")
                )
            );
        }
    });
}
