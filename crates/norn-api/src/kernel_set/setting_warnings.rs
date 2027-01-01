#![allow(clippy::unwrap_used, reason = "every drawn definition is well formed")]

use super::{admit_kernel_set, admit_over, installed_advice, retained_artifacts, scope_reports};
use hegel::{Hegel, TestCase, generators as gs};
use norn_checker::entity_scopes::scope_visible;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{ArtifactEnvelope, RuntimeValue, ScopeRef};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::action_commit::v2_row_laws::{RowSettings, evaluate_row_law};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const KEYS: [&str; 2] = ["demo.rate", "demo.limit"];
const PLACES: [&str; 2] = ["north", "south"];
const NOW: u64 = 1_767_225_600_000;

#[derive(Clone, Copy)]
struct Version {
    org: bool,
    place: Option<&'static str>,
    from: u32,
    to: Option<u32>,
}

impl Version {
    fn never(self) -> bool {
        self.to.is_some_and(|to| to <= self.from)
    }

    fn overlaps(self, other: Self) -> bool {
        let before = |a: Self, b: Self| a.to.is_some_and(|to| to <= b.from);
        !before(self, other) && !before(other, self)
    }

    fn apart(self, other: Self) -> bool {
        matches!((self.place, other.place), (Some(a), Some(b)) if a != b)
    }

    fn halves(self, other: Self) -> bool {
        let halves = |a: Self, b: Self| a.org && a.place.is_none() && !b.org && b.place.is_some();
        halves(self, other) || halves(other, self)
    }

    fn definition(self, key: &str, at: usize) -> ArtifactEnvelope {
        let day = |day: u32| format!("2026-01-{day:02}");
        let mut scope = Map::new();
        if self.org {
            scope.insert("orgId".to_owned(), json!("org_demo"));
        }
        if let Some(place) = self.place {
            scope.insert("environmentId".to_owned(), json!(place));
        }
        let mut payload = json!({"settingVersion": "0.1", "settingKey": key,
            "valueType": "text", "value": "closed", "effectiveFrom": day(self.from),
            "review": {"state": "active"}, "scopeRequired": []});
        if let Some(to) = self.to {
            let fields = payload.as_object_mut().unwrap();
            fields.insert("effectiveTo".to_owned(), json!(day(to)));
        }
        definition(
            "setting",
            &format!("{}{at}", key.trim_start_matches("demo.")),
            &Value::Object(scope),
            &payload,
        )
    }
}

fn definition(kind: &str, name: &str, scope: &Value, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(
        json!({"irVersion": "0.1", "artifactId": format!("demo.{name}.{kind}"),
        "kind": kind, "name": name, "namespace": "demo", "scope": scope, "version": "1.0.0",
        "lifecycle": "draft", "provenance": {"source": "authoring_sdk"}, "dependencies": [],
        "payload": payload}),
    )
    .unwrap()
}

fn record(name: &str) -> ArtifactEnvelope {
    let payload = json!({"entityVersion": "2.0", "objectType": {"name": format!("demo.{name}"),
        "properties": [{"id": "a", "type": {"kind": "text"}, "constraints": {"maxLength": 40}}]}});
    definition("entity", name, &json!({}), &payload)
}

