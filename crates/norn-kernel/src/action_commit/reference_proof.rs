//! Static operand extraction and projected-read planning for
//! [`super::receipt::ActionReferenceReads`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, ObjectTypeName, RuntimeValue, SliceDeclaration, SliceKey};

use crate::cell_host::{CellCommit, CellHost, FactExpectation, FactKey, JsonObject};
use crate::decision_commit::TypeCatalog;

/// Whether `property` is a declared non-computed stored property on `declared`
/// and every concrete subtype that reaches it. Computed properties may depend
/// on unrelated classified fields and fail closed to whole-object lineage.
fn non_computed_property(
    catalog: &TypeCatalog<'_>,
    declared: &ObjectTypeName,
    property: &str,
) -> bool {
    let Some(base) = catalog.effective_type(declared) else {
        return false;
    };
    if base
        .property(property)
        .is_none_or(norn_checker::EffectiveProperty::is_computed)
    {
        return false;
    }
    catalog.object_type_names().iter().all(|ty| {
        !crate::governing_laws::reaches(catalog, ty, declared)
            || catalog
                .effective_type(ty)
                .and_then(|effective| effective.property(property))
                .is_some_and(|declared_prop| !declared_prop.is_computed())
    })
}

fn find_link_slice_entry<'a>(
    action: &'a ActionRoot,
    binding: &norn_ir::ActionCreateLink,
) -> Option<&'a SliceDeclaration> {
    action.slice.iter().find(|entry| {
        entry.object_type.as_str() == binding.target_type.as_str()
            && matches!(
                &entry.key,
                SliceKey::Property { from, property }
                    if from == "input"
                        && property.as_str() == binding.target_id_field.as_str()
            )
    })
}

/// Attribute any `LAW-LINK-1` forward-link properties that governing laws on
/// `target` will read through `action.create_links`, failing closed on inverse
/// link laws, whole-target reads, computed properties, or ambiguous bindings.
fn collect_create_law_property_reads<'a>(
    catalog: &TypeCatalog<'_>,
    action: &'a ActionRoot,
    target: &FactKey,
    alias_properties: &mut BTreeMap<&'a str, BTreeSet<String>>,
) -> Option<()> {
    if action
        .create_links
        .iter()
        .any(|binding| binding.source.is_some())
    {
        return None;
    }
    let index = crate::governing_laws::link_law_index(catalog).ok()?;
    if index
        .inverse
        .iter()
        .any(|(_, source, _)| crate::governing_laws::reaches(catalog, &target.object_type, source))
    {
        return None;
    }
    for artifact in catalog.governing_laws(&target.object_type).ok()? {
        let law = crate::governing_laws::decode(catalog, artifact).ok()?;
        let link_reads =
            crate::governing_laws::law_link_reads(catalog, &target.object_type, law).ok()?;
        if link_reads.is_empty() {
            continue;
        }
        let mut link_to_entry: BTreeMap<&str, &SliceDeclaration> = BTreeMap::new();
        for read in &link_reads {
            let crate::governing_laws::LinkRead::Forward(link_id) = read else {
                return None;
            };
            let mut matching = action
                .create_links
                .iter()
                .filter(|binding| binding.link == *link_id);
            let Some(binding) = matching.next() else {
                continue;
            };
            if matching.next().is_some() {
                return None;
            }
            let entry = find_link_slice_entry(action, binding)?;
            link_to_entry.insert(link_id.as_str(), entry);
        }
        if link_to_entry.is_empty() {
            continue;
        }
        for text in crate::governing_laws::law_expressions(law) {
            if norn_expr::expression_reads(text, "self").ok()?.whole_root {
                return None;
            }
            let elements = norn_expr::expression_element_paths(text, "self").ok()?;
            if elements.keys().any(|collection| {
                collection
                    .first()
                    .is_some_and(|head| link_to_entry.contains_key(head.as_str()))
            }) {
                return None;
            }
            for path in norn_expr::expression_read_paths(text, "self").ok()? {
                let head = path.first()?;
                let Some(entry) = link_to_entry.get(head.as_str()) else {
                    continue;
                };
                let [_, property] = path.as_slice() else {
                    return None;
                };
                if !non_computed_property(catalog, &entry.object_type, property) {
                    return None;
                }
                if let Some(properties) = alias_properties.get_mut(entry.name.as_str()) {
                    properties.insert(property.clone());
                }
            }
        }
    }
    Some(())
}

