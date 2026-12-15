//! Compact `MappingIR` admission checks (T2 local + T3 source/model bindings).

mod compile;
mod set;

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{FieldSource, Type, ZenTypeEnv};
use norn_ir::mapping::{MappingIr, ObjectMap};
use norn_ir::source_schema::{ConstraintKind, NormalizedType, SourceSchemaIr};
use norn_ir::{EntityRoot, InterfaceName, MarkingId, ObjectTypeName};

pub use compile::{
    CompiledMapping, Derivation, FieldRefusal, OBJECT_ID_FIELD, RowRefusal, SourceDocument,
};
pub use set::{
    check_mapping_artifacts, collect_mapping_coverage, compile_mapping_artifact, mapping_key,
};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::entity_scopes::ScopedView;
use crate::property_types::error;
use crate::receipt::codes::ENVIRONMENT_UNDERIVABLE;
use crate::{Diagnostic, Span};

/// Stable `mapping.validation.*` (T2) and `mapping.model.*` (T3) codes.
pub mod codes {
    /// The document does not decode as a `MappingIR` document.
    pub const INVALID_DOCUMENT: &str = "mapping.validation.invalid_document";
    /// The mapping's provenance key `<artifactId>@<version>` is ambiguous.
    pub const INVALID_KEY: &str = "mapping.validation.invalid_key";
    /// The interface scope or the map list is empty.
    pub const EMPTY_SCOPE: &str = "mapping.validation.empty_scope";
    /// A map id is not in the member id grammar.
    pub const INVALID_ID: &str = "mapping.validation.invalid_id";
    /// Two maps share an id.
    pub const DUPLICATE_MAP: &str = "mapping.validation.duplicate_map";
    /// A map targets an interface outside the mapping's scope.
    pub const INTERFACE_OUT_OF_SCOPE: &str = "mapping.validation.interface_out_of_scope";
    /// A target member has two rules in one map.
    pub const DUPLICATE_MEMBER: &str = "mapping.validation.duplicate_member";
    /// A link joins to a map the mapping does not declare.
    pub const UNKNOWN_TARGET_MAP: &str = "mapping.validation.unknown_target_map";
    /// A lifecycle rule's `onDelete` names no terminal state of its lifecycle.
    pub const INVALID_ON_DELETE: &str = "mapping.model.invalid_on_delete";
    /// A lifecycle rule must specify exactly one of `state` or `transition`.
    pub const LIFECYCLE_RULE_SHAPE: &str = "mapping.validation.lifecycle_rule_shape";
    /// The bound `source_schema` artifact is missing or failed admission.
    pub const UNRESOLVED_SOURCE: &str = "mapping.model.unresolved_source";
    /// The bound `source_schema` hash does not match.
    pub const SOURCE_HASH_MISMATCH: &str = "mapping.model.source_hash_mismatch";
    /// A scoped interface artifact does not name a declared interface.
    pub const UNKNOWN_INTERFACE: &str = "mapping.model.unknown_interface";
    /// A map names a dataset absent from the bound `SourceSchemaIR`.
    pub const UNKNOWN_DATASET: &str = "mapping.model.unknown_dataset";
    /// A nested source does not match a `parent_child` constraint.
    pub const INVALID_NESTING: &str = "mapping.model.invalid_nesting";
    /// An ignored field names no field of the map's dataset.
    pub const UNKNOWN_FIELD: &str = "mapping.model.unknown_field";
    /// A map's target entity artifact does not name a declared object type.
    pub const UNKNOWN_OBJECT_TYPE: &str = "mapping.model.unknown_object_type";
    /// A map's target object type does not implement its scoped interface.
    pub const INTERFACE_NOT_IMPLEMENTED: &str = "mapping.model.interface_not_implemented";
    /// A rule names a property, link, or lifecycle absent from the target type.
    pub const UNKNOWN_MEMBER: &str = "mapping.model.unknown_member";
    /// A property rule targets a computed or read-only property.
    pub const READ_ONLY_MEMBER: &str = "mapping.model.read_only_member";
    /// A property rule targets a lifecycle property.
    pub const LIFECYCLE_MEMBER: &str = "mapping.model.lifecycle_member";
    /// A link rule joins to a map whose type is not admitted by the link.
    pub const LINK_TARGET_MISMATCH: &str = "mapping.model.link_target_mismatch";
    /// A record is not a JSON object.
    pub const INVALID_RECORD: &str = "mapping.runtime.invalid_record";
    /// A rule failed during evaluation.
    pub const EVALUATION_FAILED: &str = "mapping.runtime.evaluation_failed";
    /// A subject or source-record rule did not yield a non-empty string.
    pub const INVALID_KEY_VALUE: &str = "mapping.runtime.invalid_key";
}

