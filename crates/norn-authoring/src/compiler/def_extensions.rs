//! Object type extension (`Norn.extendType`) lowering and action target resolution.
//!
//! Emits `EntityIR` v2 `objectTypeExtension` entity artifacts and resolves
//! extension handles as targets and slices inside `Norn.action` declarations.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{Map, Value};
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::canonical::is_object_type_name;
use super::def_auto_deps::{core_units_pin, projected_uses_ucum};
use super::def_helpers::{
    DefinitionCompiler, EXTEND_TYPE, LabelTarget, LoweredDef, MemberLabelsData, Members,
    OBJECT_TYPES, SubjectSchema,
};
use super::def_literals::{build_label_entries, build_labels_artifact};
use super::expr::TemporalKind;
use super::law_core::{SubjectCoreMember, property_type_to_core, resolve_law_property_type};
use super::schema::ProjectedProperty;
use super::types::{
    CompileError, DependencyPin, EnvelopeMeta, EnvelopeOptions, build_envelope_checked,
    is_string_literal_like, pinned_dependencies, push_pin_if_absent,
};
use super::value_schema::{ExpansionBudget, ObjectSchema, TemporalSchema, ValueSchema};
use super::value_types::PropertyType;

const EXTEND_TYPE_ALLOWED: &[&str] = &[
    "id",
    "namespace",
    "title",
    "version",
    "targetVersion",
    "description",
    "properties",
    "fields",
    "links",
    "defaults",
    "protected",
    "origins",
    "immutableAfterCreate",
    "propertyMarkings",
    "dependencies",
    "label",
    "localizedDescription",
    "needsReview",
    "propertyLabels",
    "valueLabels",
];

/// Returns `true` if `value` matches `EXTENSION_NAMESPACE_PATTERN` (`^[a-z][a-z0-9]*$`).
fn is_extension_namespace(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_lowercase() && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Prefixes an unprefixed extension member name with `<namespace>__`, leaving
/// already-prefixed or namespaced names untouched for downstream checks.
pub(super) fn prefix_extension_member(namespace: &str, id: &str) -> String {
    if id.contains("__") {
        id.to_owned()
    } else {
        format!("{namespace}__{id}")
    }
}

struct ExtensionPropExtras<'a> {
    protected_ids: &'a HashSet<String>,
    origins: &'a BTreeMap<String, String>,
    immutable_after_create_ids: &'a HashSet<String>,
    prop_markings: &'a BTreeMap<String, Vec<String>>,
    defaults: &'a BTreeMap<String, Value>,
}

