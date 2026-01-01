//! `createLinks` admission: each declared link binding needs a written
//! source, a unique source/link binding and an authorized target.

use std::collections::BTreeSet;

use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, SliceKey, UpsertWriteMode, WriteChange,
};

use super::{Model, codes, finding, input_schema_field_is_string};
use crate::Diagnostic;

pub(super) fn create_link_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let mut seen = BTreeSet::new();
    for binding in &root.create_links {
        let primary = root.effect_program.as_ref();
        let composed = root.synchronous_rule.is_some()
            && matches!(primary, Some(ActionEffectProgram::FireTransition { .. }));
        let source_kind = binding
            .source
            .as_ref()
            .map(|s| s.object_type.as_str())
            .or_else(|| primary.map(|p| p.target().object_kind));
        let source_written = binding.source.as_ref().is_none_or(|source| {
            composed
                && input_schema_field_is_string(&root.input_schema, &source.id_field)
                && root.writes.iter().any(|write| {
                    write.entity_kind == source.object_type
                        && matches!(write.change, WriteChange::Created | WriteChange::Modified)
                })
        });
        let legacy_create = matches!(
            primary,
            Some(ActionEffectProgram::UpsertInputObject {
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            })
        );
        let declared = source_kind.and_then(|kind| model.link_target(kind, &binding.link));
        let in_slice = root.slice.iter().any(|entry| entry.object_type.as_str() == binding.target_type && !entry.optional && matches!(&entry.key, SliceKey::Property { from, property } if from == "input" && property.as_str() == binding.target_id_field));
        let created_target = composed
            && root.writes.iter().any(|write| {
                write.entity_kind == binding.target_type && write.change == WriteChange::Created
            });
        let primary_target = composed
            && primary.is_some_and(|program| {
                program.target().object_kind == binding.target_type
                    && program.target().object_id_field == binding.target_id_field
            });
        let identity = (
            source_kind,
            binding.source.as_ref().map(|s| s.id_field.as_str()),
            binding.link.as_str(),
        );
        // Each unmet requirement is named, so the fix is the message.
        let link = binding.link.as_str();
        let target = binding.target_type.as_str();
        let field = binding.target_id_field.as_str();
        let reasons = [
            (root.create_links.len() > 16, "an action declares at most 16 createLinks".to_owned()),
            (!seen.insert(identity), format!("link {link:?} is bound twice from the same source")),
            (!(legacy_create || composed), "createLinks needs a create_only upsert, or a synchronousRule composed with a transition".to_owned()),
            (!source_written, format!("the source of link {link:?} is not a string input whose type the write set declares created or modified")),
            (!(in_slice || created_target || primary_target), format!("target {target:?} of link {link:?} must be read by a required slice entry keyed by input field {field:?} (add the slice entry `{{ name, type: {target:?}, key: {{ property: {{ from: \"input\", property: {field:?} }} }} }}`) or be created in the same proposal")),
            (!input_schema_field_is_string(&root.input_schema, field), format!("target id field {field:?} must be a string input")),
            (declared.is_none_or(|declared| declared != binding.target_type), format!("{} declares no link {link:?} to {target:?}", source_kind.unwrap_or("the source"))),
        ];
        let unmet: Vec<String> = reasons
            .into_iter()
            .filter(|(unmet, _)| *unmet)
            .map(|(_, reason)| reason)
            .collect();
        if !unmet.is_empty() {
            findings.push(finding(codes::CREATE_LINK, format!("createLinks requires a declared written source, unique source/link binding, and an authorized required slice target or a target created in the same proposal: {}", unmet.join("; ")), artifact, "/payload/createLinks"));
        }
    }
    findings
}