/// Exact stored operands for each input-keyed point slice. An omitted alias
/// retains full lineage. Predicate, link, parameter, and chained slices stay
/// on full lineage while allowing independent point slices to remain precise.
pub(super) fn action_alias_reads<'a>(
    catalog: &TypeCatalog<'_>,
    action: &'a ActionRoot,
) -> Option<BTreeMap<&'a str, BTreeSet<String>>> {
    let mut entries: BTreeMap<&str, &SliceDeclaration> = BTreeMap::new();
    let mut full_aliases: BTreeSet<&str> = BTreeSet::new();
    let mut alias_properties: BTreeMap<&'a str, BTreeSet<String>> = BTreeMap::new();
    let post_slice_fields: BTreeSet<&str> = norn_expr::schema::first_slice_derivation_index(action)
        .and_then(|split| action.derive.get(split..))
        .into_iter()
        .flatten()
        .map(|step| step.field.as_str())
        .collect();
    let has_str = |set: &BTreeSet<&str>, key: &str| set.contains(key);
    for entry in &action.slice {
        match &entry.key {
            SliceKey::Property { from, property } if from == "input" => {
                if has_str(&post_slice_fields, property.as_str())
                    || entries.insert(entry.name.as_str(), entry).is_some()
                    || has_str(&full_aliases, entry.name.as_str())
                {
                    return None;
                }
                alias_properties.insert(entry.name.as_str(), BTreeSet::new());
            }
            SliceKey::Property { from, property } => {
                if entries.contains_key(entry.name.as_str())
                    || !full_aliases.insert(entry.name.as_str())
                {
                    return None;
                }
                if let Some(parent) = entries.get(from.as_str()) {
                    if non_computed_property(catalog, &parent.object_type, property.as_str()) {
                        if let Some(props) = alias_properties.get_mut(from.as_str()) {
                            props.insert(property.as_str().to_owned());
                        }
                    } else {
                        alias_properties.remove(from.as_str());
                    }
                }
            }
            SliceKey::Predicate { .. } | SliceKey::Link { .. } => {
                if entries.contains_key(entry.name.as_str())
                    || !full_aliases.insert(entry.name.as_str())
                {
                    return None;
                }
            }
            SliceKey::Parameter { default_from, .. } => {
                if entries.contains_key(entry.name.as_str())
                    || !full_aliases.insert(entry.name.as_str())
                {
                    return None;
                }
                if let Some(default_name) = default_from.as_deref() {
                    alias_properties.remove(default_name);
                }
            }
            SliceKey::TriggerObject
            | SliceKey::TriggerBefore
            | SliceKey::TriggerAfter
            | SliceKey::TriggerChanges => return None,
        }
    }
    let command_expressions = action.commands.iter().flat_map(|command| {
        command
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
    });
    let expressions = action
        .preconditions
        .iter()
        .chain(action.derive.iter().map(|step| &step.expression))
        .chain(command_expressions);
    for expression in expressions {
        for path in
            norn_expr::expression_read_paths_with_closures(expression.as_str(), "slice").ok()?
        {
            let head = path.first()?;
            if has_str(&full_aliases, head.as_str()) {
                continue;
            }
            let entry = entries.get(head.as_str())?;
            if let Some(property) = path.get(1)
                && non_computed_property(catalog, &entry.object_type, property)
            {
                if let Some(properties) = alias_properties.get_mut(head.as_str()) {
                    properties.insert(property.clone());
                }
            } else {
                alias_properties.remove(head.as_str());
            }
        }
    }
    Some(alias_properties)
}

