use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::AccessCondition;
use norn_ir::v2::core::CoreProgram;
use norn_ir::{
    ActionEffectProgram, ActionRoot, AggregateFunction, ArtifactEnvelope, MarkingId,
    UpsertWriteMode,
};

use super::analysis::{
    Dependencies, Labels, Markings, guards_labels, lattice, property_labels, slice_labels,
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
    rule.actions.iter().any(|c| c == action_id)
}

fn permitted_action_callers(
    action: &ActionRoot,
    clearance: &ClearanceIndex,
) -> Option<PermittedActionCallers> {
    let policy = clearance.action_policy(action.access.as_ref()?.artifact_id.as_str())?;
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
        let clauses: Vec<BTreeSet<String>> = rule
            .all_of
            .iter()
            .filter_map(|c| {
                if let AccessCondition::Role(r) = c {
                    Some(r.any_of.iter().cloned().collect())
                } else {
                    None
                }
            })
            .collect();
        if clauses.is_empty() {
            unrestricted = true;
        } else if let Some(rule_roles) = intersect_clauses(clauses) {
            roles.extend(rule_roles);
        }
    }
    (matched && (unrestricted || !roles.is_empty())).then_some(PermittedActionCallers {
        unrestricted,
        roles,
    })
}

struct CheckerTypes<'a> {
    catalog: &'a EffectiveCatalog,
    laws: &'a [String],
}

