use crate::action::{ActionRoot, ActionRuleRef};
use crate::rule::JsonObject;
use crate::v2::claims::ACTION_V2_VERSION;
use crate::{ActionEffectProgram, JsonValue};

pub const V2_EXTENSION_SLOT: &str = "norn.v2/1.0.0";
pub const SYSTEM_PREFIX: &str = "__norn_";
pub const ACTOR_ID: &str = "__norn_actor_id";
pub const NOW: &str = "__norn_now";
pub const TODAY: &str = "__norn_today";
pub const ACTOR_ID_TYPE: super::ty::CoreType = super::ty::CoreType::Text { max_bytes: 256 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiptRole {
    None,
    AcceptsOnly,
    BindsOnly,
    AcceptsAndBinds,
}

impl ReceiptRole {
    const fn accepts_receipt(self) -> bool {
        matches!(self, Self::AcceptsOnly | Self::AcceptsAndBinds)
    }

    const fn binds_connector_function(self) -> bool {
        matches!(self, Self::BindsOnly | Self::AcceptsAndBinds)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct V2ActionEnvelope<'a> {
    extension: &'a JsonObject,
    action: &'a JsonObject,
    receipt_role: ReceiptRole,
}

impl<'a> V2ActionEnvelope<'a> {
    #[must_use]
    pub const fn extension(&self) -> &'a JsonObject {
        self.extension
    }

    #[must_use]
    pub const fn action(&self) -> &'a JsonObject {
        self.action
    }

    #[must_use]
    pub const fn accepts_receipt(&self) -> bool {
        self.receipt_role.accepts_receipt()
    }

    #[must_use]
    pub const fn binds_connector_function(&self) -> bool {
        self.receipt_role.binds_connector_function()
    }

    #[must_use]
    pub fn accept_receipt(&self) -> Option<&'a JsonObject> {
        self.action
            .get("acceptReceipt")
            .and_then(JsonValue::as_object)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionSpec<'a> {
    V1Synchronous(&'a ActionRuleRef),
    V1Effect(&'a ActionEffectProgram),
    V2(V2ActionEnvelope<'a>),
    Declarative,
}

impl ActionSpec<'_> {
    #[must_use]
    pub const fn is_v2(&self) -> bool {
        matches!(self, Self::V2(_))
    }

    #[must_use]
    pub const fn binds_connector_function(&self) -> bool {
        match self {
            Self::V1Synchronous(_) | Self::V1Effect(_) | Self::Declarative => false,
            Self::V2(envelope) => envelope.binds_connector_function(),
        }
    }

    #[must_use]
    pub const fn accepts_function_receipt(&self) -> bool {
        match self {
            Self::V1Synchronous(_) | Self::Declarative => false,
            Self::V1Effect(program) => matches!(
                program,
                ActionEffectProgram::FireTransition {
                    accept_receipt: Some(_),
                    ..
                }
            ),
            Self::V2(envelope) => envelope.accepts_receipt(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionSpecError {
    MixedExecutionModes { detail: &'static str },
    MalformedV2Slot { detail: &'static str },
    UnknownExecutableVersion { slot: String },
}

impl std::fmt::Display for ActionSpecError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MixedExecutionModes { detail } => {
                write!(formatter, "mixed action execution modes: {detail}")
            }
            Self::MalformedV2Slot { detail } => {
                write!(formatter, "malformed v2 action extension: {detail}")
            }
            Self::UnknownExecutableVersion { slot } => {
                write!(formatter, "unknown executable action version: {slot}")
            }
        }
    }
}

impl std::error::Error for ActionSpecError {}

fn is_versioned_executable_slot(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("norn.v") else {
        return false;
    };
    let Some((major, _version)) = rest.split_once('/') else {
        return false;
    };
    !major.is_empty() && major.bytes().all(|byte| byte.is_ascii_digit())
}

fn decode_v2_envelope(
    extensions: &JsonObject,
) -> Result<Option<V2ActionEnvelope<'_>>, ActionSpecError> {
    for key in extensions.keys() {
        if key != V2_EXTENSION_SLOT && is_versioned_executable_slot(key) {
            return Err(ActionSpecError::UnknownExecutableVersion { slot: key.clone() });
        }
    }
    let Some(raw_slot) = extensions.get(V2_EXTENSION_SLOT) else {
        return Ok(None);
    };
    let Some(extension) = raw_slot.as_object() else {
        return Err(ActionSpecError::MalformedV2Slot {
            detail: "norn.v2/1.0.0 extension must be an object",
        });
    };
    let Some(raw_action) = extension.get("action") else {
        return Err(ActionSpecError::MalformedV2Slot {
            detail: "norn.v2/1.0.0 extension on action must contain an action object",
        });
    };
    let Some(action) = raw_action.as_object() else {
        return Err(ActionSpecError::MalformedV2Slot {
            detail: "norn.v2/1.0.0.action must be an object",
        });
    };
    let accepts_receipt = match action.get("acceptReceipt") {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Object(_)) => true,
        Some(
            JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) | JsonValue::Array(_),
        ) => {
            return Err(ActionSpecError::MalformedV2Slot {
                detail: "norn.v2/1.0.0.action.acceptReceipt must be an object",
            });
        }
    };
    if let Some(raw_contract) = action.get("contract") {
        let Some(contract) = raw_contract.as_object() else {
            return Err(ActionSpecError::MalformedV2Slot {
                detail: "norn.v2/1.0.0.action.contract must be an object",
            });
        };
        if let Some(raw_version) = contract.get("actionVersion") {
            let Some(version) = raw_version.as_string() else {
                return Err(ActionSpecError::MalformedV2Slot {
                    detail: "norn.v2/1.0.0.action.contract.actionVersion must be a string",
                });
            };
            if version != ACTION_V2_VERSION {
                return Err(ActionSpecError::UnknownExecutableVersion {
                    slot: format!("actionVersion:{version}"),
                });
            }
        }
    }
    let binds_connector_function = match action.get("commands") {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Array(commands)) => {
            let mut bound = false;
            for entry in commands {
                if let Some(obj) = entry.as_object() {
                    match obj.get("functionBinding") {
                        None | Some(JsonValue::Null) => {}
                        Some(JsonValue::Object(_)) => bound = true,
                        Some(
                            JsonValue::Bool(_)
                            | JsonValue::Number(_)
                            | JsonValue::String(_)
                            | JsonValue::Array(_),
                        ) => {
                            return Err(ActionSpecError::MalformedV2Slot {
                                detail: "norn.v2/1.0.0.action.commands[].functionBinding must be an object",
                            });
                        }
                    }
                }
            }
            bound
        }
        Some(
            JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) | JsonValue::Object(_),
        ) => {
            return Err(ActionSpecError::MalformedV2Slot {
                detail: "norn.v2/1.0.0.action.commands must be an array",
            });
        }
    };
    let receipt_role = match (accepts_receipt, binds_connector_function) {
        (false, false) => ReceiptRole::None,
        (true, false) => ReceiptRole::AcceptsOnly,
        (false, true) => ReceiptRole::BindsOnly,
        (true, true) => ReceiptRole::AcceptsAndBinds,
    };
    Ok(Some(V2ActionEnvelope {
        extension,
        action,
        receipt_role,
    }))
}

