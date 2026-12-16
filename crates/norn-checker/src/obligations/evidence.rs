use norn_canonical::JsonValue;
use sha2::{Digest, Sha256};

use super::{Challenge, exact_commitment};

pub const STALE_EVIDENCE: &str = "core.laws.stale_evidence";
const PROFILE_LIMIT: usize = 65_536;
const RESULT_LIMIT: usize = 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceTool {
    pub id: String,
    pub version: String,
    pub implementation_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidencePins {
    pub challenge_sha256: String,
    pub goal_index: u32,
    pub goal_sha256: String,
    pub tool: EvidenceTool,
    pub bounds_json: String,
    pub seed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRecord {
    pub pins: EvidencePins,
    pub challenge_json: String,
    pub result_json: String,
    pub result_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceIdentity {
    Current,
    Unknown,
}

impl EvidenceIdentity {
    #[must_use]
    pub const fn code(self) -> Option<&'static str> {
        match self {
            Self::Current => None,
            Self::Unknown => Some(STALE_EVIDENCE),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceError {
    Malformed,
    MissingGoal,
    Limit,
    Stale,
}

impl std::fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Malformed => "malformed evidence identity or payload",
            Self::MissingGoal => "generated evidence goal is absent",
            Self::Limit => "evidence identity byte limit exceeded",
            Self::Stale => STALE_EVIDENCE,
        })
    }
}
impl std::error::Error for EvidenceError {}

fn json(text: &str, limit: usize) -> Result<JsonValue, EvidenceError> {
    if text.len() > limit {
        return Err(EvidenceError::Limit);
    }
    norn_canonical::parse_json_verbatim(text.as_bytes()).map_err(|_error| EvidenceError::Malformed)
}

fn digest_valid(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn tool_valid(tool: &EvidenceTool) -> bool {
    tool.id.len().saturating_add(tool.version.len()) <= 1_024
        && !tool.id.trim().is_empty()
        && !tool.version.trim().is_empty()
        && digest_valid(&tool.implementation_sha256)
}

impl Challenge {
    pub fn evidence_pins(
        &self,
        goal_index: u32,
        tool: EvidenceTool,
        bounds_json: &str,
        seed: u64,
    ) -> Result<EvidencePins, EvidenceError> {
        if !tool_valid(&tool)
            || !matches!(json(bounds_json, PROFILE_LIMIT)?, JsonValue::Object(fields) if !fields.is_empty())
        {
            return Err(EvidenceError::Malformed);
        }
        let goal = self
            .body()
            .get("obligations")
            .and_then(serde_json::Value::as_array)
            .and_then(|goals| {
                usize::try_from(goal_index)
                    .ok()
                    .and_then(|index| goals.get(index))
            })
            .ok_or(EvidenceError::MissingGoal)?;
        let bytes = norn_canonical::canonical_json_exact_of(goal)
            .map_err(|_error| EvidenceError::Malformed)?;
        let goal_sha256 =
            exact_commitment(b"evidence-goal", &[&bytes]).map_err(|_error| EvidenceError::Limit)?;
        Ok(EvidencePins {
            challenge_sha256: self.sha256().to_owned(),
            goal_index,
            goal_sha256,
            tool,
            bounds_json: bounds_json.to_owned(),
            seed,
        })
    }

    pub fn record_evidence(
        &self,
        pins: &EvidencePins,
        result_json: &str,
    ) -> Result<EvidenceRecord, EvidenceError> {
        if !tool_valid(&pins.tool) {
            return Err(EvidenceError::Malformed);
        }
        if self.evidence_pins(
            pins.goal_index,
            pins.tool.clone(),
            &pins.bounds_json,
            pins.seed,
        )? != *pins
        {
            return Err(EvidenceError::Stale);
        }
        json(result_json, RESULT_LIMIT)?;
        let bytes = norn_canonical::canonical_json_exact_of(self.body())
            .map_err(|_error| EvidenceError::Malformed)?;
        let challenge_json = String::from_utf8(bytes).map_err(|_error| EvidenceError::Malformed)?;
        Ok(EvidenceRecord {
            pins: pins.clone(),
            challenge_json,
            result_json: result_json.to_owned(),
            result_sha256: format!("{:x}", Sha256::digest(result_json.as_bytes())),
        })
    }

    #[must_use]
    pub fn evidence_identity(
        &self,
        current: &EvidencePins,
        expected_result_sha256: &str,
        record: &EvidenceRecord,
    ) -> EvidenceIdentity {
        if !tool_valid(&current.tool)
            || !digest_valid(expected_result_sha256)
            || record.result_sha256 != expected_result_sha256
        {
            return EvidenceIdentity::Unknown;
        }
        let Ok(expected) = self.evidence_pins(
            current.goal_index,
            current.tool.clone(),
            &current.bounds_json,
            current.seed,
        ) else {
            return EvidenceIdentity::Unknown;
        };
        if expected != *current || record.pins != expected {
            return EvidenceIdentity::Unknown;
        }
        let Ok(rebuilt) = self.record_evidence(current, &record.result_json) else {
            return EvidenceIdentity::Unknown;
        };
        if rebuilt == *record {
            EvidenceIdentity::Current
        } else {
            EvidenceIdentity::Unknown
        }
    }
}