fn dated(tc: &TestCase, places: &[(bool, Option<&'static str>)]) -> Vec<Version> {
    let mut from = 1_u32;
    places
        .iter()
        .map(|(org, place)| {
            from = from.saturating_add(tc.draw(crate::ints::<u32>(0, 3)));
            let days = tc.draw(crate::ints::<u32>(0, 8));
            Version {
                org: *org,
                place: *place,
                from,
                to: (days < 8).then(|| from.saturating_add(days)),
            }
        })
        .collect()
}

fn drawn_places(tc: &TestCase) -> [&'static str; 2] {
    let mut places = PLACES;
    if tc.draw(gs::booleans()) {
        places.reverse();
    }
    places
}

fn place_of(tc: &TestCase) -> &'static str {
    let [place, _] = drawn_places(tc);
    place
}

fn versions(tc: &TestCase) -> Vec<Version> {
    let org = || tc.draw(gs::booleans());
    let [place, other] = drawn_places(tc);
    let places = match tc.draw(crate::ints::<u8>(0, 3)) {
        0 => (0..tc.draw(crate::ints::<u8>(0, 3)))
            .map(|_| (org(), org().then(|| place_of(tc))))
            .collect(),
        1 => {
            let mut halves = vec![(true, None), (false, Some(place))];
            if org() {
                halves.reverse();
            }
            halves
        }
        2 => vec![(org(), Some(place)), (org(), Some(other))],
        _ => vec![
            (org(), Some(place)),
            (org(), Some(other)),
            (org(), Some(place)),
        ],
    };
    dated(tc, &places)
}

fn situations(versions: &[Version]) -> [bool; 3] {
    if versions.iter().any(|version| version.never()) {
        return [false; 3];
    }
    let mut pairs = Vec::new();
    for (at, later) in versions.iter().enumerate() {
        for (before, earlier) in versions.iter().take(at).enumerate() {
            if earlier.overlaps(*later) {
                pairs.push((at.saturating_sub(before), *earlier, *later));
            }
        }
    }
    let overlapping = !pairs.is_empty();
    pairs.retain(|(_, earlier, later)| !earlier.apart(*later));
    let told = !pairs.is_empty();
    [
        told && pairs.iter().all(|(_, a, b)| a.halves(*b)),
        overlapping && !told,
        told && pairs.iter().all(|(steps, _, _)| *steps > 1),
    ]
}

fn refuses(definitions: &[ArtifactEnvelope], key: &str) -> bool {
    let text = json!({"kind": "text", "maxBytes": 160});
    let rule: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.open", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": "demo.Item", "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": text, "op": {"kind": "read", "path": {"alias": "self", "property": "a"}}},
            {"id": 1, "ty": text, "op": {"kind": "read-setting", "key": key}},
            {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1}}
        ]}}
    }))
    .unwrap();
    let policy = V2Policy::from_artifacts(definitions).unwrap();
    let settings = RowSettings::at(&policy, NOW).unwrap();
    let mut read = |_: &_| Ok(Some(RuntimeValue::String("open".to_owned())));
    let decided = evaluate_row_law(&rule, &mut read, &settings).unwrap();
    decided.is_err_and(|refusal| refusal.contains("SettingOverlap"))
}

fn warned<'a>(messages: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'static str> {
    let mut told = BTreeSet::new();
    let mut warned = BTreeSet::new();
    for message in messages {
        assert!(told.insert(message), "{message}");
        warned.extend(
            KEYS.into_iter()
                .filter(|key| message.starts_with(&format!("setting {key}:"))),
        );
    }
    warned
}

fn placed(finding: &Value, definitions: &[ArtifactEnvelope]) {
    let text = |named: &Value, field: &str| {
        let value = named.get(field).and_then(Value::as_str);
        value.unwrap_or_default().to_owned()
    };
    let overlap = text(finding, "code") == "setting.dates.overlap";
    assert_eq!(finding.get("with").is_some(), overlap, "{finding}");
    for named in std::iter::once(finding).chain(finding.get("with")) {
        let id = text(named, "artifactId");
        let own = definitions
            .iter()
            .find(|found| found.artifact_id == id)
            .unwrap();
        assert_eq!(named.get("scope"), Some(&json!(own.scope)), "{finding}");
        assert!(text(finding, "message").contains(&id), "{finding}");
    }
}

fn expected(cells: &[Vec<ArtifactEnvelope>]) -> BTreeSet<&'static str> {
    KEYS.into_iter()
        .filter(|key| cells.iter().any(|cell| refuses(cell, key)))
        .collect()
}