impl ActionRoot {
    pub fn decode_spec(&self) -> Result<ActionSpec<'_>, ActionSpecError> {
        let v2 = self
            .extensions
            .as_ref()
            .map(decode_v2_envelope)
            .transpose()?
            .flatten();
        match (
            self.synchronous_rule.as_ref(),
            self.effect_program.as_ref(),
            v2,
        ) {
            (Some(_), Some(_), _) => Err(ActionSpecError::MixedExecutionModes {
                detail: "action declares both synchronousRule and effectProgram",
            }),
            (Some(_), None, Some(_)) => Err(ActionSpecError::MixedExecutionModes {
                detail: "action mixes v1 synchronousRule with norn.v2/1.0.0 extension",
            }),
            (None, Some(_), Some(_)) => Err(ActionSpecError::MixedExecutionModes {
                detail: "action mixes v1 effectProgram with norn.v2/1.0.0 extension",
            }),
            (Some(rule), None, None) => Ok(ActionSpec::V1Synchronous(rule)),
            (None, Some(effect), None) => Ok(ActionSpec::V1Effect(effect)),
            (None, None, Some(envelope)) => Ok(ActionSpec::V2(envelope)),
            (None, None, None) => Ok(ActionSpec::Declarative),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ActionSpec as Spec, ActionSpecError as E, V2_EXTENSION_SLOT};
    use crate::ActionRoot;
    use serde_json::{Value, json};

