//! Apply uses the same inherited, normalized key tuples as object admission.
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::{Map, Value};

use crate::entity_artifacts::Layer;
use crate::{EntityContext, EntityModel, KeyComponent, effective_object_types};

fn complete(parts: &[KeyComponent]) -> bool {
    !parts.is_empty()
        && parts
            .iter()
            .all(|p| !matches!(p, KeyComponent::Text(s) if s.trim().is_empty()))
}

/// Values supplied for one resource, alongside its stable manifest address.
pub struct SeedValues {
    /// Qualified type, without an artifact suffix.
    pub object_type: String,
    /// Stable resource address.
    pub key: String,
    /// Stored property values.
    pub fields: Map<String, Value>,
}

/// Reconcile complete desired identities with each other and known live tuples.
/// Snapshots may project out unmanaged fields. A business key is independent
/// of the manifest address, but cannot move between addresses implicitly.
///
/// # Errors
/// Returns the index of the first refused desired row and its reason.
pub fn check_seed_values(
    artifacts: &[ArtifactEnvelope],
    desired: &[SeedValues],
    live: &[SeedValues],
) -> Result<(), (usize, String)> {
    if desired.is_empty() {
        return Ok(());
    }
    let layer = seed_layer(artifacts);
    let catalog: Vec<_> = layer.catalog.iter().map(|(_, def)| def.clone()).collect();
    let effective = effective_object_types(
        &layer.as_model(),
        &EntityContext {
            catalog: &catalog,
            registry: &BTreeSet::new(),
            base: EntityModel::EMPTY,
            tenant: None,
        },
    )
    .map_err(|why| (0, why.diagnostic().message))?;
    if layer.object_types.len() != effective.len() {
        return Err((
            0,
            "duplicate or unavailable object type in seed schemas".to_owned(),
        ));
    }
    let mut types = BTreeMap::new();
    for (object, _) in effective.values() {
        types.insert(object.name.as_str(), object);
    }
    let mut owners: BTreeMap<_, (usize, (&String, &String))> = BTreeMap::new();
    for (is_live, rows) in [(false, desired), (true, live)] {
        for (index, row) in rows.iter().enumerate() {
            let Some(object) = types.get(row.object_type.as_str()) else {
                continue;
            };
            let address = (&row.object_type, &row.key);
            if !is_live {
                for (id, value) in &row.fields {
                    let runtime = RuntimeValue::from_json(value.clone())
                        .map_err(|_inexact| (index, format!("inexact field {id}")))?;
                    object
                        .check_stored_property_value(id, &runtime)
                        .map_err(|why| (index, format!("field {id}: {why:?}")))?;
                }
            }
            for key in &object.keys {
                let name = key.name.as_str();
                if key.naming_series.is_some() {
                    if !is_live {
                        for id in &key.components {
                            if row.fields.contains_key(id.as_str()) {
                                return Err((index, format!("omit generated identity {name}")));
                            }
                        }
                    }
                    continue;
                }
                let tuple = key
                    .value(object, &row.fields)
                    .filter(|parts| complete(parts));
                let Some(tuple) = tuple else {
                    if is_live {
                        continue;
                    }
                    return Err((
                        index,
                        format!("missing or invalid identity {name} ({:?})", key.components),
                    ));
                };
                if !is_live
                    && let [id] = key.components.as_slice()
                    && id.as_str() == "id"
                    && row
                        .fields
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id != row.key)
                {
                    return Err((index, "id differs from resource key".to_owned()));
                }
                let identity = (key.declared_by.as_str(), name, tuple);
                if let Some(&(owner_index, owner)) = owners.get(&identity) {
                    if owner != address {
                        let (refused, conflict) = if is_live {
                            (owner_index, address)
                        } else {
                            (index, owner)
                        };
                        return Err((
                            refused,
                            format!(
                                "identity {name} already belongs to {}/{}",
                                conflict.0, conflict.1
                            ),
                        ));
                    }
                } else if !is_live {
                    owners.insert(identity, (index, address));
                }
            }
        }
    }
    Ok(())
}

/// Older projections carry the supertype only in the authoring extension.
/// Follow the same precedence as cardinality inference before resolving keys.
fn seed_layer(artifacts: &[ArtifactEnvelope]) -> Layer {
    let mut layer = Layer::default();
    for (index, artifact) in artifacts.iter().enumerate() {
        let crate::entity_artifacts::Decoded::Root(mut root) =
            crate::entity_artifacts::decode_v2(artifact)
        else {
            continue;
        };
        if let norn_ir::EntityRoot::V2(entity) = root.as_mut()
            && entity.object_type.extends.is_none()
            && let Some(parent) = entity
                .extensions
                .as_ref()
                .and_then(|ext| ext.get(super::V2_EXT_KEY))
                .and_then(norn_ir::JsonValue::as_object)
                .and_then(|ext| ext.get("object"))
                .and_then(norn_ir::JsonValue::as_object)
                .and_then(|obj| obj.get("extends"))
                .and_then(norn_ir::JsonValue::as_string)
        {
            entity.object_type.extends = Some(norn_ir::ObjectTypeName(parent.to_owned()));
        }
        layer.push(index, *root);
    }
    layer
}
