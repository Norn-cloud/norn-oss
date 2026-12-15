//! Minimal `EntityIR` v2 object-type reader (v1 lowering retired).

use norn_ir::{EntityPayload, EntityRoot, EntityRootV2};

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

/// Read an `EntityIR` v2 object type payload; returns `Ok(None)` for interfaces,
/// extensions, property type catalogs, and markings.
///
/// # Errors
/// Returns a decode error if the payload is malformed or uses retired v1 `EntityIR`.
pub fn entity_object_type(payload: &EntityPayload) -> Result<Option<EntityObjectType>, String> {
    if let Some(member) = payload.unknown_fields().iter().next() {
        return Err(format!("unknown payload member `{member}`"));
    }
    if payload.has_invalid_extensions() {
        return Err("payload member `extensions` must be an object".to_owned());
    }
    if !payload.is_entity_ir_v2() {
        return Err("EntityIR v1 payload is retired; author entityVersion \"2.0\"".to_owned());
    }
    let value = serde_json::to_value(payload.to_json_value()).map_err(|e| e.to_string())?;
    if payload.object_type.as_value().is_some() {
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
        Ok(EntityRoot::V1(_)) => Err("an EntityIR v2 payload decoded as EntityIR v1".to_owned()),
        Err(e) => Err(e.to_string()),
    }
}
