//! Auto-inferred artifact dependencies and decision auto-slice synthesis.
//!
//! Emits acyclic pins from authored handles (`extends`, `implements`,
//! `ownedCollections`, UCUM `core.units`, `slice`, `triggers`, `writes`,
//! `effect`, `createLinks`, `compensation`, `access`, `rules[].resourceType`)
//! without creating `Entity <-> Entity` link cycles or `Policy -> Action`
//! back-edges.

use serde_json::Value;
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::{
    ACTIONS, DefinitionCompiler, EXTEND_TYPE, INTERFACE, INTERFACES, Members, OBJECT_TYPES,
};
use super::schema::{NullableMode, ProjectedProperty};
use super::types::{CompileError, DependencyPin, is_string_literal_like, push_pin_if_absent};
use super::value_schema::{ExpansionBudget, ObjectSchema, ValueSchema};
use super::value_types::PropertyType;

const CORE_UNITS_ARTIFACT_ID: &str = "core.units";
const CORE_UNITS_VERSION: &str = "1.0.0";

/// Returns `true` when any projected property uses a UCUM `unit` or `perUnit`.
#[must_use]
pub(crate) fn projected_uses_ucum(projected: &[ProjectedProperty]) -> bool {
    projected.iter().any(|prop| {
        if let PropertyType::Decimal(dec) = &prop.projection.prop_type {
            dec.denomination
                .unit
                .as_ref()
                .is_some_and(|u| u.system == "ucum")
                || dec
                    .denomination
                    .per_unit
                    .as_ref()
                    .is_some_and(|u| u.system == "ucum")
        } else {
            false
        }
    })
}

fn core_units_pin() -> DependencyPin {
    DependencyPin {
        artifact_id: CORE_UNITS_ARTIFACT_ID.to_owned(),
        version: CORE_UNITS_VERSION.to_owned(),
        kind: Some("entity".to_owned()),
    }
}

