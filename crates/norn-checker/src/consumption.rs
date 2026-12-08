//! Ring-0 substructural `affine` and `linear` Object/Interface consumption checks.
//!
//! Pure, deterministic analysis over a resolved artifact set and its installed base:
//!
//! 1. **Inheritance monotonicity (`consumption.inheritance.weakened`)**: a subtype
//!    or implementing type/interface may strengthen (`unrestricted < affine < linear`)
//!    but never weaken a supertype or implemented interface's consumption discipline.
//! 2. **Affine termination (`consumption.affine.missing_terminal`)**: every effective
//!    `affine` or `linear` Object must declare or inherit at least one lifecycle with
//!    at least one terminal state.
//! 3. **No terminal resurrection (`consumption.affine.terminal_resurrection`)**: no
//!    effective `affine` or `linear` Object lifecycle may declare an outgoing transition
//!    from a terminal state, and no action may fire a transition leaving a terminal state.
//! 4. **Consuming-action termination (`consumption.affine.non_terminal_consumption`)**:
//!    actions marked consuming (`uiEffects.irreversible`, `uiEffects.destructive`, or
//!    `writes` with `WriteChange::Deleted` on the target lineage) on an effective
//!    `affine` or `linear` Object must fire a lifecycle transition ending in a terminal
//!    state.
//! 5. **Linear non-stranding (`consumption.linear.stranded_state`)**: every reachable
//!    non-terminal state of every effective lifecycle on an effective `linear` Object
//!    must have a path to a terminal state, and when candidate actions or rules are
//!    present, a wired action, rule, or timer/event exit path to a terminal state.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactPayload, ConsumptionMode,
    DiagnosticRemediation, DiagnosticSeverity, EntityRoot, FactChangeOp, InterfaceDef, Lifecycle,
    ObjectTypeDef, ObjectTypeExtension, Property, PropertyId, PropertyType, PropertyTypeDef,
    ScopeRef, UpsertWriteMode, WriteChange, effective_lifecycles_with_interfaces,
};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::entity_scopes::scope_visible;
use crate::lifecycle_writes::{FactSchema, fact_decisions, rule_emitted_transitions};
use crate::{Diagnostic, DiagnosticCode, Span};

#[path = "consumption_v2.rs"]
pub mod v2;

/// Stable `consumption.*` (T3) diagnostic codes.
pub mod codes {
    /// A subtype or implementer declares a weaker consumption discipline than an ancestor.
    pub const INHERITANCE_WEAKENED: &str = "consumption.inheritance.weakened";
    /// An effective `affine` or `linear` object type has no lifecycle with a terminal state.
    pub const MISSING_TERMINAL: &str = "consumption.affine.missing_terminal";
    /// A consuming action on an effective `affine` or `linear` object type does not transition to a terminal state.
    pub const NON_TERMINAL_CONSUMPTION: &str = "consumption.affine.non_terminal_consumption";
    /// An effective `affine` or `linear` object type has a transition leaving a terminal state.
    pub const TERMINAL_RESURRECTION: &str = "consumption.affine.terminal_resurrection";
    /// An effective `linear` object type has a reachable non-terminal state with no terminal path or wired exit.
    pub const STRANDED_STATE: &str = "consumption.linear.stranded_state";
}

/// Indexed entity definitions for effective consumption and lifecycle queries.
pub struct ConsumptionIndex {
    objects: BTreeMap<String, ObjectTypeDef>,
    interfaces: BTreeMap<String, InterfaceDef>,
    extensions: Vec<(ScopeRef, ObjectTypeExtension)>,
    resolved_objects: BTreeMap<String, ObjectTypeDef>,
    resolved_interfaces: BTreeMap<String, InterfaceDef>,
    resolved_extensions: Vec<(ScopeRef, ObjectTypeExtension)>,
}

