#![expect(clippy::struct_field_names, reason = "matches wire schema field names")]
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use super::{Loaded, Ontology, load, safe};

const IMPLEMENTED: [&str; 4] = [
    "implemented_executable",
    "implemented_bounded_static_checker",
    "implemented_bounded_external_reasoner",
    "implemented_bounded_shacl_differential",
];
const PARTIAL: &str = "partial_executable";
const OPEN: [&str; 2] = ["open_foundational_proof", "open_no_exact_mapping_claims_v0"];
const ADMISSION: &str = "admitted_for_semantic_validation";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Obligations {
    pack_id: String,
    pack_version: String,
    status_vocabulary: Vec<String>,
    obligations: Vec<Obligation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Obligation {
    obligation_id: String,
    status: String,
    implemented_by: Vec<String>,
    evidence: Vec<String>,
    residual: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Mapping {
    mapping_id: String,
    term_id: Option<String>,
    source_id: Option<String>,
    external_iri: String,
    confidence_basis_points: u16,
    reviewed_by: String,
    reviewed_at: String,
    superseded_by_mapping_id: Option<String>,
}

pub(super) fn check(root: &Path, bundle: &Loaded<'_>, out: &mut Ontology) -> Result<(), String> {
    let pack_rel = bundle.path("canonical");
    let pack = &bundle.envelope.payload;
    let registry = bundle.bundle;
    out.require(pack.pack_id == registry.pack_id, || {
        format!("{pack_rel}: packId mismatch")
    });
    out.require(pack.pack_version == registry.pack_version, || {
        format!("{pack_rel}: packVersion mismatch")
    });
    if let Some(lifecycle) = &registry.lifecycle {
        out.require(
            bundle.envelope.lifecycle.as_ref() == Some(lifecycle),
            || format!("{pack_rel}: registry lifecycle must match the artifact lifecycle"),
        );
    }
    if let Some(admission) = &registry.admission {
        out.require(admission == ADMISSION, || {
            format!("{pack_rel}: unsupported registry admission state")
        });
    }
    let rel = bundle.path("proofObligations");
    let document: Obligations = load(root, rel)?;
    out.require(document.pack_id == registry.pack_id, || {
        format!("{rel}: packId mismatch")
    });
    out.require(document.pack_version == registry.pack_version, || {
        format!("{rel}: packVersion mismatch")
    });
    out.require(!document.status_vocabulary.is_empty(), || {
        format!("{rel}: statusVocabulary must be non-empty")
    });
    out.require(!document.obligations.is_empty(), || {
        format!("{rel}: obligations must be non-empty")
    });
    let mut seen = BTreeSet::new();
    for obligation in &document.obligations {
        let id = obligation.obligation_id.as_str();
        let status = obligation.status.as_str();
        let at = format!("{rel}: obligation {id}");
        out.require(!id.is_empty() && seen.insert(id), || {
            format!("{at}: missing or duplicate obligationId")
        });
        out.require(
            document
                .status_vocabulary
                .iter()
                .any(|known| known == status),
            || format!("{at}: status is outside statusVocabulary"),
        );
        let partial = status == PARTIAL;
        let implemented = partial || IMPLEMENTED.contains(&status);
        out.require(implemented || OPEN.contains(&status), || {
            format!("{at}: unsupported status {status}")
        });
        if implemented {
            out.require(!obligation.implemented_by.is_empty(), || {
                format!("{at}: implemented status requires implementedBy")
            });
            out.require(!obligation.evidence.is_empty(), || {
                format!("{at}: implemented status requires evidence")
            });
            for evidence in &obligation.evidence {
                out.require(safe(evidence) && root.join(evidence).is_file(), || {
                    format!("{at}: evidence {evidence} is not a committed repo-relative file")
                });
            }
        }
        if partial {
            out.require(
                obligation
                    .residual
                    .as_deref()
                    .is_some_and(|residual| !residual.trim().is_empty()),
                || format!("{at}: partial status requires a non-empty residual"),
            );
        }
    }
    Ok(())
}

pub(super) fn provenance(bundle: &Loaded<'_>, out: &mut Ontology) {
    let rel = bundle.path("canonical");
    let mappings = &bundle.envelope.payload.mappings;
    out.require(!mappings.is_empty(), || {
        format!("{rel}: mappings must be non-empty")
    });
    let mut records: BTreeMap<&str, &Mapping> = BTreeMap::new();
    let mut active = BTreeSet::new();
    for mapping in mappings {
        let id = mapping.mapping_id.trim();
        let at = format!("{rel}: mapping {id}");
        out.require(!id.is_empty(), || format!("{at}: mappingId is required"));
        out.require(
            records.insert(&mapping.mapping_id, mapping).is_none(),
            || format!("{at}: duplicate mappingId"),
        );
        let iri = mapping.external_iri.trim();
        out.require(!iri.is_empty(), || format!("{at}: externalIri is required"));
        if mapping.superseded_by_mapping_id.is_none() {
            out.require(active.insert(mapping.external_iri.as_str()), || {
                format!("{at}: externalIri must be unique among active mappings")
            });
        }
        out.require(mapping.confidence_basis_points <= 10_000, || {
            format!("{at}: confidenceBasisPoints must be an integer from 0 through 10000")
        });
        out.require(!mapping.reviewed_by.trim().is_empty(), || {
            format!("{at}: reviewedBy must be a non-empty string")
        });
        out.require(utc(&mapping.reviewed_at), || {
            format!("{at}: reviewedAt must use the supported UTC RFC3339 subset")
        });
        out.require(
            mapping
                .superseded_by_mapping_id
                .as_deref()
                .is_none_or(|successor| !successor.trim().is_empty()),
            || format!("{at}: supersededByMappingId must be a non-empty string when present"),
        );
    }
    for (id, mapping) in &records {
        let Some(successor_id) = mapping.superseded_by_mapping_id.as_deref() else {
            continue;
        };
        if successor_id == *id {
            out.problems
                .push(format!("{rel}: mapping {id} cannot supersede itself"));
            continue;
        }
        let Some(successor) = records.get(successor_id) else {
            out.problems.push(format!(
                "{rel}: unresolved mapping successor {successor_id}"
            ));
            continue;
        };
        out.require(successor.superseded_by_mapping_id.is_none(), || {
            format!("{rel}: mapping {id} must resolve directly to an active replacement")
        });
        out.require(
            successor.term_id == mapping.term_id && successor.source_id == mapping.source_id,
            || format!("{rel}: mapping {id} replacement must preserve termId and sourceId"),
        );
    }
}

fn utc(value: &str) -> bool {
    static PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})(?:\.[0-9]{1,9})?Z$").ok()
    });
    let Some(found) = PATTERN.as_ref().and_then(|pattern| pattern.captures(value)) else {
        return false;
    };
    let number = |group: usize| {
        found
            .get(group)
            .and_then(|text| text.as_str().parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    };
    let (year, month, day) = (number(1), number(2), number(3));
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    year >= 1 && (1..=days).contains(&day) && number(4) <= 23 && number(5) <= 59 && number(6) <= 59
}