/// Decode a `MappingIR` document from its wire JSON and run local checks.
pub fn decode_mapping(value: &serde_json::Value) -> Result<MappingIr, Vec<Diagnostic>> {
    let mapping: MappingIr = serde_json::from_value(value.clone()).map_err(|decode| {
        vec![error(
            codes::INVALID_DOCUMENT,
            format!("the document is not a MappingIR document: {decode}"),
            Span::pointer(""),
        )]
    })?;
    let findings = check_mapping_local(&mapping);
    if findings.is_empty() {
        Ok(mapping)
    } else {
        Err(findings)
    }
}

/// Local structural validation of a `MappingIR` document.
#[must_use]
pub fn check_mapping_local(mapping: &MappingIr) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if mapping.interfaces.is_empty() {
        out.push(error(
            codes::EMPTY_SCOPE,
            "mapping must declare at least one scoped interface".into(),
            Span::pointer("/interfaces"),
        ));
    }
    if mapping.maps.is_empty() {
        out.push(error(
            codes::EMPTY_SCOPE,
            "mapping must declare at least one object map".into(),
            Span::pointer("/maps"),
        ));
    }
    let scope: BTreeSet<&str> = mapping.interfaces.iter().map(String::as_str).collect();
    let mut ids = BTreeSet::new();
    for (index, map) in mapping.maps.iter().enumerate() {
        let base = format!("/maps/{index}");
        if !valid_member_id(&map.id) {
            out.push(error(
                codes::INVALID_ID,
                format!("invalid map id {:?}", map.id),
                Span::pointer(format!("{base}/id")),
            ));
        } else if !ids.insert(map.id.as_str()) {
            out.push(error(
                codes::DUPLICATE_MAP,
                format!("duplicate map id {:?}", map.id),
                Span::pointer(format!("{base}/id")),
            ));
        }
        if !scope.contains(map.target.interface.as_str()) {
            out.push(error(
                codes::INTERFACE_OUT_OF_SCOPE,
                format!(
                    "target interface {:?} is outside mapping.interfaces",
                    map.target.interface
                ),
                Span::pointer(format!("{base}/target/interface")),
            ));
        }
        check_map_members_local(map, &base, &mut out);
    }
    for (index, map) in mapping.maps.iter().enumerate() {
        for (li, link) in map.links.iter().enumerate() {
            if let Some(target_map) = &link.target_map
                && !ids.contains(target_map.as_str())
            {
                out.push(error(
                    codes::UNKNOWN_TARGET_MAP,
                    format!("unknown targetMap {target_map:?}"),
                    Span::pointer(format!("/maps/{index}/links/{li}/targetMap")),
                ));
            }
        }
    }
    out
}

fn check_map_members_local(map: &ObjectMap, base: &str, out: &mut Vec<Diagnostic>) {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (i, prop) in map.properties.iter().enumerate() {
        if !seen.insert(prop.property.as_str()) {
            out.push(error(
                codes::DUPLICATE_MEMBER,
                format!("duplicate rule for property {:?}", prop.property),
                Span::pointer(format!("{base}/properties/{i}/property")),
            ));
        }
    }
    for (i, lc) in map.lifecycles.iter().enumerate() {
        if !seen.insert(lc.property.as_str()) {
            out.push(error(
                codes::DUPLICATE_MEMBER,
                format!("duplicate rule for lifecycle {:?}", lc.property),
                Span::pointer(format!("{base}/lifecycles/{i}/property")),
            ));
        }
        if lc.state.is_some() == lc.transition.is_some() {
            out.push(error(
                codes::LIFECYCLE_RULE_SHAPE,
                "lifecycle rule must declare exactly one of state or transition".into(),
                Span::pointer(format!("{base}/lifecycles/{i}")),
            ));
        }
    }
    for (i, gap) in map.gaps.iter().enumerate() {
        if !seen.insert(gap.member.as_str()) {
            out.push(error(
                codes::DUPLICATE_MEMBER,
                format!("duplicate gap for member {:?}", gap.member),
                Span::pointer(format!("{base}/gaps/{i}/member")),
            ));
        }
    }
}