/// Exact non-computed slice property operands read by an action's expressions
/// and `LAW-LINK-1` governing laws, keyed by slice alias.
pub(super) fn action_slice_property_reads<'a>(
    catalog: &TypeCatalog<'_>,
    action: &'a ActionRoot,
    target: &FactKey,
) -> Option<BTreeMap<&'a str, BTreeSet<String>>> {
    let mut alias_properties = action_alias_reads(catalog, action)?;
    if !action.create_links.is_empty() {
        collect_create_law_property_reads(catalog, action, target, &mut alias_properties)?;
    }
    Some(alias_properties)
}

fn collect_quantity_effect_properties(
    action: &ActionRoot,
    effective: &norn_checker::entity_instance::EffectiveObjectType,
    properties: &mut BTreeSet<String>,
) {
    let Some(effect) = &action.quantity_effect else {
        return;
    };
    let mut record = |field: &str| {
        if effective.property(field).is_some() {
            properties.insert(field.to_owned());
        }
    };
    if let Some(field) = effect.balance_versions_field.as_deref() {
        record(field);
    }
    match &effect.operation {
        norn_ir::ActionQuantityOperation::Reserve {
            reservation_id_field,
            parameters,
            ..
        } => {
            record(reservation_id_field);
            for param in parameters.values() {
                record(&param.field);
            }
        }
        norn_ir::ActionQuantityOperation::Post {
            posting_id_field,
            parameters,
            ..
        } => {
            record(posting_id_field);
            for param in parameters.values() {
                record(&param.field);
            }
        }
        norn_ir::ActionQuantityOperation::PostReservation {
            reservation_id_field,
            posting_id_field,
        } => {
            record(reservation_id_field);
            record(posting_id_field);
        }
    }
}

fn collect_expression_target_properties(
    expression: &str,
    effective: &norn_checker::entity_instance::EffectiveObjectType,
    created_link_ids: &BTreeSet<&str>,
    allow_created_links: bool,
    expr_props: &mut BTreeSet<String>,
    touches_created_link: &mut bool,
) -> Option<()> {
    if norn_expr::expression_reads(expression, "self")
        .ok()?
        .whole_root
    {
        return None;
    }
    let is_created_link = |link: &str| created_link_ids.contains(link);
    for path in norn_expr::expression_read_paths(expression, "self").ok()? {
        if let [property] = path.as_slice() {
            effective.property(property)?;
            expr_props.insert(property.clone());
        } else if let [link, _] = path.as_slice()
            && allow_created_links
            && is_created_link(link.as_str())
        {
            *touches_created_link = true;
        } else {
            return None;
        }
    }
    Some(())
}

enum TargetModification<'a> {
    All,
    Transition(BTreeSet<&'a str>),
}

fn collect_target_law_properties(
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    target: &FactKey,
    effective: &norn_checker::entity_instance::EffectiveObjectType,
    modification: &TargetModification<'_>,
    properties: &mut BTreeSet<String>,
) -> Option<()> {
    let created_link_ids: BTreeSet<&str> = action
        .create_links
        .iter()
        .filter(|binding| binding.source.is_none())
        .map(|binding| binding.link.as_str())
        .collect();
    let mut record_if_relevant = |expr_props: BTreeSet<String>, touches_created_link: bool| {
        let relevant = match modification {
            TargetModification::All => true,
            TargetModification::Transition(modified) => {
                touches_created_link
                    || expr_props
                        .iter()
                        .any(|prop| modified.contains(prop.as_str()))
            }
        };
        if relevant {
            properties.extend(expr_props);
        }
    };
    for invariant in catalog.invariants(&target.object_type).ok()? {
        let mut expr_props = BTreeSet::new();
        let mut touches_created_link = false;
        collect_expression_target_properties(
            invariant.invariant.expression.as_str(),
            effective,
            &created_link_ids,
            false,
            &mut expr_props,
            &mut touches_created_link,
        )?;
        record_if_relevant(expr_props, touches_created_link);
    }
    for artifact in catalog.governing_laws(&target.object_type).ok()? {
        let law = crate::governing_laws::decode(catalog, artifact).ok()?;
        if !matches!(
            law.response,
            norn_ir::verification::LawResponse::Predicate { .. }
                | norn_ir::verification::LawResponse::Invariant { .. }
        ) {
            return None;
        }
        let link_reads =
            crate::governing_laws::law_link_reads(catalog, &target.object_type, law).ok()?;
        if !link_reads.iter().all(|read| {
            matches!(
                read,
                crate::governing_laws::LinkRead::Forward(id)
                    if created_link_ids.contains(id.as_str())
            )
        }) {
            return None;
        }
        let mut expr_props = BTreeSet::new();
        let mut touches_created_link = !link_reads.is_empty();
        for expression in crate::governing_laws::law_expressions(law) {
            collect_expression_target_properties(
                expression,
                effective,
                &created_link_ids,
                !link_reads.is_empty(),
                &mut expr_props,
                &mut touches_created_link,
            )?;
        }
        record_if_relevant(expr_props, touches_created_link);
    }
    Some(())
}

