use std::borrow::Borrow;
use std::collections::BTreeMap;

use norn_core::{SettingVersion, Settings, Value as CoreValue, utc_day};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, ScopeRef, SettingRoot};
use serde_json::{Value, json};

use crate::entity_scopes::scopes_overlap;

const SHOWN_CHARACTERS: usize = 64;
const CONSEQUENCE: &str = "Dates are compared by whole UTC day, and effectiveTo is the first day the version no longer applies. Any rule that reads this setting will refuse until this is corrected";

pub mod codes {
    pub const NEVER_IN_FORCE: &str = "setting.dates.never_in_force";
    pub const OVERLAP: &str = "setting.dates.overlap";
    pub const UNREADABLE: &str = "setting.dates.unreadable";
}

fn setting(artifact: &ArtifactEnvelope) -> Option<SettingRoot> {
    let ArtifactPayload::Setting(payload) = &artifact.payload else {
        return None;
    };
    crate::ir_json::decode_setting_root_ir(&payload.0).ok()
}

struct Unreadable<'a> {
    artifact: &'a ArtifactEnvelope,
    field: &'static str,
    detail: String,
}

fn unreadable_in(artifact: &ArtifactEnvelope) -> Vec<Unreadable<'_>> {
    let Some(root) = setting(artifact) else {
        return Vec::new();
    };
    [
        ("effectiveFrom", Some(&root.effective_from)),
        ("effectiveTo", root.effective_to.as_ref()),
    ]
    .into_iter()
    .filter_map(|(field, text)| text.map(|text| (field, text)))
    .filter(|(_, text)| utc_day(text).is_none())
    .map(|(field, text)| Unreadable {
        artifact,
        field,
        detail: format!(
            "{} ({field} {:?}) in {}",
            root.setting_key,
            shortened(text),
            artifact.artifact_id
        ),
    })
    .collect()
}

fn shortened(text: &str) -> String {
    let mut short: String = text.chars().take(SHOWN_CHARACTERS).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

#[must_use]
pub fn unreadable(artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    artifacts
        .iter()
        .flat_map(unreadable_in)
        .map(|found| found.detail)
        .collect()
}

struct Dated<'a> {
    artifact_id: &'a str,
    scope: &'a ScopeRef,
    root: SettingRoot,
    version: SettingVersion,
}

impl<'a> Dated<'a> {
    fn read(artifact: &'a ArtifactEnvelope) -> Option<Self> {
        let root = setting(artifact)?;
        let version = SettingVersion {
            from: utc_day(&root.effective_from)?,
            to: match root.effective_to.as_deref() {
                Some(text) => Some(utc_day(text)?),
                None => None,
            },
            value: CoreValue::Bool(true),
        };
        Some(Self {
            artifact_id: &artifact.artifact_id,
            scope: &artifact.scope,
            root,
            version,
        })
    }

    fn meets(&self, other: &Self) -> bool {
        scopes_overlap(self.scope, other.scope) && self.version.overlaps(&other.version)
    }

    fn period(&self) -> String {
        let from = &self.root.effective_from;
        match &self.root.effective_to {
            Some(to) => format!("{} ({from} until {to})", self.artifact_id),
            None => format!("{} (from {from})", self.artifact_id),
        }
    }
}

fn refused<'a, 'b: 'a>(versions: impl IntoIterator<Item = &'a Dated<'b>>) -> bool {
    let versions: Vec<_> = versions
        .into_iter()
        .map(|dated| dated.version.clone())
        .collect();
    versions.first().map(|first| first.from).is_some_and(|day| {
        let versions = BTreeMap::from([(String::new(), versions)]);
        Settings {
            today: day,
            versions,
        }
        .ambiguous()
        .is_some()
    })
}

