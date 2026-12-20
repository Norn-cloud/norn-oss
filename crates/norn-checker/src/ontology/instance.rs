use norn_ir::JsonValue;
use norn_ir::ontology::{Field, FieldType, Instance};

use super::{Checked, INSTANCE, Registry, checked_packs, evidence, instant, invalid, iri};

fn external_id(value: &JsonValue) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    fields.contains_key("scheme")
        && fields.contains_key("value")
        && fields.iter().all(|(k, v)| {
            matches!(k.as_str(), "scheme" | "value" | "issuer")
                && v.as_str().is_some_and(|s| !s.trim().is_empty())
        })
}

fn conforms(registry: &Registry<'_>, field: &Field, value: &JsonValue) -> bool {
    match field.value_type {
        FieldType::String | FieldType::CategoryRef => {
            value.as_str().is_some_and(|s| !s.trim().is_empty())
        }
        FieldType::Iri => value.as_str().is_some_and(iri),
        FieldType::DateTime => value.as_str().is_some_and(instant),
        FieldType::Boolean => matches!(value, JsonValue::Bool(_)),
        FieldType::Integer => {
            matches!(value, JsonValue::Number(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
        }
        FieldType::Decimal => matches!(value, JsonValue::Number(n) if n.is_finite()),
        FieldType::ExternalIdentifier => external_id(value),
        FieldType::TermRef => value
            .as_str()
            .zip(field.target_term_id.as_deref())
            .is_some_and(|(id, target)| registry.member(id, target)),
    }
}

fn validate(registry: &Registry<'_>, instance: &Instance) -> Checked<()> {
    let provenance = &instance.provenance;
    if instance.instance_id.trim().is_empty()
        || !matches!(
            provenance.source_kind.as_str(),
            "imported_claim" | "norn_projection"
        )
        || provenance.source_ref.trim().is_empty()
        || !instant(&provenance.observed_at)
        || !evidence(&provenance.evidence_refs)
    {
        return Err(invalid(
            INSTANCE,
            "instance.provenance",
            "expected an identified instance with timestamped evidence",
        ));
    }
    let Some(shape) = registry.shapes.get(instance.term_id.as_str()) else {
        return Err(invalid(
            INSTANCE,
            "instance.termId",
            "unknown or inactive term",
        ));
    };
    let mut matched = 0_usize;
    for field in &shape.fields {
        let values = instance.values.get(&field.field_id);
        if values.is_some() {
            matched = matched.saturating_add(1);
        }
        let values = values.map_or(&[][..], Vec::as_slice);
        if !u64::try_from(values.len())
            .is_ok_and(|n| (field.min_count.0..=field.max_count.0).contains(&n))
        {
            return Err(invalid(
                INSTANCE,
                &format!("instance.values.{}", field.field_id),
                "invalid cardinality for semantic field",
            ));
        }
        if let Some(index) = values
            .iter()
            .position(|value| !conforms(registry, field, value))
        {
            return Err(invalid(
                INSTANCE,
                &format!("instance.values.{}[{index}]", field.field_id),
                "invalid value or referenced term",
            ));
        }
    }
    if matched != instance.values.len() {
        return Err(invalid(
            INSTANCE,
            "instance.values",
            "unknown field on a closed semantic shape",
        ));
    }
    Ok(())
}

pub fn validate_ontology_instance_in_registry(
    payloads: &[JsonValue],
    instance: &JsonValue,
) -> Checked<()> {
    let packs = checked_packs(payloads)?;
    let registry = Registry::build(&packs)?;
    let value =
        serde_json::to_value(instance).map_err(|e| invalid(INSTANCE, "instance", e.to_string()))?;
    let instance = serde_path_to_error::deserialize(value).map_err(|e| {
        invalid(
            INSTANCE,
            &format!("instance.{}", e.path()),
            e.inner().to_string(),
        )
    })?;
    validate(&registry, &instance)
}

pub fn validate_ontology_instance(payload: &JsonValue, instance: &JsonValue) -> Checked<()> {
    validate_ontology_instance_in_registry(std::slice::from_ref(payload), instance)
}