impl ConsumptionIndex {
    /// Build a deterministic lookup index over installed `base` and candidate `artifacts`.
    #[must_use]
    pub fn build(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Self {
        Self::from_artifacts(base.iter().chain(artifacts))
    }

    /// Build the effective consumption index from definitions in layer order.
    #[must_use]
    pub fn from_artifacts<'a>(pool: impl IntoIterator<Item = &'a ArtifactEnvelope>) -> Self {
        let mut objects = BTreeMap::new();
        let mut interfaces = BTreeMap::new();
        let mut extensions = Vec::new();
        let mut property_types = BTreeMap::new();
        for artifact in pool {
            if let Decoded::Root(root) = decode_v2(artifact) {
                match *root {
                    EntityRoot::V2(entity) => {
                        let name = entity.object_type.name.as_str().to_owned();
                        objects.insert(name, entity.object_type);
                    }
                    EntityRoot::V2Interface(iface) => {
                        let name = iface.interface.name.as_str().to_owned();
                        interfaces.insert(name, iface.interface);
                    }
                    EntityRoot::V2Extension(ext) => {
                        extensions.push((artifact.scope.clone(), ext.object_type_extension));
                    }
                    EntityRoot::V2PropertyTypes(catalog) => {
                        for def in catalog.property_types {
                            property_types.insert(def.name.as_str().to_owned(), def);
                        }
                    }
                    EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {}
                }
            }
        }
        let resolved_objects = objects
            .iter()
            .map(|(name, def)| {
                let mut cloned = def.clone();
                resolve_enum_refs_in_properties(&mut cloned.properties, &property_types);
                (name.clone(), cloned)
            })
            .collect();
        let resolved_interfaces = interfaces
            .iter()
            .map(|(name, def)| {
                let mut cloned = def.clone();
                for prop in &mut cloned.properties {
                    if let Some(resolved) =
                        resolve_enum_property_type(&prop.property_type, &property_types)
                    {
                        prop.property_type = resolved;
                    }
                }
                (name.clone(), cloned)
            })
            .collect();
        let resolved_extensions = extensions
            .iter()
            .map(|(scope, ext)| {
                let mut cloned = ext.clone();
                resolve_enum_refs_in_properties(&mut cloned.properties, &property_types);
                (scope.clone(), cloned)
            })
            .collect();
        Self {
            objects,
            interfaces,
            extensions,
            resolved_objects,
            resolved_interfaces,
            resolved_extensions,
        }
    }

    /// Look up an object type definition by qualified name.
    #[must_use]
    pub fn object(&self, name: &str) -> Option<&ObjectTypeDef> {
        self.objects.get(name)
    }

    /// Look up an interface definition by qualified name.
    #[must_use]
    pub fn interface(&self, name: &str) -> Option<&InterfaceDef> {
        self.interfaces.get(name)
    }

    /// Scoped object type extensions visible to `consumer_scope`.
    #[must_use]
    pub fn extensions_for_scope(&self, consumer_scope: &ScopeRef) -> Vec<&ObjectTypeExtension> {
        self.extensions
            .iter()
            .filter(|(scope, _)| scope_visible(consumer_scope, scope))
            .map(|(_, ext)| ext)
            .collect()
    }

    /// Strongest consumption discipline inherited by an interface from its transitive `extends` chain.
    #[must_use]
    pub fn inherited_interface_consumption(&self, name: &str) -> Option<(ConsumptionMode, String)> {
        let iface = self.interfaces.get(name)?;
        let mut queue: VecDeque<String> = iface
            .extends
            .iter()
            .map(|parent| parent.as_str().to_owned())
            .collect();
        let mut seen = BTreeSet::new();
        seen.insert(name.to_owned());
        let mut strongest: Option<(ConsumptionMode, String)> = None;
        while let Some(current) = queue.pop_front() {
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(def) = self.interfaces.get(&current) {
                update_strongest(&mut strongest, def.consumption, &current);
                for parent in &def.extends {
                    queue.push_back(parent.as_str().to_owned());
                }
            }
        }
        strongest
    }