impl DefinitionCompiler<'_> {
    /// Extracts `(target_arg, spec_members)` from a two-argument `Norn.extendType` call.
    pub(super) fn extend_type_parts(
        &self,
        checker: &mut Checker,
        call: P<Node>,
    ) -> Result<(P<Node>, Members), CompileError> {
        let [target_arg, spec_arg] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "Norn.extendType takes a target type and an extension specification object",
                call,
            ));
        };
        let members = self.closed_record(
            checker,
            *spec_arg,
            EXTEND_TYPE_ALLOWED,
            &["namespace", "title", "version"],
        )?;
        Ok((*target_arg, members))
    }

    /// Resolves the qualified target object type name of a `Norn.extendType` call.
    pub(crate) fn extension_target_name(
        &self,
        checker: &mut Checker,
        call: P<Node>,
    ) -> Result<String, CompileError> {
        let (target_arg, _) = self.extend_type_parts(checker, call)?;
        self.type_name(checker, target_arg, OBJECT_TYPES)
    }

    /// Resolves `(objectKind, entityArtifactVersion)` for an action effect target
    /// pointing at a `Norn.extendType`, `Norn.type`, string type name, or `{ name, version }` pin.
    pub(super) fn effect_target_ref(
        &self,
        checker: &mut Checker,
        effect_members: &Members,
        action_members: &Members,
        effect_node: P<Node>,
    ) -> Result<(String, String), CompileError> {
        let type_node = Self::member(effect_members, "type", effect_node)?;
        let explicit_ver = effect_members
            .get("entityArtifactVersion")
            .map(|n| self.string(checker, n))
            .transpose()?;
        let deref = self.deref(checker, type_node)?;

        if is_string_literal_like(deref) {
            let name = deref.text().to_owned();
            let ver = explicit_ver
                .or_else(|| self.find_entity_dep_version(checker, action_members, &name))
                .ok_or_else(|| {
                    CompileError::new(
                        "NORN-FLOW-LITERAL",
                        format!(
                            "effect targeting {name:?} requires entityArtifactVersion or a \
                             matching entity dependency pin"
                        ),
                        type_node,
                    )
                })?;
            return Ok((name, ver));
        }

        if deref.kind() == Kind::ObjectLiteralExpression {
            let pin =
                self.closed_record(checker, deref, &["name", "version"], &["name", "version"])?;
            let name = self.string(checker, Self::member(&pin, "name", deref)?)?;
            let ver = match explicit_ver {
                Some(v) => v,
                None => self.string(checker, Self::member(&pin, "version", deref)?)?,
            };
            return Ok((name, ver));
        }

        if deref.kind() == Kind::CallExpression
            && self.call_id(checker, deref).as_deref() == Some(EXTEND_TYPE)
        {
            return self.extension_target_ref(checker, deref, explicit_ver, action_members);
        }

        let (name, ver) = self.type_ref(
            checker,
            type_node,
            OBJECT_TYPES,
            "a Norn.type, Norn.extendType, or qualified type name",
        )?;
        Ok((name, explicit_ver.unwrap_or(ver)))
    }

    fn extension_target_ref(
        &self,
        checker: &mut Checker,
        call: P<Node>,
        explicit_ver: Option<String>,
        action_members: &Members,
    ) -> Result<(String, String), CompileError> {
        let (target_arg, spec) = self.extend_type_parts(checker, call)?;
        let target_deref = self.deref(checker, target_arg)?;
        let (target_name, local_target_ver) = if is_string_literal_like(target_deref) {
            (target_deref.text().to_owned(), None)
        } else {
            let (name, ver) =
                self.type_ref(checker, target_arg, OBJECT_TYPES, "a Norn.type definition")?;
            (name, Some(ver))
        };
        let target_ver = if let Some(v) = explicit_ver {
            v
        } else if let Some(tv) = spec.get("targetVersion") {
            self.string(checker, tv)?
        } else if let Some(v) = local_target_ver {
            v
        } else if let Some(v) = self.find_entity_dep_version(checker, &spec, &target_name) {
            v
        } else if let Some(v) = self.find_entity_dep_version(checker, action_members, &target_name)
        {
            v
        } else {
            self.string(checker, Self::member(&spec, "version", call)?)?
        };
        Ok((target_name, target_ver))
    }

    fn find_entity_dep_version(
        &self,
        checker: &mut Checker,
        members: &Members,
        object_kind: &str,
    ) -> Option<String> {
        let expected_id = format!("{object_kind}.entity");
        let deps_node = members.get("dependencies")?;
        let items = self.list(checker, deps_node).ok()?;
        for item in items {
            if let Ok(pin) = self.decision_dependency(checker, item)
                && pin.artifact_id == expected_id
            {
                return Some(pin.version);
            }
        }
        None
    }

    /// Lowers `Norn.extendType(targetType, spec)` to an `EntityIR` v2 `objectTypeExtension`.
    pub(crate) fn compile_extend_type(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        options: &EnvelopeOptions,
    ) -> Result<LoweredDef, CompileError> {
        let (target_arg, members) = self.extend_type_parts(checker, call)?;
        let target = self.type_name(checker, target_arg, OBJECT_TYPES)?;
        if !is_object_type_name(&target) {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                format!(
                    "extension target {target:?} must be a dotted lower-case namespace and a \
                     PascalCase name (commerce.SalesOrder)"
                ),
                target_arg,
            ));
        }

        let ns_node = Self::member(&members, "namespace", call)?;
        let namespace = self.string(checker, ns_node)?;
        if !is_extension_namespace(&namespace) {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                format!(
                    "extension namespace {namespace:?} must be one lower-case alphanumeric \
                     segment ([a-z][a-z0-9]*)"
                ),
                ns_node,
            ));
        }

        let title = self.string(checker, Self::member(&members, "title", call)?)?;
        let version = self.string(checker, Self::member(&members, "version", call)?)?;
        let artifact_id = match members.get("id") {
            Some(node) => self.string(checker, node)?,
            None => format!("{namespace}.{target}.extension"),
        };
        let description = members
            .get("description")
            .map(|n| self.string(checker, n))
            .transpose()?;

        let mut dependencies: Vec<DependencyPin> = Vec::new();
        if let Some(deps_node) = members.get("dependencies") {
            for pin in self.list(checker, deps_node)? {
                dependencies.push(self.decision_dependency(checker, pin)?);
            }
        }

        let (projected, object_fields) =
            self.project_extension_members(checker, expansion, &members, call)?;
        let raw_ids: Vec<String> = projected.iter().map(|p| p.id.clone()).collect();
        let accepted_ids: Vec<String> = raw_ids
            .iter()
            .flat_map(|id| {
                let norm = prefix_extension_member(&namespace, id);
                if norm == *id {
                    vec![id.clone()]
                } else {
                    vec![id.clone(), norm]
                }
            })
            .collect();
        let norm_props: Vec<ProjectedProperty> = projected
            .into_iter()
            .map(|mut p| {
                p.id = prefix_extension_member(&namespace, &p.id);
                p
            })
            .collect();
        if projected_uses_ucum(&norm_props) {
            push_pin_if_absent(&mut dependencies, Some(&artifact_id), core_units_pin());
        }

        let mut defaults = self.collect_ext_defaults(checker, &members, &raw_ids, &namespace)?;
        let mut prop_markings =
            self.collect_ext_markings(checker, &members, &accepted_ids, &namespace)?;
        if let Some(fields) = &object_fields {
            merge_ext_field_extras(fields, &namespace, &mut defaults, &mut prop_markings, call)?;
        }
        let protected_ids =
            self.collect_ext_prop_set(checker, &members, &raw_ids, &namespace, "protected")?;
        let origins = self.collect_ext_origins(checker, &members, &raw_ids, &namespace)?;
        let immutable_ids = self.collect_ext_prop_set(
            checker,
            &members,
            &raw_ids,
            &namespace,
            "immutableAfterCreate",
        )?;

        let localized = self.localized(checker, &members)?;
        let member_labels =
            self.collect_ext_member_labels(checker, &members, &accepted_ids, &namespace)?;

        let props_json = build_extension_properties(
            &norm_props,
            &ExtensionPropExtras {
                protected_ids: &protected_ids,
                origins: &origins,
                immutable_after_create_ids: &immutable_ids,
                prop_markings: &prop_markings,
                defaults: &defaults,
            },
        );

        let links_json = self.collect_ext_links(
            checker,
            &members,
            object_fields.as_deref(),
            &namespace,
            call,
        )?;

        let mut ext_obj = Map::new();
        ext_obj.insert("namespace".to_owned(), Value::String(namespace.clone()));
        ext_obj.insert("target".to_owned(), Value::String(target.clone()));
        if let Some(desc) = description {
            ext_obj.insert("description".to_owned(), Value::String(desc));
        }
        if !props_json.is_empty() {
            ext_obj.insert("properties".to_owned(), Value::Array(props_json));
        }
        if !links_json.is_empty() {
            ext_obj.insert("links".to_owned(), Value::Array(links_json));
        }

        let mut payload = Map::new();
        payload.insert("entityVersion".to_owned(), Value::String("2.0".to_owned()));
        payload.insert("objectTypeExtension".to_owned(), Value::Object(ext_obj));

        let artifact = build_envelope_checked(
            EnvelopeMeta {
                kind: "entity".to_owned(),
                artifact_id,
                namespace,
                name: title,
                version,
                dependencies: pinned_dependencies(&dependencies, "entity"),
            },
            Value::Object(payload),
            options,
            call,
        )?;
        Self::assert_expansion(expansion, &artifact, call)?;
        let entries = build_label_entries(
            &LabelTarget::ObjectType(target),
            &localized,
            Some(&member_labels),
        );
        let labels = build_labels_artifact(&artifact, entries, options, call)?;
        Ok(LoweredDef {
            artifact,
            labels,
            at: Some(self.at(call)),
        })
    }

    /// Builds the merged [`SubjectSchema`] (target properties + extension properties)
    /// for a `Norn.extendType` handle referenced in an action slice.
    pub(crate) fn extension_subject_schema(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        seen: &mut HashSet<P<Node>>,
    ) -> Result<SubjectSchema, CompileError> {
        let (target_arg, members) = self.extend_type_parts(checker, call)?;
        let namespace = self.string(checker, Self::member(&members, "namespace", call)?)?;
        let target_deref = self.deref(checker, target_arg)?;
        let (mut properties, mut temporal, mut core_fields) =
            if is_string_literal_like(target_deref) {
                (BTreeMap::new(), BTreeMap::new(), BTreeMap::new())
            } else {
                let (t_call, t_members) =
                    self.referenced(checker, target_arg, OBJECT_TYPES, "a Norn.type definition")?;
                let base =
                    self.subject_schema(checker, expansion, t_call, &t_members, false, seen)?;
                let props = if let ValueSchema::Object(obj) = base.schema {
                    obj.properties
                } else {
                    BTreeMap::new()
                };
                (props, base.temporal, base.core_fields)
            };
        let (projected, _) = self.project_extension_members(checker, expansion, &members, call)?;
        for prop in projected {
            let id = prefix_extension_member(&namespace, &prop.id);
            let declared = prop.projection.prop_type;
            let core_ty = property_type_to_core(&declared, prop.projection.nullable);
            core_fields.insert(id.clone(), SubjectCoreMember::Property(core_ty));
            let resolved = resolve_law_property_type(&declared);
            match &resolved {
                PropertyType::Date => {
                    temporal.insert(id.clone(), TemporalKind::Date);
                }
                PropertyType::Timestamp { .. } => {
                    temporal.insert(id.clone(), TemporalKind::Timestamp);
                }
                PropertyType::Text { .. }
                | PropertyType::Integer { .. }
                | PropertyType::Decimal(_)
                | PropertyType::DecimalBinding { .. }
                | PropertyType::Boolean
                | PropertyType::Duration
                | PropertyType::JsonExt
                | PropertyType::Enum { .. }
                | PropertyType::Ref { .. } => {
                    temporal.remove(&id);
                }
            }
            let base = match resolved {
                PropertyType::Integer { .. } => ValueSchema::integer(),
                PropertyType::Decimal(_) | PropertyType::DecimalBinding { .. } => {
                    ValueSchema::number()
                }
                PropertyType::Boolean => ValueSchema::boolean(),
                PropertyType::JsonExt => ValueSchema::json_value(),
                PropertyType::Enum { values } => {
                    ValueSchema::text_enum(values.into_iter().map(|v| v.value).collect())
                }
                PropertyType::Timestamp { .. } => ValueSchema::temporal(TemporalSchema::Timestamp),
                PropertyType::Date => ValueSchema::temporal(TemporalSchema::Date),
                PropertyType::Text { .. } | PropertyType::Duration | PropertyType::Ref { .. } => {
                    ValueSchema::text()
                }
            };
            properties.insert(
                id,
                if prop.projection.nullable {
                    ValueSchema::nullable(base)
                } else {
                    base
                },
            );
        }
        Ok(SubjectSchema {
            schema: ValueSchema::object(ObjectSchema::record(properties, &[])),
            temporal,
            settings: None,
            core_fields,
            core_settings: BTreeMap::new(),
        })
    }

    fn project_extension_members(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        call: P<Node>,
    ) -> Result<
        (
            Vec<ProjectedProperty>,
            Option<std::rc::Rc<super::def_fields::ObjectFields>>,
        ),
        CompileError,
    > {
        if members.has("fields") && members.has("properties") {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "declare either fields or properties, not both",
                call,
            ));
        }
        if let Some(fields_node) = members.get("fields") {
            let fields = self.object_fields(checker, expansion, fields_node)?;
            return Ok((fields.projected.clone(), Some(fields)));
        }
        if let Some(props_node) = members.get("properties") {
            let schema = self.schemas.read(checker, props_node)?;
            return Ok((self.schemas.properties(&schema, expansion)?, None));
        }
        Ok((Vec::new(), None))
    }

    fn collect_ext_prop_set(
        &self,
        checker: &mut Checker,
        members: &Members,
        raw_ids: &[String],
        namespace: &str,
        field: &str,
    ) -> Result<HashSet<String>, CompileError> {
        let mut out = HashSet::new();
        if let Some(node) = members.get(field) {
            for item in self.list(checker, node)? {
                let raw = self.string(checker, item)?;
                let norm = resolve_ext_prop_key(&raw, raw_ids, namespace, field, item)?;
                if !out.insert(norm) {
                    return Err(CompileError::new(
                        "NORN-FLOW-LITERAL",
                        format!("{field} names {raw} twice"),
                        item,
                    ));
                }
            }
        }
        Ok(out)
    }

    fn collect_ext_origins(
        &self,
        checker: &mut Checker,
        members: &Members,
        raw_ids: &[String],
        namespace: &str,
    ) -> Result<BTreeMap<String, String>, CompileError> {
        let mut out = BTreeMap::new();
        if let Some(node) = members.get("origins") {
            for (key, value) in self.record(checker, node)?.iter() {
                let norm = resolve_ext_prop_key(key, raw_ids, namespace, "origins", value)?;
                let origin = self.string(checker, value)?;
                if !matches!(
                    origin.as_str(),
                    "caller" | "actor" | "receipt" | "derived" | "clock" | "default"
                ) {
                    return Err(CompileError::new(
                        "NORN-FLOW-LITERAL",
                        "origin must be one of caller, actor, receipt, derived, clock, default",
                        value,
                    ));
                }
                out.insert(norm, origin);
            }
        }
        Ok(out)
    }

    fn collect_ext_defaults(
        &self,
        checker: &mut Checker,
        members: &Members,
        raw_ids: &[String],
        namespace: &str,
    ) -> Result<BTreeMap<String, Value>, CompileError> {
        let mut out = BTreeMap::new();
        if let Some(node) = members.get("defaults") {
            for (key, value) in self.record(checker, node)?.iter() {
                let norm = resolve_ext_prop_key(key, raw_ids, namespace, "defaults", value)?;
                out.insert(norm, self.default_value(checker, value)?);
            }
        }
        Ok(out)
    }

    fn collect_ext_markings(
        &self,
        checker: &mut Checker,
        members: &Members,
        raw_ids: &[String],
        namespace: &str,
    ) -> Result<BTreeMap<String, Vec<String>>, CompileError> {
        let raw_map = self.property_markings(checker, members, raw_ids)?;
        Ok(raw_map
            .into_iter()
            .map(|(k, v)| (prefix_extension_member(namespace, &k), v))
            .collect())
    }

    fn collect_ext_member_labels(
        &self,
        checker: &mut Checker,
        members: &Members,
        raw_ids: &[String],
        namespace: &str,
    ) -> Result<MemberLabelsData, CompileError> {
        let raw = self.member_labels(checker, members, raw_ids)?;
        Ok(MemberLabelsData {
            property_labels: raw.property_labels.map(|entries| {
                entries
                    .into_iter()
                    .map(|(k, v)| (prefix_extension_member(namespace, &k), v))
                    .collect()
            }),
            value_labels: raw.value_labels.map(|entries| {
                entries
                    .into_iter()
                    .map(|(k, v)| (prefix_extension_member(namespace, &k), v))
                    .collect()
            }),
        })
    }

    fn collect_ext_links(
        &self,
        checker: &mut Checker,
        members: &Members,
        object_fields: Option<&super::def_fields::ObjectFields>,
        namespace: &str,
        call: P<Node>,
    ) -> Result<Vec<Value>, CompileError> {
        let mut links = Vec::new();
        let mut seen = BTreeSet::new();
        if let Some(links_node) = members.get("links") {
            for item in self.list(checker, links_node)? {
                let normalized = normalize_ext_link(self.compile_link(checker, item)?, namespace);
                if let Some(id) = normalized.get("id").and_then(Value::as_str) {
                    seen.insert(id.to_owned());
                }
                links.push(normalized);
            }
        }
        if let Some(fields) = object_fields {
            for link in &fields.links {
                let normalized = normalize_ext_link(link.clone(), namespace);
                if let Some(id) = normalized.get("id").and_then(Value::as_str)
                    && !seen.insert(id.to_owned())
                {
                    return Err(CompileError::new(
                        "NORN-FLOW-LITERAL",
                        "duplicate link id declared in both fields and links",
                        call,
                    ));
                }
                links.push(normalized);
            }
        }
        Ok(links)
    }
}

