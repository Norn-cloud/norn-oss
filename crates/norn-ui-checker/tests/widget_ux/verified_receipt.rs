use super::{approve_machine, drop_transition, edit, envelope, support_artifacts};
use crate::TestMust;

use norn_checker::{
    CheckReceipt, CheckedArtifactSet, DiagnosticsDigest, ReceiptSources, ReceiptVersion,
};
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn encoded(artifacts: &[ArtifactEnvelope]) -> Vec<norn_ir::RuntimeValue> {
    norn_ir::runtime::encode(artifacts)
        .req("artifacts encode")
        .as_array()
        .req("encoded artifacts")
        .clone()
}

fn sources(artifacts: &[ArtifactEnvelope]) -> ReceiptSources {
    ReceiptSources::new(&encoded(artifacts), &[]).req("receipt sources")
}

fn stored(receipt: &CheckReceipt) -> String {
    String::from_utf8(receipt.canonical_json().req("canonical receipt")).req("UTF-8 receipt")
}
fn retained(artifacts: &[ArtifactEnvelope]) -> ReceiptVersion {
    let limits = ResourceLimitProfile::norn_limits_v1();
    let registry = BTreeSet::new();
    let context = crate::context(&[], &registry);
    let issued =
        norn_ui_checker::check_artifact_set_with_receipt(&sources(artifacts), &context, &limits)
            .req("receipt issued");
    let mut receipt = issued.receipt;
    if !receipt.admitted {
        receipt.admitted = true;
        receipt.diagnostics = DiagnosticsDigest::of(&[]).req("empty digest");
        receipt.type_env = Some(
            norn_checker::entity_scopes::receipt_type_env(artifacts, &[], &limits)
                .ok()
                .req("type environment"),
        );
    }
    let stored = stored(&receipt);
    let hash = receipt.content_sha256().req("receipt hash");
    norn_checker::receipt::verify_admission_receipt_sources(
        &stored,
        &hash,
        &encoded(artifacts),
        &[],
        &limits,
    )
    .req("retained receipt verifies")
}
fn rechecked(artifacts: &[ArtifactEnvelope]) -> (CheckedArtifactSet, CheckedArtifactSet) {
    let version = retained(artifacts);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let registry = BTreeSet::new();
    let context = crate::context(&[], &registry);
    let ring0 = norn_checker::check_artifact_set_with_verified_receipt(
        &sources(artifacts),
        &context,
        &limits,
        &version,
    )
    .req("Ring-0 re-check");
    let both = norn_ui_checker::check_artifact_set_with_verified_receipt(
        &sources(artifacts),
        &context,
        &limits,
        &version,
    )
    .req("Ring-1 re-check");
    (ring0, both)
}

fn set_with(widget: Option<Value>) -> Vec<ArtifactEnvelope> {
    support_artifacts()
        .into_iter()
        .chain(widget)
        .map(envelope)
        .collect()
}

fn codes(checked: &CheckedArtifactSet) -> BTreeSet<(String, Option<String>)> {
    checked
        .diagnostics
        .iter()
        .filter(|finding| finding.is_error())
        .map(|finding| {
            (
                finding.code.as_str().to_owned(),
                finding.span.as_ref().map(|span| span.pointer.clone()),
            )
        })
        .collect()
}

#[test]
fn a_retained_set_is_rechecked_by_both_rings_keeping_every_ring0_refusal() {
    norn_testkit::assert_hegel(256, |tc| {
        use norn_testkit::hegel::generators as gs;
        let (widget, broken, missing) = (
            tc.draw(gs::booleans()),
            tc.draw(gs::booleans()),
            tc.draw(gs::booleans()),
        );
        let rotation = tc.draw(gs::integers::<usize>().max_value(31));
        let widget = widget.then(|| {
            let mut widget = edit(approve_machine(), |machine| {
                if broken {
                    drop_transition(machine, "on-timeout");
                }
                let transitions = machine["transitions"].as_array_mut().req("transitions");
                let pivot = rotation.checked_rem(transitions.len()).req("nonempty");
                transitions.rotate_left(pivot);
            });
            if missing {
                let missing = json!({ "artifactId": "commerce.missing.entity", "kind": "entity", "version": "0.1.0", "required": true });
                widget["dependencies"] = json!([missing]);
            }
            widget
        });
        let has_widget = widget.is_some();
        let (ring0, both) = rechecked(&set_with(widget));
        let (ring0_codes, ring1_codes) = (codes(&ring0), codes(&both));
        let required = |codes: &BTreeSet<(String, Option<String>)>| {
            codes
                .iter()
                .any(|(code, _)| code == norn_checker::codes::WIDGET_RING1_REQUIRED)
        };
        let has = |checked: &CheckedArtifactSet, code: &str, pointer: Option<&str>| {
            checked.diagnostics.iter().any(|finding| {
                finding.is_error()
                    && finding.code.as_str() == code
                    && (pointer.is_none()
                        || finding.span.as_ref().map(|span| span.pointer.as_str()) == pointer)
            })
        };
        for finding in ring0_codes
            .iter()
            .filter(|(code, _)| code != norn_checker::codes::WIDGET_RING1_REQUIRED)
        {
            assert!(
                ring1_codes.contains(finding),
                "Ring-0 refusal {finding:?} dropped by the re-check: {ring1_codes:#?}"
            );
        }
        assert!(!required(&ring1_codes));
        if !has_widget {
            assert!(ring0.receipt.admitted, "{:#?}", ring0.diagnostics);
            assert_eq!(
                stored(&both.receipt),
                stored(&ring0.receipt),
                "the re-check of a set with no widget is Ring-0's"
            );
            assert_eq!(
                both.receipt.content_sha256().req("hash"),
                ring0.receipt.content_sha256().req("hash")
            );
            assert_eq!(both.diagnostics, ring0.diagnostics);
            return;
        }
        assert!(
            required(&ring0_codes) && !ring0.receipt.admitted,
            "{:#?}",
            ring0.diagnostics
        );
        assert_eq!(
            has(
                &ring0,
                "artifact_set.resolution.missing_dependency",
                Some("/dependencies/0")
            ),
            missing,
            "{:#?}",
            ring0.diagnostics
        );
        assert_eq!(
            has(&both, "widget.machine.pending_outcome_uncovered", None),
            broken && !missing,
            "{:#?}",
            both.diagnostics
        );
        assert_eq!(
            both.receipt.admitted,
            !broken && !missing,
            "{:#?}",
            both.diagnostics
        );
    });
}