    /// Strongest consumption discipline inherited by an object type from its supertypes and implemented interfaces.
    #[must_use]
    pub fn inherited_object_consumption(&self, name: &str) -> Option<(ConsumptionMode, String)> {
        let obj = self.objects.get(name)?;
        let mut strongest: Option<(ConsumptionMode, String)> = None;
        let mut obj_seen = BTreeSet::new();
        obj_seen.insert(name.to_owned());
        let mut iface_queue: VecDeque<String> = obj
            .implements
            .iter()
            .map(|iface| iface.as_str().to_owned())
            .collect();
        let mut parent_cursor = obj.extends.as_ref().map(|p| p.as_str().to_owned());
        while let Some(parent_name) = parent_cursor.take() {
            if !obj_seen.insert(parent_name.clone()) {
                break;
            }
            if let Some(parent_def) = self.objects.get(&parent_name) {
                update_strongest(&mut strongest, parent_def.consumption, &parent_name);
                for iface in &parent_def.implements {
                    iface_queue.push_back(iface.as_str().to_owned());
                }
                parent_cursor = parent_def.extends.as_ref().map(|p| p.as_str().to_owned());
            }
        }
        let mut iface_seen = BTreeSet::new();
        while let Some(iface_name) = iface_queue.pop_front() {
            if !iface_seen.insert(iface_name.clone()) {
                continue;
            }
            if let Some(iface_def) = self.interfaces.get(&iface_name) {
                update_strongest(&mut strongest, iface_def.consumption, &iface_name);
                for parent in &iface_def.extends {
                    iface_queue.push_back(parent.as_str().to_owned());
                }
            }
        }
        strongest
    }

    /// Effective consumption discipline of an interface (max of declared and inherited).
    #[must_use]
    pub fn effective_interface_consumption(&self, name: &str) -> ConsumptionMode {
        let declared = self
            .interfaces
            .get(name)
            .map_or(ConsumptionMode::Unrestricted, |def| def.consumption);
        let inherited = self
            .inherited_interface_consumption(name)
            .map_or(ConsumptionMode::Unrestricted, |(mode, _)| mode);
        declared.max(inherited)
    }

    /// Effective consumption discipline of an object type (max of declared and inherited).
    #[must_use]
    pub fn effective_object_consumption(&self, name: &str) -> ConsumptionMode {
        let declared = self
            .objects
            .get(name)
            .map_or(ConsumptionMode::Unrestricted, |def| def.consumption);
        let inherited = self
            .inherited_object_consumption(name)
            .map_or(ConsumptionMode::Unrestricted, |(mode, _)| mode);
        declared.max(inherited)
    }

    /// Transitive supertype names of `name` (including `name` itself).
    #[must_use]
    pub fn object_lineage_names(&self, name: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cursor = Some(name.to_owned());
        while let Some(current) = cursor.take() {
            if !seen.insert(current.clone()) {
                break;
            }
            names.push(current.clone());
            cursor = self
                .objects
                .get(&current)
                .and_then(|def| def.extends.as_ref())
                .map(|parent| parent.as_str().to_owned());
        }
        names
    }

    /// Effective lifecycles of `name` visible from `consumer_scope`, including
    /// supertype, interface, and scope-visible extension inheritance.
    #[must_use]
    pub fn effective_lifecycles(
        &self,
        name: &str,
        consumer_scope: &ScopeRef,
    ) -> BTreeMap<PropertyId, Lifecycle> {
        let ext_refs: Vec<&ObjectTypeExtension> = self
            .resolved_extensions
            .iter()
            .filter(|(scope, _)| scope_visible(consumer_scope, scope))
            .map(|(_, ext)| ext)
            .collect();
        effective_lifecycles_with_interfaces(
            &|key| self.resolved_objects.get(key),
            &|key| self.resolved_interfaces.get(key),
            &ext_refs,
            name,
        )
    }
}

fn resolve_enum_refs_in_properties(
    properties: &mut [Property],
    property_types: &BTreeMap<String, PropertyTypeDef>,
) {
    for property in properties {
        if let Some(resolved) = resolve_enum_property_type(&property.property_type, property_types)
        {
            property.property_type = resolved;
        }
    }
}