fn valid_member_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first == b'_')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Entity model view cached on [`ScopedView`] for mapping admission.
#[derive(Debug, Clone)]
pub struct MappingModel {
    env: ZenTypeEnv,
    types: BTreeMap<String, ModelType>,
    object_types: BTreeMap<String, ObjectTypeName>,
    interfaces: BTreeMap<String, InterfaceName>,
}

#[derive(Debug, Clone, Default)]
struct ModelType {
    artifact: (String, String),
    lineage: Vec<ObjectTypeName>,
    interfaces: Vec<InterfaceName>,
    markings: BTreeMap<String, Vec<MarkingId>>,
    lifecycles: BTreeMap<String, ModelLifecycle>,
}

#[derive(Debug, Clone, Default)]
struct ModelLifecycle {
    terminal: Vec<String>,
    transitions: Vec<String>,
}

impl MappingModel {
    /// Build the mapping model of the entity definitions visible in `view`.
    pub fn of(view: &ScopedView<'_>) -> Result<Self, Vec<Diagnostic>> {
        let env = view.limited_env().map_err(|errors| {
            errors
                .into_iter()
                .map(|reason| {
                    error(
                        ENVIRONMENT_UNDERIVABLE,
                        format!("the mapping model's type environment cannot be derived: {reason}"),
                        Span::pointer(""),
                    )
                })
                .collect::<Vec<_>>()
        })?;
        let (artifacts, catalog) = (view.pool(), view.catalog());
        let mut types = BTreeMap::new();
        for artifact in artifacts {
            if let Some(Ok(object_type)) = catalog.object_type(&artifact.artifact_id) {
                let lifecycles = object_type
                    .lifecycles
                    .iter()
                    .map(|effective| {
                        let lc = &effective.lifecycle;
                        (
                            lc.property.as_str().to_owned(),
                            ModelLifecycle {
                                terminal: lc.terminal.clone(),
                                transitions: lc
                                    .transitions
                                    .iter()
                                    .map(|t| t.id.as_str().to_owned())
                                    .collect(),
                            },
                        )
                    })
                    .collect();
                types.insert(
                    object_type.name.as_str().to_owned(),
                    ModelType {
                        artifact: (artifact.artifact_id.clone(), artifact.version.clone()),
                        lineage: object_type.lineage.clone(),
                        interfaces: object_type.interfaces.clone(),
                        markings: object_type
                            .properties
                            .iter()
                            .map(|p| (p.id.as_str().to_owned(), p.markings.clone()))
                            .collect(),
                        lifecycles,
                    },
                );
            }
        }
        let mut object_types = BTreeMap::new();
        let mut interfaces = BTreeMap::new();
        for artifact in artifacts {
            if let Decoded::Root(root) = decode_v2(artifact) {
                match *root {
                    EntityRoot::V2(root) => {
                        object_types.insert(artifact.artifact_id.clone(), root.object_type.name);
                    }
                    EntityRoot::V2Interface(root) => {
                        interfaces.insert(artifact.artifact_id.clone(), root.interface.name);
                    }
                    EntityRoot::V2Extension(_)
                    | EntityRoot::V2PropertyTypes(_)
                    | EntityRoot::V2Markings(_)
                    | EntityRoot::V1(_) => {}
                }
            }
        }
        Ok(Self {
            env,
            types,
            object_types,
            interfaces,
        })
    }

    /// The object type the `entity` artifact `artifact_id` defines.
    #[must_use]
    pub fn object_type_of(&self, artifact_id: &str) -> Option<&ObjectTypeName> {
        self.object_types.get(artifact_id)
    }

    /// The interface the `entity` artifact `artifact_id` defines.
    #[must_use]
    pub fn interface_of(&self, artifact_id: &str) -> Option<&InterfaceName> {
        self.interfaces.get(artifact_id)
    }

    /// The defining entity artifact id and version for `object_type`.
    #[must_use]
    pub fn entity_artifact(&self, object_type: &str) -> Option<(&str, &str)> {
        self.types
            .get(object_type)
            .map(|t| (t.artifact.0.as_str(), t.artifact.1.as_str()))
    }

    /// Effective markings of `property` on `object_type`.
    #[must_use]
    pub fn property_markings(&self, object_type: &str, property: &str) -> Option<&[MarkingId]> {
        self.types
            .get(object_type)?
            .markings
            .get(property)
            .map(Vec::as_slice)
    }

