use std::collections::{BTreeMap, BTreeSet};

use norn_ir::labels::{LabelCatalogRoot, LabelEntry, LabelTarget, is_valid_locale_tag};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, JsonValue};

use crate::Diagnostic;
use crate::entity_scopes::{ScopedViews, scope_key};

fn refusal_codes(artifact: &ArtifactEnvelope, mut visit: impl FnMut(&str)) {
    if !matches!(artifact.kind(), ArtifactKind::Action | ArtifactKind::Policy) {
        return;
    }
    let payload = artifact.payload.to_json_value();
    let Some(JsonValue::Array(definitions)) = payload
        .as_object()
        .and_then(|root| root.get("extensions")?.as_object())
        .and_then(|extensions| extensions.get("norn.v2/1.0.0")?.as_object())
        .and_then(|ext| ext.get("refusals"))
    else {
        return;
    };
    for def in definitions {
        if let Some(JsonValue::String(code)) = def.as_object().and_then(|obj| obj.get("code")) {
            visit(code);
        }
    }
}

fn qualified(code: &str) -> bool {
    code.contains('.')
        && code.split('.').all(|segment| {
            segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn validate_copy(entry: &LabelEntry) -> Option<&'static str> {
    let labels = &entry.label.0;
    if labels.is_empty() {
        return Some("labels.validation.blank_text");
    }
    let mut locales = BTreeSet::new();
    for (tag, text) in labels {
        if !is_valid_locale_tag(tag) {
            return Some("labels.validation.invalid_locale");
        }
        if !locales.insert(tag.to_ascii_lowercase()) {
            return Some("labels.validation.duplicate_locale");
        }
        if norn_ir::v2::refusal::check_refusal_message(text).is_err() {
            return Some("labels.validation.invalid_payload");
        }
    }
    if let Some(texts) = &entry.description {
        let mut descriptions = BTreeSet::new();
        for (tag, text) in &texts.0 {
            let code = tag.to_ascii_lowercase();
            if !locales.contains(&code) {
                return Some("labels.validation.unlabelled_locale");
            }
            if !descriptions.insert(code) {
                return Some("labels.validation.duplicate_locale");
            }
            if norn_ir::v2::refusal::check_refusal_message(text).is_err() {
                return Some("labels.validation.invalid_payload");
            }
        }
    }
    None
}

pub(crate) fn check_label_set(
    artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut definitions = BTreeMap::new();
    let mut translated = BTreeSet::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Labels)
    {
        let Ok(root) = artifact
            .payload
            .to_json_value()
            .decode::<LabelCatalogRoot>()
        else {
            continue;
        };
        let mut seen = BTreeSet::new();
        for (index, entry) in root.entries.iter().enumerate() {
            let LabelTarget::Refusal { code } = &entry.target else {
                continue;
            };
            let scope = scope_key(&artifact.scope);
            let visible = definitions.entry(scope.clone()).or_insert_with(|| {
                let mut codes = BTreeSet::new();
                for known in views.known(artifact).pool() {
                    refusal_codes(known, |name| {
                        codes.insert(name.to_owned());
                    });
                }
                codes
            });
            let failure = if !qualified(code) || !visible.contains(code) {
                Some("labels.admission.unknown_target")
            } else if !seen.insert(code) {
                Some("labels.validation.duplicate_target")
            } else if let Some(problem) = validate_copy(entry) {
                Some(problem)
            } else if entry.label.0.keys().any(|tag| {
                !translated.insert((
                    scope.clone(),
                    root.layer_rank(),
                    code.clone(),
                    tag.to_ascii_lowercase(),
                ))
            }) {
                Some("labels.admission.conflicting_label")
            } else {
                None
            };
            if let Some(issue) = failure {
                out.push(Diagnostic::artifact_error(
                    issue,
                    format!("Invalid or ambiguous refusal translation for {code}"),
                    artifact,
                    format!("/payload/entries/{index}"),
                ));
            }
        }
    }
    out
}

#[must_use]
pub fn declared_targets<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> BTreeSet<LabelTarget> {
    let mut targets = BTreeSet::new();
    for artifact in artifacts {
        refusal_codes(artifact, |code| {
            targets.insert(LabelTarget::Refusal {
                code: code.to_owned(),
            });
        });
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let Ok(value) = serde_json::to_value(artifact.payload.to_json_value()) else {
            continue;
        };
        let Ok(EntityRoot::V2(root)) = serde_json::from_value::<EntityRoot>(value) else {
            continue;
        };
        let name = root.object_type.name.as_str().to_owned();
        targets.insert(LabelTarget::ObjectType {
            object_type: name.clone(),
        });
        for prop in &root.object_type.properties {
            targets.insert(LabelTarget::Property {
                object_type: name.clone(),
                property: prop.id.as_str().to_owned(),
            });
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

    fn artifact(
        kind: &str,
        name: &str,
        org: &str,
        payload: &Value,
    ) -> TestResult<ArtifactEnvelope> {
        Ok(serde_json::from_value(json!({
            "irVersion":"0.1","artifactId":format!("sales.{name}.{kind}"),"kind":kind,
            "namespace":"sales","name":name,"version":"1.0.0","lifecycle":"draft",
            "scope":{"orgId":org},"dependencies":[],"provenance":{"source":"authoring_sdk"},
            "payload":payload
        }))?)
    }

    fn translations(
        code: &str,
        label: &Value,
        name: &str,
        layer: &str,
    ) -> TestResult<ArtifactEnvelope> {
        artifact(
            "labels",
            name,
            "east",
            &json!({
                "labelsVersion":"0.1",
                "entries":[{"target":{"kind":"refusal","code":code},"label":label}],
                "extensions":{"norn.v2/1.0.0":{"layer":layer}}
            }),
        )
    }

    fn issues(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> {
        let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
        check_label_set(artifacts, base, &views)
            .into_iter()
            .map(|d| d.code.as_str().to_owned())
            .collect()
    }

    #[test]
    fn only_a_visible_declared_refusal_can_own_a_translation() -> TestResult<()> {
        let code = "sales.closed";
        let policy = |org| {
            artifact(
                "policy",
                "desk",
                org,
                &json!({
                    "accessVersion":"0.1","policyId":"sales.desk","rules":[],
                    "extensions":{"norn.v2/1.0.0":{"declared":true,"refusals":[{"code":code,"category":"precondition"}]}}
                }),
            )
        };
        let labels = translations(code, &json!({"en":"Closed"}), "generic", "base")?;
        let base = [policy("east")?];
        assert_eq!(
            issues(std::slice::from_ref(&labels), &[policy("west")?]),
            ["labels.admission.unknown_target"]
        );
        assert_eq!(
            issues(std::slice::from_ref(&labels), &base),
            Vec::<String>::new()
        );
        assert!(declared_targets(&base).contains(&LabelTarget::Refusal { code: code.into() }));
        let tenant = translations(code, &json!({"EN":"Reviewed"}), "overlay", "tenant")?;
        assert_eq!(
            issues(&[labels.clone(), tenant], &base),
            Vec::<String>::new()
        );
        let layered = translations(code, &json!({"EN":"Reviewed"}), "other", "base")?;
        assert_eq!(
            issues(&[labels, layered], &base),
            ["labels.admission.conflicting_label"]
        );
        for (target, text, issue) in [
            (
                "sales.unknown",
                json!({"en":"Closed"}),
                "labels.admission.unknown_target",
            ),
            (
                code,
                json!({"EN":"Already done","en":"Closed"}),
                "labels.validation.duplicate_locale",
            ),
            (
                code,
                json!({"en":"{value}"}),
                "labels.validation.invalid_payload",
            ),
            (code, json!({}), "labels.validation.blank_text"),
        ] {
            assert_eq!(
                issues(&[translations(target, &text, "base", "base")?], &base),
                [issue]
            );
        }
        Ok(())
    }
}
