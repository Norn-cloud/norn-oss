use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;

use super::{Loaded, Ontology, name};

const CHECKER: &str = "crates/norn-skeleton-guard/src/json_kinds/ontology.rs";
const SEMANTIC_CHECKERS: [&str; 2] = [
    "verification/ontology/scripts/semantic_check.py",
    "verification/ontology/scripts/validate_semantics.py",
];
const FIXTURE: &str = "verification/ontology/fixtures/registry-conformance-v0.json";
const TOOL_LOCK: &str = "verification/ontology/tools/requirements.lock";
const OWL_PROFILE: &str = "OWL 2 RL via owlrl 7.6.2";
const SHACL_PROFILE: &str = "SHACL 1.0 via pyshacl 0.40.1 with data inference disabled";
const FORBIDDEN: [&str; 4] = [
    "capability_grant",
    "authorization_decision",
    "transition_guard",
    "authoritative_state_mutation",
];

pub(super) struct GlobalTerm {
    owl_iri: String,
    active: bool,
}

pub(super) fn global_terms(
    loaded: &[Loaded<'_>],
    out: &mut Ontology,
) -> BTreeMap<String, GlobalTerm> {
    let mut terms = BTreeMap::new();
    for bundle in loaded {
        let contract_rel = bundle.path("projectionContract");
        let owl: BTreeMap<&str, &str> = bundle
            .contract
            .identity_mappings
            .iter()
            .map(|mapping| (mapping.term_id.as_str(), mapping.owl_iri.as_str()))
            .collect();
        for term in &bundle.envelope.payload.terms {
            let id = term.term_id.as_str();
            let Some(owl_iri) = owl.get(id) else {
                out.problems
                    .push(format!("{contract_rel}: missing mapping for {id}"));
                continue;
            };
            let previous = terms.insert(
                id.to_owned(),
                GlobalTerm {
                    owl_iri: (*owl_iri).to_owned(),
                    active: term.status.as_deref() == Some("active"),
                },
            );
            out.require(previous.is_none(), || {
                format!("{}: duplicate global termId {id}", super::REGISTRY)
            });
        }
    }
    terms
}

struct Turtle {
    rel: String,
    text: String,
    normalized: String,
    prefixes: BTreeMap<String, String>,
}

impl Turtle {
    fn read(root: &Path, rel: &str, out: &mut Ontology) -> Result<Self, String> {
        let text = crate::workspace_policy::read(&root.join(rel))?;
        let pattern = regex(r"@prefix\s+([A-Za-z][\w-]*):\s*<([^>]+)>\s*\.")?;
        let prefixes: BTreeMap<String, String> = pattern
            .captures_iter(&text)
            .filter_map(|found| {
                Some((
                    found.get(1)?.as_str().to_owned(),
                    found.get(2)?.as_str().to_owned(),
                ))
            })
            .collect();
        out.require(prefixes.contains_key("norn"), || {
            format!("{rel}: missing norn prefix")
        });
        Ok(Self {
            rel: rel.to_owned(),
            normalized: normalized(&text),
            text,
            prefixes,
        })
    }

    fn token(&self, iri: &str, out: &mut Ontology) -> Option<String> {
        let token = self
            .prefixes
            .iter()
            .filter_map(|(prefix, namespace)| {
                let local = iri.strip_prefix(namespace.as_str())?;
                (!local.is_empty()).then(|| (namespace.len(), format!("{prefix}:{local}")))
            })
            .max()
            .map(|(_, token)| token);
        if token.is_none() {
            out.problems.push(format!(
                "{}: no declared prefix covers projection IRI {iri}",
                self.rel
            ));
        }
        token
    }

    fn block(&self, subject: &str, out: &mut Ontology) -> Result<Option<String>, String> {
        let separator = regex(r"\n\s*\n")?;
        let head = regex(&format!(r"(?:^|\n)\s*{}\s+a\s+", regex::escape(subject)))?;
        let block = separator
            .split(&self.text)
            .find(|block| head.is_match(block))
            .map(normalized);
        if block.is_none() {
            out.problems
                .push(format!("{}: no statement block for {subject}", self.rel));
        }
        Ok(block)
    }
}

fn regex(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|err| format!("ontology pattern {pattern}: {err}"))
}

