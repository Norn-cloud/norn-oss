use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ontology::{FieldType, OntologyPack, Shape, Status, Term, TermKind};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, Diagnostic, JsonValue, ScopeRef};

use crate::entity_scopes::{ScopeKey, scope_key, scope_visible};
use crate::envelope::invalid_diagnostic;

mod instance;
mod mapping;
mod mapping_core;
#[cfg(test)]
mod tests;

pub use instance::{validate_ontology_instance, validate_ontology_instance_in_registry};

const PACK: &str = "ontology_pack.validation.invalid_payload";
const REGISTRY: &str = "ontology_registry.validation.invalid_payload";
const INSTANCE: &str = "ontology_instance.validation.invalid_payload";
const PREFIX: &str = "norn.ontology-pack.";

type Checked<T> = Result<T, Vec<Diagnostic>>;

fn invalid(code: &str, path: &str, detail: impl Into<String>) -> Vec<Diagnostic> {
    vec![invalid_diagnostic(code, detail, path, None)]
}

fn ident(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|rest| {
        rest.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
    })
}

fn lower_ident(value: &str, prefix: &str) -> bool {
    ident(value, prefix) && !value.bytes().any(|c| c.is_ascii_uppercase())
}

fn instant(value: &str) -> bool {
    value.ends_with('Z') && norn_core::persisted::parse_instant_nanos(value).is_some()
}

fn host_name(host: &str) -> bool {
    if let Some(address) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return address.parse::<core::net::Ipv6Addr>().is_ok();
    }
    let name = host.strip_suffix('.').unwrap_or(host);
    if name.contains('.') && name.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return name.parse::<core::net::Ipv4Addr>().is_ok();
    }
    name.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    })
}

fn iri(value: &str) -> bool {
    let Some(rest) = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
    else {
        return false;
    };
    let (authority, tail) = rest
        .find(['/', '?', '#'])
        .map_or((rest, ""), |offset| rest.split_at(offset));
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => {
            if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err() {
                return false;
            }
            host
        }
        _ => authority,
    };
    host_name(host)
        && tail.matches('#').count() <= 1
        && !tail.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '<' | '>' | '"' | '{' | '}' | '|' | '\\' | '^' | '`' | '[' | ']'
                )
        })
        && tail.split('%').skip(1).all(|s| {
            s.as_bytes()
                .first_chunk::<2>()
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        })
}

fn evidence(values: &[String]) -> bool {
    !values.is_empty() && values.iter().all(|v| !v.trim().is_empty())
}

fn decode(payload: &JsonValue) -> Checked<OntologyPack> {
    let value =
        serde_json::to_value(payload).map_err(|e| invalid(PACK, "payload", e.to_string()))?;
    serde_path_to_error::deserialize(value).map_err(|e| {
        invalid(
            PACK,
            &format!("payload.{}", e.path()),
            e.inner().to_string(),
        )
    })
}