fn collect_effect_target_properties<'a>(
    catalog: &TypeCatalog<'_>,
    action: &'a ActionRoot,
    target: &FactKey,
    effective: &norn_checker::entity_instance::EffectiveObjectType,
    properties: &mut BTreeSet<String>,
) -> Option<TargetModification<'a>> {
    match action.effect_program.as_ref()? {
        norn_ir::ActionEffectProgram::UpsertInputObject {
            write_mode: norn_ir::UpsertWriteMode::Upsert | norn_ir::UpsertWriteMode::UpdateOnly,
            ..
        } => {
            for (property_id, _) in catalog.lifecycles(&target.object_type) {
                properties.insert(property_id.as_str().to_owned());
            }
            Some(TargetModification::All)
        }
        norn_ir::ActionEffectProgram::FireTransition {
            lifecycle,
            transition,
            set_fields,
            accept_receipt: None,
            ..
        } => {
            let mut modified = BTreeSet::new();
            modified.insert(lifecycle.as_str());
            for field in set_fields.keys() {
                modified.insert(field.as_str());
            }
            properties.insert(lifecycle.as_str().to_owned());
            for prop in &action.independent_of {
                properties.insert(prop.as_str().to_owned());
            }
            let machine = effective.lifecycle(lifecycle.as_str())?;
            let step = machine
                .lifecycle
                .transitions
                .iter()
                .find(|step| step.id == *transition)?;
            for guard in &step.guards {
                if norn_expr::expression_reads(guard.as_str(), "self")
                    .ok()?
                    .whole_root
                {
                    return None;
                }
                for path in norn_expr::expression_read_paths(guard.as_str(), "self").ok()? {
                    let [property] = path.as_slice() else {
                        return None;
                    };
                    effective.property(property)?;
                    properties.insert(property.clone());
                }
            }
            Some(TargetModification::Transition(modified))
        }
        norn_ir::ActionEffectProgram::UpsertInputObject {
            write_mode:
                norn_ir::UpsertWriteMode::CreateOnly | norn_ir::UpsertWriteMode::DraftOnly { .. },
            ..
        }
        | norn_ir::ActionEffectProgram::FireTransition {
            accept_receipt: Some(_),
            ..
        }
        | norn_ir::ActionEffectProgram::MutateParentWithRows { .. } => None,
    }
}

/// Stored target operands that determine mutation admission for an existing
/// `Upsert`, `UpdateOnly`, or `FireTransition` target. External dependencies
/// and computed values fail closed to whole-record lineage for the target.
pub(super) fn target_read_properties(
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    target: &FactKey,
    by_key: &BTreeMap<FactKey, Option<BTreeSet<String>>>,
) -> Option<Vec<String>> {
    if !catalog
        .ancestry(&target.object_type)
        .iter()
        .all(|ty| ty.accounting_leg.is_none())
    {
        return None;
    }
    let effective = catalog.effective_type(&target.object_type)?;
    let model = crate::CommitModel::new(catalog);
    let canonical = model.canonical(target);
    let mut properties = match by_key.get(&canonical) {
        Some(Some(props)) => props.clone(),
        Some(None) => return None,
        None => BTreeSet::new(),
    };
    collect_quantity_effect_properties(action, effective, &mut properties);
    let modification =
        collect_effect_target_properties(catalog, action, target, effective, &mut properties)?;
    let index = crate::governing_laws::shared_link_law_index(catalog).ok()?;
    if index
        .forward
        .iter()
        .any(|(_, _, ty)| crate::governing_laws::reaches(catalog, &target.object_type, ty))
        || index
            .inverse
            .iter()
            .any(|(_, ty, _)| crate::governing_laws::reaches(catalog, &target.object_type, ty))
        || effective
            .properties
            .iter()
            .any(norn_checker::EffectiveProperty::is_computed)
    {
        return None;
    }
    collect_target_law_properties(
        catalog,
        action,
        target,
        effective,
        &modification,
        &mut properties,
    )?;
    for property in &effective.properties {
        if !property.is_computed()
            && matches!(
                &property.kind,
                norn_checker::EffectiveKind::Base(
                    norn_ir::PropertyType::Date {} | norn_ir::PropertyType::Timestamp { .. }
                )
            )
        {
            properties.insert(property.id.as_str().to_owned());
        }
    }
    Some(properties.into_iter().collect())
}