    type Decoded = Result<(u8, bool), E>;

    fn decode(extra: &Value) -> Result<Decoded, Box<dyn std::error::Error>> {
        let mut p = json!({"actionId": "acme.a", "scopeRequired": ["orgId", "environmentId"], "idempotent": false, "ledgered": true, "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"}});
        let extra = extra.as_object().cloned().unwrap_or_default();
        p.as_object_mut().ok_or("object")?.extend(extra);
        let root: ActionRoot = serde_json::from_value(p)?;
        Ok(root.decode_spec().map(|spec| {
            let mode = match &spec {
                Spec::Declarative => 0,
                Spec::V1Synchronous(_) => 1,
                Spec::V1Effect(_) => 2,
                Spec::V2(_) => 4,
            };
            (mode, spec.accepts_function_receipt())
        }))
    }

    #[test]
    fn decode_spec_table() -> Result<(), Box<dyn std::error::Error>> {
        let sync = json!({"artifactId": "acme.r.rule", "version": "1.0.0"});
        let eff = json!({"kind": "fire_transition", "objectIdField": "id", "objectKind": "acme.Item", "entityArtifactId": "acme.Item.entity", "entityArtifactVersion": "1.0.0", "lifecycle": "status", "transition": "go", "acceptReceipt": {"referenceField": "r", "manifestDigest": "sha256:0000000000000000000000000000000000000000000000000000000000000000", "digestProperty": "d", "resultBindings": {}}});
        let v2 = json!({V2_EXTENSION_SLOT: {"action": {"contract": {"actionId": "acme.a", "actionVersion": "2", "bindings": []}, "acceptReceipt": {"referenceField": "r"}}}});
        let parts = [
            ("synchronousRule", sync),
            ("effectProgram", eff),
            ("extensions", v2),
        ];
        crate::check_oracle(0_u8..8, |mask| -> Result<(), Box<dyn std::error::Error>> {
            let mut extra = json!({});
            for (flag, (key, part)) in [1_u8, 2, 4].into_iter().zip(&parts) {
                if mask & flag != 0 {
                    extra[*key] = part.clone();
                }
            }
            let got = decode(&extra)?;
            if mask.count_ones() > 1 {
                assert!(matches!(got, Err(E::MixedExecutionModes { .. })));
            } else {
                assert_eq!(got.map_err(|e| format!("{e:?}"))?, (mask, mask & 6 != 0));
            }
            Ok(())
        })?;
        for version in 3..=32 {
            let unknown = format!("norn.v{version}/1.0.0");
            let got = decode(&json!({"extensions":{unknown:{"action":{}}}}))?;
            assert!(matches!(got, Err(E::UnknownExecutableVersion { .. })));
        }
        for slot in [
            json!("bad"),
            json!({}),
            json!({"action":{"acceptReceipt":true}}),
        ] {
            let got = decode(&json!({"extensions":{V2_EXTENSION_SLOT:slot}}))?;
            assert!(matches!(got, Err(E::MalformedV2Slot { .. })));
        }
        Ok(())
    }
}