    /// The expression type environment.
    #[must_use]
    pub const fn env(&self) -> &ZenTypeEnv {
        &self.env
    }

    /// Declared transition ids of a lifecycle property.
    #[must_use]
    pub fn transitions(&self, object_type: &str, property: &str) -> Option<&[String]> {
        self.types
            .get(object_type)?
            .lifecycles
            .get(property)
            .map(|lc| lc.transitions.as_slice())
    }

    /// Whether `target` (object type or interface name) admits `produced`.
    #[must_use]
    pub fn admits(&self, target: &str, produced: &str) -> bool {
        if target == produced {
            return true;
        }
        self.types.get(produced).is_some_and(|info| {
            info.lineage.iter().any(|n| n.as_str() == target)
                || info.interfaces.iter().any(|n| n.as_str() == target)
        })
    }
}

/// Bind a `MappingIR` document against its `SourceSchemaIR` and [`MappingModel`].
#[must_use]
pub fn check_mapping(
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    model: &MappingModel,
) -> Vec<Diagnostic> {
    let mut out = check_mapping_local(mapping);
    crate::source_schema::check_source_identity(source, &mut out);
    let datasets: BTreeSet<&str> = source.datasets.iter().map(|d| d.id.as_str()).collect();
    let fields: BTreeSet<(&str, &str)> = source
        .fields
        .iter()
        .map(|f| (f.dataset.as_str(), f.name.as_str()))
        .collect();
    for (i, iface) in mapping.interfaces.iter().enumerate() {
        if model.interface_of(iface).is_none() {
            out.push(error(
                codes::UNKNOWN_INTERFACE,
                format!("unknown scoped interface artifact {iface:?}"),
                Span::pointer(format!("/interfaces/{i}")),
            ));
        }
    }
    let map_types: BTreeMap<&str, &ObjectTypeName> = mapping
        .maps
        .iter()
        .filter_map(|m| Some((m.id.as_str(), model.object_type_of(&m.target.entity)?)))
        .collect();

    for (index, map) in mapping.maps.iter().enumerate() {
        let base = format!("/maps/{index}");
        if !datasets.contains(map.source.dataset.as_str()) {
            out.push(error(
                codes::UNKNOWN_DATASET,
                format!("unknown source dataset {:?}", map.source.dataset),
                Span::pointer(format!("{base}/source/dataset")),
            ));
        }
        if let Some(nested) = &map.source.nested_in {
            let valid = source.constraints.iter().any(|c| {
                c.kind == ConstraintKind::ParentChild
                    && c.dataset == map.source.dataset
                    && c.target
                        .as_ref()
                        .is_some_and(|t| t.dataset == nested.dataset)
                    && c.collection.as_deref() == Some(nested.field.as_str())
            });
            if !valid {
                out.push(error(
                    codes::INVALID_NESTING,
                    format!(
                        "nested source {:?}.{} has no matching parent_child constraint",
                        nested.dataset, nested.field
                    ),
                    Span::pointer(format!("{base}/source/nestedIn")),
                ));
            }
        }
        for (ii, ignored) in map.ignored_fields.iter().enumerate() {
            if !fields.contains(&(map.source.dataset.as_str(), ignored.field.as_str())) {
                out.push(error(
                    codes::UNKNOWN_FIELD,
                    format!("unknown ignored field {:?}", ignored.field),
                    Span::pointer(format!("{base}/ignoredFields/{ii}/field")),
                ));
            }
        }
        let Some(object_type) = model.object_type_of(&map.target.entity) else {
            out.push(error(
                codes::UNKNOWN_OBJECT_TYPE,
                format!("unknown target entity {:?}", map.target.entity),
                Span::pointer(format!("{base}/target/entity")),
            ));
            continue;
        };
        if let Some(iface) = model.interface_of(&map.target.interface)
            && !model.admits(iface.as_str(), object_type.as_str())
        {
            out.push(error(
                codes::INTERFACE_NOT_IMPLEMENTED,
                format!(
                    "object type {} does not implement {}",
                    object_type.as_str(),
                    iface.as_str()
                ),
                Span::pointer(format!("{base}/target/interface")),
            ));
        }
        check_map_target_members(
            map,
            object_type.as_str(),
            model,
            &map_types,
            &base,
            &mut out,
        );
    }
    out
}