/// Whether any object type in `catalog` declares classification markings (or
/// fails effective-view resolution, which fails closed).
pub(super) fn catalog_declares_markings(catalog: &TypeCatalog<'_>) -> bool {
    catalog.object_type_names().into_iter().any(|ty| {
        catalog.effective_type(&ty).is_none_or(|effective| {
            !effective.markings.is_empty()
                || effective
                    .properties
                    .iter()
                    .any(|prop| !prop.markings.is_empty())
        })
    })
}

fn collect_type_schema_markings(
    catalog: &TypeCatalog<'_>,
    object_type: &ObjectTypeName,
    markings: &mut BTreeSet<String>,
) {
    for ty in catalog.object_type_names() {
        if !crate::governing_laws::reaches(catalog, &ty, object_type) {
            continue;
        }
        let Some(effective) = catalog.effective_type(&ty) else {
            continue;
        };
        markings.extend(effective.markings.iter().map(|id| id.as_str().to_owned()));
        for prop in &effective.properties {
            markings.extend(prop.markings.iter().map(|id| id.as_str().to_owned()));
        }
    }
}

fn created_write_schema_markings<E, C, I>(
    catalog: &TypeCatalog<'_>,
    commit: &CellCommit<E, C, I>,
) -> BTreeSet<String> {
    let mut markings = BTreeSet::new();
    for write in &commit.writes {
        if write.expected.0 != 0 {
            continue;
        }
        let Some(effective) = catalog.effective_type(&write.key.object_type) else {
            continue;
        };
        markings.extend(effective.markings.iter().map(|id| id.as_str().to_owned()));
        if let crate::cell_host::FactMutation::Put { values } = &write.mutation {
            for prop in &effective.properties {
                if values
                    .get(prop.id.as_str())
                    .is_some_and(|val| !matches!(val, RuntimeValue::Null))
                {
                    markings.extend(prop.markings.iter().map(|id| id.as_str().to_owned()));
                }
            }
        }
    }
    markings
}

