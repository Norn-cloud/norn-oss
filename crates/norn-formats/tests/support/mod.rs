//! Shared importer conformance harness and test fixtures.

#![allow(dead_code, reason = "each test suite uses part of the harness")]

use std::collections::BTreeSet;

use norn_checker::{EntityArtifactSetContext, TenantLayer, check_artifact_set};
use norn_formats::contract::{DropReason, LossReport, sha256_hex, sorted_keys};
use norn_formats::owl::{OwlConfig, OwlGraph, OwlNamespace, OwlNormaliser, WitnessPolicy};
use norn_formats::xsd::{XsdConfig, XsdFile};
use norn_formats::{Disposition, SchemaImport, SchemaImporter};
use norn_ir::{ArtifactEnvelope, DiagnosticSeverity, OntologySource, OntologySourceFile};

pub(crate) const SYNTHETIC_LEDGER_GRAPH: &[u8] = include_bytes!("../fixtures/synthetic/ledger.nt");
const SYNTHETIC_LEDGER_ORIGINAL: &[u8] = include_bytes!("../fixtures/synthetic/ledger.ttl");
const SYNTHETIC_SOURCE_JSON: &str = include_str!("../fixtures/synthetic/source.json");

pub(crate) fn synthetic_source() -> OntologySource {
    serde_json::from_str(SYNTHETIC_SOURCE_JSON).expect("synthetic source decodes")
}

pub(crate) fn flip_hex_byte(digest: &mut String, index: usize) {
    let replacement = if digest.as_bytes().get(index) == Some(&b'0') {
        "1"
    } else {
        "0"
    };
    digest.replace_range(index..=index, replacement);
}

pub(crate) fn xsd_config(files: &[XsdFile<'_>], observed_at: &str) -> XsdConfig {
    let mut admission = synthetic_source();
    admission.files = Some(
        files
            .iter()
            .map(|file| OntologySourceFile {
                path: file.path.into(),
                sha256: sha256_hex(file.bytes),
            })
            .collect(),
    );
    XsdConfig {
        admission,
        observed_at: observed_at.into(),
    }
}

pub(crate) fn synthetic_ledger_graph() -> OwlGraph<'static> {
    OwlGraph {
        path: "ledger.nt",
        bytes: SYNTHETIC_LEDGER_GRAPH,
    }
}

pub(crate) fn synthetic_ledger_config() -> OwlConfig {
    let mut admission = synthetic_source();
    admission.source_id = "source.test.synthetic-ledger".into();
    admission.license = "MIT".into();
    admission.importer = Some(norn_ir::SourceImporter {
        name: "norn.formats.owl".into(),
        version: "0.1.0".into(),
    });
    admission.files = Some(vec![OntologySourceFile {
        path: "https://example.test/synthetic-ledger/1.0/ledger.ttl".into(),
        sha256: sha256_hex(SYNTHETIC_LEDGER_ORIGINAL),
    }]);
    OwlConfig {
        admission,
        observed_at: "2026-11-20T00:00:00Z".into(),
        graph_sha256: sha256_hex(SYNTHETIC_LEDGER_GRAPH),
        normaliser: OwlNormaliser {
            name: "rdflib".into(),
            version: "7.6.0".into(),
        },
        namespaces: [
            ("https://example.org/onto/Parties/", "ex-pty"),
            ("https://example.org/onto/Agreements/", "ex-agr"),
            ("https://example.org/onto/Loans/", "ex-ln"),
        ]
        .into_iter()
        .map(|(iri, prefix)| OwlNamespace {
            iri: iri.into(),
            prefix: prefix.into(),
        })
        .collect(),
        witnesses: WitnessPolicy::Open,
    }
}

/// Run the conformance checks; returns the first run's output.
pub(crate) fn check_conformance<I: SchemaImporter>(
    importer: &I,
    source: I::Source<'_>,
    config: &I::Config,
    schema_prefix: &str,
) -> SchemaImport {
    let first = importer.import(source, config);
    let second = importer.import(source, config);
    let ids = check_determinism_and_canonical(&first, &second);
    check_loss_report(importer, source, config, &first, &ids);
    assert_ne!(first.provenance.inputs, []);
    if first.provenance.evaluator.is_some() {
        assert_ne!(first.provenance.tables, [], "evaluator without table pins");
    }
    check_artifact_layers(&first, schema_prefix);
    first
}

