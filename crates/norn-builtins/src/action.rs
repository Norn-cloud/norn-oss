use std::collections::BTreeMap;

use norn_ir::{RuntimeValue, TraceContext};

pub const FUNCTION_ID: &str = "norn.action";
pub const VERSION: u32 = 1;
pub const INPUT_SCHEMA: &str = include_str!("schemas/action.input.json");
pub const OUTPUT_SCHEMA: &str = include_str!("schemas/action.output.json");
pub const ERROR_SCHEMA: &str = include_str!("schemas/action.error.json");
pub const MAX_ACTION_ID_BYTES: usize = 256;
pub const MAX_VERSION_BYTES: usize = 128;
pub const MAX_INPUT_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActionStepPin {
    pub artifact_id: Option<String>,
    pub version: Option<String>,
    pub digest: Option<String>,
    pub definitions_version: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionStep {
    pub action: String,
    pub input: BTreeMap<String, RuntimeValue>,
    pub trace: Option<TraceContext>,
    pub pin: Option<ActionStepPin>,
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
            Self::Shape => "action_step.shape",
            Self::TooLarge => "action_step.too_large",
        }
    }
}

pub fn parse_step(input: &RuntimeValue) -> Result<ActionStep, StepRefusal> {
    let RuntimeValue::Object(members) = input else {
        return Err(StepRefusal::Shape);
    };
    if !members
        .keys()
        .all(|key| matches!(key.as_str(), "action" | "input" | "trace" | "pin"))
    {
        return Err(StepRefusal::Shape);
    }
    let (Some(RuntimeValue::String(action)), Some(RuntimeValue::Object(step_input))) =
        (members.get("action"), members.get("input"))
    else {
        return Err(StepRefusal::Shape);
    };
    if action.trim().is_empty() || action.len() > MAX_ACTION_ID_BYTES {
        return Err(StepRefusal::Shape);
    }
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
    Ok(ActionStep {
        action: action.clone(),
        input: step_input.clone(),
        trace,
        pin,
    })
}

fn parse_pin(value: &RuntimeValue) -> Result<ActionStepPin, StepRefusal> {
    let RuntimeValue::Object(fields) = value else {
        return Err(StepRefusal::Shape);
    };
    if fields.is_empty() {
        return Err(StepRefusal::Shape);
    }
    let mut pin = ActionStepPin::default();
    for (key, field_val) in fields {
        match key.as_str() {
            "artifactId" => {
                let RuntimeValue::String(text) = field_val else {
                    return Err(StepRefusal::Shape);
                };
                if text.trim().is_empty() || text.len() > MAX_ACTION_ID_BYTES {
                    return Err(StepRefusal::Shape);
                }
                pin.artifact_id = Some(text.clone());
            }
            "version" => {
                let RuntimeValue::String(text) = field_val else {
                    return Err(StepRefusal::Shape);
                };
                if text.trim().is_empty() || text.len() > MAX_VERSION_BYTES {
                    return Err(StepRefusal::Shape);
                }
                pin.version = Some(text.clone());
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
                pin.digest = Some(text.clone());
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
