#![doc = " Minimal `EntityIR` v2 object-type reader (v1 lowering retired)."]

use norn_ir::{ENTITY_IR_V2_VERSION, EntityRoot, EntityRootV2, JsonValue, OpaquePayload};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityForm {
    V1,
    V2,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntityObjectType {
    pub form: EntityForm,
    pub root: EntityRootV2,
}

#[doc = " Read an `EntityIR` v2 object type payload; returns `Ok(None)` for interfaces,"]
#[doc = " extensions, property type catalogs, and markings."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns a decode error if the payload is malformed or uses retired v1 `EntityIR`."]
pub fn entity_object_type(payload: &OpaquePayload) -> Result<Option<EntityObjectType>, String> {
    if payload
        .0
        .get("extensions")
        .is_some_and(|v| !matches!(v, JsonValue::Object(_)))
    {
        return Err("payload member `extensions` must be an object".to_owned());
    }
    if payload.0.get("entityVersion").and_then(JsonValue::as_str) != Some(ENTITY_IR_V2_VERSION) {
        return Err("EntityIR v1 payload is retired; author entityVersion \"2.0\"".to_owned());
    }
    let value = serde_json::to_value(payload.to_json_value()).map_err(|e| e.to_string())?;
    if payload.0.contains_key("objectType") {
        let root = serde_json::from_value::<EntityRootV2>(value).map_err(|e| e.to_string())?;
        return Ok(Some(EntityObjectType {
            form: EntityForm::V2,
            root,
        }));
    }
    match serde_json::from_value::<EntityRoot>(value) {
        Ok(
            EntityRoot::V2Interface(_)
            | EntityRoot::V2Extension(_)
            | EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Markings(_),
        ) => Ok(None),
        Ok(EntityRoot::V2(root)) => Ok(Some(EntityObjectType {
            form: EntityForm::V2,
            root,
        })),
        Err(e) => Err(e.to_string()),
    }
}