fn cell(place: &str, definitions: &[ArtifactEnvelope]) -> Vec<ArtifactEnvelope> {
    let scope: ScopeRef =
        serde_json::from_value(json!({"orgId": "org_demo", "environmentId": place})).unwrap();
    let fits = |found: &&ArtifactEnvelope| scope_visible(&scope, &found.scope);
    definitions.iter().filter(fits).cloned().collect()
}

fn installed_with(
    installed: &[ArtifactEnvelope],
    submitted: &[ArtifactEnvelope],
) -> Vec<ArtifactEnvelope> {
    let all = installed.iter().chain(submitted);
    let latest: BTreeMap<_, _> = all.map(|found| (&found.artifact_id, found)).collect();
    latest.into_values().cloned().collect()
}

fn told_as_refused(installed: &[ArtifactEnvelope], submitted: &[ArtifactEnvelope], own: &str) {
    let after = installed_with(installed, submitted);
    let reports = scope_reports(submitted, installed, &BTreeSet::new(), None);
    let found = reports
        .iter()
        .filter_map(|report| report.pointer("/checks/settingDates/findings"))
        .filter_map(Value::as_array)
        .flatten()
        .inspect(|finding| placed(finding, &after))
        .filter_map(|finding| finding.get("message").and_then(Value::as_str));
    assert_eq!(
        warned(found),
        expected(&PLACES.map(|place| cell(place, &after)))
    );

    let live = admit_kernel_set(&cell(own, installed)).unwrap();
    let added = cell(own, submitted);
    let planned = admit_over(
        &crate::change_lock::ChangeLock::default().whenever_free(),
        live.canonical_set(),
        Some(live.receipt()),
        &added,
    )
    .unwrap();
    let after = retained_artifacts(planned.canonical_set()).unwrap();
    let advice = installed_advice(&after, planned.receipt()).unwrap();
    let found = advice
        .iter()
        .filter(|row| row.code.starts_with("setting.dates."))
        .inspect(|row| {
            let witness = row.witness.as_ref().unwrap();
            let finding = witness.pointer("/findings/0").unwrap();
            placed(finding, &after);
            assert_eq!(witness.get("scope"), finding.get("scope"));
        })
        .map(|row| row.message.as_str());
    assert_eq!(warned(found), expected(&[after]));
}

#[test]
fn a_setting_is_reported_exactly_when_a_cell_would_refuse_its_rules() {
    let never = Version {
        org: false,
        place: None,
        from: 1,
        to: Some(1),
    };
    let same = [0, 1].map(|at| never.definition("demo.limit", at));
    told_as_refused(&[record("Item")], &same, "north");
    let mut met = [0_u64; 3];
    Hegel::new(|tc: TestCase| {
        let mut installed = vec![record("Item")];
        let mut submitted = vec![record("Other")];
        let mut here = [false; 3];
        for key in KEYS {
            let versions = versions(&tc);
            for (seen, found) in here.iter_mut().zip(situations(&versions)) {
                *seen |= found;
            }
            for (at, version) in versions.iter().enumerate() {
                let version = version.definition(key, at);
                match tc.draw(crate::ints::<u8>(0, 2)) {
                    0 => installed.push(version),
                    1 => submitted.push(version),
                    _ => {
                        let earlier = dated(&tc, &[(false, None)]);
                        installed.extend(earlier.iter().map(|old| old.definition(key, at)));
                        submitted.push(version);
                    }
                }
            }
        }
        for (cases, seen) in met.iter_mut().zip(here) {
            *cases = cases.saturating_add(u64::from(seen));
        }

        told_as_refused(&installed, &submitted, place_of(&tc));
    })
    .settings(crate::hegel_cases(48))
    .run();
    let least = norn_testkit::effective_cases(48) / 48;
    assert!(met.iter().all(|cases| *cases >= least), "{met:?}");
}
