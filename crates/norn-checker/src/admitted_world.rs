use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use norn_core::{CoreEnv, admit_core};
use norn_ir::Keyed as _;
use norn_ir::access::{AccessCondition, AccessIr, PolicyRoot, PrincipalAttributeSource};
use norn_ir::entity_v2::link::LinkId;
use norn_ir::entity_v2::object::{ObjectTypeName, OwnedChildCollection, PropertyId};
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::label::{ConfidentialOutcome, ConfidentialOutcomeParse};
use norn_ir::v2::view::{SortDirection, ViewIrV2, ViewPath, ViewValue};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, EffectiveMarkingMode, EntityRoot, InterfaceDef, MarkingId,
    MarkingIr, ObjectTypeDef, ObjectTypeExtension, PropertyType, PropertyTypeDef,
    ResourceLimitProfile, SliceDeclaration,
};
use serde_json::{Value, json};

use crate::Diagnostic;
use crate::admitted_world_core::{
    effective_marking_closure, plan_order_keys, validate_grouped_reads, validate_zero_hops,
};
use crate::carried_markings::MarkingContracts;
use crate::entity_artifacts::EntityArtifactSetContext;
use crate::entity_instance::{EffectiveLink, EffectiveObjectType};
use crate::entity_model::{
    EntityContext, EntityModel, effective_object_types, effective_object_types_as_saved,
};
use crate::ifc::v2::admission::ProgramFacts;
use crate::receipt::{
    CheckReceipt, CheckedArtifactSet, ReceiptError, ReceiptSources, ReceiptVersion,
    check_artifact_set_for_install, hash_serde_json,
};

const EXTENSION_SLOT: &str = "norn.v2/1.0.0";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AdmittedWorldKey {
    artifact_set_sha256: String,
    checker_version: String,
    expr_profile: String,
    identifier_profile: String,
    limit_profile_digest: String,
    registry_digest: String,
    tenant_digest: String,
    effective_marking_mode: EffectiveMarkingMode,
}

impl AdmittedWorldKey {
    #[must_use]
    pub fn artifact_set_sha256(&self) -> &str {
        &self.artifact_set_sha256
    }

    #[must_use]
    pub fn checker_version(&self) -> &str {
        &self.checker_version
    }

    #[must_use]
    pub fn expr_profile(&self) -> &str {
        &self.expr_profile
    }

    #[must_use]
    pub fn identifier_profile(&self) -> &str {
        &self.identifier_profile
    }

    #[must_use]
    pub fn limit_profile_digest(&self) -> &str {
        &self.limit_profile_digest
    }

    #[must_use]
    pub fn registry_digest(&self) -> &str {
        &self.registry_digest
    }

    #[must_use]
    pub fn tenant_digest(&self) -> &str {
        &self.tenant_digest
    }

