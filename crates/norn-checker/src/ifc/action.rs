use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::AccessCondition;
use norn_ir::{
    ActionEffectProgram, ActionRoot, AggregateFunction, ArtifactEnvelope, MarkingId,
    UpsertWriteMode,
};

use super::analysis::{
    Dependencies, Labels, Markings, guards_labels, lattice, property_labels, slice_labels_except,
};
use super::{ClassificationLabel, ClearanceIndex, declassify, intersect_clauses};
use crate::Diagnostic;
use crate::entity_instance::{EffectiveCatalog, EffectiveObjectType};

const PC: &str = "action.pc";

struct PermittedActionCallers {
    unrestricted: bool,
    roles: BTreeSet<String>,
}

fn rule_permits_action(rule: &norn_ir::access::AccessRule, action_id: &str) -> bool {
    rule.actions.iter().any(|candidate| candidate == action_id)
}

fn permitted_action_callers(
    action: &ActionRoot,
    clearance: &ClearanceIndex,
) -> Option<PermittedActionCallers> {
    let access_ref = action.access.as_ref()?;
    let policy = clearance.action_policy(access_ref.artifact_id.as_str())?;
    if !policy.generic_rules.is_empty() {
        return None;
    }
    let mut matched = false;
    let mut unrestricted = false;
    let mut roles = BTreeSet::new();
    for rule in &policy.rules {
        if !rule_permits_action(rule, &action.action_id) {
            continue;
        }
        matched = true;
        let role_clauses: Vec<BTreeSet<String>> = rule
            .all_of
            .iter()
            .filter_map(|condition| match condition {
                AccessCondition::Role(required) => Some(required.any_of.iter().cloned().collect()),
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Marking(_)
                | AccessCondition::Entitlement(_) => None,
            })
            .collect();
        if role_clauses.is_empty() {
            unrestricted = true;
        } else if let Some(rule_roles) = intersect_clauses(role_clauses) {
            roles.extend(rule_roles);
        }
    }
    (matched && (unrestricted || !roles.is_empty())).then_some(PermittedActionCallers {
        unrestricted,
        roles,
    })
}

/// The checker's [`super::totality::DeriveTypes`]: a law governs a type
/// when its payload names the type, a supertype or an interface it
/// implements.
struct CheckerTypes<'a> {
    catalog: &'a EffectiveCatalog,
    laws: &'a [String],
}

impl super::totality::DeriveTypes for CheckerTypes<'_> {
    fn variants(&self, declared: &str) -> Vec<&EffectiveObjectType> {
        let Some(names) = self.catalog.target_types(declared) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for name in names {
            match self.catalog.object_type_named(&name) {
                Some(Ok(object)) => found.push(object),
                Some(Err(_)) | None => return Vec::new(),
            }
        }
        found
    }

    fn governed(&self, object: &EffectiveObjectType) -> bool {
        matches!(
            object.invariants,
            crate::entity_instance::InvariantPresence::Declared
        ) || self.laws.iter().any(|law| {
            object
                .lineage
                .iter()
                .map(norn_ir::ObjectTypeName::as_str)
                .chain(object.interfaces.iter().map(norn_ir::InterfaceName::as_str))
                .chain(std::iter::once(object.name.as_str()))
                .any(|name| law.contains(&format!("\"{name}\"")))
        })
    }
}

pub(super) fn check(
    artifact: &ArtifactEnvelope,
    action: &ActionRoot,
    (catalog, laws): (&EffectiveCatalog, &[String]),
    markings: &Markings,
    clearance: &ClearanceIndex,
) -> Vec<Diagnostic> {
    let declassifications = declassify::validate(artifact, action, markings);
    let mut analysis = ActionAnalysis {
        catalog,
        markings,
        action,
        flow: Dependencies::default(),
        inputs: BTreeMap::new(),
    };
    let total = super::totality::total_derives(action, &CheckerTypes { catalog, laws });
    for (index, step) in action.derive.iter().enumerate() {
        let node = format!("/payload/derive/{index}");
        analysis.expression(step.expression.as_str(), &node);
        analysis.inputs.insert(step.field.as_str(), node);
    }
    let all: BTreeSet<usize> = (0..action.derive.len()).collect();
    for index in all.difference(&total) {
        analysis.flow.edge(&format!("/payload/derive/{index}"), PC);
    }
    for condition in &action.preconditions {
        let presence = super::totality::presence_only_reads(condition.as_str());
        analysis.expression_except(condition.as_str(), PC, &presence);
    }
    analysis.local_effect();
    analysis.outbound_effects();
    let callers = permitted_action_callers(action, clearance);
    analysis.flow.findings_with_clearance(
        artifact,
        markings,
        declassifications,
        &|pc_origins: &BTreeSet<String>| {
            let Some(callers) = &callers else {
                return false;
            };
            pc_origins.iter().all(|marking_id| {
                markings.contains_key(&MarkingId(marking_id.clone()))
                    && if callers.unrestricted {
                        clearance.unconditional_reveals(marking_id)
                    } else {
                        callers
                            .roles
                            .iter()
                            .all(|role| clearance.role_reveals(role, marking_id))
                    }
            })
        },
    )
}

