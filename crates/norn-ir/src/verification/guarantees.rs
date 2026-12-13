//! PROOF-GUARANTEE-1 / PROOF-BIND-1: typed results, never proof authority.
use super::evidence::{EvidenceRecord, EvidenceTool};
use crate::UnitRef;
use crate::integer_text;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Stable per-law guarantees document format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum GuaranteesFormat {
    /// First typed guarantees format.
    #[serde(rename = "norn/guarantees@1")]
    V1,
}

/// A scoped result; Unknown always explains the missing evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum GuaranteeVerdict {
    /// All eligible goals pass within the explicitly retained bounds.
    BoundedPass {},
    /// An actual checked counterexample refutes a generated goal.
    Refuted {},
    /// No qualified result is available.
    Unknown {
        /// Concrete unsupported, stale, failed or unavailable boundary.
        #[serde(deserialize_with = "nonblank_reason")]
        #[schemars(regex(pattern = r"\S"))]
        reason: String,
    },
}

/// Distinct assurance dimensions; none implies an unrestricted proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum GuaranteeLevel {
    /// Exhaustive search over the pinned finite profile.
    #[serde(rename = "exhaustive-finite/bounded")]
    ExhaustiveFiniteBounded {},
    /// Evidence of actual runtime enforcement, when separately supplied.
    RuntimeEnforced {},
    /// Evidence of observed reference parity, when separately supplied.
    ParityTested {},
    /// No evidence at this level is available.
    Unknown {
        /// Concrete reason, rather than an inferred guarantee.
        #[serde(deserialize_with = "nonblank_reason")]
        #[schemars(regex(pattern = r"\S"))]
        reason: String,
    },
}

/// A real independently supplied link, or an explicit unavailable reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum GuaranteeReference {
    /// The server has not supplied this evidence.
    NotYet {
        /// Missing evidence or integration boundary.
        reason: String,
    },
    /// Immutable evidence the server actually supplied.
    Available {
        /// Evidence location, not an execution attestation by itself.
        uri: String,
        /// Exact referenced bytes.
        sha256: String,
    },
}

/// An exact scalar coefficient, interpreted at its declared decimal scale/unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuaranteeScalar {
    /// Signed integer text; never a binary64 quantity.
    #[serde(with = "integer_text")]
    #[schemars(schema_with = "integer_text::schema")]
    pub coefficient: i64,
    /// Fractional decimal digits from the declaration.
    pub scale: u32,
    /// Effective declared unit; absent means dimensionless.
    pub unit: Option<UnitRef>,
}

/// One typed counterexample state; absent objects have no scalar values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuaranteeState {
    /// Whether the modeled object exists.
    pub exists: bool,
    /// Exact quantities keyed by source property name.
    pub values: BTreeMap<String, GuaranteeScalar>,
}

/// Distinguishes a refutation from a successful non-vacuity witness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GuaranteeScenarioKind {
    /// Actual invariant-violating writer proposal.
    Counterexample,
    /// Actual reachable law-satisfying state.
    NonVacuityWitness,
}

/// A generated writer proposal before runtime law enforcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuaranteeScenario {
    /// Why the solver returned this trace.
    pub kind: GuaranteeScenarioKind,
    /// Actual source writer artifact.
    pub writer_artifact_id: String,
    /// Singleton identity retained from the finite profile.
    pub identity: String,
    /// Actual checked trace, in transition order.
    pub states: Vec<GuaranteeState>,
}