fn check_map_target_members(
    map: &ObjectMap,
    object_type: &str,
    model: &MappingModel,
    map_types: &BTreeMap<&str, &ObjectTypeName>,
    base: &str,
    out: &mut Vec<Diagnostic>,
) {
    let record = model.env.record(object_type);
    let info = model.types.get(object_type);
    for (i, prop) in map.properties.iter().enumerate() {
        let ptr = format!("{base}/properties/{i}/property");
        if info.is_some_and(|t| t.lifecycles.contains_key(prop.property.as_str())) {
            out.push(error(
                codes::LIFECYCLE_MEMBER,
                format!("property {:?} is a lifecycle property", prop.property),
                Span::pointer(ptr),
            ));
            continue;
        }
        match record.and_then(|r| r.fields.get(prop.property.as_str())) {
            None => out.push(error(
                codes::UNKNOWN_MEMBER,
                format!("unknown property {:?} on {object_type}", prop.property),
                Span::pointer(ptr),
            )),
            Some(field) if !matches!(field.source, FieldSource::Property { read_only: false }) => {
                out.push(error(
                    codes::READ_ONLY_MEMBER,
                    format!(
                        "property {:?} on {object_type} is not stored",
                        prop.property
                    ),
                    Span::pointer(ptr),
                ));
            }
            Some(_) => {}
        }
    }
    for (i, link) in map.links.iter().enumerate() {
        let ptr = format!("{base}/links/{i}");
        match record.and_then(|r| r.fields.get(link.link.as_str())) {
            Some(field) if matches!(field.source, FieldSource::Link { .. }) => {
                if let Some(target_map) = &link.target_map
                    && let Some(produced) = map_types.get(target_map.as_str())
                    && let Some(target_name) = link_target_type(&field.ty)
                    && !model.admits(target_name, produced.as_str())
                {
                    out.push(error(
                        codes::LINK_TARGET_MISMATCH,
                        format!(
                            "link {:?} expects {target_name}, map {target_map:?} produces {}",
                            link.link,
                            produced.as_str()
                        ),
                        Span::pointer(format!("{ptr}/targetMap")),
                    ));
                }
            }
            _ => out.push(error(
                codes::UNKNOWN_MEMBER,
                format!("unknown link {:?} on {object_type}", link.link),
                Span::pointer(format!("{ptr}/link")),
            )),
        }
    }
    for (i, lc) in map.lifecycles.iter().enumerate() {
        let ptr = format!("{base}/lifecycles/{i}");
        match info.and_then(|t| t.lifecycles.get(lc.property.as_str())) {
            None => out.push(error(
                codes::UNKNOWN_MEMBER,
                format!("unknown lifecycle {:?} on {object_type}", lc.property),
                Span::pointer(format!("{ptr}/property")),
            )),
            Some(decl) => {
                if let Some(on_delete) = &lc.on_delete
                    && !decl.terminal.iter().any(|s| s == on_delete)
                {
                    out.push(error(
                        codes::INVALID_ON_DELETE,
                        format!("onDelete {on_delete:?} is not a terminal state"),
                        Span::pointer(format!("{ptr}/onDelete")),
                    ));
                }
            }
        }
    }
}

pub(super) fn link_target_type(ty: &Type) -> Option<&str> {
    if let Type::Record(name) = ty {
        Some(name.as_str())
    } else if let Type::Optional(inner) | Type::List(inner) = ty {
        link_target_type(inner)
    } else {
        None
    }
}

/// Derive source `input` field types for a dataset in `source`.
#[must_use]
pub fn input_fields(source: &SourceSchemaIr, dataset: &str) -> Option<BTreeMap<String, Type>> {
    if !source.datasets.iter().any(|d| d.id == dataset) {
        return None;
    }
    let mut out = BTreeMap::new();
    for field in source.fields.iter().filter(|f| f.dataset == dataset) {
        let base = match field.type_candidate.normalized {
            NormalizedType::Boolean => Type::Bool,
            NormalizedType::Integer | NormalizedType::Decimal => Type::Number,
            NormalizedType::Date => Type::Date,
            NormalizedType::Duration => Type::Duration,
            NormalizedType::String
            | NormalizedType::Text
            | NormalizedType::Datetime
            | NormalizedType::Time
            | NormalizedType::Reference => Type::text(),
            NormalizedType::Json | NormalizedType::Binary | NormalizedType::Unknown => Type::Json,
        };
        let ty = if field.required == Some(true) {
            base
        } else {
            Type::Optional(Box::new(base))
        };
        out.insert(field.name.clone(), ty);
    }
    Some(out)
}