impl super::totality::DeriveTypes for CheckerTypes<'_> {
    fn variants(&self, declared: &str) -> Vec<&EffectiveObjectType> {
        self.catalog
            .target_types(declared)
            .and_then(|names| {
                names
                    .into_iter()
                    .map(|n| self.catalog.object_type_named(&n).and_then(Result::ok))
                    .collect()
            })
            .unwrap_or_default()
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
    let total = super::totality::pc_free_derives(action, &CheckerTypes { catalog, laws });
    for (index, step) in action.derive.iter().enumerate() {
        let node = format!("/payload/derive/{index}");
        analysis.expression(&step.expression, &node);
        analysis.inputs.insert(step.field.as_str(), node);
    }
    for index in 0..action.derive.len() {
        if !BTreeSet::contains(&total, &index) {
            analysis.flow.edge(&format!("/payload/derive/{index}"), PC);
        }
    }
    for condition in &action.preconditions {
        analysis.expression(condition, PC);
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
            pc_origins.iter().all(|id| {
                markings.contains_key(&MarkingId(id.clone()))
                    && if callers.unrestricted {
                        clearance.unconditional_reveals(id)
                    } else {
                        callers.roles.iter().all(|r| clearance.role_reveals(r, id))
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
    fn expression(&mut self, expr: &CoreProgram, node: &str) {
        if self.action.slice.is_empty()
            && self.action.aggregates.is_empty()
            && self.inputs.is_empty()
        {
            return;
        }
        self.flow
            .seed(node, slice_labels(expr, &self.action.slice, self.catalog));
        if !self.inputs.is_empty() {
            for path in norn_expr::program_read_paths(expr, "input") {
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
            let aliases: BTreeSet<String> = expr
                .params
                .iter()
                .map(|p| p.name.clone())
                .chain(expr.read_paths().into_iter().map(|p| p.alias))
                .collect();
            for (field, source) in &self.inputs {
                if BTreeSet::contains(&aliases, *field) {
                    self.flow.edge(source, node);
                }
            }
        }
        let agg_paths = norn_expr::program_read_paths(expr, "aggregates");
        if !agg_paths.is_empty() {
            let all_aggs = agg_paths.contains(&Vec::new());
            let names: BTreeSet<&str> = agg_paths
                .iter()
                .filter_map(|p| p.first().map(String::as_str))
                .collect();
            for agg in &self.action.aggregates {
                if !all_aggs && !BTreeSet::contains(&names, agg.name.as_str()) {
                    continue;
                }
                let mut labels = Labels::new();
                for name in self
                    .catalog
                    .target_types(agg.object_type.as_str())
                    .into_iter()
                    .flatten()
                {
                    let Some(Ok(object)) = self.catalog.object_type_named(&name) else {
                        continue;
                    };
                    labels.extend(object.markings.iter().cloned());
                    let sum_prop = match &agg.aggregate {
                        AggregateFunction::Sum { property } => Some(property),
                        AggregateFunction::Count {} => None,
                    };
                    for field in agg
                        .filter
                        .keys()
                        .chain(agg.window.iter().map(|w| &w.property))
                        .chain(sum_prop)
                    {
                        labels.extend(property_labels(object, Some(field.as_str())));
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
        let prop_label = |field: &str| {
            lattice(self.markings, property_labels(object, Some(field))).unwrap_or_default()
        };
        let occurrence =
            lattice(self.markings, object.markings.iter().cloned()).unwrap_or_default();
        match effect {
            ActionEffectProgram::UpsertInputObject { write_mode, .. } => {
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
                    let dest = if *field == target.object_id_field {
                        occurrence.clone()
                    } else if object.property(field).is_some() {
                        prop_label(field)
                    } else {
                        continue;
                    };
                    self.flow.sink(source.clone(), dest, "Action derivation");
                }
            }
            ActionEffectProgram::FireTransition {
                lifecycle,
                transition,
                set_fields,
                ..
            } => {
                let ptr = "/payload/effectProgram/transition";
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
                        .find(|s| s.id == *transition)
                {
                    self.flow.seed(PC, guards_labels(&step.guards, object));
                }
                self.flow.local_pc_edge(PC, ptr);
                self.flow.sink(
                    ptr.into(),
                    prop_label(lifecycle.as_str()),
                    "Lifecycle transition",
                );
                for (field, input) in set_fields {
                    let ptr = crate::Span::from_segments([
                        "payload",
                        "effectProgram",
                        "setFields",
                        field.as_str(),
                    ])
                    .pointer;
                    self.flow.local_pc_edge(PC, &ptr);
                    if let Some(source) = self.inputs.get(input.as_str()) {
                        self.flow.edge(source, &ptr);
                    }
                    self.flow
                        .sink(ptr, prop_label(field.as_str()), "Transition field write");
                }
            }
            ActionEffectProgram::MutateParentWithRows { .. } => {
                let ptr = "/payload/effectProgram";
                self.flow.local_pc_edge(PC, ptr);
                for source in self.inputs.values() {
                    self.flow.edge(source, ptr);
                }
                self.flow
                    .sink(ptr.into(), occurrence, "Parent and row mutation");
            }
        }
    }

    fn outbound_effects(&mut self) {
        for (index, cmd) in self.action.commands.iter().enumerate() {
            let ptr = format!("/payload/commands/{index}");
            for expr in cmd
                .name
                .iter()
                .chain(&cmd.expected_modified)
                .chain(cmd.fields.values())
                .chain(
                    cmd.child_merges
                        .iter()
                        .flat_map(|m| [&m.ownership_value, &m.rows]),
                )
            {
                self.expression(expr, &ptr);
            }
            self.public_sink(ptr, "Outbound action command");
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

    fn local_pc_sink(&mut self, pointer: String, desc: &'static str) {
        self.flow.local_pc_edge(PC, &pointer);
        self.flow
            .sink(pointer, ClassificationLabel::default(), desc);
    }

    fn public_sink(&mut self, pointer: String, desc: &'static str) {
        self.flow.pc_edge(PC, &pointer);
        self.flow
            .sink(pointer, ClassificationLabel::default(), desc);
    }
}

fn guards_classified_creation(
    mode: &UpsertWriteMode,
    action: &ActionRoot,
    object: &EffectiveObjectType,
    id_field: &str,
) -> bool {
    matches!(mode, UpsertWriteMode::CreateOnly)
        && (!action.create_links.is_empty()
            || (object
                .property(id_field)
                .is_some_and(|p| !p.protected() && !p.is_computed())
                && object
                    .keys
                    .iter()
                    .flat_map(|k| &k.components)
                    .any(|p| p.as_str() == id_field)
                && action
                    .quantity_effect
                    .as_ref()
                    .is_none_or(|e| e.balance_versions_field.as_deref() != Some(id_field))))
}
