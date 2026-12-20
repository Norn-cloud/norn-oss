use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ontology::{ImportMode, Mapping, OntologyPack, Relation, Source, Status, Term};

use super::mapping_core::{self, MappingFacts};
use super::{Checked, PACK, evidence, ident, instant, invalid, iri, lower_ident};

fn date(value: &str) -> bool {
    !value.starts_with("0000-") && norn_core::temporal::validate_date(value).is_ok()
}

fn digest(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn version(value: &str) -> bool {
    let mut parts = value.strip_prefix('v').unwrap_or(value).split('.');
    (2..=3).contains(&parts.clone().count())
        && parts.all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
}

fn fixed_release(value: &str) -> bool {
    if let Some((label, pin)) = value.split_once('@') {
        return ident(label, "") && (digest(pin) || date(pin));
    }
    if let Some(stamp) = value.strip_prefix("w3c-rec-") {
        return stamp.len() == 8
            && stamp
                .get(..4)
                .zip(stamp.get(4..6))
                .zip(stamp.get(6..))
                .is_some_and(|((year, month), day)| date(&format!("{year}-{month}-{day}")));
    }
    digest(value) || version(value)
}

fn secure_iri(value: &str) -> bool {
    value.starts_with("https://") && iri(value)
}

fn pinned(source: &Source) -> bool {
    let mut paths = BTreeSet::new();
    if !lower_ident(&source.source_id, "source.")
        || !secure_iri(&source.canonical_url)
        || !date(&source.released_at)
        || !date(&source.retrieved_at)
        || source.released_at > source.retrieved_at
        || source.license.trim().is_empty()
        || !fixed_release(&source.release_id)
        || !source.files.iter().all(|file| {
            let valid_path = if source.redistribution == "vendored" {
                !file.path.contains([':', '\\'])
                    && file.path.split('/').all(|segment| {
                        !segment.trim().is_empty() && segment != "." && segment != ".."
                    })
            } else {
                secure_iri(&file.path)
            };
            valid_path
                && paths.insert(&file.path)
                && file.sha256.len() == 64
                && digest(&file.sha256)
        })
    {
        return false;
    }
    match source.import_mode {
        ImportMode::Import => {
            source.redistribution == "vendored"
                && !source.files.is_empty()
                && matches!(source.license.as_str(), "MIT" | "Apache-2.0" | "CC-BY-4.0")
                && source.importer.as_ref().is_some_and(|tool| {
                    tool.name.contains('.') && lower_ident(&tool.name, "") && version(&tool.version)
                })
        }
        ImportMode::MapOnly | ImportMode::StudyOnly => {
            source.redistribution == "reference_only"
                && source.importer.is_none()
                && (source.import_mode == ImportMode::StudyOnly
                    || !source.files.is_empty()
                    || digest(source.release_id.rsplit('@').next().unwrap_or_default()))
        }
    }
}

fn principal(value: &str) -> bool {
    ident(value, "principal.")
        || value
            .strip_prefix("user:")
            .is_some_and(|user| ident(user, ""))
}

fn validate_review(m: &Mapping, term: &Term, source: &Source) -> bool {
    let base = source.import_mode != ImportMode::StudyOnly
        && secure_iri(&m.external_iri)
        && !m.justification.trim().is_empty()
        && evidence(&m.evidence_refs)
        && principal(&m.reviewed_by)
        && instant(&m.reviewed_at);
    let ratified = match (&m.ratified_at, &m.ratified_by) {
        (Some(at), Some(by)) => instant(at) && principal(by),
        (None, None) => m.relation != Relation::ExactMatch,
        (None, Some(_)) | (Some(_), None) => false,
    };
    base && ratified && (m.relation != Relation::ExactMatch || term.status == Status::Active)
}

fn facts(pack: &OntologyPack, terms: &BTreeMap<&str, &Term>) -> Checked<Vec<MappingFacts>> {
    let mut sources = BTreeMap::new();
    for (index, source) in pack.sources.iter().enumerate() {
        if !pinned(source)
            || sources
                .insert(source.source_id.as_str(), (index, source))
                .is_some()
        {
            return Err(invalid(
                PACK,
                &format!("payload.sources[{index}]"),
                "invalid, unpinned or duplicate source",
            ));
        }
    }
    let ids = pack
        .mappings
        .iter()
        .enumerate()
        .map(|(i, m)| (m.mapping_id.as_str(), i))
        .collect::<BTreeMap<_, _>>();
    let term_ids = terms
        .iter()
        .enumerate()
        .map(|(i, (&name, &term))| (name, (i, term)))
        .collect::<BTreeMap<_, _>>();
    let mut exact = BTreeSet::new();
    let mut out = Vec::new();
    for (id, m) in pack.mappings.iter().enumerate() {
        let path = format!("payload.mappings[{id}]");
        if !ident(&m.mapping_id, "") || ids.get(m.mapping_id.as_str()) != Some(&id) {
            return Err(invalid(PACK, &path, "invalid or duplicate mapping id"));
        }
        let Some(&(term, definition)) = term_ids.get(m.term_id.as_str()) else {
            return Err(invalid(PACK, &path, "unknown mapping term"));
        };
        let Some(&(source, release)) = sources.get(m.source_id.as_str()) else {
            return Err(invalid(PACK, &path, "unknown mapping source"));
        };
        let successor = m
            .superseded_by_mapping_id
            .as_deref()
            .map(|name| {
                ids.get(name)
                    .copied()
                    .ok_or_else(|| invalid(PACK, &path, "unknown replacement mapping"))
            })
            .transpose()?;
        if m.relation == Relation::ExactMatch
            && successor.is_none()
            && !exact.insert((term, source))
        {
            return Err(invalid(
                PACK,
                &path,
                "ambiguous exact mapping for this term and release",
            ));
        }
        out.push(MappingFacts {
            id,
            term,
            source,
            successor,
            confidence: m.confidence_basis_points,
            reviewed: validate_review(m, definition, release),
        });
    }
    Ok(out)
}

pub(super) fn check(pack: &OntologyPack, terms: &BTreeMap<&str, &Term>) -> Checked<()> {
    let all = facts(pack, terms)?;
    let mut diagnostics = Vec::new();
    for &m in &all {
        let path = format!("payload.mappings[{}]", m.id);
        if !mapping_core::valid(m) {
            diagnostics.extend(invalid(
                PACK,
                &path,
                "expected confidence in 0..=10000, a usable source, evidence and a named review",
            ));
        } else if let Some(id) = m.successor
            && !all
                .get(id)
                .is_some_and(|&next| mapping_core::valid_replacement(m, next))
        {
            diagnostics.extend(invalid(PACK, &path, "replacement must be a distinct, reviewed terminal mapping of the same term and pinned source"));
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}
