//! LABEL-LOCALE-1: installing label catalogs changes no model
//! identity. Over the admitted three-systems set, arbitrary valid catalogs
//! (an installed upstream layer plus a downstream overlay) are admitted, and
//! the set carrying them installs through `HostStore::install_definitions`
//! with the same recorded model hash, DDL hash and governing laws as the
//! label-free install; the installed catalog still reads.
//!
//! What this does not test: the model here is projected from entity roots by
//! this file, as a host does. The host's own projection, install and first
//! commit are checked with the real recording in `norn-cell-do`
//! (`label_catalogs_change_no_model_and_no_seeded_fact`), and source-evidence
//! digests in `norn-api` (`explorer_objects`). A definition artifact's own
//! hash cannot change, because a catalog is a separate artifact. The install
//! itself is a governed change with its own admission receipt.
#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "property test over the retained three-systems set"
)]
use crate::hegel_support::{TestCase, assert_hegel, draw, gs};
use norn_cell::CatalogSnapshot;
use norn_cell::{HostStore, InstalledDefinitionInput, Model};
use norn_checker::{
    EntityArtifactSetContext,
    receipt::{ReceiptSources, check_artifact_set_with_receipt},
};
use norn_ir::canonical::HashProfile;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, EntityRoot, LabelCatalogRoot, LabelEntry, LabelReview,
    LabelTarget, LocaleText, ResourceLimitProfile, RuntimeValue,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// The admitted three-systems set, as `norn-api/tests/explorer_objects.rs` selects it.
fn definitions() -> &'static [ArtifactEnvelope] {
    static SET: OnceLock<Vec<ArtifactEnvelope>> = OnceLock::new();
    SET.get_or_init(|| super::common::mapping_artifacts(&[]))
}

fn is_base(artifact: &ArtifactEnvelope) -> bool {
    artifact.artifact_id.starts_with("core.") || artifact.artifact_id.starts_with("std.")
}

/// Admit `artifacts` (the `core.`/`std.` layer as the installed base), then
/// install the whole set through the store as its first definitions version.
/// Returns the admission errors and, when there are none, what the store
/// recorded and retained.
fn admit_and_install(artifacts: &[ArtifactEnvelope]) -> (Vec<String>, BTreeMap<String, String>) {
    let (base, candidate): (Vec<_>, Vec<_>) = artifacts.iter().cloned().partition(is_base);
    let values = |set: &[ArtifactEnvelope]| -> Vec<RuntimeValue> {
        set.iter()
            .map(|a| {
                RuntimeValue::from_json(serde_json::to_value(a).expect("wire")).expect("value")
            })
            .collect()
    };
    let sources = ReceiptSources::new(&values(&candidate), &values(&base)).expect("sources");
    let checked = check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &base,
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .expect("checked");
    if !checked.receipt.admitted {
        let errors = checked
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .map(|d| format!("{} {:?}: {}", d.code.as_str(), d.artifact_id, d.message))
            .collect();
        return (errors, BTreeMap::new());
    }
    let model = model(artifacts);
    let input = InstalledDefinitionInput {
        canonical_set: String::from_utf8(
            RuntimeValue::from_json(serde_json::to_value(artifacts).expect("set"))
                .expect("value")
                .canonical_json()
                .expect("canonical"),
        )
        .expect("UTF-8"),
        registry: vec![],
        receipt_sha256: checked.receipt.content_sha256().expect("receipt digest"),
        admission_receipt: Some(
            String::from_utf8(checked.receipt.canonical_json().expect("receipt")).expect("UTF-8"),
        ),
        readmission: None,
        diff: serde_json::json!({}),
        installed_at: 1,
        layout: None,
    };
    let mut store = HostStore::open_in_memory(model.clone()).expect("store");
    store
        .install_definitions(model, input, Some(0), "org_demo/dev")
        .expect("installed");
    CatalogSnapshot::read_active(&store, &BTreeSet::new()).expect("catalog reads project it");
    let installed = store
        .read()
        .installed_definitions(None)
        .expect("definitions")
        .expect("active");
    let mut recorded = BTreeMap::from([
        ("model".to_owned(), installed.model_hash),
        ("ddl".to_owned(), installed.ddl_hash),
    ]);
    for law in store.model().law_artifacts() {
        recorded.insert(format!("law:{}", law.artifact_id), artifact_hash(law));
    }
    (Vec::new(), recorded)
}