fn resolve_ext_prop_key(
    key: &str,
    raw_ids: &[String],
    namespace: &str,
    section: &str,
    node: P<Node>,
) -> Result<String, CompileError> {
    let candidate = prefix_extension_member(namespace, key);
    if raw_ids
        .iter()
        .any(|id| id == key || prefix_extension_member(namespace, id) == candidate)
    {
        return Ok(candidate);
    }
    Err(CompileError::new(
        "NORN-FLOW-LITERAL",
        format!("{section} names undeclared property {key}"),
        node,
    ))
}

fn merge_ext_field_extras(
    fields: &super::def_fields::ObjectFields,
    namespace: &str,
    defaults: &mut BTreeMap<String, Value>,
    prop_markings: &mut BTreeMap<String, Vec<String>>,
    call: P<Node>,
) -> Result<(), CompileError> {
    for (key, value) in &fields.defaults {
        let norm = prefix_extension_member(namespace, key);
        if defaults.insert(norm, value.clone()).is_some() {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "declare a field default in either fields or defaults, not both",
                call,
            ));
        }
    }
    for (key, marks) in &fields.marks {
        let norm = prefix_extension_member(namespace, key);
        let merged: BTreeSet<String> = prop_markings
            .get(&norm)
            .into_iter()
            .flatten()
            .chain(marks)
            .cloned()
            .collect();
        prop_markings.insert(norm, merged.into_iter().collect());
    }
    Ok(())
}

