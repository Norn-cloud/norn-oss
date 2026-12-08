//! `createLinks` admission: each declared link binding needs a written
//! source, a unique source/link binding and an authorized target.

use std::collections::BTreeSet;

use norn_ir::{
    ActionCreateLink, ActionEffectProgram, ActionRoot, ArtifactEnvelope, Multiplicity, SliceKey,
    UpsertWriteMode, WriteChange,
};

use super::quantity_bindings::input_schema_field_is_string_array;
use super::{Model, codes, finding, input_schema_field_is_string};
use crate::Diagnostic;

type LinkBindingKey<'a> = (Option<&'a str>, Option<&'a str>, &'a str, Option<&'a str>);

struct CreateLinksContext<'a, 'b> {
    root: &'a ActionRoot,
    model: &'a Model<'b>,
    primary: Option<&'a ActionEffectProgram>,
    written_types: BTreeSet<&'a str>,
    created_types: BTreeSet<&'a str>,
    slice_prop_targets: BTreeSet<(&'a str, &'a str)>,
    slice_predicate_targets: BTreeSet<&'a str>,
}

impl CreateLinksContext<'_, '_> {
    fn is_transition(&self) -> bool {
        matches!(
            self.primary,
            Some(ActionEffectProgram::FireTransition { .. })
        )
    }

    fn composed(&self) -> bool {
        self.root.synchronous_rule.is_some() && self.is_transition()
    }

    fn legacy_create(&self) -> bool {
        matches!(
            self.primary,
            Some(ActionEffectProgram::UpsertInputObject {
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            })
        )
    }
}

pub(super) fn create_link_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    let ctx = CreateLinksContext {
        root,
        model,
        primary: root.effect_program.as_ref(),
        written_types: root
            .writes
            .iter()
            .filter(|w| matches!(w.change, WriteChange::Created | WriteChange::Modified))
            .map(|w| w.entity_kind.as_str())
            .collect(),
        created_types: root
            .writes
            .iter()
            .filter(|w| w.change == WriteChange::Created)
            .map(|w| w.entity_kind.as_str())
            .collect(),
        slice_prop_targets: root
            .slice
            .iter()
            .filter(|entry| !entry.optional)
            .filter_map(|entry| {
                if let SliceKey::Property { from, property } = &entry.key
                    && from == "input"
                {
                    Some((entry.object_type.as_str(), property.as_str()))
                } else {
                    None
                }
            })
            .collect(),
        slice_predicate_targets: root
            .slice
            .iter()
            .filter(|entry| !entry.optional && matches!(entry.key, SliceKey::Predicate { .. }))
            .map(|entry| entry.object_type.as_str())
            .collect(),
    };
    let mut findings = Vec::new();
    let mut seen = BTreeSet::new();
    for binding in &root.create_links {
        if let Some(diag) = validate_binding(&ctx, artifact, binding, &mut seen) {
            findings.push(diag);
        }
    }
    findings
}

fn target_access(
    ctx: &CreateLinksContext<'_, '_>,
    binding: &ActionCreateLink,
    has_many: bool,
    field: &str,
) -> (bool, bool) {
    let created_target = ctx.composed() && ctx.created_types.contains(binding.target_type.as_str());
    if has_many {
        let in_predicate_slice = ctx
            .slice_predicate_targets
            .contains(binding.target_type.as_str());
        (
            in_predicate_slice || created_target,
            input_schema_field_is_string_array(&ctx.root.input_schema, field),
        )
    } else {
        let in_slice = ctx
            .slice_prop_targets
            .contains(&(binding.target_type.as_str(), field))
            || ctx
                .slice_predicate_targets
                .contains(binding.target_type.as_str());
        let primary_target = ctx.composed()
            && ctx.primary.is_some_and(|program| {
                program.target().object_kind == binding.target_type
                    && program.target().object_id_field == field
            });
        (
            in_slice || created_target || primary_target,
            input_schema_field_is_string(&ctx.root.input_schema, field),
        )
    }
}