fn normalized(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn check(
    root: &Path,
    bundle: &Loaded<'_>,
    terms: &BTreeMap<String, GlobalTerm>,
    out: &mut Ontology,
) -> Result<(), String> {
    header(root, bundle, out);
    let rel = bundle.path("projectionContract");
    let contract = &bundle.contract;
    let mut owl_iris = BTreeSet::new();
    let mut shape_iris = BTreeSet::new();
    let mut mapped = BTreeMap::new();
    for mapping in &contract.identity_mappings {
        out.require(
            mapped.insert(mapping.term_id.as_str(), mapping).is_none(),
            || format!("{rel}: duplicate term mapping {}", mapping.term_id),
        );
        out.require(owl_iris.insert(mapping.owl_iri.as_str()), || {
            format!("{rel}: duplicate OWL IRI {}", mapping.owl_iri)
        });
        out.require(shape_iris.insert(mapping.shape_iri.as_str()), || {
            format!("{rel}: duplicate shape IRI {}", mapping.shape_iri)
        });
    }
    let pack = &bundle.envelope.payload;
    let term_ids: BTreeSet<&str> = pack
        .terms
        .iter()
        .map(|term| term.term_id.as_str())
        .collect();
    let shaped: BTreeSet<&str> = pack
        .shapes
        .iter()
        .map(|shape| shape.term_id.as_str())
        .collect();
    let mapped_ids: BTreeSet<&str> = mapped.keys().copied().collect();
    if mapped_ids != term_ids || term_ids != shaped {
        out.problems.push(format!(
            "{rel}: identity mappings must exactly cover pack terms and shapes"
        ));
        return Ok(());
    }
    let owl = Turtle::read(root, bundle.path("owl"), out)?;
    let shacl = Turtle::read(root, bundle.path("shacl"), out)?;
    out.require(!owl.text.contains("owl:imports"), || {
        format!("{}: owl:imports is forbidden", owl.rel)
    });
    for term in &pack.terms {
        let Some(mapping) = mapped.get(term.term_id.as_str()) else {
            continue;
        };
        statements(bundle, term, mapping, terms, &owl, &shacl, out)?;
    }
    Ok(())
}

fn header(root: &Path, bundle: &Loaded<'_>, out: &mut Ontology) {
    let rel = bundle.path("projectionContract");
    let contract = &bundle.contract;
    let differential = &contract.semantic_differential;
    let checks = [
        (contract.pack_id == bundle.bundle.pack_id, "packId mismatch"),
        (
            contract.pack_version == bundle.bundle.pack_version,
            "packVersion mismatch",
        ),
        (
            contract.projection_method == "reviewed_static_v0",
            "unsupported projectionMethod",
        ),
        (
            contract.reproduction_checker == CHECKER,
            "wrong reproductionChecker",
        ),
        (
            SEMANTIC_CHECKERS.contains(&differential.checker.as_str())
                && root.join(&differential.checker).is_file(),
            "unsupported semantic differential checker",
        ),
        (
            differential.fixture == FIXTURE,
            "wrong semantic differential fixture",
        ),
        (
            differential.tool_lock == TOOL_LOCK,
            "wrong semantic differential tool lock",
        ),
        (
            differential.owl_profile == OWL_PROFILE,
            "unpinned OWL profile",
        ),
        (
            differential.shacl_profile == SHACL_PROFILE,
            "unpinned SHACL profile",
        ),
        (
            contract.canonical_artifact == name(bundle.path("canonical")),
            "canonical artifact path mismatch",
        ),
        (
            contract.owl_projection.path == name(bundle.path("owl")),
            "owlProjection path mismatch",
        ),
        (
            contract.shacl_projection.path == name(bundle.path("shacl")),
            "shaclProjection path mismatch",
        ),
        (
            contract.owl_projection.remote_imports_allowed == Some(false),
            "remote OWL imports must be false",
        ),
        (
            contract.shacl_projection.promotion_authority == Some(false),
            "SHACL promotion authority must be false",
        ),
        (
            FORBIDDEN
                .iter()
                .all(|forbidden| contract.forbidden_uses.iter().any(|used| used == forbidden)),
            "authority-boundary forbidden uses are incomplete",
        ),
    ];
    for (holds, problem) in checks {
        out.require(holds, || format!("{rel}: {problem}"));
    }
}

fn statements(
    bundle: &Loaded<'_>,
    term: &super::Concept,
    mapping: &super::IdentityMapping,
    terms: &BTreeMap<String, GlobalTerm>,
    owl: &Turtle,
    shacl: &Turtle,
    out: &mut Ontology,
) -> Result<(), String> {
    let pack_rel = bundle.path("canonical");
    let id = term.term_id.as_str();
    let (Some(owl_token), Some(shape_token), Some(class_token)) = (
        owl.token(&mapping.owl_iri, out),
        shacl.token(&mapping.shape_iri, out),
        shacl.token(&mapping.owl_iri, out),
    ) else {
        return Ok(());
    };
    if let Some(block) = owl.block(&owl_token, out)? {
        out.require(block.contains(&format!("{owl_token} a owl:Class")), || {
            format!("{}: {id} is not projected as owl:Class", owl.rel)
        });
        if let Some(parent) = &term.parent_term_id {
            match terms.get(parent) {
                Some(parent_term) => {
                    if let Some(parent_token) = owl.token(&parent_term.owl_iri, out) {
                        out.require(
                            block.contains(&format!("rdfs:subClassOf {parent_token}")),
                            || format!("{}: {id} parent projection mismatch", owl.rel),
                        );
                    }
                }
                None => out
                    .problems
                    .push(format!("{pack_rel}: unresolved parentTermId {parent}")),
            }
        }
    }
    let Some(shape_block) = shacl.block(&shape_token, out)? else {
        return Ok(());
    };
    out.require(
        shape_block.contains(&format!("{shape_token} a sh:NodeShape")),
        || format!("{}: {id} is not projected as a node shape", shacl.rel),
    );
    out.require(
        shape_block.contains(&format!("sh:targetClass {class_token}")),
        || format!("{}: {id} targetClass mismatch", shacl.rel),
    );
    out.require(shape_block.contains("sh:closed true"), || {
        format!("{}: {id} shape is not closed", shacl.rel)
    });
    let shape = bundle
        .envelope
        .payload
        .shapes
        .iter()
        .find(|shape| shape.term_id == id);
    for field in shape.iter().flat_map(|shape| &shape.fields) {
        if field.value_type != "term_ref" {
            continue;
        }
        let target_id = field.target_term_id.as_deref().unwrap_or_default();
        let Some(target) = terms.get(target_id).filter(|target| target.active) else {
            out.problems.push(format!(
                "{pack_rel}: unresolved active targetTermId {target_id}"
            ));
            continue;
        };
        let property = format!("norn:{}", field.field_id);
        let (Some(owl_target), Some(shacl_target)) = (
            owl.token(&target.owl_iri, out),
            shacl.token(&target.owl_iri, out),
        ) else {
            continue;
        };
        let range = regex(&format!(
            r"{}\s+a\s+owl:ObjectProperty\s*;\s*rdfs:range\s+{}",
            regex::escape(&property),
            regex::escape(&owl_target)
        ))?;
        out.require(range.is_match(&owl.normalized), || {
            format!("{}: {id}.{} range mismatch", owl.rel, field.field_id)
        });
        let class = regex(&format!(
            r"sh:path\s+{}\s*;\s*sh:class\s+{}",
            regex::escape(&property),
            regex::escape(&shacl_target)
        ))?;
        out.require(class.is_match(&shape_block), || {
            format!("{}: {id}.{} class mismatch", shacl.rel, field.field_id)
        });
    }
    Ok(())
}