struct ActionAnalysis<'a> {
    catalog: &'a EffectiveCatalog,
    markings: &'a Markings,
    action: &'a ActionRoot,
    flow: Dependencies,
    inputs: BTreeMap<&'a str, String>,
}

impl ActionAnalysis<'_> {
    fn expression(&mut self, expression: &str, node: &str) {
        self.expression_except(expression, node, &BTreeSet::new());
    }

    fn expression_except(
        &mut self,
        expression: &str,
        node: &str,
        presence: &BTreeSet<(String, String)>,
    ) {
        if self.action.slice.is_empty()
            && self.action.aggregates.is_empty()
            && self.inputs.is_empty()
        {
            return;
        }
        self.flow.seed(
            node,
            slice_labels_except(
                expression,
                &self.action.slice,
                self.catalog,
                (presence, self.markings),
            ),
        );
        if let Ok(paths) = norn_expr::expression_read_paths(expression, "input") {
            for path in paths {
                if let Some(field) = path.first() {
                    if let Some(source) = self.inputs.get(field.as_str()) {
                        self.flow.edge(source, node);
                    }
                } else {
                    for source in self.inputs.values() {
                        self.flow.edge(source, node);
                    }
                }
            }
        }
        for (field, source) in &self.inputs {
            if norn_expr::expression_read_paths(expression, field)
                .is_ok_and(|paths| !paths.is_empty())
            {
                self.flow.edge(source, node);
            }
        }
        if let Ok(paths) = norn_expr::expression_read_paths(expression, "aggregates") {
            let mut matching: BTreeMap<_, _> = self
                .action
                .aggregates
                .iter()
                .map(|aggregate| (aggregate.name.as_str(), aggregate))
                .collect();
            if !paths.contains(&Vec::new()) {
                let names: std::collections::BTreeSet<_> = paths
                    .iter()
                    .filter_map(|path| path.first().map(String::as_str))
                    .collect();
                matching.retain(|name, _| names.contains(name));
            }
            for aggregate in matching.into_values() {
                let mut labels = Labels::new();
                for name in self
                    .catalog
                    .target_types(aggregate.object_type.as_str())
                    .into_iter()
                    .flatten()
                {
                    let Some(Ok(object)) = self.catalog.object_type_named(&name) else {
                        continue;
                    };
                    labels.extend(object.markings.iter().cloned());
                    for field in aggregate
                        .filter
                        .keys()
                        .chain(aggregate.window.iter().map(|window| &window.property))
                    {
                        labels.extend(property_labels(object, Some(field.as_str())));
                    }
                    if let AggregateFunction::Sum { property } = &aggregate.aggregate {
                        labels.extend(property_labels(object, Some(property.as_str())));
                    }
                }
                self.flow.seed(node, labels);
            }
        }
    }

    fn local_effect(&mut self) {
        let Some(effect) = &self.action.effect_program else {
            self.public_sink("/payload/preconditions".to_owned(), "Action result");
            return;
        };
        let target = effect.target();
        let Some(Ok(object)) = self.catalog.object_type_named(target.object_kind) else {
            return;
        };
        let property_label = |field: &str| {
            lattice(self.markings, property_labels(object, Some(field))).unwrap_or_default()
        };
        match effect {
            ActionEffectProgram::UpsertInputObject { write_mode, .. } => {
                let occurrence =
                    lattice(self.markings, object.markings.iter().cloned()).unwrap_or_default();
                if !guards_classified_creation(
                    write_mode,
                    self.action,
                    object,
                    target.object_id_field,
                ) {
                    self.flow.local_pc_edge(PC, "/payload/effectProgram");
                    self.flow.sink(
                        "/payload/effectProgram".into(),
                        occurrence.clone(),
                        "Action mutation",
                    );
                }
                for (field, source) in &self.inputs {
                    let destination = if *field == target.object_id_field {
                        occurrence.clone()
                    } else if object.property(field).is_some() {
                        property_label(field)
                    } else {
                        continue;
                    };
                    self.flow
                        .sink(source.clone(), destination, "Action derivation");
                }
            }
            ActionEffectProgram::FireTransition {
                lifecycle,
                transition,
                set_fields,
                ..
            } => {
                let pointer = "/payload/effectProgram/transition";
                self.flow
                    .seed(PC, property_labels(object, Some(lifecycle.as_str())));
                if let Some(source) = self.inputs.get(target.object_id_field) {
                    self.flow.edge(source, PC);
                }
                if let Some(machine) = object.lifecycle(lifecycle.as_str())
                    && let Some(step) = machine
                        .lifecycle
                        .transitions
                        .iter()
                        .find(|step| step.id == *transition)
                {
                    self.flow.seed(PC, guards_labels(&step.guards, object));
                }
                self.flow.local_pc_edge(PC, pointer);
                self.flow.sink(
                    pointer.into(),
                    property_label(lifecycle.as_str()),
                    "Lifecycle transition",
                );
                for (field, input) in set_fields {
                    let pointer = crate::Span::from_segments([
                        "payload",
                        "effectProgram",
                        "setFields",
                        field.as_str(),
                    ])
                    .pointer;
                    self.flow.local_pc_edge(PC, &pointer);
                    if let Some(source) = self.inputs.get(input.as_str()) {
                        self.flow.edge(source, &pointer);
                    }
                    self.flow.sink(
                        pointer,
                        property_label(field.as_str()),
                        "Transition field write",
                    );
                }
            }
            ActionEffectProgram::MutateParentWithRows { .. } => {
                let pointer = "/payload/effectProgram";
                let occurrence =
                    lattice(self.markings, object.markings.iter().cloned()).unwrap_or_default();
                self.flow.local_pc_edge(PC, pointer);
                for source in self.inputs.values() {
                    self.flow.edge(source, pointer);
                }
                self.flow
                    .sink(pointer.into(), occurrence, "Parent and row mutation");
            }
        }
    }

    fn outbound_effects(&mut self) {
        for (index, command) in self.action.commands.iter().enumerate() {
            let pointer = format!("/payload/commands/{index}");
            for expression in command
                .name
                .iter()
                .chain(command.expected_modified.iter())
                .chain(command.fields.values())
                .chain(
                    command
                        .child_merges
                        .iter()
                        .flat_map(|merge| [&merge.ownership_value, &merge.rows]),
                )
            {
                self.expression(expression.as_str(), &pointer);
            }
            self.public_sink(pointer, "Outbound action command");
        }
        if self.action.quantity_effect.is_some() {
            self.local_pc_sink("/payload/quantityEffect".into(), "Quantity effect");
        }
        if self.action.synchronous_rule.is_some() {
            self.public_sink(
                "/payload/synchronousRule".into(),
                "Synchronous rule invocation",
            );
        }
        if !self.action.create_links.is_empty()
            && !matches!(
                self.action.effect_program,
                Some(ActionEffectProgram::UpsertInputObject {
                    write_mode: UpsertWriteMode::CreateOnly,
                    ..
                })
            )
        {
            self.local_pc_sink("/payload/createLinks".into(), "Link mutation");
        }
    }

    fn local_pc_sink(&mut self, pointer: String, description: &'static str) {
        self.flow.local_pc_edge(PC, &pointer);
        self.flow
            .sink(pointer, ClassificationLabel::default(), description);
    }

    fn public_sink(&mut self, pointer: String, description: &'static str) {
        self.flow.pc_edge(PC, &pointer);
        self.flow
            .sink(pointer, ClassificationLabel::default(), description);
    }
}

/// A required link refuses classified influence atomically. A create with
/// a stored identity field also carries its input lineage on that field,
/// which the governed projection requires before disclosing the row.
fn guards_classified_creation(
    mode: &UpsertWriteMode,
    action: &ActionRoot,
    object: &EffectiveObjectType,
    id_field: &str,
) -> bool {
    if !matches!(mode, UpsertWriteMode::CreateOnly) {
        return false;
    }
    !action.create_links.is_empty()
        || (object
            .property(id_field)
            .is_some_and(|property| !property.protected() && !property.is_computed())
            && object
                .keys
                .iter()
                .flat_map(|key| &key.components)
                .any(|property| property.as_str() == id_field)
            && action
                .quantity_effect
                .as_ref()
                .is_none_or(|effect| effect.balance_versions_field.as_deref() != Some(id_field)))
}
