use std::collections::BTreeMap;

use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue, PropertyType, RuntimeValue};

use super::{EffectiveObjects, Layer, finding};
use crate::Diagnostic;
use crate::entity_instance::{EffectiveKind, EffectiveProperty};
use crate::v2_ext::{EXTENSION_KEY, SLOT, codes};

type Object = BTreeMap<String, JsonValue>;

pub(super) fn check(
    types: &EffectiveObjects,
    local: &Layer,
    artifacts: &[&ArtifactEnvelope],
    out: &mut Vec<Diagnostic>,
) {
    for (index, (definition, _)) in types {
        let Some(artifact) = local
            .object_type_owners
            .get(*index)
            .and_then(|i| artifacts.get(*i))
        else {
            continue;
        };
        let ArtifactPayload::Entity(payload) = &artifact.payload else {
            continue;
        };
        let Some(extension) =
            member(&payload.0, "extensions").and_then(|ext| member(ext, EXTENSION_KEY))
        else {
            continue;
        };
        let object = member(extension, "object");
        let fields = object.and_then(|obj| member(obj, "properties"));
        let named: BTreeMap<_, _> = definition
            .properties
            .iter()
            .filter_map(|field| Some((field.id.as_str(), (field, field.named_type.as_ref()?))))
            .collect();
        for (id, value) in fields.into_iter().flatten() {
            if value
                .as_object()
                .is_some_and(|field| field.contains_key("named"))
                && !named.contains_key(id.as_str())
            {
                out.push(finding(
                    codes::CORE_ADMIT,
                    format!(
                        "'{}.{id}' has no matching registry reference",
                        definition.name.as_str()
                    ),
                    artifact,
                    &format!("{SLOT}/object/properties/{id}/named"),
                ));
            }
        }
        for (id, (property, name)) in named {
            let field = fields.and_then(|props| member(props, id));
            let ty = field
                .and_then(|prop| prop.get("type"))
                .and_then(|ty| ty.decode::<CoreType>().ok());
            let reference = field
                .and_then(|prop| prop.get("named"))
                .and_then(JsonValue::as_str);
            let issue = if reference != Some(name.as_str()) {
                "must preserve its registry reference"
            } else if !ty.as_ref().is_some_and(|ty| compatible(property, ty)) {
                "needs a compatible bounded Core type"
            } else if property
                .markings
                .iter()
                .any(|id| !marked(field, id.as_str()) && !marked(object, id.as_str()))
            {
                "must preserve the resolved markings"
            } else {
                continue;
            };
            out.push(finding(
                codes::CORE_ADMIT,
                format!(
                    "named property '{}.{id}' ({}) {issue}",
                    definition.name.as_str(),
                    name.as_str()
                ),
                artifact,
                &format!("{SLOT}/object/properties/{id}/type"),
            ));
        }
    }
}

#[test]
fn compiled_references_match_units_rounding_and_classifications() -> Result<(), serde_json::Error> {
    use super::{EntityArtifactSetContext, check_artifact_set_entity_model};
    use serde_json::json;
    let unit = json!({"system":"ucum","code":"g"});
    let entity = |id: &str, payload: serde_json::Value| {
        serde_json::from_value::<ArtifactEnvelope>(json!({
            "irVersion":"0.1","artifactId":format!("demo.{id}.entity"),"kind":"entity","namespace":"demo",
            "name":id,"version":"1.0.0","lifecycle":"draft","scope":{},"dependencies":[],
            "provenance":{"source":"authoring_sdk"},"payload":payload
        }))
    };
    let base = [entity(
        "numbers",
        json!({"entityVersion":"2.0","propertyTypes":[
            {"name":"demo.weight","type":{"kind":"decimal","scale":2,"unit":unit},"markings":["demo.secret"]}
        ]}),
    )?];
    let ctx = EntityArtifactSetContext {
        base: &base,
        registry: &std::collections::BTreeSet::new(),
        tenant: None,
    };
    for (code, mode, marked, named, ok) in [
        ("g", "refuse", true, "demo.weight", true),
        ("kg", "refuse", true, "demo.weight", false),
        ("g", "half_even", true, "demo.weight", false),
        ("g", "refuse", false, "demo.weight", false),
        ("g", "refuse", true, "demo.other", false),
    ] {
        let candidate = entity(
            "Item",
            json!({
                "entityVersion":"2.0","objectType":{"name":"demo.Item","properties":[
                    {"id":"mass","type":{"kind":"ref","name":"demo.weight"}}
                ]},
                "extensions":{(EXTENSION_KEY):{"object":{"name":"demo.Item","properties":{"mass":{
                    "named":named, "markings":if marked {vec!["demo.secret"]} else {Vec::new()},
                    "type":{"kind":"quantity","unit":{"system":"ucum","code":code},
                        "amount":{"scale":2,"lo":"0.00","hi":"10.00","rounding":mode}}
                }}}}}
            }),
        )?;
        let findings = check_artifact_set_entity_model(&[candidate], &ctx);
        assert_eq!(
            findings
                .iter()
                .any(|d| d.code.as_str() == codes::CORE_ADMIT),
            !ok,
            "{code} {mode} {marked}: {findings:?}"
        );
    }
    for id in ["mass", "missing"] {
        let candidate = entity(
            "Item",
            json!({
                "entityVersion":"2.0","objectType":{"name":"demo.Item","properties":[
                    {"id":"mass","type":{"kind":"text"}}
                ]},
                "extensions":{(EXTENSION_KEY):{"object":{"name":"demo.Item","properties":{
                    (id):{"named":"demo.weight","type":{"kind":"text","maxBytes":16}}
                }}}}
            }),
        )?;
        let findings = check_artifact_set_entity_model(&[candidate], &ctx);
        assert!(
            findings
                .iter()
                .any(|d| d.code.as_str() == codes::CORE_ADMIT),
            "{id}"
        );
    }
    Ok(())
}