fn resolve_enum_property_type(
    prop_type: &PropertyType,
    property_types: &BTreeMap<String, PropertyTypeDef>,
) -> Option<PropertyType> {
    if !matches!(prop_type, PropertyType::Ref { .. }) {
        return None;
    }
    let mut current = prop_type;
    let mut seen = BTreeSet::new();
    while let PropertyType::Ref { name, .. } = current {
        if !seen.insert(name.as_str().to_owned()) {
            return None;
        }
        let def = property_types.get(name.as_str())?;
        current = &def.property_type;
    }
    matches!(current, PropertyType::Enum { .. }).then(|| current.clone())
}

fn update_strongest(
    slot: &mut Option<(ConsumptionMode, String)>,
    mode: ConsumptionMode,
    source: &str,
) {
    if mode.is_unrestricted() {
        return;
    }
    match slot {
        Some((current, _)) if *current >= mode => {}
        _ => *slot = Some((mode, source.to_owned())),
    }
}

struct WiredTransitions {
    has_candidate_behavior: bool,
    fired: BTreeSet<(String, String, String)>,
}

impl WiredTransitions {
    fn collect(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Self {
        let mut wired = Self {
            has_candidate_behavior: false,
            fired: BTreeSet::new(),
        };
        for artifact in artifacts {
            if matches!(
                artifact.payload,
                ArtifactPayload::Action(_) | ArtifactPayload::Rule(_)
            ) {
                wired.has_candidate_behavior = true;
                break;
            }
        }
        for artifact in base.iter().chain(artifacts) {
            if let ArtifactPayload::Action(payload) = &artifact.payload
                && let Ok(root) = serde_json::to_value(payload.to_json_value())
                    .and_then(serde_json::from_value::<ActionRoot>)
                && let Some(ActionEffectProgram::FireTransition {
                    object_kind,
                    lifecycle,
                    transition,
                    ..
                }) = root.effect_program
            {
                wired.fired.insert((
                    object_kind,
                    lifecycle.as_str().to_owned(),
                    transition.as_str().to_owned(),
                ));
            }
        }
        for (artifact, output) in fact_decisions(base.iter().chain(artifacts)) {
            if let Some(emitted) = rule_emitted_transitions(artifact) {
                for (type_name, lifecycle, transition) in emitted {
                    wired.fired.insert((type_name, lifecycle, transition));
                }
            } else if let Some(schema) = FactSchema::of(&output)
                && schema.ops().contains(&FactChangeOp::Transition)
            {
                for type_name in schema.values("objectType").unwrap_or_default() {
                    for lifecycle in schema.values("lifecycle").unwrap_or_default() {
                        for transition in schema.values("transition").unwrap_or_default() {
                            wired.fired.insert((
                                type_name.to_owned(),
                                lifecycle.to_owned(),
                                transition.to_owned(),
                            ));
                        }
                    }
                }
            }
        }
        wired
    }

    fn is_fired(
        &self,
        object_name: &str,
        lifecycle_property: &str,
        transition_id: &str,
        index: &ConsumptionIndex,
    ) -> bool {
        index
            .object_lineage_names(object_name)
            .into_iter()
            .any(|name| {
                self.fired.contains(&(
                    name,
                    lifecycle_property.to_owned(),
                    transition_id.to_owned(),
                ))
            })
    }
}

/// Check substructural `affine` and `linear` consumption discipline across a resolved set.
#[must_use]
pub fn check_consumption_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    if !base.iter().chain(artifacts).any(declares_consumption) {
        return Vec::new();
    }
    let index = ConsumptionIndex::build(artifacts, base);
    let wired = WiredTransitions::collect(artifacts, base);
    let mut findings = Vec::new();
    for artifact in artifacts {
        if let ArtifactPayload::Action(payload) = &artifact.payload {
            if let Ok(root) = serde_json::to_value(payload.to_json_value())
                .and_then(serde_json::from_value::<ActionRoot>)
            {
                check_action(artifact, &root, &index, &mut findings);
            }
            continue;
        }
        let Decoded::Root(root) = decode_v2(artifact) else {
            continue;
        };
        match *root {
            EntityRoot::V2Interface(iface_root) => {
                check_interface(artifact, &iface_root.interface, &index, &mut findings);
            }
            EntityRoot::V2(obj_root) => {
                check_object(
                    artifact,
                    &obj_root.object_type,
                    &index,
                    &wired,
                    &mut findings,
                );
            }
            EntityRoot::V2Extension(_)
            | EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Markings(_)
            | EntityRoot::V1(_) => {}
        }
    }
    findings
}