/// Collect the known classification markings that the verified caller holds
/// `norn.reveal` authority for on a governed action creating or modifying
/// links. On `CreateOnly` actions, only markings already declared on the
/// created object's schema (or non-null written properties) are eligible, so
/// unclassified creations under classified predicates still fail closed.
/// Never clears `norn.unknown-lineage` or actions without an `access` policy.
pub(super) fn cleared_link_markings_for_commit<H: CellHost + ?Sized, E, C, I>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    actor: &str,
    authorizer: &dyn super::types::ActionAuthorizer,
    commit: &CellCommit<E, C, I>,
) -> BTreeSet<String> {
    if commit.links.is_empty() || commit.consumes.is_some() || action.access.is_none() {
        return BTreeSet::new();
    }
    let mut candidates = BTreeSet::new();
    for read in &commit.reads {
        collect_type_schema_markings(catalog, &read.key.object_type, &mut candidates);
        if read.expected.0 != 0
            && let Ok(Some(marks)) = host.fact_property_markings(&read.key, read.expected, None)
        {
            candidates.extend(marks);
        }
    }
    for write in &commit.writes {
        collect_type_schema_markings(catalog, &write.key.object_type, &mut candidates);
        if write.expected.0 != 0
            && let Ok(Some(marks)) = host.fact_property_markings(&write.key, write.expected, None)
        {
            candidates.extend(marks);
        }
    }
    for link in &commit.links {
        for endpoint in [&link.key.source, &link.key.target] {
            collect_type_schema_markings(catalog, &endpoint.object_type, &mut candidates);
            if let Ok(Some(bounded)) = host.load_reference(endpoint, 65_536)
                && bounded.state.version.0 != 0
                && let Ok(Some(marks)) =
                    host.fact_property_markings(endpoint, bounded.state.version, Some(&[]))
            {
                candidates.extend(marks);
            }
        }
    }
    for read in &commit.link_reads {
        for target in &read.targets {
            match host.link_markings(&target.key) {
                Ok(crate::cell_host::LinkMarkingsLookup::Known(marks)) => {
                    candidates.extend(marks);
                }
                Ok(crate::cell_host::LinkMarkingsLookup::Unavailable) | Err(_) => {
                    if catalog_declares_markings(catalog) {
                        return BTreeSet::new();
                    }
                }
            }
        }
    }
    for read in &commit.predicate_reads {
        collect_type_schema_markings(catalog, &read.predicate.object_type, &mut candidates);
        for member in &read.members {
            if member.version.0 != 0
                && let Ok(Some(marks)) =
                    host.fact_property_markings(&member.key, member.version, None)
            {
                candidates.extend(marks);
            }
        }
    }
    let is_create_only = matches!(
        action.effect_program,
        Some(norn_ir::ActionEffectProgram::UpsertInputObject {
            write_mode: norn_ir::UpsertWriteMode::CreateOnly,
            ..
        })
    );
    candidates.remove("norn.unknown-lineage");
    let mut target_marks = if is_create_only {
        created_write_schema_markings(catalog, commit)
    } else {
        BTreeSet::new()
    };
    let ordered: Vec<String> = candidates.into_iter().collect();
    let (mut cand_bits, mut created_bits, mut clearance_bits) = (0_u64, 0_u64, 0_u64);
    let mut cleared = BTreeSet::new();
    for (idx, marking) in ordered.iter().enumerate() {
        let in_created = !is_create_only || target_marks.remove(marking);
        let actor_cleared = authorizer.reveals_marking(actor, marking);
        if let Some(bit) = u32::try_from(idx)
            .ok()
            .and_then(|shift| 1_u64.checked_shl(shift))
        {
            cand_bits |= bit;
            if in_created {
                created_bits |= bit;
            }
            if actor_cleared {
                clearance_bits |= bit;
            }
        } else if in_created && actor_cleared {
            cleared.insert(marking.clone());
        }
    }
    let kept_bits =
        super::ifc_core::create_only_cleared_markings(cand_bits, created_bits, clearance_bits);
    for (idx, marking) in ordered.into_iter().enumerate() {
        if let Some(bit) = u32::try_from(idx)
            .ok()
            .and_then(|shift| 1_u64.checked_shl(shift))
            && (kept_bits & bit) != 0_u64
        {
            cleared.insert(marking);
        }
    }
    cleared
}

/// Host read strategy for one action slice fact.
#[derive(Clone, Copy)]
pub(super) enum SliceReadMode<'a> {
    Full,
    Reference,
    Projected(&'a [String]),
}

impl SliceReadMode<'_> {
    pub(super) const fn is_full(self) -> bool {
        matches!(self, Self::Full)
    }

    pub(super) fn load<H: CellHost + ?Sized>(
        self,
        host: &H,
        requested: &FactKey,
        remaining_bytes: u64,
    ) -> Result<Option<crate::cell_host::BoundedFact>, H::Error> {
        match self {
            Self::Full => host.load_bounded(requested, remaining_bytes),
            Self::Reference => host.load_reference(requested, remaining_bytes),
            Self::Projected(properties) => {
                let prop_refs: Vec<&str> = properties.iter().map(String::as_str).collect();
                host.load_projected(requested, &prop_refs, remaining_bytes)
            }
        }
    }
}