pub(crate) fn findings<A: Borrow<ArtifactEnvelope>>(pool: &[A]) -> Vec<Value> {
    let seen: BTreeMap<_, _> = pool
        .iter()
        .map(Borrow::borrow)
        .map(|artifact: &ArtifactEnvelope| (&artifact.artifact_id, artifact))
        .collect();
    let mut found: Vec<_> = seen
        .values()
        .copied()
        .flat_map(unreadable_in)
        .map(|unreadable| {
            finding(
                codes::UNREADABLE,
                &unreadable.artifact.artifact_id,
                &unreadable.artifact.scope,
                unreadable.field,
                &format!(
                    "a setting's date can't be read, so any definition change that keeps it is refused: {}",
                    unreadable.detail
                ),
            )
        })
        .collect();
    let mut by_key: BTreeMap<String, Vec<Dated<'_>>> = BTreeMap::new();
    for dated in seen.into_values().filter_map(Dated::read) {
        by_key
            .entry(dated.root.setting_key.clone())
            .or_default()
            .push(dated);
    }
    for (key, mut versions) in by_key {
        if !refused(&versions) {
            continue;
        }
        versions.sort_by_key(|dated| dated.version.from);
        let (never, in_force): (Vec<_>, Vec<_>) =
            versions.into_iter().partition(|dated| refused([dated]));
        found.extend(never.iter().map(|dated| {
            finding(
                codes::NEVER_IN_FORCE,
                dated.artifact_id,
                dated.scope,
                "effectiveTo",
                &format!(
                    "setting {key}: in {}, effectiveTo {} is not after effectiveFrom {}. {CONSEQUENCE}",
                    dated.artifact_id,
                    dated.root.effective_to.as_deref().unwrap_or_default(),
                    dated.root.effective_from
                ),
            )
        }));
        found.extend(in_force.iter().enumerate().filter_map(|(at, later)| {
            let mut before = in_force.iter().take(at).rev();
            let earlier = before.find(|earlier| earlier.meets(later))?;
            let mut overlap = finding(
                codes::OVERLAP,
                earlier.artifact_id,
                earlier.scope,
                if earlier.version.to.is_some() {
                    "effectiveTo"
                } else {
                    "effectiveFrom"
                },
                &format!(
                    "setting {key}: {} and {} overlap. {CONSEQUENCE}",
                    earlier.period(),
                    later.period()
                ),
            );
            if let Some(overlap) = overlap.as_object_mut() {
                let other = json!({"artifactId": later.artifact_id, "scope": later.scope});
                overlap.insert("with".to_owned(), other);
            }
            Some(overlap)
        }));
    }
    found
}