fn term_table(pack: &OntologyPack) -> Checked<BTreeMap<&str, &Term>> {
    let mut terms = BTreeMap::new();
    for term in &pack.terms {
        if !lower_ident(&term.term_id, "norn.")
            || term.label.trim().is_empty()
            || term.definition.trim().is_empty()
            || term.semantic_authority != "semantic_only"
            || terms.insert(term.term_id.as_str(), term).is_some()
        {
            return Err(invalid(
                PACK,
                "payload.terms",
                format!("invalid or duplicate semantic term {}", term.term_id),
            ));
        }
    }
    let mut done = BTreeSet::new();
    for (id, term) in &terms {
        let domain_ok = match term.term_kind {
            TermKind::Property | TermKind::Action => term.domain_term_id.is_some(),
            TermKind::Predicate => true,
            TermKind::Class | TermKind::ValueObject | TermKind::ConceptSchemeRoot => {
                term.domain_term_id.is_none()
            }
        };
        if !domain_ok
            || term.domain_term_id.as_deref().is_some_and(|d| {
                !terms
                    .get(d)
                    .is_some_and(|t| t.term_kind == TermKind::Class && t.status == Status::Active)
            })
        {
            return Err(invalid(
                PACK,
                "payload.terms.domainTermId",
                format!("invalid domain for {id}"),
            ));
        }
        if (term.status == Status::Superseded) != term.superseded_by.is_some()
            || term.superseded_by.as_deref().is_some_and(|target| {
                !terms
                    .get(target)
                    .is_some_and(|t| t.status == Status::Active)
            })
        {
            return Err(invalid(
                PACK,
                "payload.terms.supersededBy",
                format!("invalid replacement for {id}"),
            ));
        }
        let mut current = *term;
        let mut path = BTreeSet::new();
        while !done.contains(current.term_id.as_str()) {
            if !path.insert(current.term_id.as_str()) {
                return Err(invalid(
                    PACK,
                    "payload.terms.parentTermId",
                    format!("cycle from {id}"),
                ));
            }
            let Some(parent) = current.parent_term_id.as_deref() else {
                break;
            };
            let Some(&next) = terms.get(parent) else {
                return Err(invalid(
                    PACK,
                    "payload.terms.parentTermId",
                    format!("unknown parent {parent}"),
                ));
            };
            if (next.status != Status::Active && current.status == Status::Active)
                || (current.term_kind != next.term_kind
                    && !matches!(
                        (current.term_kind, next.term_kind),
                        (TermKind::ValueObject, TermKind::ConceptSchemeRoot)
                    ))
            {
                return Err(invalid(
                    PACK,
                    "payload.terms.parentTermId",
                    format!("incompatible parent {parent}"),
                ));
            }
            current = next;
        }
        done.extend(path);
    }
    Ok(terms)
}

fn shape_valid(shape: &Shape) -> bool {
    let mut fields = BTreeSet::new();
    shape.closed
        && ident(&shape.shape_id, "shape.")
        && !shape.fields.is_empty()
        && shape.fields.iter().all(|field| {
            ident(&field.field_id, "")
                && fields.insert(field.field_id.as_str())
                && field.min_count <= field.max_count
                && match (field.value_type, &field.target_term_id) {
                    (FieldType::TermRef, Some(id)) => lower_ident(id, "norn."),
                    (FieldType::TermRef, None) | (_, Some(_)) => false,
                    (_, None) => true,
                }
        })
}

fn local(pack: &OntologyPack) -> Checked<()> {
    if pack.pack_kind != "ontology"
        || pack.pack_version != "0.1"
        || !ident(&pack.pack_id, PREFIX)
        || pack.terms.is_empty()
        || pack.sources.is_empty()
    {
        return Err(invalid(
            PACK,
            "payload",
            "expected a versioned ontology with terms and pinned sources",
        ));
    }
    if pack.mappings.is_empty() {
        return Err(invalid(
            PACK,
            "payload.mappings",
            "at least one reviewed mapping is required",
        ));
    }
    if pack.shapes.is_empty() {
        return Err(invalid(
            PACK,
            "payload.shapes",
            "at least one closed shape is required",
        ));
    }
    let terms = term_table(pack)?;
    let mut expected = terms
        .iter()
        .filter_map(|(&id, term)| {
            (term.status == Status::Active
                && matches!(
                    term.term_kind,
                    TermKind::Class | TermKind::ValueObject | TermKind::ConceptSchemeRoot
                ))
            .then_some(id)
        })
        .collect::<BTreeSet<_>>();
    let mut ids = BTreeSet::new();
    for shape in &pack.shapes {
        if !expected.remove(shape.term_id.as_str())
            || !ids.insert(&shape.shape_id)
            || !shape_valid(shape)
        {
            return Err(invalid(
                PACK,
                "payload.shapes",
                format!("invalid or duplicate closed shape {}", shape.shape_id),
            ));
        }
    }
    if let Some(id) = expected.first() {
        return Err(invalid(
            PACK,
            "payload.shapes",
            format!("missing closed shape for {id}"),
        ));
    }
    mapping::check(pack, &terms)
}