fn validate_binding<'a>(
    ctx: &CreateLinksContext<'a, '_>,
    artifact: &ArtifactEnvelope,
    binding: &'a ActionCreateLink,
    seen: &mut BTreeSet<LinkBindingKey<'a>>,
) -> Option<Diagnostic> {
    let transition_direct = ctx.is_transition() && binding.source.is_none();
    let source_kind = binding
        .source
        .as_ref()
        .map(|s| s.object_type.as_str())
        .or_else(|| ctx.primary.map(|p| p.target().object_kind));
    let source_written = binding.source.as_ref().is_none_or(|source| {
        ctx.composed()
            && input_schema_field_is_string(&ctx.root.input_schema, &source.id_field)
            && ctx.written_types.contains(source.object_type.as_str())
    });
    let effective_link = source_kind.and_then(|kind| ctx.model.effective_link(kind, &binding.link));
    let declared = effective_link.map(|link| link.target.as_str());
    let is_to_many = effective_link.is_some_and(|link| link.cardinality.to == Multiplicity::Many);
    let has_single = !binding.target_id_field.trim().is_empty();
    let has_many = binding
        .target_ids_field
        .as_deref()
        .is_some_and(|field| !field.trim().is_empty());
    let bad_target_fields = match &binding.target_ids_field {
        Some(ids) => has_single || ids.trim().is_empty(),
        None => !has_single,
    };
    let field = binding.input_field();
    let (target_authorized, field_typed) = target_access(ctx, binding, has_many, field);
    let identity = (
        source_kind,
        binding.source.as_ref().map(|s| s.id_field.as_str()),
        binding.link.as_str(),
        is_to_many.then_some(field),
    );
    let link = binding.link.as_str();
    let target = binding.target_type.as_str();
    let auth_msg = if has_many {
        format!(
            "target {target:?} of link {link:?} with targetIdsField {field:?} must be authorized by a required predicate slice on {target:?} or created by a synchronousRule in the same proposal"
        )
    } else {
        format!(
            "target {target:?} of link {link:?} must be read by a required slice entry keyed by input field {field:?} (add the slice entry `{{ name, type: {target:?}, key: {{ property: {{ from: \"input\", property: {field:?} }} }} }}`) or be created in the same proposal"
        )
    };
    let type_msg = if has_many {
        format!("target ids field {field:?} must be a string-array input")
    } else {
        format!("target id field {field:?} must be a string input")
    };
    let reasons = [
        (ctx.root.create_links.len() > 16, "an action declares at most 16 createLinks".to_owned()),
        (bad_target_fields, format!("link {link:?} must declare exactly one non-empty targetIdField or targetIdsField")),
        (has_many && !is_to_many, format!("targetIdsField on link {link:?} requires cardinality to: \"many\"")),
        (!seen.insert(identity), format!("link {link:?} is bound twice from the same source")),
        (!(ctx.legacy_create() || ctx.composed() || transition_direct), "createLinks needs a create_only upsert, a fire_transition, or a synchronousRule composed with a transition".to_owned()),
        (!source_written, format!("the source of link {link:?} is not a string input whose type the write set declares created or modified")),
        (!bad_target_fields && !target_authorized, auth_msg),
        (!bad_target_fields && !field_typed, type_msg),
        (declared.is_none_or(|declared| declared != binding.target_type), format!("{} declares no link {link:?} to {target:?}", source_kind.unwrap_or("the source"))),
    ];
    let unmet: Vec<String> = reasons
        .into_iter()
        .filter(|(unmet, _)| *unmet)
        .map(|(_, reason)| reason)
        .collect();
    (!unmet.is_empty()).then(|| {
        finding(
            codes::CREATE_LINK,
            format!(
                "createLinks requires a declared written source, unique source/link binding, and an authorized required slice target or a target created in the same proposal: {}",
                unmet.join("; ")
            ),
            artifact,
            "/payload/createLinks",
        )
    })
}