fn declares_consumption(artifact: &ArtifactEnvelope) -> bool {
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        return false;
    };
    [payload.object_type.as_value(), payload.interface.as_value()]
        .into_iter()
        .any(|field| {
            field
                .and_then(norn_ir::JsonValue::as_object)
                .is_some_and(|object| object.contains_key("consumption"))
        })
}

fn is_consuming_action(root: &ActionRoot, object_kind: &str, index: &ConsumptionIndex) -> bool {
    if root
        .ui_effects
        .as_ref()
        .is_some_and(|effects| effects.irreversible.is_irreversible() || effects.destructive)
    {
        return true;
    }
    let lineage: BTreeSet<String> = index
        .object_lineage_names(object_kind)
        .into_iter()
        .collect();
    root.writes.iter().any(|write| {
        write.change == WriteChange::Deleted && lineage.contains(write.entity_kind.as_str())
    })
}

fn check_action(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    index: &ConsumptionIndex,
    findings: &mut Vec<Diagnostic>,
) {
    match &root.effect_program {
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            ..
        }) => check_fire_transition_action(
            artifact,
            root,
            object_kind,
            lifecycle,
            transition,
            index,
            findings,
        ),
        Some(ActionEffectProgram::UpsertInputObject {
            object_kind,
            write_mode,
            ..
        }) => {
            let effective = index.effective_object_consumption(object_kind);
            if !effective.is_unrestricted()
                && *write_mode != UpsertWriteMode::CreateOnly
                && is_consuming_action(root, object_kind, index)
            {
                findings.push(finding(
                    codes::NON_TERMINAL_CONSUMPTION,
                    format!(
                        "consuming action {:?} on {:?} object type {:?} mutates or deletes the object without firing a terminal lifecycle transition",
                        root.action_id,
                        effective.as_str(),
                        object_kind,
                    ),
                    artifact,
                    "/payload/effectProgram",
                ));
            }
        }
        Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
            let effective = index.effective_object_consumption(object_kind);
            if !effective.is_unrestricted() && is_consuming_action(root, object_kind, index) {
                findings.push(finding(
                    codes::NON_TERMINAL_CONSUMPTION,
                    format!(
                        "consuming action {:?} on {:?} object type {:?} mutates or deletes the object without firing a terminal lifecycle transition",
                        root.action_id,
                        effective.as_str(),
                        object_kind,
                    ),
                    artifact,
                    "/payload/effectProgram",
                ));
            }
        }
        None => {
            let ui_consuming = root.ui_effects.as_ref().is_some_and(|effects| {
                effects.irreversible.is_irreversible() || effects.destructive
            });
            for (idx, write) in root.writes.iter().enumerate() {
                let consuming_write = write.change == WriteChange::Deleted
                    || (ui_consuming && write.change == WriteChange::Modified);
                if consuming_write {
                    let effective = index.effective_object_consumption(&write.entity_kind);
                    if !effective.is_unrestricted() {
                        findings.push(finding(
                            codes::NON_TERMINAL_CONSUMPTION,
                            format!(
                                "consuming action {:?} mutates or deletes {:?} object type {:?} without firing a terminal lifecycle transition",
                                root.action_id,
                                effective.as_str(),
                                write.entity_kind,
                            ),
                            artifact,
                            &format!("/payload/writes/{idx}"),
                        ));
                    }
                }
            }
        }
    }
}