/// One generated obligation, including every unsupported goal.
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = ineligible_is_unknown)]
pub struct GoalGuarantee {
    /// Index in the retained Challenge.
    pub index: u32,
    /// Actual generated obligation kind.
    pub goal_kind: String,
    /// Whether this goal is inside the declared backend fragment.
    pub eligible: bool,
    /// Scoped verdict or explicit Unknown reason.
    pub verdict: GuaranteeVerdict,
    /// Actual evidence level.
    pub level: GuaranteeLevel,
    /// Actual bound result bytes, pins and digest; absent for unsupported goals.
    /// Presentation never replaces the controller's independent result pin.
    pub evidence: Option<EvidenceRecord>,
    /// Actual trace when a counterexample or reachability witness was returned.
    pub scenario: Option<GuaranteeScenario>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    remote = "GoalGuarantee",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct GoalGuaranteeWire {
    index: u32,
    goal_kind: String,
    eligible: bool,
    verdict: GuaranteeVerdict,
    level: GuaranteeLevel,
    evidence: Option<EvidenceRecord>,
    scenario: Option<GuaranteeScenario>,
}

impl GoalGuarantee {
    fn eligibility_valid(&self) -> bool {
        self.eligible
            || (matches!(self.verdict, GuaranteeVerdict::Unknown { .. })
                && matches!(self.level, GuaranteeLevel::Unknown { .. }))
    }
}
impl Serialize for GoalGuarantee {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.eligibility_valid() {
            return Err(serde::ser::Error::custom(
                "ineligible goals require Unknown verdict and level",
            ));
        }
        GoalGuaranteeWire::serialize(self, serializer)
    }
}
impl<'de> Deserialize<'de> for GoalGuarantee {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let goal = GoalGuaranteeWire::deserialize(deserializer)?;
        if !goal.eligibility_valid() {
            return Err(serde::de::Error::custom(
                "ineligible goals require Unknown verdict and level",
            ));
        }
        Ok(goal)
    }
}
fn ineligible_is_unknown(schema: &mut schemars::Schema) {
    schema.insert(
        "oneOf".into(),
        serde_json::json!([
            {"properties":{"eligible":{"const":true}},"required":["eligible"]},
            {"properties":{
                "eligible":{"const":false},
                "verdict":{"properties":{"kind":{"const":"unknown"}}},
                "level":{"properties":{"kind":{"const":"unknown"}}}
            },"required":["eligible"]}
        ]),
    );
}

/// The presentation contract consumed by Studio; identity alone grants no verdict.
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuaranteesDocument {
    /// Versioned wire contract.
    pub format: GuaranteesFormat,
    /// Exact governing law artifact.
    pub law_artifact_id: String,
    /// Declared LawIR identifier.
    pub law_id: String,
    /// Governing artifact version.
    pub law_version: String,
    /// Result for the eligible bounded profile, not all possible application goals.
    pub verdict: GuaranteeVerdict,
    /// Independently qualified evidence level.
    pub level: GuaranteeLevel,
    /// Exact source/closure/statement identity.
    pub challenge_sha256: String,
    /// Complete pinned bounds/assumptions JSON bytes, without a lossy projection.
    pub bounds_json: String,
    /// Actual tools used by the trusted driver.
    pub tools: Vec<EvidenceTool>,
    /// Every generated obligation, including individually unsupported goals.
    pub goals: Vec<GoalGuarantee>,
    /// Complete generated denominator, including unsupported obligations.
    pub total: u32,
    /// Actual eligible denominator, independent of the total goal inventory.
    pub eligible: u32,
    /// Eligible goals discharged by the checked driver.
    pub discharged: u32,
    /// Separately supplied runtime enforcement evidence, or explicitly not yet.
    pub runtime_enforcement: GuaranteeReference,
    /// Separately supplied application/reference parity evidence, or not yet.
    pub parity: GuaranteeReference,
}

#[derive(Serialize, Deserialize)]
#[serde(
    remote = "GuaranteesDocument",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct GuaranteesDocumentWire {
    format: GuaranteesFormat,
    law_artifact_id: String,
    law_id: String,
    law_version: String,
    verdict: GuaranteeVerdict,
    level: GuaranteeLevel,
    challenge_sha256: String,
    bounds_json: String,
    tools: Vec<EvidenceTool>,
    goals: Vec<GoalGuarantee>,
    total: u32,
    eligible: u32,
    discharged: u32,
    runtime_enforcement: GuaranteeReference,
    parity: GuaranteeReference,
}
impl GuaranteesDocument {
    fn counts_valid(&self) -> bool {
        u32::try_from(self.goals.len()).ok() == Some(self.total)
            && u32::try_from(self.goals.iter().filter(|goal| goal.eligible).count()).ok()
                == Some(self.eligible)
            && self.discharged <= self.eligible
            && self
                .goals
                .iter()
                .map(|goal| goal.index)
                .collect::<BTreeSet<_>>()
                .len()
                == self.goals.len()
    }
}
impl Serialize for GuaranteesDocument {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.counts_valid() {
            return Err(serde::ser::Error::custom(
                "guarantees counts contradict goal inventory",
            ));
        }
        GuaranteesDocumentWire::serialize(self, serializer)
    }
}
impl<'de> Deserialize<'de> for GuaranteesDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let document = GuaranteesDocumentWire::deserialize(deserializer)?;
        if !document.counts_valid() {
            return Err(serde::de::Error::custom(
                "guarantees counts contradict goal inventory",
            ));
        }
        Ok(document)
    }
}