pub fn validate_ontology_pack(payload: &JsonValue) -> Checked<()> {
    local(&decode(payload)?)
}

pub(super) fn check_root(
    payload: &ArtifactPayload,
    artifact: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if !matches_pack(payload, artifact) {
        return;
    }
    let result = decode(&payload.to_json_value()).and_then(|pack| {
        if artifact.is_some_and(|id| id != pack.pack_id) {
            return Err(invalid(
                PACK,
                "payload.packId",
                "packId must match the ontology artifact",
            ));
        }
        local(&pack)
    });
    if let Err(mut findings) = result {
        for d in &mut findings {
            d.artifact_id = artifact.map(str::to_owned);
        }
        diagnostics.extend(findings);
    }
}

fn matches_pack(payload: &ArtifactPayload, artifact: Option<&str>) -> bool {
    let ArtifactPayload::BusinessPack(pack) = payload else {
        return false;
    };
    let get = |key| pack.0.get(key).and_then(JsonValue::as_str);
    get("packKind") == Some("ontology")
        || artifact.is_some_and(|id| id.starts_with(PREFIX))
        || get("packId").is_some_and(|id| id.starts_with(PREFIX))
}

struct Registry<'a> {
    terms: BTreeMap<&'a str, &'a Term>,
    shapes: BTreeMap<&'a str, &'a Shape>,
}

impl<'a> Registry<'a> {
    fn build(packs: impl IntoIterator<Item = &'a OntologyPack>) -> Checked<Self> {
        let mut terms = BTreeMap::new();
        let mut shapes = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for pack in packs {
            if !ids.insert(&pack.pack_id) {
                return Err(invalid(
                    REGISTRY,
                    "payload.packId",
                    "ambiguous ontology pack",
                ));
            }
            for term in &pack.terms {
                if terms.insert(term.term_id.as_str(), term).is_some() {
                    return Err(invalid(
                        REGISTRY,
                        "payload.terms",
                        format!("ambiguous term {}", term.term_id),
                    ));
                }
            }
            for shape in &pack.shapes {
                if shapes.insert(shape.term_id.as_str(), shape).is_some() {
                    return Err(invalid(
                        REGISTRY,
                        "payload.shapes",
                        format!("ambiguous shape {}", shape.shape_id),
                    ));
                }
            }
        }
        if terms.is_empty() {
            return Err(invalid(
                REGISTRY,
                "payload.terms",
                "empty ontology registry",
            ));
        }
        for shape in shapes.values() {
            for id in shape
                .fields
                .iter()
                .filter_map(|field| field.target_term_id.as_deref())
            {
                if !terms
                    .get(id)
                    .is_some_and(|term| term.status == Status::Active)
                {
                    return Err(invalid(
                        REGISTRY,
                        "payload.shapes.fields.targetTermId",
                        format!("unresolved active term {id}"),
                    ));
                }
            }
        }
        Ok(Self { terms, shapes })
    }

    fn member(&self, id: &str, target: &str) -> bool {
        let mut current = self.terms.get(id);
        while let Some(term) = current {
            if term.status != Status::Active {
                return false;
            }
            if term.term_id == target {
                return true;
            }
            current = term
                .parent_term_id
                .as_deref()
                .and_then(|parent| self.terms.get(parent));
        }
        false
    }
}

fn checked_packs(payloads: &[JsonValue]) -> Checked<Vec<OntologyPack>> {
    payloads
        .iter()
        .map(|payload| {
            let pack = decode(payload)?;
            local(&pack)?;
            Ok(pack)
        })
        .collect()
}

pub fn validate_ontology_registry(payloads: &[JsonValue]) -> Checked<()> {
    Registry::build(&checked_packs(payloads)?).map(drop)
}