fn finding(code: &str, artifact_id: &str, scope: &ScopeRef, field: &str, message: &str) -> Value {
    json!({
        "severity": "warning",
        "code": code,
        "artifactId": artifact_id,
        "scope": scope,
        "pointer": format!("/payload/{field}"),
        "message": message,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "every drawn artifact is well formed")]
mod tests {
    use super::{Dated, codes, findings, refused, unreadable};
    use crate::EntityArtifactSetContext;
    use crate::admission_analysis::scope_reports;
    use crate::receipt::{DiagnosticsDigest, ReceiptSources, check_artifact_set_with_receipt};
    use norn_core::utc_day;
    use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};
    use norn_testkit::hegel::{TestCase, generators as gs};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};

    const TEXTS: [&str; 10] = [
        "2026-01-01",
        "2026-01-01T08:00:00Z",
        "2026-01-01T17:00:00Z",
        "2026-01-01T23:30:00-02:00",
        "2026-01-02",
        "2026-02-28",
        "2026-02-30",
        "2026-03-01T00:00:00+03:00",
        "soon",
        "",
    ];

    fn drawn(tc: &TestCase, at: usize) -> ArtifactEnvelope {
        let text = || TEXTS[tc.draw(gs::integers::<usize>().max_value(9))];
        let key = ["demo.rate", "demo.limit"][usize::from(tc.draw(gs::booleans()))];
        let mut payload = json!({"settingVersion": "0.1", "settingKey": key,
            "valueType": "boolean", "value": true, "effectiveFrom": text(),
            "review": {"state": "active"}, "scopeRequired": []});
        if tc.draw(gs::booleans()) {
            payload["effectiveTo"] = json!(text());
        }
        serde_json::from_value(
            json!({"irVersion": "0.1", "artifactId": format!("demo.s{at}.setting"),
            "kind": "setting", "name": format!("s{at}"), "namespace": "demo", "scope": {},
            "version": "1.0.0", "lifecycle": "draft", "provenance": {"source": "authoring_sdk"},
            "dependencies": [], "payload": payload}),
        )
        .unwrap()
    }

    fn receipt_diagnostics(set: &[ArtifactEnvelope]) -> DiagnosticsDigest {
        let sources =
            ReceiptSources::from_decoded(set.to_vec(), Vec::new(), BTreeMap::new()).unwrap();
        let context = EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: sources.base(),
            tenant: None,
        };
        let limits = ResourceLimitProfile::norn_limits_v1();
        let checked = check_artifact_set_with_receipt(&sources, &context, &limits).unwrap();
        assert!(checked.receipt.admitted);
        checked.receipt.diagnostics
    }

    #[test]
    fn a_setting_is_reported_exactly_when_its_rules_would_refuse() {
        let mut met =
            [codes::NEVER_IN_FORCE, codes::OVERLAP, codes::UNREADABLE].map(|c| (c, 0_u64));
        crate::hegel(256, |tc: TestCase| {
            let count = tc.draw(gs::integers::<usize>().max_value(12));
            let set: Vec<_> = (0..count).map(|at| drawn(&tc, at)).collect();
            let found = findings(&set);
            for (code, cases) in &mut met {
                let here = found.iter().any(|row| row["code"] == *code);
                *cases = cases.saturating_add(u64::from(here));
            }
            for key in ["demo.rate", "demo.limit"] {
                let dated: Vec<_> = set
                    .iter()
                    .filter_map(Dated::read)
                    .filter(|dated| dated.root.setting_key == key)
                    .collect();
                let named = |row: &Value| {
                    row["message"]
                        .as_str()
                        .is_some_and(|message| message.starts_with(&format!("setting {key}:")))
                };
                assert_eq!(found.iter().any(named), refused(&dated));
            }
            let mut told = BTreeSet::new();
            for row in &found {
                let message = row["message"].as_str().unwrap();
                assert!(
                    message.contains(row["artifactId"].as_str().unwrap()),
                    "{row}"
                );
                assert!(told.insert(message), "{row}");
            }
            let mut wrong = Vec::new();
            let mut even = Vec::new();
            for artifact in &set {
                let mut artifact = serde_json::to_value(artifact).unwrap();
                for field in ["effectiveFrom", "effectiveTo"] {
                    let Some(text) = artifact["payload"].get(field) else {
                        continue;
                    };
                    if utc_day(text.as_str().unwrap()).is_none() {
                        wrong.push((artifact["artifactId"].clone(), format!("/payload/{field}")));
                    }
                    artifact["payload"][field] = json!("2026-01-01");
                }
                even.push(serde_json::from_value(artifact).unwrap());
            }
            let named: Vec<_> = found
                .iter()
                .filter(|row| row["code"] == codes::UNREADABLE)
                .map(|row| {
                    let pointer = row["pointer"].as_str().unwrap();
                    (row["artifactId"].clone(), pointer.to_owned())
                })
                .collect();
            let mut shared = set.clone();
            for place in ["north", "south"] {
                let mut own = serde_json::to_value(drawn(&tc, 99)).unwrap();
                own["artifactId"] = json!(format!("demo.{place}.setting"));
                own["scope"] = json!({"orgId": "org_demo", "environmentId": place});
                own["payload"]["settingKey"] = json!(format!("demo.{place}"));
                own["payload"]["effectiveFrom"] = json!("2026-01-01");
                own["payload"]
                    .as_object_mut()
                    .unwrap()
                    .remove("effectiveTo");
                shared.push(serde_json::from_value(own).unwrap());
            }
            let (installed, submitted): (Vec<_>, Vec<_>) =
                shared.into_iter().partition(|_| tc.draw(gs::booleans()));
            let told: Vec<_> = scope_reports(&submitted, &installed, &BTreeSet::new(), None)
                .iter()
                .filter_map(|report| report["checks"]["settingDates"]["findings"].as_array())
                .flatten()
                .cloned()
                .collect();
            assert_eq!(told, found);
            wrong.sort_by_key(|(id, _)| id.to_string());
            assert_eq!(named, wrong);
            assert_eq!(unreadable(&set).len(), wrong.len());
            assert_eq!(receipt_diagnostics(&set), receipt_diagnostics(&even));
        });
        let least = norn_testkit::effective_cases(256) / 8;
        assert!(met.iter().all(|(_, cases)| *cases >= least), "{met:?}");
    }
}