fn check_determinism_and_canonical(
    first: &SchemaImport,
    second: &SchemaImport,
) -> BTreeSet<String> {
    let first_json = first.canonical_json().expect("canonical JSON");
    assert!(
        first_json == second.canonical_json().expect("canonical JSON"),
        "two runs differ"
    );
    assert_eq!(first, second, "two runs differ structurally");
    let reparsed: serde_json::Value = serde_json::from_str(&first_json).expect("JSON");
    let mut again = serde_json::to_string_pretty(&sorted_keys(reparsed)).expect("JSON");
    again.push('\n');
    assert!(again == first_json, "canonical JSON is not a fixed point");
    let mut ids = BTreeSet::new();
    for artifact in first.layers.iter().flat_map(|layer| &layer.artifacts) {
        assert!(
            ids.insert(artifact.artifact_id.clone()),
            "duplicate artifact id {}",
            artifact.artifact_id
        );
    }
    let errors: Vec<_> = first
        .diagnostics
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .collect();
    assert_eq!(errors.len(), 0, "importer errors: {errors:#?}");
    ids
}

fn check_loss_report<I: SchemaImporter>(
    importer: &I,
    source: I::Source<'_>,
    config: &I::Config,
    first: &SchemaImport,
    ids: &BTreeSet<String>,
) {
    let inventory = importer.inventory(source, config);
    let mut findings = first.loss_report.validate_inventory(&inventory);
    findings.extend(
        first
            .loss_report
            .validate(&first.layers, first.source_schema.as_ref()),
    );
    assert_eq!(
        findings.len(),
        0,
        "loss report findings:\n{}",
        findings.join("\n")
    );
    let summary = first.loss_report.summary();
    assert_eq!(summary.unexplained, 0);
    assert!(summary.total > 0, "empty inventory");
    for entry in &first.loss_report.entries {
        if let Disposition::Dropped { reason, .. } = &entry.disposition {
            assert!(DropReason::ALL.contains(reason), "{entry:?}");
        }
    }
    let wire = serde_json::to_string(&first.loss_report).expect("loss report serializes");
    assert_eq!(
        serde_json::from_str::<LossReport>(&wire).expect("loss report decodes"),
        first.loss_report
    );
    let targeted: BTreeSet<&str> = first
        .loss_report
        .entries
        .iter()
        .filter_map(|entry| match &entry.disposition {
            Disposition::Mapped { target, .. } | Disposition::Extension { target, .. } => {
                Some(target.artifact_id.as_str())
            }
            Disposition::Deferred { .. }
            | Disposition::Rejected { .. }
            | Disposition::Dropped { .. }
            | Disposition::Unexplained => None,
        })
        .collect();
    for id in ids {
        assert!(targeted.contains(id.as_str()), "{id} has no source element");
    }
}

fn check_artifact_layers(first: &SchemaImport, schema_prefix: &str) {
    let schema = first
        .source_schema_envelope(schema_prefix)
        .expect("source schema envelope")
        .expect("source schema");
    let registry = BTreeSet::new();
    let mut base: Vec<ArtifactEnvelope> = Vec::new();
    for (index, layer) in first.layers.iter().enumerate() {
        let tenant = layer.tenant.as_ref().map(|t| TenantLayer {
            tenant_id: &t.tenant_id,
            namespace: &t.namespace,
        });
        let context = EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant,
        };
        let mut artifacts = layer.artifacts.clone();
        if index == 0 {
            artifacts.push(schema.clone());
        }
        let diagnostics = check_artifact_set(&artifacts, &context);
        assert_eq!(
            diagnostics,
            [],
            "layer {} checker findings: {diagnostics:#?}",
            layer.name
        );
        base.extend(layer.artifacts.iter().cloned());
    }
}
