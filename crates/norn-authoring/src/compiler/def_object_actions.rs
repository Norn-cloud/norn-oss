//! Action shorthand and bounded property selection.
use serde_json::{Map, Value, json};
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_actions::{ActionEffectBundle, ActionParts};
use super::def_auto_deps::ActionAutoDeps;
use super::def_fields::{apply_measure_action_input, field_error};
use super::def_helpers::{ACCESS, DefinitionCompiler, LoweredDef, Members, OBJECT_TYPES};
use super::schema::{ProjectedProperty, SchemaProjection, TemporalWire};
use super::types::{CompileError, EnvelopeOptions};
use super::value_schema::{ExpansionBudget, ObjectSchema, ValueSchema};
use super::value_types::PropertyType;

impl DefinitionCompiler<'_> {
    pub(super) fn action_shorthand(
        &self,
        checker: &mut Checker,
        node: P<Node>,
    ) -> Result<(String, Members), CompileError> {
        let call = self.deref(checker, node)?;
        if call.kind() != Kind::CallExpression {
            return Err(field_error(
                "an owned action uses create, update or transition",
                node,
            ));
        }
        let id = self.call_id(checker, call);
        let mode = match id.as_deref() {
            Some("@norn/authoring#Norn.create") => "create_only",
            Some("@norn/authoring#Norn.update") => "update_only",
            Some("@norn/authoring#Norn.transition") => "fire_transition",
            _ => {
                return Err(field_error(
                    "an owned action uses create, update or transition",
                    node,
                ));
            }
        };
        let members = self.meta(
            checker,
            call,
            &[
                "id",
                "title",
                "description",
                "scopeRequired",
                "idempotent",
                "ledgered",
                "ledgerCategory",
                "input",
                "output",
                "inputLabels",
                "inputGroups",
                "objectIdField",
                "lifecycle",
                "transition",
                "setFields",
                "slice",
                "aggregates",
                "derive",
                "preconditions",
                "createLinks",
                "commands",
                "synchronousRule",
                "writes",
                "quantityEffect",
                "compensation",
                "dependencies",
                "access",
                "sliceReadPolicy",
                "fromCaller",
                "independentOf",
                "distinctFrom",
                "acknowledge",
                "interval",
                "label",
                "localizedDescription",
                "needsReview",
            ],
        )?;
        if mode != "fire_transition"
            && (members.has("lifecycle") || members.has("transition") || members.has("setFields"))
        {
            return Err(field_error(
                "lifecycle, transition and setFields belong to a transition action",
                node,
            ));
        }
        Ok((mode.to_owned(), members))
    }

    pub(super) fn compile_object_action(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        options: &EnvelopeOptions,
        owner: P<Node>,
        name: &str,
        node: P<Node>,
    ) -> Result<LoweredDef, CompileError> {
        let object = self.object_members(checker, owner)?;
        let object_name = self.string(checker, Self::member(&object, "name", owner)?)?;
        let (mode, members) = self.action_shorthand(checker, node)?;
        let id = self.owned_id(checker, &members, &object_name, name, node)?;
        let title = members
            .get("title")
            .map(|n| self.string(checker, n))
            .transpose()?
            .unwrap_or_else(|| name.to_owned());
        let version = self.object_version(checker, &object, owner)?;
        let key = members
            .get("objectIdField")
            .map(|n| self.string(checker, n))
            .transpose()?
            .unwrap_or_else(|| "id".to_owned());
        let props = self.effective_object_properties(checker, expansion, &object, owner)?;
        let key_schema =
            select_fields(&props, std::slice::from_ref(&key), node, false).or_else(|err| {
                if object.has("extends") {
                    Ok(ObjectSchema::record_ordered(
                        vec![(key.clone(), ValueSchema::text())],
                        &[],
                    ))
                } else {
                    Err(err)
                }
            })?;
        let transition = mode == "fire_transition";
        let measure = if transition {
            None
        } else {
            self.object_measure(checker, expansion, &object)?
        };
        let mut input = if members.has("input") {
            self.read_action_schema(checker, expansion, &members, node, "input", true)?
        } else if transition || (props.is_empty() && object.has("extends")) {
            key_schema.clone()
        } else {
            let names = props.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
            select_fields(&props, &names, node, true)?
        };
        let active_measure = measure.filter(|m| input.properties.contains_key(&m.field_name));
        if let Some(m) = &active_measure {
            apply_measure_action_input(m, &mut input, !members.has("input"));
        }
        if !input.required.contains(&key) {
            return Err(field_error(
                "action input must require the object ID field",
                node,
            ));
        }
        let output = if members.has("output") {
            self.read_action_schema(checker, expansion, &members, node, "output", false)?
        } else {
            key_schema
        };
        self.apply_action_input_ui(checker, &members, &mut input)?;
        let access = if members.has("access") {
            None
        } else if let Some(sec) = object.get("security") {
            let spec = self.record(checker, sec)?;
            let policy = self.owned_id(checker, &spec, &object_name, "access", sec)?;
            Some(json!({"artifactId":format!("{policy}.policy"),"version":version}))
        } else {
            None
        };
        let access_for_deps = match members.get("access") {
            Some(acc) => Some(self.compile_access_ref(checker, acc)?),
            None => access.clone(),
        };
        let mut extra_deps = Vec::new();
        let self_artifact_id = format!("{id}.action");
        self.append_action_auto_deps(
            checker,
            &members,
            &ActionAutoDeps {
                self_artifact_id: &self_artifact_id,
                owner_entity: Some((&object_name, &version)),
                access_value: access_for_deps.as_ref(),
                input_schema: &input,
                output_schema: &output,
            },
            &mut extra_deps,
        )?;
        let (env_deps, sync_rule) =
            self.collect_action_deps_and_sync_rule(checker, &members, extra_deps)?;
        let effect = if transition {
            let lifecycle = self.string(checker, Self::member(&members, "lifecycle", node)?)?;
            let movement = self.string(checker, Self::member(&members, "transition", node)?)?;
            let mut obj = json!({"kind":"fire_transition","objectKind":object_name,"objectIdField":key,"entityArtifactId":format!("{object_name}.entity"),"entityArtifactVersion":version,"lifecycle":lifecycle,"transition":movement});
            if let Some(set_fields) = members.get("setFields") {
                let map = self.string_map(checker, set_fields)?;
                if !map.is_empty()
                    && let Some(record) = obj.as_object_mut()
                {
                    record.insert("setFields".to_owned(), serde_json::Value::Object(map));
                }
            }
            obj
        } else {
            json!({"kind":"upsert_input_object","objectKind":object_name,"objectIdField":key,"entityArtifactId":format!("{object_name}.entity"),"entityArtifactVersion":version,"writeMode":{"kind":mode}})
        };
        self.finish_action(
            checker,
            expansion,
            node,
            options,
            &members,
            ActionParts {
                id,
                title,
                version,
                input_schema: input,
                output_schema: output,
                effect: ActionEffectBundle {
                    json: Some(effect),
                    measure: active_measure,
                },
                owned_child_deps: Vec::new(),
                env_deps,
                sync_rule,
                access,
            },
        )
    }

    pub(super) fn pick_action_schema(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        temporal_wire: bool,
    ) -> Result<ObjectSchema, CompileError> {
        let [handle, keys] = call.as_call_expression().arguments().nodes() else {
            return Err(field_error(
                "pick takes an object handle and literal keys",
                call,
            ));
        };
        let (object, members) =
            self.referenced(checker, *handle, OBJECT_TYPES, "an object handle")?;
        let props = self.effective_object_properties(checker, expansion, &members, object)?;
        let list = Self::unwrap(*keys);
        if list.kind() != Kind::ArrayLiteralExpression
            || !list
                .as_array_literal_expression()
                .elements
                .nodes()
                .iter()
                .all(|n| n.kind() == Kind::StringLiteral)
        {
            return Err(field_error(
                "pick keys must be a literal array of property names",
                list,
            ));
        }
        let keys = self.strings(checker, list)?;
        select_fields(&props, &keys, list, temporal_wire)
    }

    pub(super) fn compile_access_ref(
        &self,
        checker: &mut Checker,
        input: P<Node>,
    ) -> Result<Value, CompileError> {
        let mut target = input;
        let unwrapped = Self::unwrap(input);
        if unwrapped.kind() == Kind::ArrowFunction {
            let arrow = unwrapped.as_arrow_function();
            let is_async = arrow
                .modifiers()
                .is_some_and(|m| m.nodes().iter().any(|n| n.kind() == Kind::AsyncKeyword));
            let has_params = arrow
                .parameters()
                .is_some_and(|params| !params.nodes().is_empty());
            let Some(body) = arrow.body() else {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "access thunk must return a Norn.access definition",
                    input,
                ));
            };
            if is_async || has_params || body.kind() == Kind::Block {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "access thunk must be a zero-argument arrow returning a Norn.access definition",
                    input,
                ));
            }
            target = body;
        }
        if self.deref(checker, target)?.kind() == Kind::CallExpression {
            let (call, members) = self.referenced(
                checker,
                target,
                &[ACCESS],
                "a Norn.access definition (or { artifactId, version? })",
            )?;
            let mut obj = Map::new();
            obj.insert(
                "artifactId".to_owned(),
                Value::String(format!(
                    "{}.policy",
                    self.string(checker, Self::member(&members, "id", call)?)?
                )),
            );
            obj.insert(
                "version".to_owned(),
                Value::String(self.string(checker, Self::member(&members, "version", call)?)?),
            );
            return Ok(Value::Object(obj));
        }
        let m = self.closed_record(checker, target, &["artifactId", "version"], &["artifactId"])?;
        let aid_node = Self::member(&m, "artifactId", target)?;
        let artifact_id = self.string(checker, aid_node)?;
        if artifact_id.strip_suffix(".policy").is_none() {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "access names a policy artifact: <policy id>.policy",
                aid_node,
            ));
        }
        let mut obj = Map::new();
        obj.insert("artifactId".to_owned(), Value::String(artifact_id));
        if let Some(v) = m.get("version") {
            obj.insert(
                "version".to_owned(),
                Value::String(self.string(checker, v)?),
            );
        }
        Ok(Value::Object(obj))
    }
}