    #[must_use]
    pub const fn effective_marking_mode(&self) -> EffectiveMarkingMode {
        self.effective_marking_mode
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObservationIngress {
    CommandOnly,
    AllowsObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ViewIfcTier {
    Unmarked,
    MarkedRevealed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveObjectMarkings {
    object_markings: Vec<MarkingId>,
    property_markings: BTreeMap<PropertyId, Vec<MarkingId>>,
}

impl EffectiveObjectMarkings {
    #[must_use]
    pub fn object_markings(&self) -> &[MarkingId] {
        &self.object_markings
    }

    #[must_use]
    pub fn property_markings(&self) -> &BTreeMap<PropertyId, Vec<MarkingId>> {
        &self.property_markings
    }

    #[must_use]
    pub fn markings_for_property(&self, property: &PropertyId) -> &[MarkingId] {
        self.property_markings
            .get(property)
            .map_or(&[], Vec::as_slice)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakerBinding {
    binding: String,
    property: PropertyId,
}

impl MakerBinding {
    #[must_use]
    pub fn binding(&self) -> &str {
        &self.binding
    }

    #[must_use]
    pub const fn property(&self) -> &PropertyId {
        &self.property
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedActionRule {
    rule_id: String,
    facts: ProgramFacts,
    slice_aliases: Vec<SliceDeclaration>,
    param_names: Vec<String>,
    read_paths: Vec<ReadPath>,
}

impl AdmittedActionRule {
    #[must_use]
    pub fn rule_id(&self) -> &str {
        &self.rule_id
    }

    #[must_use]
    pub const fn facts(&self) -> &ProgramFacts {
        &self.facts
    }

    #[must_use]
    pub fn program(&self) -> &CoreProgram {
        self.facts.admitted().program()
    }

    #[must_use]
    pub fn slice_aliases(&self) -> &[SliceDeclaration] {
        &self.slice_aliases
    }

    #[must_use]
    pub fn param_names(&self) -> &[String] {
        &self.param_names
    }

    #[must_use]
    pub fn read_paths(&self) -> &[ReadPath] {
        &self.read_paths
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedAction {
    action_id: String,
    rules: Vec<AdmittedActionRule>,
    confidential_outcome: Option<ConfidentialOutcome>,
    maker_bindings: Vec<MakerBinding>,
}

impl AdmittedAction {
    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    #[must_use]
    pub fn rules(&self) -> &[AdmittedActionRule] {
        &self.rules
    }

    #[must_use]
    pub const fn confidential_outcome(&self) -> Option<&ConfidentialOutcome> {
        self.confidential_outcome.as_ref()
    }

    #[must_use]
    pub fn maker_bindings(&self) -> &[MakerBinding] {
        &self.maker_bindings
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipContract {
    collections_by_parent: BTreeMap<ObjectTypeName, Vec<OwnedChildCollection>>,
    owned_child_types: BTreeSet<ObjectTypeName>,
    owning_links: BTreeSet<(ObjectTypeName, LinkId)>,
}

impl OwnershipContract {
    #[must_use]
    pub fn collections_by_parent(&self) -> &BTreeMap<ObjectTypeName, Vec<OwnedChildCollection>> {
        &self.collections_by_parent
    }

    #[must_use]
    pub fn owned_child_types(&self) -> &BTreeSet<ObjectTypeName> {
        &self.owned_child_types
    }

    #[must_use]
    pub fn owning_links(&self) -> &BTreeSet<(ObjectTypeName, LinkId)> {
        &self.owning_links
    }

    #[must_use]
    pub fn is_owned_child_type(&self, object_type: &ObjectTypeName) -> bool {
        self.owned_child_types.contains(object_type)
    }

    #[must_use]
    pub fn is_owning_link(&self, parent: &ObjectTypeName, link_id: &LinkId) -> bool {
        self.owning_links
            .contains(&(parent.clone(), link_id.clone()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewPlanError {
    HopUnsupported(ViewPath),
    DeclaredJoinUnsupported(Vec<LinkId>),
    UnknownOrderColumn { column: String },
    UngroupedColumn { column: String },
    ReadsOutsideRow(String),
    CoreAdmit(String),
}

impl fmt::Display for ViewPlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HopUnsupported(path) => {
                write!(
                    f,
                    "view path {}.{} traverses link hops not supported for execution",
                    path.hops
                        .iter()
                        .map(LinkId::as_str)
                        .collect::<Vec<_>>()
                        .join("."),
                    path.property.as_str()
                )
            }
            Self::DeclaredJoinUnsupported(hops) => {
                write!(
                    f,
                    "view join {} is not supported for execution",
                    hops.iter()
                        .map(LinkId::as_str)
                        .collect::<Vec<_>>()
                        .join(".")
                )
            }
            Self::UnknownOrderColumn { column } => {
                write!(f, "orderBy references undeclared output column {column}")
            }
            Self::UngroupedColumn { column } => {
                write!(f, "grouped view reads {column} outside groupBy")
            }
            Self::ReadsOutsideRow(detail) => write!(f, "view rule reads outside row: {detail}"),
            Self::CoreAdmit(detail) => write!(f, "view rule admission failed: {detail}"),
        }
    }
}

impl std::error::Error for ViewPlanError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedViewPlan {
    view: ViewIrV2,
    order_keys: Vec<(usize, SortDirection)>,
    is_grouped: bool,
    read_properties: Vec<PropertyId>,
}

impl AdmittedViewPlan {
    #[must_use]
    pub fn view_id(&self) -> &str {
        &self.view.view_id
    }

    #[must_use]
    pub const fn view(&self) -> &ViewIrV2 {
        &self.view
    }

    #[must_use]
    pub fn order_keys(&self) -> &[(usize, SortDirection)] {
        &self.order_keys
    }

    #[must_use]
    pub const fn is_grouped(&self) -> bool {
        self.is_grouped
    }

    #[must_use]
    pub fn read_properties(&self) -> &[PropertyId] {
        &self.read_properties
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewWithheldReason {
    UnsupportedExecution(ViewPlanError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithheldView {
    view_id: String,
    reason: ViewWithheldReason,
}

impl WithheldView {
    #[must_use]
    pub fn view_id(&self) -> &str {
        &self.view_id
    }

    #[must_use]
    pub const fn reason(&self) -> &ViewWithheldReason {
        &self.reason
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AdmittedWorldError {
    Receipt(ReceiptError),
    Denied(Box<CheckedArtifactSet>),
    EffectiveModel(String),
}

impl fmt::Display for AdmittedWorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Receipt(error) => write!(f, "{error}"),
            Self::Denied(checked) => write!(
                f,
                "artifact set admission refused ({} error diagnostics)",
                checked.receipt.diagnostics.errors
            ),
            Self::EffectiveModel(detail) => {
                write!(f, "failed to materialize effective world model: {detail}")
            }
        }
    }
}

impl std::error::Error for AdmittedWorldError {}

impl From<ReceiptError> for AdmittedWorldError {
    fn from(error: ReceiptError) -> Self {
        Self::Receipt(error)
    }
}

#[derive(Debug)]
struct AdmittedWorldInner {
    key: AdmittedWorldKey,
    receipt: CheckReceipt,
    effective_objects: BTreeMap<String, EffectiveObjectType>,
    effective_links: BTreeMap<String, Vec<EffectiveLink>>,
    markings: Vec<MarkingIr>,
    effective_type_markings: BTreeMap<String, EffectiveObjectMarkings>,
    actions: Vec<AdmittedAction>,
    action_index: BTreeMap<String, usize>,
    capabilities: Vec<String>,
    roles: Vec<String>,
    views: Vec<AdmittedViewPlan>,
    view_index: BTreeMap<String, usize>,
    view_ifc_tiers: BTreeMap<String, ViewIfcTier>,
    withheld_views: Vec<WithheldView>,
    observation_ingress: BTreeMap<String, ObservationIngress>,
    ownership: OwnershipContract,
}

#[doc = r"```compile_fail,E0451
use norn_checker::AdmittedWorld;
fn forge() -> AdmittedWorld {
    AdmittedWorld { inner: todo!() }
}
```"]
#[doc = r"```compile_fail,E0599
use norn_checker::AdmittedWorld;
let _ = AdmittedWorld::default();
```"]
#[doc = r#"```compile_fail,E0277
use norn_checker::AdmittedWorld;
let _: Result<AdmittedWorld, _> = serde_json::from_str("{}");
```"#]
#[derive(Debug, Clone)]
pub struct AdmittedWorld {
    inner: Arc<AdmittedWorldInner>,
}

const _: fn() = || {
    fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<AdmittedWorld>();
};

impl AdmittedWorld {
    #[must_use]
    pub fn key(&self) -> &AdmittedWorldKey {
        &self.inner.key
    }

    #[must_use]
    pub fn receipt(&self) -> &CheckReceipt {
        &self.inner.receipt
    }

    #[must_use]
    pub fn effective_marking_mode(&self) -> EffectiveMarkingMode {
        self.inner.key.effective_marking_mode
    }

    #[must_use]
    pub fn effective_objects(&self) -> &BTreeMap<String, EffectiveObjectType> {
        &self.inner.effective_objects
    }

    #[must_use]
    pub fn effective_links(&self) -> &BTreeMap<String, Vec<EffectiveLink>> {
        &self.inner.effective_links
    }

    #[must_use]
    pub fn markings(&self) -> &[MarkingIr] {
        &self.inner.markings
    }

    #[must_use]
    pub fn effective_type_markings(&self) -> &BTreeMap<String, EffectiveObjectMarkings> {
        &self.inner.effective_type_markings
    }

    #[must_use]
    pub fn actions(&self) -> &[AdmittedAction] {
        &self.inner.actions
    }

    #[must_use]
    pub fn action(&self, action_id: &str) -> Option<&AdmittedAction> {
        self.inner
            .action_index
            .get(action_id)
            .and_then(|&index| self.inner.actions.get(index))
    }

    #[must_use]
    pub fn capabilities(&self) -> &[String] {
        &self.inner.capabilities
    }

    #[must_use]
    pub fn roles(&self) -> &[String] {
        &self.inner.roles
    }

    #[must_use]
    pub fn views(&self) -> &[AdmittedViewPlan] {
        &self.inner.views
    }

    #[must_use]
    pub fn view(&self, view_id: &str) -> Option<&AdmittedViewPlan> {
        self.inner
            .view_index
            .get(view_id)
            .and_then(|&index| self.inner.views.get(index))
    }

    #[must_use]
    pub fn withheld_views(&self) -> &[WithheldView] {
        &self.inner.withheld_views
    }

    #[must_use]
    pub fn view_ifc_tier(&self, view_id: &str) -> Option<ViewIfcTier> {
        self.inner.view_ifc_tiers.get(view_id).copied()
    }

    #[must_use]
    pub fn observation_ingress(&self, object_type: &str) -> ObservationIngress {
        self.inner
            .observation_ingress
            .get(object_type)
            .copied()
            .unwrap_or(ObservationIngress::CommandOnly)
    }

    #[must_use]
    pub fn ownership(&self) -> &OwnershipContract {
        &self.inner.ownership
    }
}

const fn dir_to_u8(dir: SortDirection) -> u8 {
    match dir {
        SortDirection::Asc => 0,
        SortDirection::Desc => 1,
    }
}

const fn u8_to_dir(raw: u8) -> SortDirection {
    if raw == 0 {
        SortDirection::Asc
    } else {
        SortDirection::Desc
    }
}

fn view_is_grouped(view: &ViewIrV2) -> bool {
    !view.group_by.is_empty()
        || view
            .select
            .iter()
            .any(|column| matches!(column.value, ViewValue::Aggregate { .. }))
}

fn admit_view_rule_paths(rule: &RulePayloadV3) -> Result<Vec<ReadPath>, ViewPlanError> {
    let env = CoreEnv {
        aliases: rule
            .slice
            .iter()
            .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
            .keyed(),
        budget: norn_core::fuel::V2_VIEW_FUEL,
    };
    let core = admit_core(rule.program.clone(), &env)
        .map_err(|error| ViewPlanError::CoreAdmit(format!("{}: {error:?}", rule.rule_id)))?;
    let prefetch = &core.footprints().prefetch;
    if !prefetch.whole_aliases.is_empty() || !prefetch.link_hops.is_empty() {
        return Err(ViewPlanError::ReadsOutsideRow(rule.rule_id.clone()));
    }
    let mut paths = BTreeSet::new();
    for footprint in prefetch.by_source.values() {
        for path in footprint.reads.iter().chain(&footprint.exists) {
            paths.insert(path.clone());
        }
    }
    Ok(paths.into_iter().collect())
}

fn verify_view_hops(
    view: &ViewIrV2,
    rule_paths: &[ReadPath],
) -> Result<BTreeSet<PropertyId>, ViewPlanError> {
    let mut hop_counts = Vec::new();
    for join in &view.joins {
        hop_counts.push(join.hops.len());
    }
    let view_paths: Vec<ViewPath> = view.paths().into_iter().map(|(_, path)| path).collect();
    for path in &view_paths {
        hop_counts.push(path.hops.len());
    }
    for path in rule_paths {
        hop_counts.push(path.hops.len());
    }
    if !validate_zero_hops(&hop_counts) {
        if let Some(join) = view.joins.iter().find(|join| !join.hops.is_empty()) {
            return Err(ViewPlanError::DeclaredJoinUnsupported(join.hops.clone()));
        }
        if let Some(path) = view_paths.into_iter().find(|path| !path.hops.is_empty()) {
            return Err(ViewPlanError::HopUnsupported(path));
        }
        if let Some(path) = rule_paths.iter().find(|path| !path.hops.is_empty()) {
            return Err(ViewPlanError::HopUnsupported(ViewPath {
                hops: path.hops.clone(),
                property: path.property.clone(),
            }));
        }
        return Err(ViewPlanError::ReadsOutsideRow(view.view_id.clone()));
    }
    let mut read_properties = BTreeSet::new();
    for path in view_paths {
        read_properties.insert(path.property);
    }
    for path in rule_paths {
        read_properties.insert(path.property.clone());
    }
    Ok(read_properties)
}

fn verify_view_grouping(
    view: &ViewIrV2,
    computed_paths_by_col: &[(String, Vec<ReadPath>)],
) -> Result<(), ViewPlanError> {
    let mut prop_intern = BTreeMap::<String, u64>::new();
    let mut next_id = 1_u64;
    let mut group_ids = Vec::with_capacity(view.group_by.len());
    for prop in &view.group_by {
        let id = *prop_intern
            .entry(prop.as_str().to_owned())
            .or_insert_with(|| {
                let id = next_id;
                next_id = next_id.saturating_add(1);
                id
            });
        group_ids.push(id);
    }
    for column in &view.select {
        if let ViewValue::Field { path } = &column.value {
            let read_id = prop_intern
                .get(path.property.as_str())
                .copied()
                .unwrap_or(0);
            if !validate_grouped_reads(&group_ids, &[read_id]) {
                return Err(ViewPlanError::UngroupedColumn {
                    column: column.name.clone(),
                });
            }
        }
    }
    for (col_name, paths) in computed_paths_by_col {
        let read_ids: Vec<u64> = paths
            .iter()
            .map(|path| {
                prop_intern
                    .get(path.property.as_str())
                    .copied()
                    .unwrap_or(0)
            })
            .collect();
        if !validate_grouped_reads(&group_ids, &read_ids) {
            return Err(ViewPlanError::UngroupedColumn {
                column: col_name.clone(),
            });
        }
    }
    Ok(())
}

fn build_view_order_keys(view: &ViewIrV2) -> Result<Vec<(usize, SortDirection)>, ViewPlanError> {
    let mut col_intern = BTreeMap::<String, u64>::new();
    let mut next_col = 1_u64;
    let mut select_ids = Vec::with_capacity(view.select.len());
    for column in &view.select {
        let id = *col_intern.entry(column.name.clone()).or_insert_with(|| {
            let id = next_col;
            next_col = next_col.saturating_add(1);
            id
        });
        select_ids.push(id);
    }
    let mut order_cols = Vec::with_capacity(view.order_by.len());
    let mut order_dirs = Vec::with_capacity(view.order_by.len());
    for spec in &view.order_by {
        let id = col_intern.get(&spec.column).copied().unwrap_or(0);
        order_cols.push(id);
        order_dirs.push(dir_to_u8(spec.direction));
    }
    let planned = plan_order_keys(&select_ids, &order_cols, &order_dirs).ok_or_else(|| {
        let missing = view
            .order_by
            .iter()
            .find(|spec| !col_intern.contains_key(&spec.column))
            .map_or_else(String::new, |spec| spec.column.clone());
        ViewPlanError::UnknownOrderColumn { column: missing }
    })?;
    Ok(planned
        .into_iter()
        .map(|(index, dir)| (index, u8_to_dir(dir)))
        .collect())
}

pub fn admit_view_plan(view: &ViewIrV2) -> Result<AdmittedViewPlan, ViewPlanError> {
    let mut rule_paths = Vec::new();
    if let Some(filter) = &view.filter {
        rule_paths.extend(admit_view_rule_paths(filter)?);
    }
    let mut computed_paths_by_col: Vec<(String, Vec<ReadPath>)> = Vec::new();
    for column in &view.select {
        if let ViewValue::Computed { rule } = &column.value {
            let paths = admit_view_rule_paths(rule)?;
            rule_paths.extend(paths.iter().cloned());
            computed_paths_by_col.push((column.name.clone(), paths));
        }
    }
    let read_properties = verify_view_hops(view, &rule_paths)?;
    let is_grouped = view_is_grouped(view);
    if is_grouped {
        verify_view_grouping(view, &computed_paths_by_col)?;
    }
    let order_keys = build_view_order_keys(view)?;
    Ok(AdmittedViewPlan {
        view: view.clone(),
        order_keys,
        is_grouped,
        read_properties: read_properties.into_iter().collect(),
    })
}

pub fn admit_world(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    verified_active: Option<&ReceiptVersion>,
    mode: EffectiveMarkingMode,
) -> Result<AdmittedWorld, AdmittedWorldError> {
    let checked = check_artifact_set_for_install(artifacts, context, limits, verified_active)?;
    if !checked.receipt.admitted {
        return Err(AdmittedWorldError::Denied(Box::new(checked)));
    }
    materialize_world(artifacts, context, checked.receipt, mode)
}

pub fn admit_world_over_installed(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    verified_active: Option<&ReceiptVersion>,
    installed: &[Diagnostic],
    untouched: impl Fn(&str) -> bool,
    mode: EffectiveMarkingMode,
) -> Result<AdmittedWorld, AdmittedWorldError> {
    let checked = check_artifact_set_for_install(artifacts, context, limits, verified_active)?
        .over_installed(installed, untouched)?;
    if !checked.receipt.admitted {
        return Err(AdmittedWorldError::Denied(Box::new(checked)));
    }
    materialize_world(artifacts, context, checked.receipt, mode)
}

fn build_key(
    receipt: &CheckReceipt,
    context: &EntityArtifactSetContext<'_>,
    mode: EffectiveMarkingMode,
) -> Result<AdmittedWorldKey, AdmittedWorldError> {
    let registry_list: Vec<&str> = context
        .registry
        .iter()
        .map(norn_ir::PropertyTypeName::as_str)
        .collect();
    let registry_digest =
        hash_serde_json(&json!(registry_list)).map_err(ReceiptError::Canonical)?;
    let tenant_value = context.tenant.map_or(Value::Null, |tenant| {
        json!([tenant.tenant_id, tenant.namespace.as_str()])
    });
    let tenant_digest = hash_serde_json(&tenant_value).map_err(ReceiptError::Canonical)?;
    Ok(AdmittedWorldKey {
        artifact_set_sha256: receipt.artifact_set.sha256.clone(),
        checker_version: receipt.checker_version.clone(),
        expr_profile: receipt.expr_profile.clone(),
        identifier_profile: receipt.identifier_profile.clone(),
        limit_profile_digest: receipt.limit_profile.sha256.clone(),
        registry_digest,
        tenant_digest,
        effective_marking_mode: mode,
    })
}

#[derive(Default)]
pub struct DecodedEntityParts {
    pub interfaces: Vec<InterfaceDef>,
    pub object_types: Vec<ObjectTypeDef>,
    pub extensions: Vec<ObjectTypeExtension>,
    pub property_types: Vec<PropertyTypeDef>,
}

impl DecodedEntityParts {
    pub fn push(&mut self, root: EntityRoot) {
        match root {
            EntityRoot::V2(v2) => self.object_types.push(v2.object_type),
            EntityRoot::V2Interface(iface) => self.interfaces.push(iface.interface),
            EntityRoot::V2Extension(ext) => self.extensions.push(ext.object_type_extension),
            EntityRoot::V2PropertyTypes(catalog) => {
                self.property_types.extend(catalog.property_types);
            }
            EntityRoot::V2Markings(_) => {}
        }
    }
}

fn decode_entity_parts(
    all: &[&ArtifactEnvelope],
) -> Result<DecodedEntityParts, AdmittedWorldError> {
    let mut parts = DecodedEntityParts::default();
    for artifact in all {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let root = crate::ir_json::decode_entity_root_ir(artifact.payload.as_object_map())
            .map_err(|error| {
                AdmittedWorldError::EffectiveModel(format!(
                    "{}: failed to decode entity artifact: {error}",
                    artifact.artifact_id
                ))
            })?;
        parts.push(root);
    }
    Ok(parts)
}

#[derive(Default)]
struct MarkingInterner {
    by_id: BTreeMap<MarkingId, u64>,
    reverse: Vec<MarkingId>,
}

impl MarkingInterner {
    fn intern(&mut self, id: &MarkingId) -> u64 {
        if let Some(&idx) = self.by_id.get(id) {
            idx
        } else {
            let idx = u64::try_from(self.reverse.len()).unwrap_or(u64::MAX);
            self.reverse.push(id.clone());
            self.by_id.insert(id.clone(), idx);
            idx
        }
    }

    fn intern_all<'a>(&mut self, ids: impl IntoIterator<Item = &'a MarkingId>) -> Vec<u64> {
        ids.into_iter().map(|id| self.intern(id)).collect()
    }

    fn resolve(&self, ids: &[u64]) -> Vec<MarkingId> {
        let mut out: Vec<MarkingId> = ids
            .iter()
            .filter_map(|&idx| {
                usize::try_from(idx)
                    .ok()
                    .and_then(|i| self.reverse.get(i))
                    .cloned()
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

fn collect_shared_type_markings(
    ty: &PropertyType,
    shared_by_name: &BTreeMap<&str, &PropertyTypeDef>,
    out: &mut Vec<MarkingId>,
) {
    let mut seen = BTreeSet::new();
    let mut pending = vec![ty];
    while let Some(current) = pending.pop() {
        match current {
            PropertyType::Ref { name, .. } => {
                if seen.insert(name.as_str())
                    && let Some(def) = shared_by_name.get(name.as_str())
                {
                    out.extend(def.markings.iter().cloned());
                    pending.push(&def.property_type);
                }
            }
            PropertyType::Record { members } => {
                for member in members {
                    pending.push(&member.property_type);
                }
            }
            PropertyType::Text { .. }
            | PropertyType::Integer { .. }
            | PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean { .. }
            | PropertyType::Timestamp { .. }
            | PropertyType::Date { .. }
            | PropertyType::Duration { .. }
            | PropertyType::Enum { .. }
            | PropertyType::JsonExt { .. } => {}
        }
    }
}

struct MarkingSources<'a> {
    objects: BTreeMap<&'a str, &'a ObjectTypeDef>,
    interfaces: BTreeMap<&'a str, &'a InterfaceDef>,
    shared: BTreeMap<&'a str, &'a PropertyTypeDef>,
    extensions: BTreeMap<&'a str, Vec<&'a ObjectTypeExtension>>,
    carried: BTreeMap<String, crate::carried_markings::CarriedMarkings>,
    include_carried: bool,
}

fn effective_property_markings(
    name: &str,
    obj: &EffectiveObjectType,
    prop: &crate::EffectiveProperty,
    object_markings: &[MarkingId],
    sources: &MarkingSources<'_>,
    interner: &mut MarkingInterner,
) -> Vec<MarkingId> {
    let prop_id = &prop.id;
    if !sources.include_carried {
        let saved = interner.intern_all(object_markings.iter().chain(prop.markings.iter()));
        let closed = effective_marking_closure(&saved, &[], &[], &[], &[], false, &[]);
        return interner.resolve(&closed);
    }
    let direct_prop = interner.intern_all(
        object_markings.iter().chain(
            sources
                .objects
                .get(name)
                .into_iter()
                .flat_map(|def| def.properties.iter())
                .filter(|decl| decl.id == *prop_id)
                .flat_map(|decl| decl.markings.iter()),
        ),
    );
    let ancestor_prop = interner.intern_all(
        obj.lineage
            .iter()
            .filter(|anc| anc.as_str() != name)
            .filter_map(|anc| sources.objects.get(anc.as_str()))
            .flat_map(|def| def.properties.iter())
            .filter(|decl| decl.id == *prop_id)
            .flat_map(|decl| decl.markings.iter()),
    );
    let iface_prop = interner.intern_all(
        obj.interfaces
            .iter()
            .filter_map(|iface| sources.interfaces.get(iface.as_str()))
            .flat_map(|def| def.properties.iter())
            .filter(|decl| decl.id == *prop_id)
            .flat_map(|decl| decl.markings.iter()),
    );
    let mut shared_ids = Vec::new();
    for anc in &obj.lineage {
        if let Some(def) = sources.objects.get(anc.as_str()) {
            for decl in &def.properties {
                if decl.id == *prop_id {
                    collect_shared_type_markings(
                        &decl.property_type,
                        &sources.shared,
                        &mut shared_ids,
                    );
                }
            }
        }
        if let Some(exts) = sources.extensions.get(anc.as_str()) {
            for ext in exts {
                for decl in &ext.properties {
                    if decl.id == *prop_id {
                        collect_shared_type_markings(
                            &decl.property_type,
                            &sources.shared,
                            &mut shared_ids,
                        );
                    }
                }
            }
        }
    }
    let shared_prop = interner.intern_all(&shared_ids);
    let ext_prop = interner.intern_all(
        obj.lineage
            .iter()
            .filter_map(|anc| sources.extensions.get(anc.as_str()))
            .flat_map(|exts| exts.iter())
            .flat_map(|ext| ext.properties.iter())
            .filter(|decl| decl.id == *prop_id)
            .flat_map(|decl| decl.markings.iter()),
    );
    let carried_prop = interner.intern_all(
        sources
            .carried
            .get(name)
            .and_then(|entry| entry.properties.get(prop_id.as_str()))
            .into_iter()
            .flatten(),
    );
    let closed_prop_ids = effective_marking_closure(
        &direct_prop,
        &ancestor_prop,
        &iface_prop,
        &shared_prop,
        &ext_prop,
        sources.include_carried,
        &carried_prop,
    );
    interner.resolve(&closed_prop_ids)
}

fn build_effective_markings(
    effective_objects: &BTreeMap<String, EffectiveObjectType>,
    parts: &DecodedEntityParts,
    all: &[&ArtifactEnvelope],
    mode: EffectiveMarkingMode,
) -> Result<BTreeMap<String, EffectiveObjectMarkings>, AdmittedWorldError> {
    let carried = MarkingContracts::of_artifacts(all.iter().copied())
        .map_err(AdmittedWorldError::EffectiveModel)?
        .carried_by_each();
    let mut extensions: BTreeMap<&str, Vec<&ObjectTypeExtension>> = BTreeMap::new();
    for ext in &parts.extensions {
        extensions.entry(ext.target.as_str()).or_default().push(ext);
    }
    let sources = MarkingSources {
        objects: parts
            .object_types
            .iter()
            .map(|obj| (obj.name.as_str(), obj))
            .collect(),
        interfaces: parts
            .interfaces
            .iter()
            .map(|iface| (iface.name.as_str(), iface))
            .collect(),
        shared: parts
            .property_types
            .iter()
            .map(|def| (def.name.as_str(), def))
            .collect(),
        extensions,
        carried,
        include_carried: matches!(mode, EffectiveMarkingMode::Full),
    };

    let mut interner = MarkingInterner::default();
    let mut out = BTreeMap::new();

    for (name, obj) in effective_objects {
        let direct_obj = interner.intern_all(
            sources
                .objects
                .get(name.as_str())
                .into_iter()
                .flat_map(|def| def.markings.iter()),
        );
        let ancestor_obj = interner.intern_all(
            obj.lineage
                .iter()
                .filter(|anc| anc.as_str() != name.as_str())
                .filter_map(|anc| sources.objects.get(anc.as_str()))
                .flat_map(|def| def.markings.iter()),
        );
        let iface_obj = if sources.include_carried {
            interner.intern_all(
                obj.interfaces
                    .iter()
                    .filter_map(|iface| sources.interfaces.get(iface.as_str()))
                    .flat_map(|def| def.markings.iter()),
            )
        } else {
            Vec::new()
        };
        let carried_obj = interner.intern_all(
            sources
                .carried
                .get(name)
                .into_iter()
                .flat_map(|entry| entry.whole.iter()),
        );
        let closed_obj_ids = effective_marking_closure(
            &direct_obj,
            &ancestor_obj,
            &iface_obj,
            &[],
            &[],
            sources.include_carried,
            &carried_obj,
        );
        let object_markings = interner.resolve(&closed_obj_ids);
        let mut property_markings = BTreeMap::new();
        for prop in &obj.properties {
            let resolved = effective_property_markings(
                name,
                obj,
                prop,
                &object_markings,
                &sources,
                &mut interner,
            );
            property_markings.insert(prop.id.clone(), resolved);
        }
        out.insert(
            name.clone(),
            EffectiveObjectMarkings {
                object_markings,
                property_markings,
            },
        );
    }
    Ok(out)
}

fn collect_capabilities_and_roles(
    all: &[&ArtifactEnvelope],
) -> Result<(Vec<String>, Vec<String>), AdmittedWorldError> {
    let mut capabilities = BTreeSet::new();
    let mut roles = BTreeSet::new();
    for artifact in all {
        if artifact.kind() != ArtifactKind::Policy {
            continue;
        }
        let policy = crate::ir_json::decode_policy_root_ir(artifact.payload.as_object_map())
            .map_err(|error| {
                AdmittedWorldError::EffectiveModel(format!(
                    "{}: failed to decode policy artifact: {error}",
                    artifact.artifact_id
                ))
            })?;
        if let PolicyRoot::Access(access) = policy {
            collect_access_identifiers(&access, &mut capabilities, &mut roles);
        }
    }
    Ok((
        capabilities.into_iter().collect(),
        roles.into_iter().collect(),
    ))
}

fn collect_access_identifiers(
    access: &AccessIr,
    capabilities: &mut BTreeSet<String>,
    roles: &mut BTreeSet<String>,
) {
    for rule in &access.rules {
        for action in &rule.actions {
            capabilities.insert(action.clone());
        }
        for condition in &rule.all_of {
            if let AccessCondition::Role(role_cond) = condition {
                for role in &role_cond.any_of {
                    roles.insert(role.clone());
                }
            }
        }
    }
    for entry in &access.principal_catalog {
        match &entry.source {
            PrincipalAttributeSource::Role => {
                roles.insert(entry.name.clone());
            }
            PrincipalAttributeSource::RoleProfile { roles: bundled } => {
                roles.insert(entry.name.clone());
                for role in bundled {
                    roles.insert(role.clone());
                }
            }
            PrincipalAttributeSource::Attribute => {}
        }
    }
}

fn action_alias_names(action_obj: &serde_json::Map<String, Value>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(bindings) = action_obj
        .get("contract")
        .and_then(|c| c.get("bindings"))
        .and_then(Value::as_array)
    {
        for entry in bindings {
            if let Some(name) = entry.get("name").and_then(Value::as_str) {
                names.insert(name.to_owned());
            }
        }
    }
    if let Some(slice) = action_obj.get("slice").and_then(Value::as_array) {
        for entry in slice {
            if let Some(name) = entry.get("name").and_then(Value::as_str) {
                names.insert(name.to_owned());
            }
        }
    }
    names
}

fn collect_admitted_rule(
    action_id: &str,
    action_aliases: &BTreeSet<String>,
    raw_rule: &Value,
) -> Result<AdmittedActionRule, AdmittedWorldError> {
    let payload: RulePayloadV3 = serde_json::from_value(raw_rule.clone()).map_err(|error| {
        AdmittedWorldError::EffectiveModel(format!(
            "{action_id}: failed to decode v2 action rule: {error}"
        ))
    })?;
    let mut aliases: BTreeMap<String, ReadSource> = action_aliases
        .iter()
        .map(|name| (name.clone(), ReadSource::Snapshot))
        .collect();
    for entry in &payload.slice {
        aliases.insert(entry.name.clone(), ReadSource::Snapshot);
    }
    let env = CoreEnv {
        aliases,
        budget: norn_core::fuel::V2_RULE_FUEL,
    };
    let facts = ProgramFacts::admit_rule(&payload, &env).map_err(|error| {
        AdmittedWorldError::EffectiveModel(format!(
            "{action_id}: failed to admit rule {}: {error}",
            payload.rule_id
        ))
    })?;
    let param_names: Vec<String> = facts
        .admitted()
        .program()
        .params
        .iter()
        .map(|param| param.name.clone())
        .collect();
    let mut paths = BTreeSet::new();
    for footprint in facts.admitted().footprints().prefetch.by_source.values() {
        for path in footprint.reads.iter().chain(&footprint.exists) {
            paths.insert(path.clone());
        }
    }
    Ok(AdmittedActionRule {
        rule_id: payload.rule_id,
        facts,
        slice_aliases: payload.slice,
        param_names,
        read_paths: paths.into_iter().collect(),
    })
}

fn collect_effect_rules(
    action_id: &str,
    aliases: &BTreeSet<String>,
    ext: &Value,
    action_obj: &serde_json::Map<String, Value>,
    rules: &mut Vec<AdmittedActionRule>,
) -> Result<(), AdmittedWorldError> {
    if let Some(link_writes) = action_obj.get("linkWrites").and_then(Value::as_array) {
        for link in link_writes {
            if let Some(raw_rule) = link.get("rule") {
                rules.push(collect_admitted_rule(action_id, aliases, raw_rule)?);
            }
        }
    }
    if let Some(transfers) = action_obj.get("transfers").and_then(Value::as_array) {
        for transfer in transfers {
            if let Some(raw_rule) = transfer.get("amount") {
                rules.push(collect_admitted_rule(action_id, aliases, raw_rule)?);
            }
        }
    }
    for key in ["commands", "timers"] {
        if let Some(entries) = ext.get(key).and_then(Value::as_array) {
            for entry in entries {
                if let Some(payload_map) = entry.get("payload").and_then(Value::as_object) {
                    for raw_rule in payload_map.values() {
                        rules.push(collect_admitted_rule(action_id, aliases, raw_rule)?);
                    }
                }
            }
        }
    }
    if let Some(qty_effects) = ext.get("quantityEffects").and_then(Value::as_array) {
        for effect in qty_effects {
            if let Some(params) = effect.get("parameters").and_then(Value::as_object) {
                for param in params.values() {
                    if let Some(raw_rule) = param.get("amount") {
                        rules.push(collect_admitted_rule(action_id, aliases, raw_rule)?);
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_action(
    action_id: &str,
    ext: &Value,
    action_obj: &serde_json::Map<String, Value>,
) -> Result<AdmittedAction, AdmittedWorldError> {
    let aliases = action_alias_names(action_obj);
    let mut rules = Vec::new();
    if let Some(preconditions) = action_obj.get("preconditions").and_then(Value::as_array) {
        for guard in preconditions {
            if let Some(raw_rule) = guard.get("rule") {
                rules.push(collect_admitted_rule(action_id, &aliases, raw_rule)?);
            }
            if let Some(payload_map) = guard.get("payload").and_then(Value::as_object) {
                for raw_rule in payload_map.values() {
                    rules.push(collect_admitted_rule(action_id, &aliases, raw_rule)?);
                }
            }
        }
    }
    if let Some(writes) = action_obj.get("writes").and_then(Value::as_array) {
        for write in writes {
            if let Some(raw_rule) = write.get("rule") {
                rules.push(collect_admitted_rule(action_id, &aliases, raw_rule)?);
            }
        }
    }
    collect_effect_rules(action_id, &aliases, ext, action_obj, &mut rules)?;

    let confidential_outcome =
        match ConfidentialOutcome::parse_serde_value(action_obj.get("confidentialOutcome")) {
            ConfidentialOutcomeParse::Absent => None,
            ConfidentialOutcomeParse::Valid(outcome) => Some(outcome),
            ConfidentialOutcomeParse::Invalid(reason) => {
                return Err(AdmittedWorldError::EffectiveModel(format!(
                    "{action_id}: invalid confidentialOutcome: {reason}"
                )));
            }
        };

    let mut maker_bindings = Vec::new();
    if let Some(makers) = ext.get("makerChecker").and_then(Value::as_array) {
        for maker in makers {
            let binding = maker.get("binding").and_then(Value::as_str);
            let property = maker
                .get("requesterField")
                .or_else(|| maker.get("property"))
                .and_then(Value::as_str);
            let (Some(binding), Some(property)) = (binding, property) else {
                return Err(AdmittedWorldError::EffectiveModel(format!(
                    "{action_id}: malformed makerChecker entry"
                )));
            };
            maker_bindings.push(MakerBinding {
                binding: binding.to_owned(),
                property: PropertyId(property.to_owned()),
            });
        }
    }

    Ok(AdmittedAction {
        action_id: action_id.to_owned(),
        rules,
        confidential_outcome,
        maker_bindings,
    })
}

struct CollectedActionsAndViews {
    actions: Vec<AdmittedAction>,
    views: Vec<AdmittedViewPlan>,
    withheld_views: Vec<WithheldView>,
}

fn collect_actions_and_views(
    all: &[&ArtifactEnvelope],
) -> Result<CollectedActionsAndViews, AdmittedWorldError> {
    let mut actions_map = BTreeMap::<String, AdmittedAction>::new();
    let mut views_map = BTreeMap::<String, AdmittedViewPlan>::new();
    let mut withheld_map = BTreeMap::<String, WithheldView>::new();

    for artifact in all {
        let map = artifact.payload.as_object_map();
        if map
            .get("extensions")
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|e| e.get(EXTENSION_SLOT))
            .is_none()
        {
            continue;
        }
        let payload = crate::ir_json::object_to_serde(map);
        let Some(ext) = payload
            .get("extensions")
            .and_then(|e| e.get(EXTENSION_SLOT))
        else {
            continue;
        };

        if let Some(raw_views) = ext.get("views").and_then(Value::as_array) {
            for raw_view in raw_views {
                let view: ViewIrV2 = serde_json::from_value(raw_view.clone()).map_err(|error| {
                    AdmittedWorldError::EffectiveModel(format!(
                        "{}: failed to decode v2 view: {error}",
                        artifact.artifact_id
                    ))
                })?;
                let view_id = view.view_id.clone();
                if views_map.contains_key(&view_id) || withheld_map.contains_key(&view_id) {
                    return Err(AdmittedWorldError::EffectiveModel(format!(
                        "{}: duplicate viewId `{view_id}`",
                        artifact.artifact_id
                    )));
                }
                match admit_view_plan(&view) {
                    Ok(plan) => {
                        views_map.insert(view_id, plan);
                    }
                    Err(error) => {
                        withheld_map.insert(
                            view_id.clone(),
                            WithheldView {
                                view_id,
                                reason: ViewWithheldReason::UnsupportedExecution(error),
                            },
                        );
                    }
                }
            }
        }

        if artifact.kind() != ArtifactKind::Action {
            continue;
        }
        let Some(action_id) = payload.get("actionId").and_then(Value::as_str) else {
            continue;
        };
        let Some(action_obj) = ext.get("action").and_then(Value::as_object) else {
            continue;
        };
        actions_map.insert(
            action_id.to_owned(),
            collect_action(action_id, ext, action_obj)?,
        );
    }

    Ok(CollectedActionsAndViews {
        actions: actions_map.into_values().collect(),
        views: views_map.into_values().collect(),
        withheld_views: withheld_map.into_values().collect(),
    })
}

fn build_ownership_contract(
    effective_objects: &BTreeMap<String, EffectiveObjectType>,
) -> OwnershipContract {
    let mut collections_by_parent = BTreeMap::new();
    let mut declared_child_types = BTreeSet::new();
    let mut owning_links = BTreeSet::new();
    for obj in effective_objects.values() {
        if obj.owned_collections.is_empty() {
            continue;
        }
        for col in &obj.owned_collections {
            declared_child_types.insert(col.child_type.clone());
            owning_links.insert((obj.name.clone(), col.id.clone()));
        }
        collections_by_parent.insert(obj.name.clone(), obj.owned_collections.clone());
    }
    let mut owned_child_types = declared_child_types.clone();
    for obj in effective_objects.values() {
        if obj
            .lineage
            .iter()
            .any(|ancestor| declared_child_types.contains(ancestor))
        {
            owned_child_types.insert(obj.name.clone());
        }
    }
    OwnershipContract {
        collections_by_parent,
        owned_child_types,
        owning_links,
    }
}

fn collect_observation_ingress(
    all: &[&ArtifactEnvelope],
    effective_objects: &BTreeMap<String, EffectiveObjectType>,
) -> BTreeMap<String, ObservationIngress> {
    let artifact_to_object: BTreeMap<&str, &str> = all
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
        .filter_map(|artifact| {
            let name = artifact
                .payload
                .as_object_map()
                .get("objectType")
                .and_then(norn_ir::JsonValue::as_object)
                .and_then(|obj| obj.get("name"))
                .and_then(norn_ir::JsonValue::as_str)?;
            Some((artifact.artifact_id.as_str(), name))
        })
        .collect();
    let mut mapped = BTreeSet::<String>::new();
    for artifact in all {
        if artifact.kind() != ArtifactKind::Mapping {
            continue;
        }
        let obj = artifact.payload.as_object_map();
        for key in ["targetObjectType", "objectType", "targetType"] {
            if let Some(name) = obj.get(key).and_then(norn_ir::JsonValue::as_str) {
                mapped.insert(name.to_owned());
            }
        }
        if let Some(maps) = obj.get("maps").and_then(norn_ir::JsonValue::as_array) {
            for entry in maps {
                let Some(target) = entry
                    .as_object()
                    .and_then(|item| item.get("target"))
                    .and_then(norn_ir::JsonValue::as_object)
                else {
                    continue;
                };
                if let Some(entity_ref) = target.get("entity").and_then(norn_ir::JsonValue::as_str)
                {
                    if let Some(&resolved) = artifact_to_object.get(entity_ref) {
                        mapped.insert(resolved.to_owned());
                    } else if effective_objects.contains_key(entity_ref) {
                        mapped.insert(entity_ref.to_owned());
                    }
                }
                if let Some(object_type) = target
                    .get("objectType")
                    .and_then(norn_ir::JsonValue::as_str)
                {
                    mapped.insert(object_type.to_owned());
                }
            }
        }
    }
    effective_objects
        .iter()
        .map(|(name, obj)| {
            let allows = mapped.contains(name)
                || obj.lineage.iter().any(|anc| mapped.contains(anc.as_str()));
            let mode = if allows {
                ObservationIngress::AllowsObservation
            } else {
                ObservationIngress::CommandOnly
            };
            (name.clone(), mode)
        })
        .collect()
}

fn compute_view_ifc_tiers(
    views: &[AdmittedViewPlan],
    effective_type_markings: &BTreeMap<String, EffectiveObjectMarkings>,
) -> BTreeMap<String, ViewIfcTier> {
    views
        .iter()
        .map(|plan| {
            let marked = effective_type_markings
                .get(plan.view().from.as_str())
                .is_some_and(|entry| {
                    !entry.object_markings().is_empty()
                        || plan
                            .read_properties()
                            .iter()
                            .any(|prop| !entry.markings_for_property(prop).is_empty())
                });
            let tier = if marked {
                ViewIfcTier::MarkedRevealed
            } else {
                ViewIfcTier::Unmarked
            };
            (plan.view_id().to_owned(), tier)
        })
        .collect()
}

fn materialize_world(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    receipt: CheckReceipt,
    mode: EffectiveMarkingMode,
) -> Result<AdmittedWorld, AdmittedWorldError> {
    let key = build_key(&receipt, context, mode)?;
    let mut all: Vec<&ArtifactEnvelope> = Vec::with_capacity(
        artifacts
            .base()
            .len()
            .saturating_add(artifacts.artifacts().len()),
    );
    all.extend(artifacts.base().iter());
    all.extend(artifacts.artifacts().iter());

    let parts = decode_entity_parts(&all)?;
    let model = EntityModel {
        interfaces: &parts.interfaces,
        object_types: &parts.object_types,
        extensions: &parts.extensions,
    };
    let entity_context = EntityContext {
        catalog: &parts.property_types,
        registry: context.registry,
        base: EntityModel::EMPTY,
        tenant: context.tenant.map(|tenant| tenant.namespace),
    };
    let effective = match mode {
        EffectiveMarkingMode::Full => effective_object_types(&model, &entity_context),
        EffectiveMarkingMode::AsSaved => effective_object_types_as_saved(&model, &entity_context),
    }
    .map_err(|refused| AdmittedWorldError::EffectiveModel(format!("{refused:?}")))?;

    let mut effective_objects = BTreeMap::new();
    let mut effective_links = BTreeMap::new();
    for (obj, links) in effective.into_values() {
        let name = obj.name.as_str().to_owned();
        effective_objects.insert(name.clone(), obj);
        effective_links.insert(name, links);
    }

    let markings: Vec<MarkingIr> = crate::markings::marking_catalog(all.iter().copied())
        .into_values()
        .collect();
    let effective_type_markings = build_effective_markings(&effective_objects, &parts, &all, mode)?;
    let (capabilities, roles) = collect_capabilities_and_roles(&all)?;
    let CollectedActionsAndViews {
        actions,
        views,
        withheld_views,
    } = collect_actions_and_views(&all)?;
    let action_index: BTreeMap<String, usize> = actions
        .iter()
        .enumerate()
        .map(|(i, a)| (a.action_id.clone(), i))
        .collect();
    let view_index: BTreeMap<String, usize> = views
        .iter()
        .enumerate()
        .map(|(i, v)| (v.view.view_id.clone(), i))
        .collect();
    let view_ifc_tiers = compute_view_ifc_tiers(&views, &effective_type_markings);
    let observation_ingress = collect_observation_ingress(&all, &effective_objects);
    let ownership = build_ownership_contract(&effective_objects);

    Ok(AdmittedWorld {
        inner: Arc::new(AdmittedWorldInner {
            key,
            receipt,
            effective_objects,
            effective_links,
            markings,
            effective_type_markings,
            actions,
            action_index,
            capabilities,
            roles,
            views,
            view_index,
            view_ifc_tiers,
            withheld_views,
            observation_ingress,
            ownership,
        }),
    })
}