/// Additive schema for the exact typed document; no existing artifact schema changes.
#[must_use]
pub fn guarantees_document_schema() -> schemars::Schema {
    schemars::schema_for!(GuaranteesDocument)
}

fn nonblank_reason<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.trim().is_empty() {
        return Err(serde::de::Error::custom("nonblank Unknown reason required"));
    }
    Ok(text)
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "typed wire contract fixtures")]
mod tests {
    use super::{GuaranteeLevel, GuaranteeScalar, GuaranteeVerdict};
    use hegel::generators as gs;
    use serde_json::json;

    fn refused<T: serde::de::DeserializeOwned>(value: serde_json::Value) {
        assert!(
            serde_json::from_value::<T>(value.clone()).is_err(),
            "{value}"
        );
    }

    fn refused_coefficient(coefficient: serde_json::Value) {
        refused::<GuaranteeScalar>(json!({"coefficient":coefficient,"scale":0,"unit":null}));
    }

    #[test]
    fn unknown_requires_a_nonblank_reason_and_coefficients_are_canonical_integer_text() {
        let verdicts = [
            json!({"kind":"unknown"}),
            json!({"kind":"proved"}),
            json!({"kind":"bounded-pass","reason":"extra"}),
        ];
        crate::check_property(verdicts, refused::<GuaranteeVerdict>);
        refused::<GuaranteeLevel>(json!({"kind":"proved"}));
        let blank = |reason: &str| {
            refused::<GuaranteeVerdict>(json!({"kind":"unknown", "reason":reason}));
            refused::<GuaranteeLevel>(json!({"kind":"unknown", "reason":reason}));
        };
        crate::check_property(["", " ", "\t\n", "\u{2003}"], blank);
        let coefficients = [
            json!(1),
            json!(1.25),
            json!("1.25"),
            json!("+1"),
            json!("01"),
            json!("-0"),
            json!("1\n"),
            json!("9223372036854775808"),
            json!("-9223372036854775809"),
        ];
        crate::check_property(coefficients, refused_coefficient);
        crate::assert_hegel(128, |tc| {
            blank(&tc.draw(gs::text().alphabet(" \t\n\r\u{2003}").max_size(6)));
            let reason = tc.draw(gs::from_regex("[ -~]{0,8}[!-~][ -~]{0,8}"));
            let unknown = json!({"kind":"unknown","reason":reason});
            let decoded = serde_json::from_value::<GuaranteeVerdict>(unknown);
            assert_eq!(
                decoded.expect("explicit reason"),
                GuaranteeVerdict::Unknown {
                    reason: reason.into()
                }
            );
            let n = tc.draw(gs::integers::<i64>());
            let magnitude = n.unsigned_abs();
            let beyond = tc.draw(gs::integers::<u64>().min_value(9_223_372_036_854_775_808));
            let digit = tc.draw(gs::integers::<u8>().max_value(9));
            let malformed = match tc.draw(gs::integers::<u8>().max_value(5)) {
                0 => json!(n),
                1 => json!(format!("+{magnitude}")),
                2 => json!(format!("0{magnitude}")),
                3 => json!(format!("{n}.{digit}")),
                4 => json!(format!("{n}\n")),
                _ => json!(format!(
                    "{}{beyond}",
                    if beyond == 9_223_372_036_854_775_808 {
                        ""
                    } else {
                        "-"
                    }
                )),
            };
            refused_coefficient(malformed);
        });
    }

    #[test]
    fn ineligible_goals_require_unknown_on_both_wire_boundaries() {
        use super::GoalGuarantee;
        let unknown = json!({"kind":"unknown","reason":"outside qualified fragment"});
        crate::check_property([false, true], |eligible| {
            for verdict in [
                unknown.clone(),
                json!({"kind":"bounded-pass"}),
                json!({"kind":"refuted"}),
            ] {
                for level in [
                    unknown.clone(),
                    json!({"kind":"exhaustive-finite/bounded"}),
                    json!({"kind":"runtime-enforced"}),
                    json!({"kind":"parity-tested"}),
                ] {
                    let input = json!({"index":0,"goalKind":"preservation","eligible":eligible,"verdict":verdict,"level":level,"evidence":null,"scenario":null});
                    let valid = eligible || (verdict == unknown && level == unknown);
                    assert_eq!(
                        serde_json::from_value::<GoalGuarantee>(input).is_ok(),
                        valid
                    );
                    let mut constructed:GoalGuarantee=serde_json::from_value(json!({"eligible":true,"index":0,"goalKind":"preservation","verdict":verdict,"level":level,"evidence":null,"scenario":null})).expect("eligible fixture");
                    constructed.eligible = eligible;
                    assert_eq!(serde_json::to_value(&constructed).is_ok(), valid);
                }
            }
        });
    }

