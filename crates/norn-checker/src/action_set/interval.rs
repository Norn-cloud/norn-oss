use norn_ir::{
    ActionEffectProgram, ActionIntervalBound, ActionRoot, ArtifactEnvelope, PropertyType,
    UpsertWriteMode,
};

use super::{Model, codes, finding, input_schema_field_is_string, input_schema_field_required};
use crate::Diagnostic;
use crate::entity_instance::{EffectiveKind, EffectiveObjectType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeKind {
    Instant,
    Date,
}

pub(super) fn interval_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    let Some(interval) = &root.interval else {
        return Vec::new();
    };
    let program = root.effect_program.as_ref();
    let view =
        program.and_then(|program| model.effective_object_type_named(program.target().object_kind));
    let mut reasons = Vec::new();
    match program {
        None => reasons
            .push("an interval binding needs an effect program that writes the record".to_owned()),
        Some(ActionEffectProgram::MutateParentWithRows { .. }) => reasons.push(
            "an interval binding needs an upsert_input_object or fire_transition effect".to_owned(),
        ),
        Some(ActionEffectProgram::UpsertInputObject {
            write_mode: UpsertWriteMode::CreateOnly,
            ..
        }) => reasons
            .push("a create_only upsert cannot move an existing record's interval".to_owned()),
        Some(
            ActionEffectProgram::UpsertInputObject { .. }
            | ActionEffectProgram::FireTransition { .. },
        ) => {}
    }
    if interval.start.input == interval.end.input
        || interval.start.property == interval.end.property
    {
        reasons.push("start and end must bind distinct inputs and properties".to_owned());
    }
    let start = bound_kind(root, program, view, &interval.start);
    let end = bound_kind(root, program, view, &interval.end);
    match (start, end) {
        (Ok(start), Ok(end)) if start != end => reasons
            .push("start and end properties must both be timestamps or both be dates".to_owned()),
        (start, end) => {
            for (name, outcome) in [("start", start), ("end", end)] {
                if let Err(reason) = outcome {
                    reasons.push(format!("{name}: {reason}"));
                }
            }
        }
    }
    if reasons.is_empty() {
        return Vec::new();
    }
    vec![finding(
        codes::TARGET_NOT_WRITABLE,
        format!(
            "interval binding of action {:?} does not move the record it writes: {}",
            root.action_id,
            reasons.join("; ")
        ),
        artifact,
        "/payload/interval",
    )]
}

fn bound_kind(
    root: &ActionRoot,
    program: Option<&ActionEffectProgram>,
    view: Option<&EffectiveObjectType>,
    bound: &ActionIntervalBound,
) -> Result<TimeKind, String> {
    let input = bound.input.as_str();
    let property = bound.property.as_str();
    if !input_schema_field_is_string(&root.input_schema, input)
        || !input_schema_field_required(&root.input_schema, input)
    {
        return Err(format!("input {input:?} must be a required string input"));
    }
    if program.is_some_and(|program| program.target().object_id_field == input) {
        return Err(format!(
            "input {input:?} names the record, so it cannot carry an interval end"
        ));
    }
    if root.derive.iter().any(|step| step.field == input) {
        return Err(format!(
            "input {input:?} is derived by the server, so a caller cannot supply it"
        ));
    }
    let written = match program {
        Some(ActionEffectProgram::UpsertInputObject { .. }) => input == property,
        Some(ActionEffectProgram::FireTransition { set_fields, .. }) => {
            set_fields.get(&bound.property).map(String::as_str) == Some(input)
        }
        Some(ActionEffectProgram::MutateParentWithRows { .. }) | None => false,
    };
    if !written {
        return Err(format!(
            "the effect does not write property {property:?} from input {input:?}"
        ));
    }
    let Some(stored) = view.and_then(|view| view.property(property)) else {
        return Err(format!(
            "the written record declares no property {property:?}"
        ));
    };
    if stored.is_computed() || stored.protected() {
        return Err(format!("property {property:?} is not caller-writable"));
    }
    if matches!(
        stored.kind,
        EffectiveKind::Base(PropertyType::Timestamp { .. })
    ) {
        Ok(TimeKind::Instant)
    } else if matches!(stored.kind, EffectiveKind::Base(PropertyType::Date {})) {
        Ok(TimeKind::Date)
    } else {
        Err(format!(
            "property {property:?} must be a timestamp or a date"
        ))
    }
}