fn check_fire_transition_action(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    object_kind: &str,
    lifecycle: &PropertyId,
    transition: &norn_ir::TransitionId,
    index: &ConsumptionIndex,
    findings: &mut Vec<Diagnostic>,
) {
    let effective = index.effective_object_consumption(object_kind);
    if effective.is_unrestricted() {
        return;
    }
    let lifecycles = index.effective_lifecycles(object_kind, &artifact.scope);
    let Some(lc) = lifecycles.get(lifecycle) else {
        return;
    };
    let Some(tr) = lc.transitions.iter().find(|cand| cand.id == *transition) else {
        return;
    };
    let terminals: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
    for from_state in &tr.from {
        if terminals.contains(from_state.as_str()) {
            findings.push(finding(
                codes::TERMINAL_RESURRECTION,
                format!(
                    "action {:?} on {:?} object type {:?} fires transition {:?} from terminal state {:?} in lifecycle {:?}",
                    root.action_id,
                    effective.as_str(),
                    object_kind,
                    transition.as_str(),
                    from_state,
                    lifecycle.as_str(),
                ),
                artifact,
                "/payload/effectProgram/transition",
            ));
        }
    }
    if is_consuming_action(root, object_kind, index) && !terminals.contains(tr.to.as_str()) {
        findings.push(finding(
            codes::NON_TERMINAL_CONSUMPTION,
            format!(
                "consuming action {:?} on {:?} object type {:?} fires transition {:?} to non-terminal state {:?} in lifecycle {:?}",
                root.action_id,
                effective.as_str(),
                object_kind,
                transition.as_str(),
                tr.to,
                lifecycle.as_str(),
            ),
            artifact,
            "/payload/effectProgram/transition",
        ));
    }
}

fn check_interface(
    artifact: &ArtifactEnvelope,
    iface: &InterfaceDef,
    index: &ConsumptionIndex,
    findings: &mut Vec<Diagnostic>,
) {
    let name = iface.name.as_str();
    if let Some((inherited, source)) = index.inherited_interface_consumption(name)
        && !iface.consumption.is_unrestricted()
        && iface.consumption < inherited
    {
        findings.push(finding(
            codes::INHERITANCE_WEAKENED,
            format!(
                "interface {name:?} declares consumption {:?}, which weakens inherited {:?} from {source:?}",
                iface.consumption.as_str(),
                inherited.as_str(),
            ),
            artifact,
            "/payload/interface/consumption",
        ));
    }
}

fn check_object(
    artifact: &ArtifactEnvelope,
    obj: &ObjectTypeDef,
    index: &ConsumptionIndex,
    wired: &WiredTransitions,
    findings: &mut Vec<Diagnostic>,
) {
    let name = obj.name.as_str();
    if let Some((inherited, source)) = index.inherited_object_consumption(name)
        && !obj.consumption.is_unrestricted()
        && obj.consumption < inherited
    {
        findings.push(finding(
            codes::INHERITANCE_WEAKENED,
            format!(
                "object type {name:?} declares consumption {:?}, which weakens inherited {:?} from {source:?}",
                obj.consumption.as_str(),
                inherited.as_str(),
            ),
            artifact,
            "/payload/objectType/consumption",
        ));
    }
    let effective = index.effective_object_consumption(name);
    if effective.is_unrestricted() {
        return;
    }
    let lifecycles = index.effective_lifecycles(name, &artifact.scope);
    if !lifecycles.values().any(|lc| !lc.terminal.is_empty()) {
        findings.push(finding(
            codes::MISSING_TERMINAL,
            format!(
                "object type {name:?} has effective consumption {:?} but declares or inherits no lifecycle with a terminal state",
                effective.as_str(),
            ),
            artifact,
            "/payload/objectType/lifecycles",
        ));
    }
    for (prop_id, lc) in &lifecycles {
        check_terminal_resurrection(artifact, obj, prop_id, lc, effective, findings);
        if effective == ConsumptionMode::Linear {
            check_linear_stranding(artifact, obj, prop_id, lc, index, wired, findings);
        }
    }
}