pub fn ontology_term_is_a(payloads: &[JsonValue], id: &str, target: &str) -> Checked<bool> {
    Ok(Registry::build(&checked_packs(payloads)?)?.member(id, target))
}

fn scopes_overlap(left: &ScopeKey, right: &ScopeKey) -> bool {
    left.iter()
        .zip(right)
        .all(|(a, b)| a.is_none() || b.is_none() || a == b)
}

struct ScopedPack<'a> {
    scope: &'a ScopeRef,
    key: ScopeKey,
    pack: OntologyPack,
}

fn joint_conflict(
    packs: &[ScopedPack<'_>],
    candidates: &BTreeMap<ScopeKey, &ArtifactEnvelope>,
) -> Option<Diagnostic> {
    let mut owners: BTreeMap<_, Vec<&ScopeKey>> = BTreeMap::new();
    for entry in packs {
        let terms = entry
            .pack
            .terms
            .iter()
            .map(|t| ("payload.terms", t.term_id.as_str()));
        let pack = ("payload.packId", entry.pack.pack_id.as_str());
        for (path, id) in std::iter::once(pack).chain(terms) {
            let previous = owners.entry((path, id)).or_default();
            for other in previous.iter() {
                if scopes_overlap(other, &entry.key)
                    && let Some((_, candidate)) = candidates.iter().find(|(key, _)| {
                        scopes_overlap(key, other) && scopes_overlap(key, &entry.key)
                    })
                {
                    return Some(invalid_diagnostic(
                        REGISTRY,
                        format!("ambiguous ontology identity {id} in jointly visible scopes"),
                        path,
                        Some(&candidate.artifact_id),
                    ));
                }
            }
            previous.push(&entry.key);
        }
    }
    None
}

pub(crate) fn check_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut issues = Vec::new();
    let mut candidates = BTreeMap::new();
    for a in artifacts {
        if matches_pack(&a.payload, Some(&a.artifact_id)) {
            candidates.entry(scope_key(&a.scope)).or_insert(a);
        }
    }
    if candidates.is_empty() {
        return issues;
    }
    let mut scopes = BTreeMap::new();
    let mut packs = Vec::new();
    for (is_base, a) in base
        .iter()
        .map(|a| (true, a))
        .chain(artifacts.iter().map(|a| (false, a)))
    {
        if !matches_pack(&a.payload, Some(&a.artifact_id)) {
            continue;
        }
        let key = scope_key(&a.scope);
        if is_base
            && !candidates
                .keys()
                .any(|candidate| scopes_overlap(candidate, &key))
        {
            continue;
        }
        if let Some(candidate) = candidates.get(&key).or_else(|| {
            candidates
                .values()
                .find(|candidate| scope_visible(&a.scope, &candidate.scope))
        }) {
            scopes.entry(key.clone()).or_insert((&a.scope, *candidate));
        }
        let usable = decode(&a.payload.to_json_value())
            .ok()
            .filter(|pack| pack.pack_id == a.artifact_id && (!is_base || local(pack).is_ok()));
        if let Some(pack) = usable {
            packs.push(ScopedPack {
                scope: &a.scope,
                key,
                pack,
            });
        } else if is_base {
            issues.push(invalid_diagnostic(
                REGISTRY,
                "invalid base ontology cannot resolve terms",
                "payload",
                Some(&a.artifact_id),
            ));
        }
    }
    for (consumer, a) in scopes.values() {
        let visible = packs
            .iter()
            .filter_map(|entry| scope_visible(consumer, entry.scope).then_some(&entry.pack));
        if let Err(mut errors) = Registry::build(visible) {
            for d in &mut errors {
                d.artifact_id = Some(a.artifact_id.clone());
            }
            issues.extend(errors);
        }
    }
    if let Some(conflict) = joint_conflict(&packs, &candidates)
        && !issues.iter().any(|issue| issue.path == conflict.path)
    {
        issues.push(conflict);
    }
    issues
}
