use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeDef;
use serde_json::{Value, json};

use super::Ancestry;

const MIN_COLLAPSED: usize = 3;
const MIN_REASON_CHARACTERS: usize = 20;
const MIN_SPECIFIC_WORDS: usize = 2;
const PROCESS: &str = "core.Process";
const GENERIC_WORDS: &[&str] = &[
    "a",
    "actual",
    "actually",
    "all",
    "also",
    "an",
    "and",
    "another",
    "are",
    "as",
    "because",
    "between",
    "both",
    "business",
    "by",
    "case",
    "class",
    "clearly",
    "completely",
    "concept",
    "concepts",
    "custom",
    "definition",
    "differ",
    "difference",
    "differences",
    "different",
    "differently",
    "differs",
    "distinct",
    "do",
    "does",
    "domain",
    "duplicate",
    "duplicated",
    "duplicates",
    "each",
    "entirely",
    "entities",
    "entity",
    "explain",
    "explained",
    "fixme",
    "for",
    "from",
    "has",
    "have",
    "here",
    "in",
    "intentional",
    "intentionally",
    "is",
    "it",
    "its",
    "just",
    "kind",
    "kinds",
    "later",
    "model",
    "models",
    "need",
    "needed",
    "needs",
    "new",
    "no",
    "not",
    "object",
    "objects",
    "of",
    "on",
    "one",
    "only",
    "or",
    "other",
    "our",
    "own",
    "purpose",
    "purposes",
    "reason",
    "record",
    "records",
    "required",
    "same",
    "separate",
    "separately",
    "should",
    "so",
    "something",
    "special",
    "specific",
    "still",
    "such",
    "tbd",
    "that",
    "the",
    "their",
    "them",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "this",
    "those",
    "to",
    "todo",
    "totally",
    "two",
    "type",
    "types",
    "unique",
    "use",
    "used",
    "very",
    "was",
    "we",
    "were",
    "will",
    "with",
    "اختلاف",
    "اخر",
    "اخرى",
    "انواع",
    "بين",
    "تماما",
    "جدا",
    "جديد",
    "جديدة",
    "خاص",
    "خاصة",
    "سجل",
    "سجلات",
    "شيء",
    "عن",
    "غير",
    "فرق",
    "فقط",
    "في",
    "كائن",
    "كائنات",
    "لا",
    "لاحقا",
    "ليس",
    "ليست",
    "متميز",
    "متميزة",
    "مختلف",
    "مختلفة",
    "مخصص",
    "مخصصة",
    "مستقل",
    "مع",
    "مكرر",
    "مكررة",
    "مميز",
    "مميزة",
    "من",
    "منفصل",
    "منفصلة",
    "نسخة",
    "نوع",
    "هذا",
    "هذه",
    "هو",
    "هي",
];

struct Candidate {
    artifact_id: String,
    is_bare_process: bool,
    shape: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct Lint {
    domains: BTreeMap<String, Vec<Candidate>>,
    waivers: BTreeMap<(String, usize), Value>,
}

pub(super) fn is_informative(reason: &str) -> bool {
    let words: BTreeSet<_> = reason
        .split(|c: char| !c.is_alphanumeric())
        .map(|word| {
            word.to_lowercase()
                .replace(['أ', 'إ', 'آ'], "ا")
                .replace(|c: char| ('\u{64b}'..='\u{652}').contains(&c), "")
        })
        .filter(|word| is_specific(word))
        .collect();
    words.len() >= MIN_SPECIFIC_WORDS
        && reason.chars().filter(|c| !c.is_whitespace()).count() >= MIN_REASON_CHARACTERS
}

fn is_specific(word: &str) -> bool {
    let letters: BTreeSet<_> = word.chars().collect();
    let bare = ["وال", "ال", "و"]
        .iter()
        .find_map(|prefix| word.strip_prefix(*prefix))
        .unwrap_or(word);
    letters.len() > 1 && !GENERIC_WORDS.contains(&word) && !GENERIC_WORDS.contains(&bare)
}

impl Lint {
    pub(super) fn observe(&mut self, artifact_id: &str, object: &ObjectTypeDef) {
        let name = object.name.as_str();
        for (index, waiver) in object.distinct_from.iter().enumerate() {
            if is_informative(&waiver.reason) {
                continue;
            }
            let target = waiver.target.as_str();
            self.waivers.insert(
                (artifact_id.to_owned(), index),
                json!({
                    "severity": "warning",
                    "code": "anchoring.domain.thin_waiver",
                    "artifactId": artifact_id,
                    "pointer": format!("/payload/objectType/distinctFrom/{index}/reason"),
                    "message": format!("object type {name} claims to be distinct from {target} without naming a concrete difference"),
                }),
            );
        }
        let is_bare_process = object.extends.is_none()
            && matches!(object.implements.as_slice(), [only] if only.as_str() == PROCESS);
        let properties = object.properties.iter().map(|item| item.id.as_str());
        let links = object.links.iter().map(|item| item.id.as_str());
        let mut shape: BTreeSet<_> = properties.chain(links).map(str::to_owned).collect();
        shape.extend(
            object
                .lifecycles
                .iter()
                .map(|lifecycle| json!(lifecycle).to_string()),
        );
        let domain = name.rsplit_once('.').map_or(name, |(domain, _)| domain);
        self.domains
            .entry(domain.to_owned())
            .or_default()
            .push(Candidate {
                artifact_id: artifact_id.to_owned(),
                is_bare_process,
                shape,
            });
    }

    pub(super) fn report(self, ancestry: &Ancestry) -> Value {
        let mut findings = Vec::new();
        if is_foundation_root(ancestry, PROCESS) {
            for (domain, objects) in &self.domains {
                findings.extend(collapse(domain, objects));
            }
        }
        findings.extend(self.waivers.into_values());
        findings_report(&findings)
    }
}

pub(super) fn findings_report(findings: &[Value]) -> Value {
    json!({
        "format": "norn-checker/ontology-lint@1",
        "count": findings.len(),
        "findings": findings,
    })
}

fn is_foundation_root(ancestry: &Ancestry, anchor: &str) -> bool {
    ancestry.base_names.contains(anchor)
        && !ancestry.candidate_names.contains(anchor)
        && ancestry.parents.get(anchor).is_some_and(Vec::is_empty)
}

fn collapse(domain: &str, objects: &[Candidate]) -> Option<Value> {
    let rows: Vec<_> = objects.iter().filter(|row| row.is_bare_process).collect();
    let shapes: BTreeSet<_> = rows.iter().map(|row| &row.shape).collect();
    let (collapsed, total) = (rows.len(), objects.len());
    if shapes.len() < MIN_COLLAPSED || collapsed.saturating_mul(4) < total.saturating_mul(3) {
        return None;
    }
    let artifact_id = rows.iter().map(|row| row.artifact_id.as_str()).min();
    Some(json!({
        "severity": "warning",
        "code": "anchoring.domain.anchor_collapse",
        "artifactId": artifact_id,
        "pointer": "/payload/objectType/implements",
        "message": format!("domain {domain} anchors {collapsed} of {total} object types directly to {PROCESS} although their fields and lifecycles differ"),
    }))
}