/// The model a host projects from a set (as `norn-cell-do`'s seed does):
/// entity roots, plus the governing laws the model retains from the whole set.
fn model(artifacts: &[ArtifactEnvelope]) -> Model {
    let (mut objects, mut interfaces, mut properties) = (Vec::new(), Vec::new(), Vec::new());
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let root: EntityRoot = serde_json::from_value(
            serde_json::to_value(artifact.payload.to_json_value()).expect("payload"),
        )
        .expect("entity root");
        match root {
            EntityRoot::V2(root) => objects.push(root.object_type),
            EntityRoot::V2Interface(root) => interfaces.push(root.interface),
            EntityRoot::V2PropertyTypes(root) => properties.extend(root.property_types),
            EntityRoot::V2Markings(_) | EntityRoot::V2Extension(_) | EntityRoot::V1(_) => {
                panic!(
                    "{} is outside the three-systems profile",
                    artifact.artifact_id
                )
            }
        }
    }
    Model::from_definitions_with_interfaces(&objects, &properties, &interfaces)
        .expect("model")
        .with_governing_laws(artifacts)
        .expect("governing laws")
}

fn artifact_hash(artifact: &ArtifactEnvelope) -> String {
    HashProfile::Norn1
        .hash_json(serde_json::to_vec(artifact).expect("wire"))
        .expect("hash")
}

fn baseline() -> &'static BTreeMap<String, String> {
    static RECORDED: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    RECORDED.get_or_init(|| {
        let (errors, recorded) = admit_and_install(definitions());
        assert_eq!(errors.len(), 0, "the label-free set admits: {errors:#?}");
        recorded
    })
}

fn targets() -> &'static [LabelTarget] {
    static TARGETS: OnceLock<Vec<LabelTarget>> = OnceLock::new();
    TARGETS.get_or_init(|| {
        norn_checker::labels::declared_targets(definitions())
            .into_iter()
            .collect()
    })
}

fn envelope(id: &str, root: &LabelCatalogRoot) -> ArtifactEnvelope {
    let (namespace, name) = id.split_once('.').expect("qualified id");
    serde_json::from_value(serde_json::json!({
        "irVersion": "0.1", "artifactId": id, "kind": "labels",
        "namespace": namespace, "name": name, "version": "1.0.0", "lifecycle": "active",
        "scope": {}, "dependencies": [], "provenance": { "source": "system" },
        "payload": root,
    }))
    .expect("labels envelope")
}

fn text(tc: &TestCase) -> String {
    draw(
        tc,
        "[A-Za-z\u{0621}-\u{064A}0-9][A-Za-z\u{0621}-\u{064A}\u{0660}-\u{0669}0-9 \u{060C}-]{0,23}",
    )
}

fn locales(tc: &TestCase) -> BTreeSet<&'static str> {
    tc.draw(
        gs::btree_sets(gs::sampled_from(vec!["en", "ar", "ar-EG", "fr"]))
            .min_size(1)
            .max_size(3),
    )
}

fn entry(tc: &TestCase, target: LabelTarget) -> LabelEntry {
    let tags: Vec<String> = locales(tc).into_iter().map(String::from).collect();
    let describe = tc.draw(gs::booleans());
    let proposed = tc.draw(gs::booleans());
    let labels: Vec<String> = tags.iter().map(|_| text(tc)).collect();
    let descriptions: Vec<String> = tags.iter().map(|_| text(tc)).collect();
    LabelEntry {
        label: LocaleText(tags.iter().cloned().zip(labels).collect()),
        description: describe.then(|| LocaleText(tags.iter().cloned().zip(descriptions).collect())),
        aliases: BTreeMap::new(),
        plural: BTreeMap::new(),
        review: tags
            .iter()
            .filter(|tag| proposed && tag.starts_with("ar"))
            .map(|tag| (tag.clone(), LabelReview::NeedsReview))
            .collect(),
        target,
    }
}

fn layers(tc: &TestCase) -> (LabelCatalogRoot, LabelCatalogRoot) {
    let catalog = || {
        let chosen = tc.draw(gs::subsequences(targets()).max_size(targets().len().min(24)));
        LabelCatalogRoot {
            labels_version: norn_ir::IrVersion01::V0_1,
            entries: chosen.into_iter().map(|target| entry(tc, target)).collect(),
            required_locales: Vec::new(),
            glossary: Vec::new(),
            extensions: None,
        }
    };
    (catalog(), catalog())
}

/// LABEL-LOCALE-1: a set carrying label catalogs is admitted and installs
/// with the same recorded model hash, DDL hash and governing laws.
#[test]
fn installing_labels_records_the_same_model() {
    assert_hegel(24, |tc| {
        let (upstream, overlay) = layers(&tc);
        let mut labelled = definitions().to_vec();
        labelled.push(envelope("core.labels", &upstream));
        labelled.push(envelope("tenant.labels", &overlay));
        let (errors, recorded) = admit_and_install(&labelled);
        assert!(errors.is_empty(), "{errors:#?}");
        assert_eq!(&recorded, baseline());
    });
}