/// Precomputed per-entry read plan for a proved reference or patch action.
/// `None` entries (such as predicate slices) stay on full bounded reads.
pub(super) struct SliceReadPlan(Option<Vec<Option<Vec<String>>>>);

impl SliceReadPlan {
    pub(super) fn mode_for(&self, index: usize) -> SliceReadMode<'_> {
        let Some(plan) = &self.0 else {
            return SliceReadMode::Full;
        };
        match plan.get(index) {
            Some(Some(props)) if props.is_empty() => SliceReadMode::Reference,
            Some(Some(props)) => SliceReadMode::Projected(props.as_slice()),
            Some(None) | None => SliceReadMode::Full,
        }
    }
}

/// Plan per-entry slice reads before loading any slice facts,
/// downgrading `reference_only` to `false` whenever any entry cannot be
/// projected safely without metering unread classified fields.
pub(super) fn prepare_slice_plan<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    effective_input: &JsonObject,
    reference_only: &mut bool,
) -> SliceReadPlan {
    if !*reference_only {
        return SliceReadPlan(None);
    }
    let planned = plan_projected_slice(host, catalog, action, effective_input);
    if planned.is_none() {
        *reference_only = false;
    }
    SliceReadPlan(planned)
}

/// Whether `ty` shares an inheritance family with any non-input-keyed slice
/// (predicate, link, parameter, chained property) or aggregate type declared
/// by `action` (so point reads of that type stay on full bounded reads and full
/// lineage, preventing projected-vs-full cache mismatch regardless of order).
pub(super) fn overlaps_full_slice_or_aggregate_type(
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    ty: &ObjectTypeName,
) -> bool {
    action
        .slice
        .iter()
        .filter(|entry| {
            !matches!(
                &entry.key,
                SliceKey::Property { from, .. } if from == "input"
            )
        })
        .map(|entry| &entry.object_type)
        .chain(action.aggregates.iter().map(|agg| &agg.object_type))
        .any(|full_ty| {
            crate::governing_laws::reaches(catalog, ty, full_ty)
                || crate::governing_laws::reaches(catalog, full_ty, ty)
        })
}

/// Merge aliases for the same fact. One opaque alias makes every read of that
/// fact full, so a projected snapshot cannot satisfy a later whole-row read.
fn canonical_slice_properties<'a>(
    catalog: &TypeCatalog<'_>,
    action: &'a ActionRoot,
    effective_input: &JsonObject,
    by_alias: &BTreeMap<&str, BTreeSet<String>>,
) -> Option<CanonicalSliceProperties<'a>> {
    let model = crate::CommitModel::new(catalog);
    let mut by_key: BTreeMap<FactKey, Option<BTreeSet<String>>> = BTreeMap::new();
    let mut entries = Vec::with_capacity(action.slice.len());
    for entry in &action.slice {
        match &entry.key {
            SliceKey::Property { from, property } if from == "input" => {
                if overlaps_full_slice_or_aggregate_type(catalog, action, &entry.object_type) {
                    entries.push(None);
                    continue;
                }
                let key = match effective_input.get(property.as_str()) {
                    None | Some(RuntimeValue::Null) if entry.optional => {
                        entries.push(None);
                        continue;
                    }
                    Some(RuntimeValue::String(value)) if !value.trim().is_empty() => value.as_str(),
                    None
                    | Some(
                        RuntimeValue::Null
                        | RuntimeValue::Bool(_)
                        | RuntimeValue::Number(_)
                        | RuntimeValue::String(_)
                        | RuntimeValue::Array(_)
                        | RuntimeValue::Object(_),
                    ) => return None,
                };
                let canonical = model.canonical(&FactKey::new(entry.object_type.as_str(), key));
                let merged = by_key
                    .entry(canonical.clone())
                    .or_insert_with(|| Some(BTreeSet::new()));
                match (merged.as_mut(), by_alias.get(entry.name.as_str())) {
                    (Some(merged), Some(props)) => merged.extend(props.iter().cloned()),
                    (_, None) => *merged = None,
                    (None, Some(_)) => {}
                }
                entries.push(Some((entry, canonical)));
            }
            SliceKey::Predicate { .. }
            | SliceKey::Link { .. }
            | SliceKey::Parameter { .. }
            | SliceKey::Property { .. } => {
                entries.push(None);
            }
            SliceKey::TriggerObject
            | SliceKey::TriggerBefore
            | SliceKey::TriggerAfter
            | SliceKey::TriggerChanges => return None,
        }
    }
    Some(CanonicalSliceProperties { by_key, entries })
}

