//! Action slice, predicate window, inferred context schema, and inferred write
//! lowering split out of [`super::def_action_effects`].

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::{
    DefinitionCompiler, DefinitionSource, EXTEND_TYPE, Members, OBJECT_TYPES,
};
use super::types::{CompileError, DependencyPin, is_string_literal_like};
use super::value_schema::{ExpansionBudget, ObjectSchema, ValueSchema};

impl DefinitionCompiler<'_> {
    pub(crate) fn compile_predicate_window(
        &self,
        checker: &mut Checker,
        input: P<Node>,
    ) -> Result<Value, CompileError> {
        let m = self.closed_record(
            checker,
            input,
            &["property", "start", "end", "startInclusive", "endInclusive"],
            &["property", "start", "end", "startInclusive", "endInclusive"],
        )?;
        let mut obj = Map::new();
        for key in ["property", "start", "end"] {
            obj.insert(
                key.to_owned(),
                Value::String(self.string(checker, Self::member(&m, key, input)?)?),
            );
        }
        for key in ["startInclusive", "endInclusive"] {
            obj.insert(
                key.to_owned(),
                Value::Bool(self.boolean(checker, Self::member(&m, key, input)?)?),
            );
        }
        Ok(Value::Object(obj))
    }

    pub(crate) fn compile_slice_entry(
        &self,
        checker: &mut Checker,
        input: P<Node>,
    ) -> Result<Value, CompileError> {
        let m = self.closed_record(
            checker,
            input,
            &["name", "type", "key", "optional"],
            &["name", "type", "key"],
        )?;
        let key_node = self.deref(checker, Self::member(&m, "key", input)?)?;
        let key_val = if is_string_literal_like(key_node) {
            if key_node.text() != "triggerObject" {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "a slice key is \"triggerObject\", a lambda (input => input.field), { property: { from, property } }, or { link: { from, link } }",
                    key_node,
                ));
            }
            Value::String("triggerObject".to_owned())
        } else if matches!(
            key_node.kind(),
            Kind::ArrowFunction | Kind::FunctionExpression
        ) {
            compile_slice_key_lambda(key_node)?
        } else {
            self.compile_slice_key_object(checker, key_node)?
        };
        let mut obj = Map::new();
        obj.insert(
            "name".to_owned(),
            Value::String(self.string(checker, Self::member(&m, "name", input)?)?),
        );
        obj.insert(
            "objectType".to_owned(),
            Value::String(self.type_name(
                checker,
                Self::member(&m, "type", input)?,
                OBJECT_TYPES,
            )?),
        );
        obj.insert("key".to_owned(), key_val);
        if let Some(opt) = m.get("optional")
            && self.boolean(checker, opt)?
        {
            obj.insert("optional".to_owned(), Value::Bool(true));
        }
        Ok(Value::Object(obj))
    }

    fn compile_slice_key_object(
        &self,
        checker: &mut Checker,
        key_node: P<Node>,
    ) -> Result<Value, CompileError> {
        let k = self.closed_record(
            checker,
            key_node,
            &["input", "property", "link", "parameter", "predicate"],
            &[],
        )?;
        let count = ["input", "property", "link", "parameter", "predicate"]
            .iter()
            .filter(|&&name| k.has(name))
            .count();
        if count != 1 {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a slice key is { input }, { property }, { link }, { parameter }, or { predicate }",
                key_node,
            ));
        }
        let mut key_obj = Map::new();
        if let Some(inp) = k.get("input") {
            let mut po = Map::new();
            po.insert("from".to_owned(), Value::String("input".to_owned()));
            po.insert(
                "property".to_owned(),
                Value::String(self.string(checker, inp)?),
            );
            key_obj.insert("property".to_owned(), Value::Object(po));
        } else if let Some(pred) = k.get("predicate") {
            key_obj.insert(
                "predicate".to_owned(),
                self.compile_slice_predicate(checker, pred)?,
            );
        } else if let Some(param) = k.get("parameter") {
            key_obj.insert(
                "parameter".to_owned(),
                self.compile_slice_parameter(checker, param)?,
            );
        } else if let Some(prop) = k.get("property") {
            let p =
                self.closed_record(checker, prop, &["from", "property"], &["from", "property"])?;
            let mut po = Map::new();
            po.insert(
                "from".to_owned(),
                Value::String(self.string(checker, Self::member(&p, "from", prop)?)?),
            );
            po.insert(
                "property".to_owned(),
                Value::String(self.string(checker, Self::member(&p, "property", prop)?)?),
            );
            key_obj.insert("property".to_owned(), Value::Object(po));
        } else if let Some(link) = k.get("link") {
            let l = self.closed_record(checker, link, &["from", "link"], &["from", "link"])?;
            let mut lo = Map::new();
            lo.insert(
                "from".to_owned(),
                Value::String(self.string(checker, Self::member(&l, "from", link)?)?),
            );
            lo.insert(
                "link".to_owned(),
                Value::String(self.string(checker, Self::member(&l, "link", link)?)?),
            );
            key_obj.insert("link".to_owned(), Value::Object(lo));
        }
        Ok(Value::Object(key_obj))
    }

    fn compile_slice_predicate(
        &self,
        checker: &mut Checker,
        pred: P<Node>,
    ) -> Result<Value, CompileError> {
        let p = self.closed_record(checker, pred, &["filter", "window", "maxItems"], &[])?;
        let mut po = Map::new();
        if let Some(fn_node) = p.get("filter") {
            let fmap = self.string_map(checker, fn_node)?;
            if !fmap.is_empty() {
                po.insert("filter".to_owned(), Value::Object(fmap));
            }
        }
        if let Some(win) = p.get("window") {
            po.insert(
                "window".to_owned(),
                self.compile_predicate_window(checker, win)?,
            );
        }
        if let Some(mi) = p.get("maxItems") {
            po.insert(
                "maxItems".to_owned(),
                Value::Number(self.whole_positive_int(checker, mi, "maxItems")?.into()),
            );
        }
        Ok(Value::Object(po))
    }

    fn compile_slice_parameter(
        &self,
        checker: &mut Checker,
        param: P<Node>,
    ) -> Result<Value, CompileError> {
        let p = self.closed_record(
            checker,
            param,
            &[
                "from",
                "settingKey",
                "effectiveAt",
                "precedence",
                "defaultFrom",
            ],
            &["from", "settingKey", "effectiveAt", "precedence"],
        )?;
        let mut prec = Vec::new();
        for scope_node in self.list(checker, Self::member(&p, "precedence", param)?)? {
            let sm = self.closed_record(
                checker,
                scope_node,
                &[
                    "orgId",
                    "tenantId",
                    "workspaceId",
                    "environmentId",
                    "businessUnitId",
                ],
                &[],
            )?;
            let mut so = Map::new();
            for (name, val) in sm.iter() {
                so.insert(name.to_owned(), Value::String(self.string(checker, val)?));
            }
            prec.push(Value::Object(so));
        }
        let mut po = Map::new();
        for key in ["from", "settingKey", "effectiveAt"] {
            po.insert(
                key.to_owned(),
                Value::String(self.string(checker, Self::member(&p, key, param)?)?),
            );
        }
        po.insert("precedence".to_owned(), Value::Array(prec));
        if let Some(df) = p.get("defaultFrom") {
            po.insert(
                "defaultFrom".to_owned(),
                Value::String(self.string(checker, df)?),
            );
        }
        Ok(Value::Object(po))
    }

    pub(crate) fn build_action_context_schema(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        members: &Members,
        input_schema: &ObjectSchema,
    ) -> Result<ObjectSchema, CompileError> {
        let mut root_props = BTreeMap::new();
        root_props.insert(
            "input".to_owned(),
            ValueSchema::object(input_schema.clone()),
        );

        let mut slice_props = BTreeMap::new();
        if let Some(slice_node) = members.get("slice") {
            for entry in self.list(checker, slice_node)? {
                let m = self.record(checker, entry)?;
                let name = self.string(checker, Self::member(&m, "name", entry)?)?;
                let type_expr = Self::member(&m, "type", entry)?;
                let deref_type = self.deref(checker, type_expr)?;
                let base_schema = if is_string_literal_like(deref_type) {
                    ValueSchema::json_value()
                } else if deref_type.kind() == Kind::CallExpression
                    && self.call_id(checker, deref_type).as_deref() == Some(EXTEND_TYPE)
                {
                    let mut seen = HashSet::new();
                    self.extension_subject_schema(checker, expansion, deref_type, &mut seen)?
                        .schema
                } else {
                    let (t_call, t_members) = self.referenced(
                        checker,
                        type_expr,
                        OBJECT_TYPES,
                        "a Norn.type definition",
                    )?;
                    let mut seen = HashSet::new();
                    self.subject_schema(checker, expansion, t_call, &t_members, false, &mut seen)?
                        .schema
                };
                let key_node = self.deref(checker, Self::member(&m, "key", entry)?)?;
                let is_predicate = !is_string_literal_like(key_node)
                    && !matches!(
                        key_node.kind(),
                        Kind::ArrowFunction | Kind::FunctionExpression
                    )
                    && self
                        .record(checker, key_node)
                        .is_ok_and(|k| k.has("predicate"));
                let is_optional = match m.get("optional") {
                    Some(opt) => self.boolean(checker, opt)?,
                    None => false,
                };
                let entry_schema = if is_predicate {
                    ValueSchema::array(base_schema)
                } else if is_optional {
                    ValueSchema::nullable(base_schema)
                } else {
                    base_schema
                };
                slice_props.insert(name, entry_schema);
            }
        }
        root_props.insert(
            "slice".to_owned(),
            ValueSchema::object(ObjectSchema::record(slice_props, &[])),
        );

        let mut agg_props = BTreeMap::new();
        if let Some(agg_node) = members.get("aggregates") {
            for entry in self.list(checker, agg_node)? {
                let m = self.record(checker, entry)?;
                let name = self.string(checker, Self::member(&m, "name", entry)?)?;
                let agg_spec = self.record(checker, Self::member(&m, "aggregate", entry)?)?;
                let kind = self.string(checker, Self::member(&agg_spec, "kind", entry)?)?;
                let schema = if kind == "count" {
                    ValueSchema::integer()
                } else {
                    ValueSchema::number()
                };
                agg_props.insert(name, schema);
            }
        }
        root_props.insert(
            "aggregates".to_owned(),
            ValueSchema::object(ObjectSchema::record(agg_props, &[])),
        );

        let mut actor_props = BTreeMap::new();
        actor_props.insert("subjectId".to_owned(), ValueSchema::text());
        root_props.insert(
            "actor".to_owned(),
            ValueSchema::object(ObjectSchema::record(actor_props, &[])),
        );

        let mut clock_props = BTreeMap::new();
        clock_props.insert("nowIso".to_owned(), ValueSchema::text());
        clock_props.insert("nowMillis".to_owned(), ValueSchema::integer());
        root_props.insert(
            "clock".to_owned(),
            ValueSchema::object(ObjectSchema::record(clock_props, &[])),
        );

        Ok(ObjectSchema::record(root_props, &[]))
    }

    pub(crate) fn compile_action_expr(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        target: ActionExprTarget<'_>,
        inferred_ctx: &mut Option<ObjectSchema>,
    ) -> Result<Value, CompileError> {
        let deref = self.deref(checker, target.expr_node)?;
        if matches!(deref.kind(), Kind::ArrowFunction | Kind::FunctionExpression) {
            if inferred_ctx.is_none() {
                *inferred_ctx = Some(self.build_action_context_schema(
                    checker,
                    expansion,
                    target.members,
                    target.input_schema,
                )?);
            }
            if let Some(ctx_schema) = inferred_ctx.as_ref() {
                self.source_map.push(DefinitionSource {
                    artifact_id: target.artifact_id.to_owned(),
                    pointer: target.pointer.to_owned(),
                    at: self.at(target.expr_node),
                });
                if let Some(opt_field) = target.optional_input_field {
                    let mut adjusted = ctx_schema.clone();
                    if let Some(ValueSchema::Object(input_obj)) =
                        adjusted.properties.get_mut("input")
                        && let Some(prop) = input_obj.properties.get_mut(opt_field)
                        && !matches!(prop, ValueSchema::Nullable(_))
                    {
                        let inner = prop.clone();
                        *prop = ValueSchema::nullable(inner);
                    }
                    return self.context_lambda_core(
                        checker,
                        expansion,
                        target.expr_node,
                        &adjusted,
                        target.require_boolean,
                    );
                }
                return self.context_lambda_core(
                    checker,
                    expansion,
                    target.expr_node,
                    ctx_schema,
                    target.require_boolean,
                );
            }
        }
        self.source_map.push(DefinitionSource {
            artifact_id: target.artifact_id.to_owned(),
            pointer: target.pointer.to_owned(),
            at: self.at(target.expr_node),
        });
        self.core_expr(
            checker,
            expansion,
            target.expr_node,
            target.root,
            target.require_boolean,
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ActionExprTarget<'a> {
    pub(crate) members: &'a Members,
    pub(crate) input_schema: &'a ObjectSchema,
    pub(crate) expr_node: P<Node>,
    pub(crate) artifact_id: &'a str,
    pub(crate) pointer: &'a str,
    pub(crate) root: &'a str,
    pub(crate) require_boolean: bool,
    pub(crate) optional_input_field: Option<&'a str>,
}

pub(crate) fn infer_action_writes(
    effect: &Value,
    owned_child_deps: &[DependencyPin],
) -> Vec<Value> {
    let Some(obj) = effect.as_object() else {
        return Vec::new();
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(object_kind) = obj.get("objectKind").and_then(Value::as_str) else {
        return Vec::new();
    };
    let mut writes = Vec::new();
    match kind {
        "fire_transition" => {
            writes.push(write_entry(object_kind, "modified"));
        }
        "upsert_input_object" => {
            let mode = obj
                .get("writeMode")
                .and_then(Value::as_object)
                .and_then(|wm| wm.get("kind"))
                .and_then(Value::as_str);
            match mode {
                Some("create_only") => writes.push(write_entry(object_kind, "created")),
                Some("update_only") => writes.push(write_entry(object_kind, "modified")),
                _ => {
                    writes.push(write_entry(object_kind, "created"));
                    writes.push(write_entry(object_kind, "modified"));
                }
            }
        }
        "mutate_parent_with_rows" => {
            writes.push(write_entry(object_kind, "created"));
            writes.push(write_entry(object_kind, "modified"));
            if obj.get("parentDeleteField").is_some() {
                writes.push(write_entry(object_kind, "deleted"));
            }
            for dep in owned_child_deps {
                let child_kind = dep
                    .artifact_id
                    .strip_suffix(".entity")
                    .unwrap_or(&dep.artifact_id);
                writes.push(write_entry(child_kind, "created"));
                writes.push(write_entry(child_kind, "modified"));
                writes.push(write_entry(child_kind, "deleted"));
            }
        }
        _ => {}
    }
    writes
}

fn write_entry(entity_kind: &str, change: &str) -> Value {
    let mut wo = Map::new();
    wo.insert(
        "entityKind".to_owned(),
        Value::String(entity_kind.to_owned()),
    );
    wo.insert("change".to_owned(), Value::String(change.to_owned()));
    Value::Object(wo)
}

fn compile_slice_key_lambda(key_node: P<Node>) -> Result<Value, CompileError> {
    let params = key_node.parameters();
    let (Some(&param), true) = (params.first(), params.len() == 1) else {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a slice key lambda takes one parameter: (input) => input.field",
            key_node,
        ));
    };
    let param_name_node = param.as_parameter_declaration().name();
    if param_name_node.kind() != Kind::Identifier {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a slice key lambda parameter must be a plain identifier",
            param,
        ));
    }
    let param_name = param_name_node.text();
    let Some(body) = key_node.body() else {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a slice key lambda needs an expression body",
            key_node,
        ));
    };
    let mut expr = if body.kind() == Kind::Block {
        let stmts = body.as_block().statements.nodes();
        let Some(&stmt) = stmts.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a slice key lambda must return a property path: (input) => input.field",
                body,
            ));
        };
        if stmts.len() != 1 || stmt.kind() != Kind::ReturnStatement {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a slice key lambda must return a single property path: (input) => input.field",
                body,
            ));
        }
        let Some(ret_expr) = stmt.as_return_statement().expression() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a slice key lambda must return a property path: (input) => input.field",
                stmt,
            ));
        };
        ret_expr
    } else {
        body
    };
    while expr.kind() == Kind::ParenthesizedExpression {
        expr = expr.as_parenthesized_expression().expression();
    }
    let mut segments: Vec<&str> = Vec::new();
    while expr.kind() == Kind::PropertyAccessExpression {
        let pa = expr.as_property_access_expression();
        segments.push(pa.name().text());
        expr = pa.expression();
        while expr.kind() == Kind::ParenthesizedExpression {
            expr = expr.as_parenthesized_expression().expression();
        }
    }
    if expr.kind() != Kind::Identifier || expr.text() != param_name {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a slice key lambda must read from its parameter: (input) => input.field or (ctx) => ctx.slice.<name>.field",
            key_node,
        ));
    }
    segments.reverse();
    let (from, property) = match segments.as_slice() {
        [prop] | ["input", prop] => ("input", *prop),
        ["slice", source, prop] => (*source, *prop),
        _ => {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a slice key lambda must return (input) => input.field, (ctx) => ctx.input.field, or (ctx) => ctx.slice.<name>.field",
                key_node,
            ));
        }
    };
    let mut po = Map::new();
    po.insert("from".to_owned(), Value::String(from.to_owned()));
    po.insert("property".to_owned(), Value::String(property.to_owned()));
    let mut key_obj = Map::new();
    key_obj.insert("property".to_owned(), Value::Object(po));
    Ok(Value::Object(key_obj))
}