#[test]
fn instant_and_empty_text_respect_the_registry_domain() -> Result<(), serde_json::Error> {
    use serde_json::json;
    let property =
        serde_json::from_value(json!({"id":"field","type":{"kind":"ref","name":"demo.value"}}))?;
    for (ty, constraints, local, ok) in [
        (
            json!({"kind":"timestamp","timezone":"utc"}),
            json!({}),
            CoreType::Instant,
            true,
        ),
        (
            json!({"kind":"timestamp","timezone":"offset"}),
            json!({}),
            CoreType::Instant,
            true,
        ),
        (
            json!({"kind":"text"}),
            json!({}),
            CoreType::Text { max_bytes: 0 },
            true,
        ),
        (
            json!({"kind":"text"}),
            json!({"minLength":1}),
            CoreType::Text { max_bytes: 0 },
            false,
        ),
    ] {
        let catalog = [serde_json::from_value(
            json!({"name":"demo.value","type":ty,"constraints":constraints}),
        )?];
        let field = EffectiveProperty::from_declared_property(&property, &catalog);
        assert_eq!(compatible(&field, &local), ok, "{ty} {constraints}");
    }
    Ok(())
}

fn member<'a>(object: &'a Object, key: &str) -> Option<&'a Object> {
    object.get(key)?.as_object()
}

fn marked(object: Option<&Object>, id: &str) -> bool {
    object
        .and_then(|obj| obj.get("markings"))
        .and_then(JsonValue::as_array)
        .is_some_and(|ids| ids.iter().any(|entry| entry.as_str() == Some(id)))
}

fn compatible(property: &EffectiveProperty, ty: &CoreType) -> bool {
    let EffectiveKind::Base(base) = &property.kind else {
        return false;
    };
    let optional = matches!(ty, CoreType::Option { .. });
    if optional != property.nullable {
        return false;
    }
    let ty = if let CoreType::Option { inner } = ty {
        inner.as_ref()
    } else {
        ty
    };
    let accepts = |value| property.check_runtime_value(&value).is_ok();
    match (ty, base) {
        (CoreType::Bool, PropertyType::Boolean {})
        | (CoreType::Date, PropertyType::Date {})
        | (
            CoreType::Instant,
            PropertyType::Timestamp {
                timezone: norn_ir::TimezonePolicy::Utc | norn_ir::TimezonePolicy::Offset,
            },
        )
        | (
            CoreType::Currency | CoreType::Text { max_bytes: 1.. },
            PropertyType::Text { format: None },
        ) => true,
        (CoreType::Text { max_bytes: 0 }, PropertyType::Text { format: None }) => {
            accepts(RuntimeValue::from(""))
        }
        (CoreType::Currency, PropertyType::Enum { .. }) => norn_ir::ISO_4217
            .iter()
            .all(|code| accepts(RuntimeValue::from(*code))),
        (CoreType::Enum { values }, PropertyType::Text { .. } | PropertyType::Enum { .. }) => {
            !values.is_empty()
                && values
                    .iter()
                    .all(|v| accepts(RuntimeValue::from(v.as_str())))
        }
        (CoreType::Int(range), PropertyType::Integer { .. }) => {
            range.lo <= range.hi && accepts(range.lo.into()) && accepts(range.hi.into())
        }
        (
            CoreType::Decimal(spec),
            PropertyType::Decimal {
                scale,
                rounding,
                unit: None,
                ..
            },
        ) => exact(property, spec, scale.0, *rounding),
        (
            CoreType::Quantity(spec),
            PropertyType::Decimal {
                scale,
                rounding,
                unit: Some(unit),
                ..
            },
        ) => &spec.unit == unit && exact(property, &spec.amount, scale.0, *rounding),
        _ => false,
    }
}

fn exact(
    property: &EffectiveProperty,
    spec: &DecimalTy,
    scale: u64,
    rounding: Option<norn_ir::Rounding>,
) -> bool {
    let Ok(target_scale) = u8::try_from(scale) else {
        return false;
    };
    let effective_rounding = norn_ir::Rounding::effective(rounding);
    let scale_ok = u64::from(spec.scale) == scale
        || (u64::from(spec.scale) < scale && effective_rounding == norn_ir::Rounding::Refuse);
    scale_ok
        && effective_rounding == norn_ir::Rounding::effective(spec.rounding)
        && norn_core::Abs::of(&CoreType::Decimal(Box::new(spec.clone()))).is_ok()
        && [&spec.lo, &spec.hi].into_iter().all(|bound| {
            norn_ir::Decimal::parse(bound.as_str())
                .is_ok_and(|value| property.check_runtime_value(&value.into()).is_ok())
                && norn_core::Dec::parse(bound.as_str())
                    .and_then(|d| norn_core::persisted::rescale(d, target_scale))
                    .is_some()
        })
}