fn normalize_ext_link(mut link: Value, namespace: &str) -> Value {
    if let Some(obj) = link.as_object_mut() {
        if let Some(id) = obj.get("id").and_then(Value::as_str).map(str::to_owned) {
            obj.insert(
                "id".to_owned(),
                Value::String(prefix_extension_member(namespace, &id)),
            );
        }
        if let Some(inv) = obj
            .get("inverse")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            obj.insert(
                "inverse".to_owned(),
                Value::String(prefix_extension_member(namespace, &inv)),
            );
        }
    }
    link
}

fn has_member(set: &HashSet<String>, id: &str) -> bool {
    set.contains(id)
}

fn build_extension_properties(
    projected: &[ProjectedProperty],
    extras: &ExtensionPropExtras<'_>,
) -> Vec<Value> {
    let mut props_json = Vec::with_capacity(projected.len());
    for p in projected {
        let mut obj = Map::new();
        if has_member(extras.protected_ids, &p.id) {
            obj.insert("protected".to_owned(), Value::Bool(true));
        }
        if let Some(origin) = extras.origins.get(&p.id) {
            obj.insert("origin".to_owned(), Value::String(origin.clone()));
        }
        if has_member(extras.immutable_after_create_ids, &p.id) {
            obj.insert("immutableAfterCreate".to_owned(), Value::Bool(true));
        }
        obj.insert("id".to_owned(), Value::String(p.id.clone()));
        if let Some(ms) = extras.prop_markings.get(&p.id)
            && !ms.is_empty()
        {
            obj.insert(
                "markings".to_owned(),
                Value::Array(ms.iter().cloned().map(Value::String).collect()),
            );
        }
        obj.insert("type".to_owned(), p.projection.prop_type.to_json());
        if p.projection.nullable {
            let mut c = Map::new();
            c.insert("nullable".to_owned(), Value::Bool(true));
            obj.insert("constraints".to_owned(), Value::Object(c));
        }
        if let Some(def_val) = extras.defaults.get(&p.id) {
            obj.insert("default".to_owned(), def_val.clone());
        }
        props_json.push(Value::Object(obj));
    }
    props_json
}
