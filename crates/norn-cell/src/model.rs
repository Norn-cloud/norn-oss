use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_checker::carried_markings::{CarriedMarkings, MarkingContracts};
use norn_checker::{
    ComputedInputs, EffectiveLink, EffectiveObjectType, EntityContext, EntityModel,
    effective_object_types, effective_object_types_as_saved,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, InterfaceName, Invariant, Lifecycle, Link,
    MarkingId, MembershipRoot, ObjectTypeDef, Property, PropertyKind, PropertyTypeDef,
};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::action_commit::v2_row_laws::needs_only_the_record;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, LinkTable, ObjectTable, PropertyColumn, SCOPE_COLUMN, SqliteDdlInput, TYPE_COLUMN,
    WORLD_COLUMN, quote_identifier,
};
use norn_projections::{SqliteSchema, project_logical_sqlite_ddl, project_sqlite_ddl};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::IntoDeserializer};
use serde_json::value::RawValue;

use crate::codec::hash_json;
use crate::error::CellError;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BindingIndexMode {
    #[default]
    None,
    FilterOnly,
    SortOnly,
    SortAndFilter,
}

impl BindingIndexMode {
    #[must_use]
    pub const fn sorts(self) -> bool {
        matches!(self, Self::SortOnly | Self::SortAndFilter)
    }
    #[must_use]
    pub const fn filters(self) -> bool {
        matches!(self, Self::FilterOnly | Self::SortAndFilter)
    }
    #[must_use]
    pub const fn from_flags(sort: bool, filter: bool) -> Self {
        match (sort, filter) {
            (true, true) => Self::SortAndFilter,
            (true, false) => Self::SortOnly,
            (false, true) => Self::FilterOnly,
            (false, false) => Self::None,
        }
    }
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self::from_flags(
            self.sorts() || other.sorts(),
            self.filters() || other.filters(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingIndexSpec {
    pub object_type: String,
    pub property_id: String,
    pub mode: BindingIndexMode,
}

impl BindingIndexSpec {
    #[must_use]
    pub fn sort_and_filter(object_type: impl Into<String>, property_id: impl Into<String>) -> Self {
        Self {
            object_type: object_type.into(),
            property_id: property_id.into(),
            mode: BindingIndexMode::SortAndFilter,
        }
    }
    #[must_use]
    pub const fn sorts(&self) -> bool {
        self.mode.sorts()
    }
    #[must_use]
    pub const fn filters(&self) -> bool {
        self.mode.filters()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireBindingIndexSpec {
    object_type: String,
    property_id: String,
    sort: bool,
    filter: bool,
}

impl Serialize for BindingIndexSpec {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        WireBindingIndexSpec {
            object_type: self.object_type.clone(),
            property_id: self.property_id.clone(),
            sort: self.mode.sorts(),
            filter: self.mode.filters(),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for BindingIndexSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = WireBindingIndexSpec::deserialize(d)?;
        Ok(Self {
            object_type: w.object_type,
            property_id: w.property_id,
            mode: BindingIndexMode::from_flags(w.sort, w.filter),
        })
    }
}

macro_rules! model_dto {
    ($( $(#[derive($($d:path),+)])? $(#[serde($($s:meta),+)])? $vis:vis struct $n:ident $(<$lt:lifetime>)? { $( $(#[$fm:meta])* $fvis:vis $f:ident : $t:ty ),* $(,)? } )*) => {$(
        $(#[derive($($d),+)])?
        $(#[serde($($s),+)])?
        $vis struct $n $(<$lt>)? { $( $(#[$fm])* $fvis $f: $t ),* }
    )*};
}

model_dto! {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ReplayDefinitions<'a> {
        object_types: BTreeMap<&'a str, &'a ObjectTypeDef>,
        property_types: BTreeMap<&'a str, &'a PropertyTypeDef>,
        #[serde(skip_serializing_if = "Option::is_none")] interfaces: Option<BTreeMap<&'a str, &'a InterfaceDef>>,
        #[serde(skip_serializing_if = "Vec::is_empty")] binding_indexes: Vec<BindingIndexSpec>,
        #[serde(skip_serializing_if = "Vec::is_empty")] law_artifacts: Vec<ArtifactEnvelope>,
        #[serde(skip_serializing_if = "Vec::is_empty")] setting_artifacts: Vec<ArtifactEnvelope>,
        #[serde(skip_serializing_if = "Option::is_none")] membership: Option<&'a MembershipRoot>,
        #[serde(skip_serializing_if = "Vec::is_empty")] derived_aggregates: Vec<norn_ir::v2::DerivedAggregate>,
        #[serde(skip_serializing_if = "Vec::is_empty")] reversals: Vec<norn_ir::v2::ReversalSpec>,
    }
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ModelDefinitionSnapshot {
        pub object_types: Vec<ObjectTypeDef>,
        pub property_types: Vec<PropertyTypeDef>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub interfaces: Vec<InterfaceDef>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub binding_indexes: Vec<BindingIndexSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub law_artifacts: Vec<ArtifactEnvelope>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub setting_artifacts: Vec<ArtifactEnvelope>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub membership: Option<Box<MembershipRoot>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub derived_aggregates: Vec<norn_ir::v2::DerivedAggregate>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub reversals: Vec<norn_ir::v2::ReversalSpec>,
    }
}

fn canonical_artifacts(
    artifacts: &[ArtifactEnvelope],
    kind: &ArtifactKind,
    include_version: bool,
    dup_msg: &str,
    validate: impl Fn(&ArtifactEnvelope) -> Result<(), CellError>,
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    let mut out: Vec<_> = artifacts
        .iter()
        .filter(|a| &a.kind() == kind)
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        a.artifact_id.cmp(&b.artifact_id).then_with(|| {
            if include_version {
                a.version.cmp(&b.version)
            } else {
                std::cmp::Ordering::Equal
            }
        })
    });
    for a in &out {
        validate(a)?;
    }
    if out.windows(2).any(|p| matches!(p, [a, b] if a.artifact_id == b.artifact_id && (!include_version || a.version == b.version))) {
        return Err(CellError::DefinitionReceiptInvalid(dup_msg.to_owned()));
    }
    Ok(out)
}

fn canonical_law_artifacts(
    artifacts: &[ArtifactEnvelope],
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    canonical_artifacts(
        artifacts,
        &ArtifactKind::Law,
        false,
        "duplicate governing law artifact",
        |_a| Ok(()),
    )
}

fn canonical_setting_artifacts(
    artifacts: &[ArtifactEnvelope],
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    canonical_artifacts(
        artifacts,
        &ArtifactKind::Setting,
        true,
        "duplicate setting artifact",
        |a| {
            let _: norn_ir::SettingRoot =
                norn_ir::SettingRoot::deserialize(a.payload.to_json_value().into_deserializer())
                    .map_err(|e: serde::de::value::Error| {
                        CellError::DefinitionReceiptInvalid(e.to_string())
                    })?;
            Ok(())
        },
    )
}

fn type_chains(
    types: &BTreeMap<String, ObjectTypeDef>,
) -> Result<BTreeMap<String, Vec<String>>, CellError> {
    let catalog = norn_kernel::TypeCatalog::from_indexed_types(types);
    types
        .iter()
        .map(|(name, def)| {
            let chain = catalog
                .storage_chain(&def.name)
                .ok_or_else(|| CellError::UnknownObjectType(name.clone()))?;
            Ok((name.clone(), chain))
        })
        .collect()
}

fn canonical_binding_indexes(indexes: &[BindingIndexSpec]) -> Vec<BindingIndexSpec> {
    let mut merged = BTreeMap::<(String, String), BindingIndexMode>::new();
    for idx in indexes {
        let e = merged
            .entry((idx.object_type.clone(), idx.property_id.clone()))
            .or_default();
        *e = e.union(idx.mode);
    }
    merged
        .into_iter()
        .map(|((object_type, property_id), mode)| BindingIndexSpec {
            object_type,
            property_id,
            mode,
        })
        .collect()
}

fn append_binding_indexes(
    schema: &mut SqliteSchema,
    chains: &BTreeMap<String, Vec<String>>,
    indexes: &[BindingIndexSpec],
) -> Result<(), CellError> {
    let mut created = BTreeSet::new();
    for index in indexes.iter().filter(|i| i.sorts() || i.filters()) {
        let chain = chains
            .get(&index.object_type)
            .ok_or_else(|| CellError::UnknownObjectType(index.object_type.clone()))?;
        let root = chain
            .first()
            .ok_or_else(|| CellError::UnknownObjectType(index.object_type.clone()))?;
        let owner = chain.iter().rev().find_map(|owner_name| {
            let table = schema
                .object_tables
                .iter()
                .find(|t| t.object_type.as_str() == owner_name)?;
            let col = table
                .columns
                .iter()
                .find(|c| c.property.as_str() == index.property_id)?;
            Some((
                owner_name.as_str(),
                table.table.clone(),
                col.column.clone(),
                col.kind,
            ))
        });
        let Some((owner_name, table_name, column_name, kind)) = owner else {
            return Err(CellError::UnknownProperty {
                object_type: index.object_type.clone(),
                property: index.property_id.clone(),
            });
        };
        let Some(column_name) = column_name else {
            return Err(CellError::OutOfRange(
                "binding property index requires a physical column",
            ));
        };
        let is_root = owner_name == root;
        if index.sorts()
            && (!is_root
                || !matches!(
                    kind,
                    PropertyKind::Text
                        | PropertyKind::Enum
                        | PropertyKind::Integer
                        | PropertyKind::Boolean
                        | PropertyKind::Date
                ))
        {
            return Err(CellError::OutOfRange("binding sort property index"));
        }
        let dirs: &[bool] = if index.sorts() {
            &[false, true]
        } else {
            &[false]
        };
        for &desc in dirs {
            if !created.insert((table_name.clone(), index.property_id.clone(), desc)) {
                continue;
            }
            let (sql_dir, name_dir) = if desc {
                ("DESC", "desc")
            } else {
                ("ASC", "asc")
            };
            let mut cols = vec![
                quote_identifier(WORLD_COLUMN),
                format!("{} {sql_dir}", quote_identifier(&column_name)),
                format!("{} ASC", quote_identifier(ID_COLUMN)),
            ];
            if is_root {
                cols.push(quote_identifier(TYPE_COLUMN));
            }
            cols.push(quote_identifier(SCOPE_COLUMN));
            let stmt = format!(
                "CREATE INDEX IF NOT EXISTS {} ON {} ({})",
                quote_identifier(&format!(
                    "{table_name}/binding-property/{}/{name_dir}",
                    index.property_id
                )),
                quote_identifier(&table_name),
                cols.join(", "),
            );
            schema
                .object_tables
                .iter_mut()
                .find(|t| t.table == table_name)
                .ok_or_else(|| CellError::UnknownObjectType(index.object_type.clone()))?
                .statements
                .push(stmt);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ColumnRef<'a> {
    pub(crate) table: &'a ObjectTable,
    pub(crate) column: &'a PropertyColumn,
}

type Loose = BTreeMap<String, BTreeMap<String, BTreeSet<String>>>;

#[derive(Debug, Default)]
struct AppliedMarkings {
    any: bool,
    gained: bool,
    loose: Loose,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatedMarkings {
    carried: Arc<BTreeMap<String, CarriedMarkings>>,
    proven: Arc<BTreeMap<String, CarriedMarkings>>,
    interfaces: Arc<BTreeMap<String, BTreeSet<InterfaceName>>>,
    derived_aggregates: Arc<[norn_ir::v2::DerivedAggregate]>,
    reversals: Arc<[norn_ir::v2::ReversalSpec]>,
    as_saved: bool,
}

#[derive(Deserialize)]
struct StatedKind {
    kind: ArtifactKind,
}

impl StatedMarkings {
    pub fn of_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, CellError> {
        let contracts = MarkingContracts::of_artifacts(artifacts)
            .map_err(CellError::DefinitionReceiptInvalid)?;
        let declared = norn_checker::marking_catalog_from_artifacts(artifacts)
            .into_keys()
            .collect();
        let derived_aggregates = V2Policy::derived_aggregates_of(artifacts)
            .map_err(CellError::DefinitionReceiptInvalid)?;
        let reversals =
            V2Policy::reversals_of(artifacts).map_err(CellError::DefinitionReceiptInvalid)?;
        Ok(Self {
            carried: Arc::new(contracts.carried_by_each()),
            proven: Arc::new(contracts.proven(&declared).carried_by_each()),
            interfaces: Arc::new(V2Policy::interfaces_of_each(artifacts).unwrap_or_default()),
            derived_aggregates: Arc::from(derived_aggregates),
            reversals: Arc::from(reversals),
            as_saved: false,
        })
    }

    fn as_saved() -> Self {
        Self {
            as_saved: true,
            ..Self::default()
        }
    }

    pub(crate) fn of_installed(
        set: &crate::store::InstalledDefinitionSet,
    ) -> Result<Self, CellError> {
        Self::of_artifacts(&serde_json::from_str::<Vec<ArtifactEnvelope>>(
            &set.canonical_set,
        )?)
    }

    pub(crate) fn of_entities(canonical_set: &str) -> Result<Self, CellError> {
        let mut entities = Vec::new();
        for artifact in serde_json::from_str::<Vec<&RawValue>>(canonical_set)? {
            let stated: StatedKind = serde_json::from_str(artifact.get())?;
            if stated.kind == ArtifactKind::Entity {
                entities.push(serde_json::from_str::<ArtifactEnvelope>(artifact.get())?);
            }
        }
        Self::of_artifacts(&entities)
    }

    fn apply(
        &self,
        object: &mut EffectiveObjectType,
        saved: &EffectiveObjectType,
        applied: &mut AppliedMarkings,
    ) {
        let name = object.name.as_str().to_owned();
        let none = CarriedMarkings::default();
        let carried = self.carried.get(&name).unwrap_or(&none);
        let proven = self
            .carried
            .contains_key(&name)
            .then(|| self.proven.get(&name).unwrap_or(&none));
        let saved_properties: BTreeMap<&str, &[MarkingId]> = saved
            .properties
            .iter()
            .map(|property| (property.id.as_str(), property.markings.as_slice()))
            .collect();
        for property in &mut object.properties {
            let id = property.id.as_str().to_owned();
            let held = saved_properties.get(id.as_str()).copied().unwrap_or(&[]);
            let more = carried.whole.iter().chain(carried.property(&id));
            let gained = add_markings(&mut property.markings, more, held);
            let known = |marking: &MarkingId| {
                proven.is_none_or(|proven| {
                    proven.whole.contains(marking)
                        || proven.property(&id).any(|known| known == marking)
                })
            };
            applied.note(&name, &id, &gained, known);
        }
        let gained = add_markings(&mut object.markings, carried.whole.iter(), &saved.markings);
        let known = |marking: &MarkingId| proven.is_none_or(|p| p.whole.contains(marking));
        applied.note(&name, crate::system::MARKING_OCCURRENCE, &gained, known);
        applied.any |= !object.markings.is_empty()
            || object
                .properties
                .iter()
                .any(|held| !held.markings.is_empty());
    }
}

fn add_markings<'a>(
    held: &mut Vec<MarkingId>,
    more: impl Iterator<Item = &'a MarkingId>,
    saved: &[MarkingId],
) -> BTreeSet<MarkingId> {
    let mut gained: BTreeSet<MarkingId> = held.drain(..).chain(more.cloned()).collect();
    held.extend(gained.iter().cloned());
    gained.retain(|marking| !saved.contains(marking));
    gained
}

impl AppliedMarkings {
    fn is_loose(&self, object_type: &str, place: &str, marking: &str) -> bool {
        self.loose
            .get(object_type)
            .and_then(|places| places.get(place))
            .is_some_and(|labels| labels.contains(marking))
    }

    fn note(
        &mut self,
        object_type: &str,
        place: &str,
        gained: &BTreeSet<MarkingId>,
        known: impl Fn(&MarkingId) -> bool,
    ) {
        self.gained |= !gained.is_empty();
        let unproven: BTreeSet<String> = gained
            .iter()
            .filter(|marking| !known(marking))
            .map(|marking| marking.as_str().to_owned())
            .collect();
        if !unproven.is_empty() {
            self.loose
                .entry(object_type.to_owned())
                .or_default()
                .insert(place.to_owned(), unproven);
        }
    }
}

fn property_markings(object: &EffectiveObjectType) -> BTreeMap<String, Vec<String>> {
    object
        .properties
        .iter()
        .map(|p| {
            (
                p.id.as_str().to_owned(),
                p.markings.iter().map(|m| m.as_str().to_owned()).collect(),
            )
        })
        .collect()
}

fn whole_markings(object: &EffectiveObjectType) -> BTreeSet<String> {
    object
        .markings
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect()
}

fn markings_by_place(object: &EffectiveObjectType) -> BTreeMap<String, Vec<String>> {
    let mut markings = property_markings(object);
    markings.insert(
        crate::system::MARKING_OCCURRENCE.to_owned(),
        whole_markings(object).into_iter().collect(),
    );
    markings
}

#[derive(Debug)]
pub(crate) struct MarkedObjects {
    objects: BTreeMap<String, EffectiveObjectType>,
    links: BTreeMap<String, Vec<EffectiveLink>>,
    applied: AppliedMarkings,
}

impl MarkedObjects {
    fn stated(
        input: &SqliteDdlInput<'_>,
        interfaces: &[InterfaceDef],
        stated_markings: &StatedMarkings,
    ) -> Result<Self, CellError> {
        let registry = BTreeSet::new();
        let entity_model = EntityModel {
            interfaces,
            object_types: input.object_types,
            extensions: &[],
        };
        let entity_context = EntityContext {
            catalog: input.property_types,
            registry: &registry,
            base: EntityModel::EMPTY,
            tenant: None,
        };
        let (mut objects, mut links) = (BTreeMap::new(), BTreeMap::new());
        let mut applied = AppliedMarkings::default();
        let saved = effective_object_types_as_saved(&entity_model, &entity_context)?;
        let served = if stated_markings.as_saved {
            saved.clone()
        } else {
            effective_object_types(&entity_model, &entity_context)?
        };
        for ((mut obj, own_links), (before, _)) in served.into_values().zip(saved.values()) {
            stated_markings.apply(&mut obj, before, &mut applied);
            let name = obj.name.as_str().to_owned();
            objects.insert(name.clone(), obj);
            links.insert(name, own_links);
        }
        Ok(Self {
            objects,
            links,
            applied,
        })
    }

    fn of_snapshot(
        snapshot: &ModelDefinitionSnapshot,
        stated_markings: &StatedMarkings,
    ) -> Result<Self, CellError> {
        Self::stated(
            &SqliteDdlInput {
                object_types: &snapshot.object_types,
                property_types: &snapshot.property_types,
            },
            &snapshot.interfaces,
            stated_markings,
        )
    }

    pub(crate) fn of_initial_snapshot(
        snapshot: &ModelDefinitionSnapshot,
    ) -> Result<Self, CellError> {
        Self::of_snapshot(snapshot, &StatedMarkings::default())
    }

    pub(crate) fn of_retained_install(
        install: &crate::store::DefinitionInstallRecord,
    ) -> Result<Self, CellError> {
        let stated = StatedMarkings::of_entities(&install.installed.canonical_set)?;
        Self::of_snapshot(&install.model, &stated)
    }

    pub(crate) fn definition_markings(
        &self,
    ) -> impl Iterator<Item = (&str, BTreeMap<String, Vec<String>>)> {
        self.objects
            .iter()
            .map(|(name, object)| (name.as_str(), markings_by_place(object)))
    }

    pub(crate) fn is_loose_marking(&self, object_type: &str, place: &str, marking: &str) -> bool {
        self.applied.is_loose(object_type, place, marking)
    }
}

fn definition_hashes<'a>(
    mut definitions: ReplayDefinitions<'a>,
    interfaces: &'a [InterfaceDef],
) -> Result<(String, Option<String>), CellError> {
    let inherits = interfaces.iter().any(|d| !d.extends.is_empty());
    let mut hash_over = |hashed: &dyn Fn(&InterfaceDef) -> bool| {
        let hashed: BTreeMap<_, _> = interfaces
            .iter()
            .filter(|d| hashed(d))
            .map(|d| (d.name.as_str(), d))
            .collect();
        definitions.interfaces = (!hashed.is_empty()).then_some(hashed);
        hash_json(&definitions)
    };
    let current = hash_over(&|d| inherits || !d.invariants.is_empty() || !d.lifecycles.is_empty())?;
    let differs = !inherits
        && interfaces
            .iter()
            .any(|d| d.invariants.is_empty() && !d.lifecycles.is_empty());
    let without_lifecycles = differs
        .then(|| hash_over(&|d| !d.invariants.is_empty()))
        .transpose()?;
    Ok((current, without_lifecycles))
}

#[derive(Clone, PartialEq, Eq)]
pub struct CompiledSource(Arc<str>);

impl AsRef<str> for CompiledSource {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[derive(Debug)]
pub struct Model {
    inner: Arc<ModelInner>,
    observations: std::sync::OnceLock<Box<crate::observation_quality::ObservationCache>>,
}

impl Clone for Model {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            observations: std::sync::OnceLock::new(),
        }
    }
}

#[derive(Debug)]
struct ModelInner {
    schema: SqliteSchema,
    types: BTreeMap<String, ObjectTypeDef>,
    chains: BTreeMap<String, Vec<String>>,
    property_types: Vec<PropertyTypeDef>,
    interfaces: Vec<InterfaceDef>,
    binding_indexes: Vec<BindingIndexSpec>,
    effective_objects: BTreeMap<String, EffectiveObjectType>,
    effective_links: BTreeMap<String, Vec<EffectiveLink>>,
    ddl_sql: String,
    ddl_hash: String,
    definitions_hash: String,
    hash_without_interface_lifecycles: Option<String>,
    law_artifacts: Arc<[ArtifactEnvelope]>,
    setting_artifacts: Arc<[ArtifactEnvelope]>,
    membership: Option<MembershipRoot>,
    stated_markings: StatedMarkings,
    applied_markings: AppliedMarkings,
    as_saved: std::sync::OnceLock<Model>,
    definition_work: Arc<norn_kernel::DefinitionWork>,
    pack_dict: std::sync::OnceLock<crate::compression::PackDictionary>,
    journal_dict: std::sync::OnceLock<crate::compression::PackDictionary>,
    saved_ddl: crate::compression::KnownText,
    active_projection: std::sync::OnceLock<crate::definition_scope::ActiveProjection>,
    has_normalized_keys: bool,
}

macro_rules! model_getters {
    ($( $fn:ident -> $ret:ty : $field:ident ; )*) => {$(
        #[must_use]
        pub fn $fn(&self) -> $ret { &self.inner.$field }
    )*};
}

type GoverningParts<'a> = (
    &'a [ArtifactEnvelope],
    &'a [ArtifactEnvelope],
    Option<&'a MembershipRoot>,
);

impl Model {
    #[must_use]
    pub fn membership(&self) -> Option<&MembershipRoot> {
        self.inner.membership.as_ref()
    }

    pub fn new(input: &SqliteDdlInput<'_>) -> Result<Self, CellError> {
        Self::build(
            input,
            &[],
            &[],
            (&[], &[], None),
            &StatedMarkings::default(),
            true,
        )
    }

    fn build(
        input: &SqliteDdlInput<'_>,
        interfaces: &[InterfaceDef],
        binding_indexes: &[BindingIndexSpec],
        (law_artifacts, setting_artifacts, membership): GoverningParts<'_>,
        stated_markings: &StatedMarkings,
        validate_identity: bool,
    ) -> Result<Self, CellError> {
        let law_artifacts = canonical_law_artifacts(law_artifacts)?;
        let setting_artifacts = canonical_setting_artifacts(setting_artifacts)?;
        let mut schema = project_sqlite_ddl(input)?;
        let types: BTreeMap<String, ObjectTypeDef> = input
            .object_types
            .iter()
            .map(|d| (d.name.as_str().to_owned(), d.clone()))
            .collect();
        let chains = type_chains(&types)?;
        let binding_indexes = canonical_binding_indexes(
            &binding_indexes
                .iter()
                .cloned()
                .chain(membership.into_iter().flat_map(|root| {
                    [&root.subject, &root.keepers.property].map(|property| BindingIndexSpec {
                        object_type: root.object_type.as_str().to_owned(),
                        property_id: property.as_str().to_owned(),
                        mode: BindingIndexMode::FilterOnly,
                    })
                }))
                .collect::<Vec<_>>(),
        );
        append_binding_indexes(&mut schema, &chains, &binding_indexes)?;
        let mut logical = project_logical_sqlite_ddl(input)?;
        append_binding_indexes(&mut logical, &chains, &binding_indexes)?;
        let ddl_sql = logical.to_sql();
        let ddl_hash = hash_json(&ddl_sql)?;
        let (definitions_hash, hash_without_interface_lifecycles) = definition_hashes(
            ReplayDefinitions {
                object_types: types.iter().map(|(n, d)| (n.as_str(), d)).collect(),
                property_types: input
                    .property_types
                    .iter()
                    .map(|d| (d.name.as_str(), d))
                    .collect(),
                interfaces: None,
                binding_indexes: binding_indexes.clone(),
                law_artifacts: law_artifacts.clone(),
                setting_artifacts: setting_artifacts.clone(),
                membership,
                derived_aggregates: stated_markings.derived_aggregates.to_vec(),
                reversals: stated_markings.reversals.to_vec(),
            },
            interfaces,
        )?;
        let MarkedObjects {
            objects: effective_objects,
            links: effective_links,
            applied: applied_markings,
        } = MarkedObjects::stated(input, interfaces, stated_markings)?;
        if validate_identity {
            crate::identity::validate_model(&effective_objects, input.object_types)?;
        }
        let (law_artifacts, setting_artifacts): (Arc<[ArtifactEnvelope]>, Arc<[ArtifactEnvelope]>) =
            (Arc::from(law_artifacts), Arc::from(setting_artifacts));
        let definition_work = Arc::new(norn_kernel::DefinitionWork::default());
        let has_normalized_keys = effective_objects.values().any(|obj| {
            obj.keys
                .iter()
                .any(|k| k.declared_by == obj.name && !k.normalize.is_empty())
        });
        Ok(Self {
            observations: std::sync::OnceLock::new(),
            inner: Arc::new(ModelInner {
                schema,
                types,
                chains,
                property_types: input.property_types.to_vec(),
                interfaces: interfaces.to_vec(),
                binding_indexes,
                effective_objects,
                effective_links,
                ddl_sql,
                ddl_hash,
                definitions_hash,
                hash_without_interface_lifecycles,
                law_artifacts,
                setting_artifacts,
                membership: membership.cloned(),
                stated_markings: stated_markings.clone(),
                applied_markings,
                as_saved: std::sync::OnceLock::new(),
                definition_work,
                pack_dict: std::sync::OnceLock::new(),
                journal_dict: std::sync::OnceLock::new(),
                saved_ddl: crate::compression::KnownText::default(),
                active_projection: std::sync::OnceLock::new(),
                has_normalized_keys,
            }),
        })
    }

    pub fn from_definitions(
        object_types: &[ObjectTypeDef],
        property_types: &[PropertyTypeDef],
    ) -> Result<Self, CellError> {
        Self::from_definitions_with_binding_indexes(object_types, property_types, &[], &[])
    }

    pub fn from_definitions_with_interfaces(
        object_types: &[ObjectTypeDef],
        property_types: &[PropertyTypeDef],
        interfaces: &[InterfaceDef],
    ) -> Result<Self, CellError> {
        Self::from_definitions_with_binding_indexes(object_types, property_types, interfaces, &[])
    }

    pub fn from_definitions_with_binding_indexes(
        object_types: &[ObjectTypeDef],
        property_types: &[PropertyTypeDef],
        interfaces: &[InterfaceDef],
        binding_indexes: &[BindingIndexSpec],
    ) -> Result<Self, CellError> {
        Self::build(
            &SqliteDdlInput {
                object_types,
                property_types,
            },
            interfaces,
            binding_indexes,
            (&[], &[], None),
            &StatedMarkings::default(),
            true,
        )
    }

    #[must_use]
    pub(crate) fn observation_cache(&self) -> &crate::observation_quality::ObservationCache {
        self.observations.get_or_init(Default::default)
    }

    #[must_use]
    pub fn shares_compilation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    #[must_use]
    pub fn same_definitions(&self, other: &Self) -> bool {
        let (left, right) = (&self.inner, &other.inner);
        self.shares_compilation(other)
            || (left.definitions_hash == right.definitions_hash
                && left.ddl_sql == right.ddl_sql
                && left.stated_markings == right.stated_markings
                && left.types == right.types
                && left.property_types == right.property_types
                && left.interfaces == right.interfaces
                && left.binding_indexes == right.binding_indexes
                && left.law_artifacts == right.law_artifacts
                && left.setting_artifacts == right.setting_artifacts
                && left.membership == right.membership)
    }

    #[must_use]
    pub fn effective_marking_mode(&self) -> norn_ir::EffectiveMarkingMode {
        if self.inner.stated_markings.as_saved {
            norn_ir::EffectiveMarkingMode::AsSaved
        } else {
            norn_ir::EffectiveMarkingMode::Full
        }
    }

    #[must_use]
    pub fn has_external_handles(&mut self, source: &CompiledSource) -> bool {
        let Some(inner) = Arc::get_mut(&mut self.inner) else {
            return true;
        };
        if Arc::get_mut(&mut inner.definition_work).is_none() {
            return true;
        }
        let cached = inner.active_projection.get();
        let same = cached.is_some_and(|known| Arc::ptr_eq(&known.canonical, &source.0));
        let local = if same { 2_usize } else { 1 };
        Arc::strong_count(&source.0) > local
            || cached.is_some_and(|known| Arc::strong_count(&known.canonical) > local)
    }

    pub(crate) fn reuse_compilation(&mut self, shared: &Self) {
        if !self.shares_compilation(shared) && self.same_definitions(shared) {
            self.inner = Arc::clone(&shared.inner);
        }
    }

    pub(crate) fn for_store(mut self) -> Self {
        self.observations = std::sync::OnceLock::new();
        self
    }

    #[must_use]
    pub fn share_source(&self, canonical: &str) -> CompiledSource {
        CompiledSource(
            self.active_projection()
                .get()
                .filter(|known| known.canonical.as_ref() == canonical)
                .map_or_else(
                    || Arc::from(canonical),
                    |known| Arc::clone(&known.canonical),
                ),
        )
    }

    pub(crate) fn active_projection(
        &self,
    ) -> &std::sync::OnceLock<crate::definition_scope::ActiveProjection> {
        &self.inner.active_projection
    }

    #[must_use]
    pub(crate) fn pack_dictionary(&self) -> &crate::compression::PackDictionary {
        self.inner
            .pack_dict
            .get_or_init(|| crate::compression::build_pack_dictionary(self))
    }

    #[must_use]
    pub(crate) fn journal_dictionary(&self) -> &crate::compression::PackDictionary {
        self.inner
            .journal_dict
            .get_or_init(|| crate::compression::build_journal_dictionary(self.pack_dictionary()))
    }

    pub(crate) fn decode_ddl(
        &self,
        engine: &impl crate::engine::SqlEngine,
        value: &crate::engine::SqlValue,
    ) -> Result<String, CellError> {
        self.inner
            .saved_ddl
            .decode(engine, value, &self.inner.ddl_sql)
    }

    #[must_use]
    pub(crate) fn has_normalized_keys(&self) -> bool {
        self.inner.has_normalized_keys
    }

    #[must_use]
    pub fn type_catalog(&self) -> norn_kernel::TypeCatalog<'_> {
        norn_kernel::TypeCatalog::from_indexed_types(&self.inner.types)
            .with_interfaces(self.interfaces())
            .with_stated_interfaces(&self.inner.stated_markings.interfaces)
            .with_property_types(self.property_types())
            .with_settings(&self.inner.setting_artifacts)
            .with_derived_aggregates(&self.inner.stated_markings.derived_aggregates)
            .with_reversals(&self.inner.stated_markings.reversals)
            .with_definition_work(Arc::clone(&self.inner.definition_work))
    }

    #[must_use]
    pub fn action_catalog(&self) -> norn_kernel::TypeCatalog<'_> {
        self.type_catalog()
            .with_governing_laws(self.law_artifacts())
    }

    model_getters! {
        schema -> &SqliteSchema : schema;
        ddl_sql -> &str : ddl_sql;
        law_artifacts -> &[ArtifactEnvelope] : law_artifacts;
        setting_artifacts -> &[ArtifactEnvelope] : setting_artifacts;
        ddl_hash -> &str : ddl_hash;
        model_hash -> &str : definitions_hash;
        stated_markings -> &StatedMarkings : stated_markings;
        property_types -> &[PropertyTypeDef] : property_types;
    }

    #[must_use]
    pub fn has_type(&self, object_type: &str) -> bool {
        self.inner.types.contains_key(object_type)
    }
    #[must_use]
    pub fn derived_aggregates(&self) -> &[norn_ir::v2::DerivedAggregate] {
        &self.inner.stated_markings.derived_aggregates
    }
    #[must_use]
    pub fn reversals(&self) -> &[norn_ir::v2::ReversalSpec] {
        &self.inner.stated_markings.reversals
    }
    pub fn object_types(&self) -> impl Iterator<Item = &ObjectTypeDef> {
        self.inner.types.values()
    }
    pub fn interfaces(&self) -> impl Iterator<Item = &InterfaceDef> {
        self.inner.interfaces.iter()
    }

    pub(crate) fn interface_laws(&self) -> impl Iterator<Item = (&str, &InterfaceDef, &Invariant)> {
        let stated = self.inner.stated_markings.interfaces.iter();
        stated.flat_map(move |(object_type, names)| {
            self.interfaces()
                .filter(|def| names.contains(&def.name))
                .flat_map(move |def| {
                    def.invariants
                        .iter()
                        .filter(|law| {
                            law.classification.is_integrity() && law.governs(def.name.as_str())
                        })
                        .map(move |law| (object_type.as_str(), def, law))
                })
        })
    }

    #[must_use]
    pub fn laws_only_actions_decide(&self) -> BTreeMap<String, Vec<String>> {
        let mut found = BTreeMap::<String, Vec<String>>::new();
        for (object_type, def, law) in self.interface_laws() {
            if !needs_only_the_record(&law.rule) {
                let id = Invariant::law_id(def.name.as_str(), law.id.as_str());
                found.entry(id).or_default().push(object_type.to_owned());
            }
        }
        found
    }

    pub fn apply_extensions<'a>(
        objects: impl IntoIterator<Item = &'a mut ObjectTypeDef>,
        extensions: Vec<norn_ir::ObjectTypeExtension>,
    ) -> Result<(), CellError> {
        if extensions.is_empty() {
            return Ok(());
        }
        let mut targets: BTreeMap<_, _> = objects
            .into_iter()
            .map(|ty| (ty.name.clone(), ty))
            .collect();
        for ext in extensions {
            let Some(target) = targets.get_mut(&ext.target) else {
                return Err(CellError::DefinitionReceiptInvalid(format!(
                    "missing extension target {}",
                    ext.target.as_str()
                )));
            };
            target.properties.extend(ext.properties);
            target.links.extend(ext.links);
        }
        Ok(())
    }

    pub fn with_governing_laws(self, artifacts: &[ArtifactEnvelope]) -> Result<Self, CellError> {
        let object_types: Vec<_> = self.object_types().cloned().collect();
        Self::build(
            &SqliteDdlInput {
                object_types: &object_types,
                property_types: &self.inner.property_types,
            },
            &self.inner.interfaces,
            &self.inner.binding_indexes,
            (artifacts, artifacts, self.membership()),
            &self.inner.stated_markings,
            true,
        )
    }

    pub(crate) fn v2_write_laws(
        artifacts: &[ArtifactEnvelope],
    ) -> Result<norn_kernel::action_commit::v2_exec::V2Policy, CellError> {
        let artifacts: Vec<ArtifactEnvelope> = artifacts
            .iter()
            .filter(|a| matches!(a.kind(), ArtifactKind::Setting | ArtifactKind::Entity))
            .cloned()
            .collect();
        if artifacts.iter().all(|a| a.kind() == ArtifactKind::Setting) {
            return Ok(norn_kernel::action_commit::v2_exec::V2Policy::default());
        }
        norn_kernel::action_commit::v2_exec::V2Policy::from_artifacts(&artifacts)
            .map_err(CellError::DefinitionReceiptInvalid)
    }

    pub(crate) fn check_governing_laws(
        &self,
        artifacts: &[ArtifactEnvelope],
    ) -> Result<(), CellError> {
        let expected = canonical_law_artifacts(artifacts)?;
        if self.inner.law_artifacts.is_empty() && !expected.is_empty() {
            return Err(CellError::LegacyLawSnapshot);
        }
        if self.law_artifacts() != expected {
            return Err(CellError::DefinitionReceiptInvalid(
                "retained governing laws differ from the installed artifact set".to_owned(),
            ));
        }
        if self.setting_artifacts() != canonical_setting_artifacts(artifacts)? {
            return Err(CellError::DefinitionReceiptInvalid(
                "retained setting artifacts differ from the installed artifact set".to_owned(),
            ));
        }
        let declared = MembershipRoot::declared_in(artifacts)
            .map_err(|(id, error)| CellError::DefinitionReceiptInvalid(format!("{id}: {error}")))?;
        if self.membership() != declared.as_ref() {
            return Err(CellError::DefinitionReceiptInvalid(
                "the retained membership declaration differs from the installed artifact set"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    pub(crate) fn def(&self, object_type: &str) -> Result<&ObjectTypeDef, CellError> {
        self.inner
            .types
            .get(object_type)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }
    pub(crate) fn identity_objects(&self) -> impl Iterator<Item = &EffectiveObjectType> {
        self.inner.effective_objects.values()
    }
    pub(crate) fn validate_identity_profile(&self) -> Result<(), CellError> {
        crate::identity::validate_model(&self.inner.effective_objects, self.object_types())
    }
    pub(crate) fn query_contract(&self, name: &str) -> Result<&EffectiveObjectType, CellError> {
        self.inner
            .effective_objects
            .get(name)
            .ok_or_else(|| CellError::UnknownObjectType(name.to_owned()))
    }

    pub fn effective_property_types(
        &self,
        object_type: &str,
    ) -> Result<Vec<(String, Option<norn_ir::PropertyType>)>, CellError> {
        Ok(self
            .query_contract(object_type)?
            .properties
            .iter()
            .map(|p| {
                let resolved = match &p.kind {
                    norn_checker::entity_instance::EffectiveKind::Base(kind) => Some(kind.clone()),
                    norn_checker::entity_instance::EffectiveKind::Registry(_)
                    | norn_checker::entity_instance::EffectiveKind::Unresolved => None,
                };
                (p.id.as_str().to_owned(), resolved)
            })
            .collect())
    }

    pub(crate) fn object_markings(&self, object_type: &str) -> Result<BTreeSet<String>, CellError> {
        Ok(whole_markings(self.query_contract(object_type)?))
    }

    pub(crate) fn declares_markings(&self) -> bool {
        self.inner.applied_markings.any
    }

    pub(crate) fn joins_markings(&self) -> bool {
        !self.inner.stated_markings.as_saved
    }

    pub(crate) fn saves_joined_markings(
        &self,
        batch: &crate::store::CommitBatch,
    ) -> Result<bool, CellError> {
        if self.inner.applied_markings.gained {
            return Ok(true);
        }
        for change in &batch.marking_declassifications {
            if !self.object_markings(&change.object_type)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn is_loose_marking(&self, object_type: &str, place: &str, marking: &str) -> bool {
        self.inner
            .applied_markings
            .is_loose(object_type, place, marking)
    }

    pub(crate) fn as_saved(&self) -> Result<&Self, CellError> {
        if let Some(model) = self.inner.as_saved.get() {
            return Ok(model);
        }
        let model = Self::build_snapshot(
            &self.definitions_snapshot(),
            &StatedMarkings::as_saved(),
            false,
        )?
        .recorded_as(self.model_hash())?;
        Ok(self.inner.as_saved.get_or_init(|| model))
    }

    pub fn definition_markings(
        &self,
        object_type: &str,
    ) -> Result<BTreeMap<String, Vec<String>>, CellError> {
        Ok(markings_by_place(self.query_contract(object_type)?))
    }

    pub fn effective_property_markings(
        &self,
        object_type: &str,
    ) -> Result<BTreeMap<String, Vec<String>>, CellError> {
        Ok(property_markings(self.query_contract(object_type)?))
    }

    pub fn marks_any_property(
        &self,
        object_type: &str,
        named: &BTreeSet<&str>,
    ) -> Result<bool, CellError> {
        for name in self.object_types().map(|object| object.name.as_str()) {
            if !self.is_a(name, object_type) {
                continue;
            }
            let mut markings = self
                .effective_property_markings(name)?
                .into_iter()
                .map(|(property, ids)| (property, ids.into_iter().collect()))
                .collect::<BTreeMap<String, BTreeSet<String>>>();
            self.close_computed_markings(name, &mut markings)?;
            if markings
                .iter()
                .any(|(property, ids)| named.contains(property.as_str()) && !ids.is_empty())
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn computed_property_inputs(
        &self,
        object_type: &str,
    ) -> Result<BTreeMap<String, BTreeSet<String>>, CellError> {
        let object = self.query_contract(object_type)?;
        let mut deps: BTreeMap<String, BTreeSet<String>> = object
            .properties
            .iter()
            .filter_map(|p| {
                let ComputedInputs::Named(fields) = p.computed_inputs()?;
                Some((
                    p.id.0.clone(),
                    fields.iter().map(|id| id.0.clone()).collect(),
                ))
            })
            .collect();
        for key in &object.keys {
            if let (Some(series), [generated]) = (&key.naming_series, key.components.as_slice()) {
                deps.entry(generated.as_str().to_owned())
                    .or_default()
                    .extend(series.scope_fields.iter().map(|f| f.as_str().to_owned()));
            }
        }
        Ok(deps)
    }

    pub(crate) fn close_computed_markings(
        &self,
        object_type: &str,
        effective: &mut BTreeMap<String, BTreeSet<String>>,
    ) -> Result<BTreeSet<String>, CellError> {
        let deps = self.computed_property_inputs(object_type)?;
        let mut changed_props = BTreeSet::new();
        for _ in 0..deps.len().saturating_add(1) {
            let (previous, mut changed) = (effective.clone(), false);
            for (prop, inputs) in &deps {
                let mut inherited = BTreeSet::new();
                for input in inputs {
                    if let Some(labels) = previous.get(input) {
                        inherited.extend(labels.iter().cloned());
                    } else {
                        inherited.insert("norn.unknown-lineage".to_owned());
                    }
                }
                if !inherited.is_empty() {
                    let target = effective.entry(prop.clone()).or_default();
                    let before = target.len();
                    target.extend(inherited);
                    if target.len() != before {
                        changed = true;
                        changed_props.insert(prop.clone());
                    }
                }
            }
            if !changed {
                break;
            }
        }
        Ok(changed_props)
    }

    pub(crate) fn identity_properties(
        &self,
        object_type: &str,
    ) -> Result<BTreeSet<String>, CellError> {
        Ok(self
            .query_contract(object_type)?
            .keys
            .iter()
            .flat_map(|k| k.components.iter().map(|p| p.as_str().to_owned()))
            .collect())
    }

    #[must_use]
    pub fn definitions_snapshot(&self) -> ModelDefinitionSnapshot {
        ModelDefinitionSnapshot {
            object_types: self.object_types().cloned().collect(),
            property_types: self.inner.property_types.clone(),
            interfaces: self.inner.interfaces.clone(),
            binding_indexes: self.inner.binding_indexes.clone(),
            law_artifacts: self.law_artifacts().to_vec(),
            setting_artifacts: self.setting_artifacts().to_vec(),
            membership: self.membership().cloned().map(Box::new),
            derived_aggregates: self.derived_aggregates().to_vec(),
            reversals: self.reversals().to_vec(),
        }
    }

    fn build_snapshot(
        s: &ModelDefinitionSnapshot,
        stated_markings: &StatedMarkings,
        validate_identity: bool,
    ) -> Result<Self, CellError> {
        let mut effective = stated_markings.clone();
        if effective.derived_aggregates.is_empty() && !s.derived_aggregates.is_empty() {
            let mut aggs = s.derived_aggregates.clone();
            aggs.sort_by(|a, b| {
                (a.parent.as_str(), a.property.as_str())
                    .cmp(&(b.parent.as_str(), b.property.as_str()))
            });
            effective.derived_aggregates = Arc::from(aggs);
        }
        if effective.reversals.is_empty() && !s.reversals.is_empty() {
            let mut revs = s.reversals.clone();
            revs.sort_by(|a, b| a.event.as_str().cmp(b.event.as_str()));
            effective.reversals = Arc::from(revs);
        }
        Self::build(
            &SqliteDdlInput {
                object_types: &s.object_types,
                property_types: &s.property_types,
            },
            &s.interfaces,
            &s.binding_indexes,
            (
                &s.law_artifacts,
                &s.setting_artifacts,
                s.membership.as_deref(),
            ),
            &effective,
            validate_identity,
        )
    }

    pub fn from_snapshot(
        snapshot: &ModelDefinitionSnapshot,
        stated_markings: &StatedMarkings,
    ) -> Result<Self, CellError> {
        Self::build_snapshot(snapshot, stated_markings, true)
    }

    pub(crate) fn from_initial_snapshot(
        snapshot: &ModelDefinitionSnapshot,
        recorded: &str,
    ) -> Result<Self, CellError> {
        Self::build_snapshot(snapshot, &StatedMarkings::default(), false)?.recorded_as(recorded)
    }

    pub(crate) fn hash_without_interface_lifecycles(&self) -> Option<&str> {
        self.inner.hash_without_interface_lifecycles.as_deref()
    }

    pub fn recorded_as(self, recorded: &str) -> Result<Self, CellError> {
        if self.model_hash() == recorded
            || self.hash_without_interface_lifecycles() != Some(recorded)
        {
            return Ok(self);
        }
        let mut model =
            Self::build_snapshot(&self.definitions_snapshot(), self.stated_markings(), false)?;
        if let Some(inner) = Arc::get_mut(&mut model.inner) {
            recorded.clone_into(&mut inner.definitions_hash);
        }
        Ok(model)
    }

    pub(crate) fn from_retained_install(
        install: &crate::store::DefinitionInstallRecord,
    ) -> Result<Self, CellError> {
        #[cfg(test)]
        if install.installed.version == crate::test_door::unreadable_install() {
            return Err(CellError::HistoricalValueUnproven(
                "these definitions can't be read".to_owned(),
            ));
        }
        let stated = StatedMarkings::of_installed(&install.installed)?;
        Self::build_snapshot(&install.model, &stated, false)?
            .recorded_as(&install.installed.model_hash)
    }

    pub(crate) fn marked_as_installed(
        &self,
        active: &crate::store::InstalledDefinitionSet,
    ) -> Result<Option<Self>, CellError> {
        let stated = StatedMarkings::of_installed(active)?;
        (self.inner.stated_markings != stated)
            .then(|| {
                Self::build_snapshot(&self.definitions_snapshot(), &stated, false)?
                    .recorded_as(self.model_hash())
            })
            .transpose()
    }

    pub(crate) fn chain(&self, object_type: &str) -> Result<&[String], CellError> {
        self.inner
            .chains
            .get(object_type)
            .map(Vec::as_slice)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }

    #[must_use]
    pub fn is_a(&self, object_type: &str, ancestor: &str) -> bool {
        self.inner.chains.get(object_type).is_some_and(|chain| {
            crate::review_subjects::model_is_a(
                chain,
                &self.interface_aliases(object_type),
                ancestor,
            )
        })
    }

    pub(crate) fn interface_aliases(&self, object_type: &str) -> Vec<&str> {
        self.inner
            .effective_objects
            .get(object_type)
            .into_iter()
            .flat_map(|d| d.interfaces.iter().map(norn_ir::InterfaceName::as_str))
            .collect()
    }

    pub(crate) fn table(&self, object_type: &str) -> Result<&ObjectTable, CellError> {
        self.inner
            .schema
            .object_table(object_type)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }

    pub(crate) fn tables(&self, object_type: &str) -> Result<Vec<&ObjectTable>, CellError> {
        self.chain(object_type)?
            .iter()
            .map(|n| self.table(n))
            .collect()
    }

    pub(crate) fn columns(&self, object_type: &str) -> Result<Vec<ColumnRef<'_>>, CellError> {
        Ok(self
            .tables(object_type)?
            .into_iter()
            .flat_map(|table| {
                table
                    .columns
                    .iter()
                    .map(move |column| ColumnRef { table, column })
            })
            .collect())
    }

    pub(crate) fn column(
        &self,
        object_type: &str,
        property: &str,
    ) -> Result<ColumnRef<'_>, CellError> {
        if self
            .declaration(object_type, property)?
            .is_some_and(|p| p.computed.is_some())
        {
            return Err(CellError::ReadOnlyProperty {
                object_type: object_type.to_owned(),
                property: property.to_owned(),
            });
        }
        self.columns(object_type)?
            .into_iter()
            .find(|c| c.column.property.as_str() == property)
            .ok_or_else(|| CellError::UnknownProperty {
                object_type: object_type.to_owned(),
                property: property.to_owned(),
            })
    }

    pub(crate) fn declaration(
        &self,
        object_type: &str,
        property: &str,
    ) -> Result<Option<&Property>, CellError> {
        for name in self.chain(object_type)?.iter().rev() {
            if let Some(p) = self
                .def(name)?
                .properties
                .iter()
                .find(|p| p.id.as_str() == property)
            {
                return Ok(Some(p));
            }
        }
        Ok(None)
    }

    pub(crate) fn lifecycle(
        &self,
        object_type: &str,
        property: &str,
    ) -> Result<Option<&Lifecycle>, CellError> {
        self.def(object_type)?;
        let object = self.inner.effective_objects.get(object_type);
        Ok(object
            .into_iter()
            .flat_map(|object| &object.lifecycles)
            .map(|held| &held.lifecycle)
            .find(|lifecycle| lifecycle.property.as_str() == property))
    }

    pub(crate) fn canonicalize_object_value(
        &self,
        object_type: &str,
        property: &str,
        value: &norn_ir::RuntimeValue,
    ) -> norn_ir::RuntimeValue {
        self.inner
            .effective_objects
            .get(object_type)
            .and_then(|o| o.property(property))
            .map_or_else(|| value.clone(), |c| c.canonical_runtime_value(value))
    }

    pub(crate) fn canonicalize_link_value(
        &self,
        object_type: &str,
        link: &str,
        property: &str,
        value: &norn_ir::RuntimeValue,
    ) -> norn_ir::RuntimeValue {
        self.inner
            .effective_links
            .get(object_type)
            .and_then(|ls| ls.iter().find(|c| c.id.as_str() == link))
            .and_then(|l| l.properties.iter().find(|p| p.id.as_str() == property))
            .map_or_else(|| value.clone(), |c| c.canonical_runtime_value(value))
    }

    pub(crate) fn link(
        &self,
        object_type: &str,
        link: &str,
    ) -> Result<(&Link, &LinkTable), CellError> {
        for name in self.chain(object_type)? {
            if let Some(found) = self.def(name)?.links.iter().find(|c| c.id.as_str() == link)
                && let Some(table) = self.inner.schema.link_table(name, link)
            {
                return Ok((found, table));
            }
        }
        Err(CellError::UnknownLink {
            object_type: object_type.to_owned(),
            link: link.to_owned(),
        })
    }
}