fn select_fields(
    props: &[ProjectedProperty],
    keys: &[String],
    at: P<Node>,
    temporal_wire: bool,
) -> Result<ObjectSchema, CompileError> {
    let by_name: std::collections::BTreeMap<_, _> =
        props.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut result = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for key in keys {
        if !seen.insert(key) {
            return Err(field_error("pick keys must be distinct", at));
        }
        let field = by_name
            .get(key.as_str())
            .ok_or_else(|| field_error("unknown selected field", at))?;
        let ty = &field.projection.prop_type;
        let schema = match ty {
            PropertyType::Text { .. } => ValueSchema::text(),
            PropertyType::Enum { values } => {
                ValueSchema::text_enum(values.iter().map(|v| v.value.clone()).collect())
            }
            PropertyType::Integer { .. }
            | PropertyType::Decimal(_)
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean
            | PropertyType::Timestamp { .. }
            | PropertyType::Date
            | PropertyType::Duration
            | PropertyType::JsonExt
            | PropertyType::Ref { .. } => {
                SchemaProjection::closed_value_type(at, ty, TemporalWire::typed_if(temporal_wire))?
            }
        };
        result.push((
            key.clone(),
            if field.projection.nullable {
                ValueSchema::nullable(schema)
            } else {
                schema
            },
        ));
    }
    Ok(ObjectSchema::record_ordered(result, &[]))
}