fn check_terminal_resurrection(
    artifact: &ArtifactEnvelope,
    obj: &ObjectTypeDef,
    prop_id: &PropertyId,
    lc: &Lifecycle,
    effective: ConsumptionMode,
    findings: &mut Vec<Diagnostic>,
) {
    let terminals: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
    if terminals.is_empty() {
        return;
    }
    let local_lc_index = obj
        .lifecycles
        .iter()
        .position(|candidate| &candidate.property == prop_id);
    for (tr_idx, tr) in lc.transitions.iter().enumerate() {
        for from_state in &tr.from {
            if terminals.contains(from_state.as_str()) {
                let pointer = local_lc_index.map_or_else(
                    || "/payload/objectType/lifecycles".to_owned(),
                    |idx| format!("/payload/objectType/lifecycles/{idx}/transitions/{tr_idx}"),
                );
                findings.push(finding(
                    codes::TERMINAL_RESURRECTION,
                    format!(
                        "{:?} object type {:?} lifecycle {:?} transition {:?} leaves terminal state {:?} (resurrecting a consumed instance)",
                        effective.as_str(),
                        obj.name.as_str(),
                        prop_id.as_str(),
                        tr.id.as_str(),
                        from_state,
                    ),
                    artifact,
                    &pointer,
                ));
            }
        }
    }
}

fn check_linear_stranding(
    artifact: &ArtifactEnvelope,
    obj: &ObjectTypeDef,
    prop_id: &PropertyId,
    lc: &Lifecycle,
    index: &ConsumptionIndex,
    wired: &WiredTransitions,
    findings: &mut Vec<Diagnostic>,
) {
    let terminals: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
    let reachable = reachable_states(lc);
    let can_terminate = reverse_reachable_states(lc, &terminals, |_| true);
    let can_terminate_wired = if wired.has_candidate_behavior {
        reverse_reachable_states(lc, &terminals, |tr| {
            tr.trigger.is_some()
                || wired.is_fired(obj.name.as_str(), prop_id.as_str(), tr.id.as_str(), index)
        })
    } else {
        BTreeSet::new()
    };
    let pointer = obj
        .lifecycles
        .iter()
        .position(|candidate| &candidate.property == prop_id)
        .map_or_else(
            || "/payload/objectType/lifecycles".to_owned(),
            |idx| format!("/payload/objectType/lifecycles/{idx}"),
        );
    for state in &reachable {
        if terminals.contains(state) {
            continue;
        }
        if !can_terminate.contains(state) {
            findings.push(finding(
                codes::STRANDED_STATE,
                format!(
                    "linear object type {:?} lifecycle {:?} has reachable non-terminal state {:?} with no path to any terminal state",
                    obj.name.as_str(),
                    prop_id.as_str(),
                    state,
                ),
                artifact,
                &pointer,
            ));
        } else if wired.has_candidate_behavior && !can_terminate_wired.contains(state) {
            findings.push(finding(
                codes::STRANDED_STATE,
                format!(
                    "linear object type {:?} lifecycle {:?} has reachable non-terminal state {:?} with no wired action, rule, or trigger exit path to a terminal state",
                    obj.name.as_str(),
                    prop_id.as_str(),
                    state,
                ),
                artifact,
                &pointer,
            ));
        }
    }
}

/// Reachable states of `lc` starting from `lc.initial`.
#[must_use]
pub fn reachable_states(lc: &Lifecycle) -> BTreeSet<&str> {
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut queue: VecDeque<&str> = VecDeque::new();
    for init in &lc.initial {
        if visited.insert(init.as_str()) {
            queue.push_back(init.as_str());
        }
    }
    while let Some(state) = queue.pop_front() {
        for tr in &lc.transitions {
            if tr.from.iter().any(|src| src.as_str() == state) && visited.insert(tr.to.as_str()) {
                queue.push_back(tr.to.as_str());
            }
        }
    }
    visited
}

fn reverse_reachable_states<'a>(
    lc: &'a Lifecycle,
    targets: &BTreeSet<&'a str>,
    allow: impl Fn(&'a norn_ir::Transition) -> bool,
) -> BTreeSet<&'a str> {
    let mut visited: BTreeSet<&'a str> = targets.iter().copied().collect();
    let mut queue: VecDeque<&'a str> = targets.iter().copied().collect();
    while let Some(target) = queue.pop_front() {
        for tr in &lc.transitions {
            if tr.to.as_str() == target && allow(tr) {
                for src in &tr.from {
                    if visited.insert(src.as_str()) {
                        queue.push_back(src.as_str());
                    }
                }
            }
        }
    }
    visited
}

fn finding(code: &str, message: String, artifact: &ArtifactEnvelope, pointer: &str) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}