    fn valid_document() -> super::GuaranteesDocument {
        let unknown = json!({"kind":"unknown","reason":"outside qualified fragment"});
        let not_yet = json!({"kind":"not-yet","reason":"not supplied"});
        serde_json::from_value(json!({
            "format":"norn/guarantees@1","lawArtifactId":"test.law","lawId":"test",
            "lawVersion":"1","verdict":unknown,"level":unknown,"challengeSha256":"retained",
            "boundsJson":"{}","tools":[],"total":3,"eligible":2,"discharged":1,
            "runtimeEnforcement":not_yet,"parity":not_yet,"goals":[
                {"index":0,"goalKind":"initialization","eligible":true,"verdict":{"kind":"bounded-pass"},"level":{"kind":"exhaustive-finite/bounded"},"evidence":null,"scenario":null},
                {"index":1,"goalKind":"preservation","eligible":true,"verdict":unknown,"level":unknown,"evidence":null,"scenario":null},
                {"index":2,"goalKind":"unsupported","eligible":false,"verdict":unknown,"level":unknown,"evidence":null,"scenario":null}
            ]
        })).expect("coherent complete inventory")
    }
    #[test]
    fn document_count_boundaries_match_generated_inventories() {
        crate::assert_hegel(32, |tc| {
            let flags = tc.draw(gs::vecs(gs::booleans()).max_size(7));
            let wrong_total = tc.draw(gs::booleans());
            let wrong_eligible = tc.draw(gs::booleans());
            let discharged = tc.draw(gs::integers::<u32>().max_value(9));
            let duplicate_index = tc.draw(gs::booleans());
            let offset = tc.draw(gs::integers::<u16>());
            let mut document = valid_document();
            let template = document.goals.get(1).expect("Unknown template").clone();
            document.goals = flags
                .iter()
                .enumerate()
                .map(|(index, eligible)| {
                    let mut goal = template.clone();
                    let spacing = u32::try_from(index).ok().and_then(|i| i.checked_mul(2));
                    goal.index = spacing
                        .and_then(|s| s.checked_add(offset.into()))
                        .expect("bounded");
                    goal.eligible = *eligible;
                    goal
                })
                .collect();
            document.total = u32::try_from(flags.len()).expect("bounded inventory");
            document.eligible = u32::try_from(flags.iter().filter(|flag| **flag).count())
                .expect("bounded inventory");
            document.discharged = 0;
            let mut wire = serde_json::to_value(&document).expect("valid generated inventory");
            let duplicate = duplicate_index && document.goals.len() > 1;
            if duplicate {
                let first = document.goals.first().expect("first goal").index;
                document.goals.get_mut(1).expect("second goal").index = first;
                wire["goals"][1]["index"] = json!(first);
            }
            let valid =
                !wrong_total && !wrong_eligible && discharged <= document.eligible && !duplicate;
            document.total = document
                .total
                .checked_add(u32::from(wrong_total))
                .expect("bounded count");
            document.eligible = document
                .eligible
                .checked_add(u32::from(wrong_eligible))
                .expect("bounded count");
            document.discharged = discharged;
            *wire.get_mut("total").expect("count") = json!(document.total);
            *wire.get_mut("eligible").expect("count") = json!(document.eligible);
            *wire.get_mut("discharged").expect("count") = json!(document.discharged);
            assert_eq!(serde_json::to_value(&document).is_ok(), valid);
            assert_eq!(
                serde_json::from_value::<super::GuaranteesDocument>(wire).is_ok(),
                valid
            );
        });
    }

    #[test]
    fn guarantee_scalar_roundtrip_preserves_exact_coefficient() {
        crate::assert_hegel(256, |tc| {
            let coefficient = tc.draw(gs::integers::<i64>());
            let scale = tc.draw(gs::integers::<u32>().max_value(28));
            let unit = tc.draw(gs::booleans()).then(|| crate::UnitRef {
                system: crate::UnitSystem::Ucum,
                code: "g".into(),
            });
            let value = GuaranteeScalar {
                coefficient,
                scale,
                unit,
            };
            let bytes = norn_canonical::serialize_json_verbatim(&value).expect("wire bytes");
            assert_eq!(
                serde_json::from_slice::<GuaranteeScalar>(&bytes).expect("roundtrip"),
                value
            );
        });
    }
}
