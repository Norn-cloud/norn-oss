use std::collections::BTreeMap;

use norn_ir::{RuntimeValue, TraceContext};

pub const FUNCTION_ID: &str = "norn.question";
pub const VERSION: u32 = 1;
pub const INPUT_SCHEMA: &str = include_str!("schemas/question.input.json");
pub const OUTPUT_SCHEMA: &str = include_str!("schemas/question.output.json");
pub const ERROR_SCHEMA: &str = include_str!("schemas/question.error.json");
pub const MAX_QUESTION_ID_BYTES: usize = 256;
pub const MAX_VERSION_BYTES: usize = 128;
pub const MAX_AS_OF_BYTES: usize = 64;
pub const MAX_INPUT_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuestionStepPin {
    pub artifact: crate::ArtifactPin,
    pub definitions_version: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuestionFreshnessGuard {
    pub max_age_ms: Option<u64>,
    pub require_exact: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuestionReadConstraints {
    pub as_of: Option<String>,
    pub freshness: Option<QuestionFreshnessGuard>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuestionStep {
    pub question: String,
    pub params: BTreeMap<String, RuntimeValue>,
    pub constraints: QuestionReadConstraints,
    pub trace: Option<TraceContext>,
    pub pin: Option<QuestionStepPin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepRefusal {
    Shape,
    TooLarge,
}

impl StepRefusal {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Shape => "question_step.shape",
            Self::TooLarge => "question_step.too_large",
        }
    }
}

pub fn parse_step(input: &RuntimeValue) -> Result<QuestionStep, StepRefusal> {
    let RuntimeValue::Object(members) = input else {
        return Err(StepRefusal::Shape);
    };
    if !members.keys().all(|key| {
        matches!(
            key.as_str(),
            "question" | "params" | "asOf" | "freshness" | "trace" | "pin"
        )
    }) {
        return Err(StepRefusal::Shape);
    }
    let Some(RuntimeValue::String(question)) = members.get("question") else {
        return Err(StepRefusal::Shape);
    };
    if question.trim().is_empty()
        || question.len() > MAX_QUESTION_ID_BYTES
        || question.chars().any(char::is_control)
    {
        return Err(StepRefusal::Shape);
    }
    let params = match members.get("params") {
        None => BTreeMap::new(),
        Some(RuntimeValue::Object(map)) => {
            if !map.iter().all(|(key, val)| {
                !key.trim().is_empty()
                    && !key.chars().any(char::is_control)
                    && matches!(
                        val,
                        RuntimeValue::String(_)
                            | RuntimeValue::Number(_)
                            | RuntimeValue::Bool(_)
                            | RuntimeValue::Null
                    )
            }) {
                return Err(StepRefusal::Shape);
            }
            map.clone()
        }
        Some(
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Array(_),
        ) => return Err(StepRefusal::Shape),
    };
    let as_of = match members.get("asOf") {
        None => None,
        Some(RuntimeValue::String(text)) => {
            if text.trim().is_empty()
                || text.len() > MAX_AS_OF_BYTES
                || text.chars().any(char::is_control)
            {
                return Err(StepRefusal::Shape);
            }
            Some(text.clone())
        }
        Some(
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::Array(_)
            | RuntimeValue::Object(_),
        ) => return Err(StepRefusal::Shape),
    };
    let freshness = members.get("freshness").map(parse_freshness).transpose()?;
    let trace = match members.get("trace") {
        None => None,
        Some(value) => {
            let decoded: TraceContext =
                norn_ir::runtime::decode(value).map_err(|_decode| StepRefusal::Shape)?;
            decoded.validate().map_err(|_invalid| StepRefusal::Shape)?;
            Some(decoded)
        }
    };
    let pin = members.get("pin").map(parse_pin).transpose()?;
    let size = input
        .canonical_json()
        .map_err(|_canonical| StepRefusal::Shape)?
        .len();
    if !u64::try_from(size).is_ok_and(|size| size <= MAX_INPUT_BYTES) {
        return Err(StepRefusal::TooLarge);
    }
    Ok(QuestionStep {
        question: question.clone(),
        params,
        constraints: QuestionReadConstraints { as_of, freshness },
        trace,
        pin,
    })
}

fn parse_freshness(value: &RuntimeValue) -> Result<QuestionFreshnessGuard, StepRefusal> {
    let RuntimeValue::Object(fields) = value else {
        return Err(StepRefusal::Shape);
    };
    if fields.is_empty() {
        return Err(StepRefusal::Shape);
    }
    let mut guard = QuestionFreshnessGuard::default();
    for (key, field_val) in fields {
        match key.as_str() {
            "maxAgeMs" => {
                let max_age: u64 =
                    norn_ir::runtime::decode(field_val).map_err(|_bad| StepRefusal::Shape)?;
                guard.max_age_ms = Some(max_age);
            }
            "requireExact" => {
                let RuntimeValue::Bool(flag) = field_val else {
                    return Err(StepRefusal::Shape);
                };
                guard.require_exact = Some(*flag);
            }
            _ => return Err(StepRefusal::Shape),
        }
    }
    Ok(guard)
}

fn parse_pin(value: &RuntimeValue) -> Result<QuestionStepPin, StepRefusal> {
    let RuntimeValue::Object(fields) = value else {
        return Err(StepRefusal::Shape);
    };
    if fields.is_empty() {
        return Err(StepRefusal::Shape);
    }
    let mut pin = QuestionStepPin::default();
    for (key, field_val) in fields {
        match key.as_str() {
            "artifactId" => {
                let RuntimeValue::String(text) = field_val else {
                    return Err(StepRefusal::Shape);
                };
                if text.trim().is_empty() || text.len() > MAX_QUESTION_ID_BYTES {
                    return Err(StepRefusal::Shape);
                }
                pin.artifact.artifact_id = Some(text.clone());
            }
            "version" => {
                let RuntimeValue::String(text) = field_val else {
                    return Err(StepRefusal::Shape);
                };
                if text.trim().is_empty() || text.len() > MAX_VERSION_BYTES {
                    return Err(StepRefusal::Shape);
                }
                pin.artifact.version = Some(text.clone());
            }
            "digest" => {
                let RuntimeValue::String(text) = field_val else {
                    return Err(StepRefusal::Shape);
                };
                if text.len() != 64
                    || !text
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err(StepRefusal::Shape);
                }
                pin.artifact.digest = Some(text.clone());
            }
            "definitionsVersion" => {
                let version: u64 =
                    norn_ir::runtime::decode(field_val).map_err(|_bad| StepRefusal::Shape)?;
                if version == 0 {
                    return Err(StepRefusal::Shape);
                }
                pin.definitions_version = Some(version);
            }
            _ => return Err(StepRefusal::Shape),
        }
    }
    Ok(pin)
}