impl DefinitionCompiler<'_> {
    /// Resolves a type/interface handle to a dependency pin, returning `None`
    /// for string literals or unresolved handles.
    pub(crate) fn try_type_pin(
        &self,
        checker: &mut Checker,
        input: P<Node>,
        kinds: &[&str],
    ) -> Option<DependencyPin> {
        let deref = self.deref(checker, input).ok()?;
        if is_string_literal_like(deref) || deref.kind() != Kind::CallExpression {
            return None;
        }
        let call_id = self.call_id(checker, deref)?;
        if call_id == EXTEND_TYPE {
            let arg0 = deref
                .as_call_expression()
                .arguments()
                .nodes()
                .first()
                .copied()?;
            let ext_members = self.record(checker, arg0).ok()?;
            let target = ext_members.get("target")?;
            return self.try_type_pin(checker, target, kinds);
        }
        let (call, members) = self.referenced(checker, input, kinds, "").ok()?;
        let name = self
            .string(checker, Self::member(&members, "name", call).ok()?)
            .ok()?;
        let version = self.object_version(checker, &members, call).ok()?;
        let suffix = if self.call_id(checker, call).as_deref() == Some(INTERFACE) {
            "interface"
        } else {
            "entity"
        };
        Some(DependencyPin {
            artifact_id: format!("{name}.{suffix}"),
            version,
            kind: Some("entity".to_owned()),
        })
    }

    /// Resolves an action handle (standalone or object-owned) to a dependency pin.
    pub(crate) fn try_action_pin(
        &self,
        checker: &mut Checker,
        input: P<Node>,
    ) -> Option<DependencyPin> {
        if let Ok(Some((owner, name, node))) = self.owned_action(checker, input) {
            let object = self.object_members(checker, owner).ok()?;
            let object_name = self
                .string(checker, Self::member(&object, "name", owner).ok()?)
                .ok()?;
            let version = self.object_version(checker, &object, owner).ok()?;
            let (_, spec) = self.action_shorthand(checker, node).ok()?;
            let id = self
                .owned_id(checker, &spec, &object_name, &name, node)
                .ok()?;
            return Some(DependencyPin {
                artifact_id: format!("{id}.action"),
                version,
                kind: Some("action".to_owned()),
            });
        }
        let deref = self.deref(checker, input).ok()?;
        if is_string_literal_like(deref) || deref.kind() != Kind::CallExpression {
            return None;
        }
        let (call, members) = self.referenced(checker, input, ACTIONS, "").ok()?;
        let id = self
            .string(checker, Self::member(&members, "id", call).ok()?)
            .ok()?;
        let version = self
            .string(checker, Self::member(&members, "version", call).ok()?)
            .ok()?;
        Some(DependencyPin {
            artifact_id: format!("{id}.action"),
            version,
            kind: Some("action".to_owned()),
        })
    }

    /// Appends auto-inferred acyclic pins for an object type artifact.
    pub(crate) fn append_entity_auto_deps(
        &self,
        checker: &mut Checker,
        members: &Members,
        self_artifact_id: &str,
        projected: &[ProjectedProperty],
        deps: &mut Vec<DependencyPin>,
    ) -> Result<(), CompileError> {
        if let Some(ext) = members.get("extends")
            && let Some(pin) = self.try_type_pin(checker, ext, OBJECT_TYPES)
        {
            push_pin_if_absent(deps, Some(self_artifact_id), pin);
        }
        if let Some(impls_node) = members.get("implements") {
            for item in self.list(checker, impls_node)? {
                if !self.is_trait_handle(checker, item)?
                    && let Some(pin) = self.try_type_pin(checker, item, INTERFACES)
                {
                    push_pin_if_absent(deps, Some(self_artifact_id), pin);
                }
            }
        }
        if let Some(owned_node) = members.get("ownedCollections") {
            for item in self.list(checker, owned_node)? {
                if let Ok(cm) = self.record(checker, item)
                    && let Some(child_expr) = cm.get("childType")
                    && let Some(pin) = self.try_type_pin(checker, child_expr, OBJECT_TYPES)
                {
                    push_pin_if_absent(deps, Some(self_artifact_id), pin);
                }
            }
        }
        if projected_uses_ucum(projected) {
            push_pin_if_absent(deps, Some(self_artifact_id), core_units_pin());
        }
        Ok(())
    }

    /// Appends auto-inferred acyclic pins for an interface artifact.
    pub(crate) fn append_interface_auto_deps(
        &self,
        checker: &mut Checker,
        members: &Members,
        self_artifact_id: &str,
        projected: &[ProjectedProperty],
        deps: &mut Vec<DependencyPin>,
    ) -> Result<(), CompileError> {
        if let Some(ext_node) = members.get("extends") {
            for item in self.list(checker, ext_node)? {
                if let Some(pin) = self.try_type_pin(checker, item, INTERFACES) {
                    push_pin_if_absent(deps, Some(self_artifact_id), pin);
                }
            }
        }
        if projected_uses_ucum(projected) {
            push_pin_if_absent(deps, Some(self_artifact_id), core_units_pin());
        }
        Ok(())
    }

    /// Appends auto-inferred pins from `slice[].type` entries.
    pub(crate) fn append_slice_auto_deps(
        &self,
        checker: &mut Checker,
        members: &Members,
        self_artifact_id: &str,
        deps: &mut Vec<DependencyPin>,
    ) -> Result<(), CompileError> {
        if let Some(slice_node) = members.get("slice") {
            for entry in self.list(checker, slice_node)? {
                if let Ok(m) = self.record(checker, entry)
                    && let Some(type_node) = m.get("type")
                    && let Some(pin) = self.try_type_pin(checker, type_node, OBJECT_TYPES)
                {
                    push_pin_if_absent(deps, Some(self_artifact_id), pin);
                }
            }
        }
        Ok(())
    }

    /// Appends auto-inferred pins from `triggers[].type` and `slice[].type` for a decision.
    pub(crate) fn append_decision_auto_deps(
        &self,
        checker: &mut Checker,
        members: &Members,
        self_artifact_id: &str,
        deps: &mut Vec<DependencyPin>,
    ) -> Result<(), CompileError> {
        if let Some(trig_node) = members.get("triggers") {
            for entry in self.list(checker, trig_node)? {
                if let Ok(m) = self.record(checker, entry)
                    && let Some(type_node) = m.get("type")
                    && let Some(pin) = self.try_type_pin(checker, type_node, OBJECT_TYPES)
                {
                    push_pin_if_absent(deps, Some(self_artifact_id), pin);
                }
            }
        }
        self.append_slice_auto_deps(checker, members, self_artifact_id, deps)
    }

    /// Appends auto-inferred pins for an action (`slice`, `writes`, `effect`,
    /// `createLinks`, `compensation`, `access`).
    pub(crate) fn append_action_auto_deps(
        &self,
        checker: &mut Checker,
        members: &Members,
        self_artifact_id: &str,
        owner_entity: Option<(&str, &str)>,
        access_value: Option<&Value>,
        deps: &mut Vec<DependencyPin>,
    ) -> Result<(), CompileError> {
        if let Some((owner_name, owner_version)) = owner_entity {
            push_pin_if_absent(
                deps,
                Some(self_artifact_id),
                DependencyPin {
                    artifact_id: format!("{owner_name}.entity"),
                    version: owner_version.to_owned(),
                    kind: Some("entity".to_owned()),
                },
            );
        }
        self.append_slice_auto_deps(checker, members, self_artifact_id, deps)?;
        if let Some(writes_node) = members.get("writes") {
            for entry in self.list(checker, writes_node)? {
                if let Ok(m) = self.record(checker, entry)
                    && let Some(type_node) = m.get("type")
                    && let Some(pin) = self.try_type_pin(checker, type_node, OBJECT_TYPES)
                {
                    push_pin_if_absent(deps, Some(self_artifact_id), pin);
                }
            }
        }
        if let Some(effect_node) = members.get("effect")
            && let Ok(m) = self.record(checker, effect_node)
            && let Some(type_node) = m.get("type")
            && let Some(pin) = self.try_type_pin(checker, type_node, OBJECT_TYPES)
        {
            push_pin_if_absent(deps, Some(self_artifact_id), pin);
        }
        if let Some(cl_node) = members.get("createLinks") {
            for entry in self.list(checker, cl_node)? {
                if let Ok(m) = self.record(checker, entry) {
                    if let Some(target_node) = m.get("targetType")
                        && let Some(pin) = self.try_type_pin(checker, target_node, OBJECT_TYPES)
                    {
                        push_pin_if_absent(deps, Some(self_artifact_id), pin);
                    }
                    if let Some(src_node) = m.get("source")
                        && let Ok(sm) = self.record(checker, src_node)
                        && let Some(obj_node) = sm.get("objectType")
                        && let Some(pin) = self.try_type_pin(checker, obj_node, OBJECT_TYPES)
                    {
                        push_pin_if_absent(deps, Some(self_artifact_id), pin);
                    }
                }
            }
        }
        if let Some(comp_node) = members.get("compensation")
            && let Some(pin) = self.try_action_pin(checker, comp_node)
        {
            push_pin_if_absent(deps, Some(self_artifact_id), pin);
        }
        if let Some(acc) = access_value
            && let (Some(aid), Some(ver)) = (
                acc.get("artifactId").and_then(Value::as_str),
                acc.get("version").and_then(Value::as_str),
            )
        {
            push_pin_if_absent(
                deps,
                Some(self_artifact_id),
                DependencyPin {
                    artifact_id: aid.to_owned(),
                    version: ver.to_owned(),
                    kind: Some("policy".to_owned()),
                },
            );
        }
        Ok(())
    }

    /// Synthesizes `inputSchema.properties.slice` for a `Norn.decision` that
    /// declares `slice: [...]` while omitting `slice` from `input`.
    pub(crate) fn synthesize_decision_slice(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        slice_node: P<Node>,
    ) -> Result<ObjectSchema, CompileError> {
        let mut fields = Vec::new();
        let mut optional_names = Vec::new();
        for entry in self.list(checker, slice_node)? {
            let m = self.record(checker, entry)?;
            let name = self.string(checker, Self::member(&m, "name", entry)?)?;
            let type_expr = Self::member(&m, "type", entry)?;
            let deref_type = self.deref(checker, type_expr)?;
            let base_schema = if is_string_literal_like(deref_type) {
                ValueSchema::object(ObjectSchema::record_ordered(Vec::new(), &[]))
            } else {
                let node = self.schemas.read_entity_record(checker, type_expr, 0)?;
                self.schemas
                    .closed(&node, NullableMode::Any, true, expansion)?
            };
            let key_node = self.deref(checker, Self::member(&m, "key", entry)?)?;
            let is_array = !is_string_literal_like(key_node)
                && !matches!(
                    key_node.kind(),
                    Kind::ArrowFunction | Kind::FunctionExpression
                )
                && self
                    .record(checker, key_node)
                    .is_ok_and(|k| k.has("link") || k.has("predicate"));
            let is_optional = match m.get("optional") {
                Some(opt) => self.boolean(checker, opt)?,
                None => false,
            };
            if is_optional {
                optional_names.push(name.clone());
            }
            let entry_schema = if is_array {
                ValueSchema::array(base_schema)
            } else {
                base_schema
            };
            fields.push((name, entry_schema));
        }
        Ok(ObjectSchema::record_ordered(fields, &optional_names))
    }
}