struct CanonicalSliceProperties<'a> {
    by_key: BTreeMap<FactKey, Option<BTreeSet<String>>>,
    entries: Vec<Option<(&'a SliceDeclaration, FactKey)>>,
}

/// Confirm the host can project the operands used during slice evaluation.
fn plan_projected_slice<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    effective_input: &JsonObject,
) -> Option<Vec<Option<Vec<String>>>> {
    let by_alias = action_alias_reads(catalog, action)?;
    let CanonicalSliceProperties { by_key, entries } =
        canonical_slice_properties(catalog, action, effective_input, &by_alias)?;
    let mut per_entry = Vec::with_capacity(entries.len());
    for slot in entries {
        let Some((entry, canonical)) = slot else {
            per_entry.push(None);
            continue;
        };
        let Some(props) = by_key.get(&canonical)? else {
            per_entry.push(None);
            continue;
        };
        if !props
            .iter()
            .all(|prop| non_computed_property(catalog, &entry.object_type, prop))
        {
            return None;
        }
        let prop_list: Vec<String> = props.iter().cloned().collect();
        if !prop_list.is_empty() {
            let prop_refs: Vec<&str> = prop_list.iter().map(String::as_str).collect();
            if !host.supports_projected_read(&entry.object_type, &prop_refs) {
                return None;
            }
        }
        per_entry.push(Some(prop_list));
    }
    Some(per_entry)
}

pub(super) type ReferenceReadSplits = (Vec<FactExpectation>, Vec<(FactExpectation, Vec<String>)>);

/// Bind proved point-slice and existing-target operands to exact versions while
/// leaving opaque, link, parameter, or predicate reads on the host's ordinary
/// whole-row lineage path.
pub(super) fn build_reference_property_reads<E, C, I>(
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    commit: &CellCommit<E, C, I>,
    target: &FactKey,
    effective_input: &JsonObject,
    predicate_members: &BTreeSet<FactKey>,
) -> Option<ReferenceReadSplits> {
    let by_alias = action_slice_property_reads(catalog, action, target)?;
    let CanonicalSliceProperties { by_key, .. } =
        canonical_slice_properties(catalog, action, effective_input, &by_alias)?;
    let model = crate::CommitModel::new(catalog);
    let target_canonical = model.canonical(target);
    let mut references = Vec::new();
    let mut property_reads = Vec::new();
    let is_predicate_member = |key: &FactKey| predicate_members.contains(key);
    for read in &commit.reads {
        if read.expected.0 == 0 {
            continue;
        }
        let canonical = model.canonical(&read.key);
        if is_predicate_member(&canonical)
            || overlaps_full_slice_or_aggregate_type(catalog, action, &read.key.object_type)
        {
            continue;
        }
        if canonical == target_canonical {
            if let Some(props) = target_read_properties(catalog, action, target, &by_key) {
                if !props.is_empty() {
                    property_reads.push((read.clone(), props));
                }
                references.push(read.clone());
            }
            continue;
        }
        let Some(Some(properties)) = by_key.get(&canonical) else {
            continue;
        };
        if !properties.is_empty() {
            property_reads.push((read.clone(), properties.iter().cloned().collect()));
        }
        references.push(read.clone());
    }
    if let Some(write) = commit
        .writes
        .iter()
        .find(|write| write.expected.0 != 0 && write.key == *target)
        && !is_predicate_member(&target_canonical)
        && !overlaps_full_slice_or_aggregate_type(catalog, action, &write.key.object_type)
        && let Some(props) = target_read_properties(catalog, action, target, &by_key)
    {
        let reference = FactExpectation {
            key: write.key.clone(),
            expected: write.expected,
        };
        property_reads.push((reference.clone(), props));
        references.push(reference);
    }
    (!references.is_empty()).then_some((references, property_reads))
}
