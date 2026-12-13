#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration tests"
)]
//! Alignment of the synthetic ledger ontology to the REA core and canon:
//! every class is aligned, a gap or a conflict; the checker admits both
//! packs and proves the link total.

use super::support;
use norn_testkit::hegel::generators as gs;

use std::collections::BTreeSet;
use std::path::PathBuf;

use norn_checker::{
    EntityArtifactSetContext, check_artifact_set, validate_link_registry,
    validate_ontology_registry,
};
use norn_formats::SchemaImporter;
use norn_formats::owl::OwlReader;
use norn_formats::owl_align::{AlignmentFinding, OwlAlignment, OwlAnchor, OwlHeld, align, term_of};
use norn_ir::{ArtifactEnvelope, DiagnosticSeverity, OntologySource};

const PTY: &str = "https://example.org/onto/Parties/";
const AGR: &str = "https://example.org/onto/Agreements/";
const LN: &str = "https://example.org/onto/Loans/";

fn vocabulary() -> (Vec<ArtifactEnvelope>, OntologySource) {
    let config = support::synthetic_ledger_config();
    let import = OwlReader.import(support::synthetic_ledger_graph(), &config);
    (import.layers[0].artifacts.clone(), config.admission)
}

fn anchor(class: &str, interface: &str, term: &str, supersedes: &[&str]) -> OwlAnchor {
    OwlAnchor {
        class: class.into(),
        interface: interface.into(),
        term: term.into(),
        justification: format!("{class} is a {interface}."),
        supersedes: supersedes.iter().map(|class| (*class).to_owned()).collect(),
    }
}

/// Loans are both contracts and claims unless the claim row supersedes the
/// commitment row.
fn table(precedence: bool) -> OwlAlignment {
    let contract = format!("{AGR}Contract");
    let supersedes: &[&str] = if precedence {
        &[contract.as_str()]
    } else {
        &[]
    };
    OwlAlignment {
        pack_id: "norn.ontology-pack.test-ledger".into(),
        link_id: "norn.link.test-ledger.canon".into(),
        canon_pack: "norn.ontology-pack.canon".into(),
        canon_version: "0.1.0".into(),
        reviewed_by: "test".into(),
        reviewed_at: "2026-11-20T00:00:00Z".into(),
        anchors: vec![
            anchor(&format!("{PTY}Party"), "core.Agent", "norn.core.agent", &[]),
            anchor(&contract, "core.Commitment", "norn.core.commitment", &[]),
            anchor(
                &format!("{LN}Loan"),
                "core.Claim",
                "norn.core.claim",
                supersedes,
            ),
            anchor(
                &format!("{LN}Collateral"),
                "core.Resource",
                "norn.core.resource.type",
                &[],
            ),
        ],
        held: Vec::new(),
    }
}

fn canon() -> ArtifactEnvelope {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../registry/packs/canon/artifacts/norn.ontology-pack.canon.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn finding<'a>(findings: &'a [AlignmentFinding], name: &str) -> &'a AlignmentFinding {
    findings
        .iter()
        .find(|finding| match finding {
            AlignmentFinding::Aligned { interface, .. }
            | AlignmentFinding::Gap { interface }
            | AlignmentFinding::Conflict { interface, .. }
            | AlignmentFinding::Held { interface, .. } => interface == name,
        })
        .unwrap_or_else(|| panic!("no finding for {name}"))
}

#[test]
fn oracle_owl_alignment_packs_are_admitted_and_the_link_is_total() {
    let (interfaces, admission) = vocabulary();
    norn_testkit::finite::check_property([false, true], |precedence| {
        let aligned = align(&interfaces, &admission, &table(precedence)).unwrap();
        let mut set = aligned.packs.clone();
        set.push(canon());
        let diagnostics = check_artifact_set(
            &aligned.packs,
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[],
                tenant: None,
            },
        );
        assert!(
            diagnostics
                .iter()
                .all(|d| d.severity != DiagnosticSeverity::Error),
            "{diagnostics:#?}"
        );
        let payloads: Vec<_> = set
            .iter()
            .map(|artifact| artifact.payload.to_json_value())
            .filter(|payload| {
                payload
                    .as_object()
                    .and_then(|object| object.get("packKind"))
                    .and_then(|kind| kind.as_string())
                    == Some("ontology")
            })
            .collect();
        validate_ontology_registry(&payloads).unwrap();
        let coverage = validate_link_registry(&set)
            .unwrap()
            .into_iter()
            .find(|coverage| coverage.link_id == "norn.link.test-ledger.canon")
            .unwrap();
        let accounted = coverage.mapped.len()
            + coverage.residual.len()
            + coverage.canon_gaps.len()
            + coverage.non_conforming.len();
        assert_eq!(coverage.active_terms, interfaces.len());
        assert_eq!(accounted, coverage.active_terms, "the link is total");
        let loan = term_of("ex.ln.Loan");
        assert_eq!(
            coverage.non_conforming.contains(&loan),
            !precedence,
            "{precedence}"
        );
        assert_eq!(
            coverage.mapped.contains_key(&loan),
            precedence,
            "{precedence}"
        );
    });
}

#[test]
#[rustfmt::skip]
fn owl_alignment_held_lineage_is_a_reported_residual() {
    crate::assert_hegel(4, |tc| {
        let generated = tc.draw(gs::from_regex("claim [a-z]{6}"));
        let (interfaces, admission) = vocabulary();
        let mut alignment = table(true);
        alignment.held.push(OwlHeld { class: format!("{LN}Loan"), note: generated.as_str().into() });
        let error = align(&interfaces, &admission, &alignment).unwrap_err();
        assert!(error.contains("also an anchor"), "{error}");
        alignment.anchors.retain(|row| row.class != format!("{LN}Loan"));
        let aligned = align(&interfaces, &admission, &alignment).unwrap();
        for loan in ["ex.ln.Loan", "ex.ln.SecuredLoan", "ex.ln.UnsecuredLoan"] {
            assert!(
                matches!(
                    finding(&aligned.findings, loan),
                    AlignmentFinding::Held { via, .. } if via == &format!("{LN}Loan")
                ),
                "{loan}"
            );
        }
        let summary = aligned.summary();
        assert_eq!(summary["held"], 3);
        let mut set = aligned.packs;
        set.push(canon());
        let coverage = validate_link_registry(&set)
            .unwrap()
            .into_iter()
            .find(|coverage| coverage.link_id == "norn.link.test-ledger.canon")
            .unwrap();
        let loan = term_of("ex.ln.Loan");
        assert!(coverage.non_conforming.contains(&loan));
        assert!(!coverage.mapped.contains_key(&loan));
        assert_eq!(
            [coverage.mapped.len(), coverage.residual.len(), coverage.canon_gaps.len(), coverage.non_conforming.len()].into_iter().sum::<usize>(),
            coverage.active_terms,
            "the link is total"
        );
    });
}
