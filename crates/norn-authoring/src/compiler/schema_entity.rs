//! Entity-handle schema projection (`Norn.recordOf`, `Norn.sliceOf`, and
//! decision auto-slice record construction) split out of [`super::schema`].

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use tsrs_ast::{Kind, Node, NodeFlags};
use tsrs_checker::Checker;
use tsrs_core::P;

use crate::checker::resolve::resolve_symbol;

use super::def_helpers::{ANY_TYPE, EXTEND_TYPE, INTERFACE, OBJECT};
use super::schema::{
    MAX_SCHEMA_DEPTH, SchemaNode, SchemaNodeKind, SchemaProjection, StructField, projection_err,
};
use super::types::{CompileError, is_string_literal_like};
use super::value_types::{
    DecimalDenomination, DecimalType, PropertyType, UnitRef, registry_value_type,
};

impl SchemaProjection<'_> {
    /// Reads `Norn.recordOf(Type)` into a closed struct [`SchemaNode`].
    pub(crate) fn read_record_of(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        args: &[P<Node>],
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let [target] = args else {
            return Err(projection_err(
                "Norn.recordOf takes one entity or interface handle",
                call,
            ));
        };
        self.read_entity_record(checker, *target, depth)
    }

    /// Reads `Norn.sliceOf({ alias: Type | Schema, ... })` into a closed struct [`SchemaNode`].
    pub(crate) fn read_slice_of(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        args: &[P<Node>],
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let [entries_arg] = args else {
            return Err(projection_err(
                "Norn.sliceOf takes one object literal of slice entries",
                call,
            ));
        };
        let obj = self.deref_const(checker, *entries_arg)?;
        if obj.kind() != Kind::ObjectLiteralExpression {
            return Err(projection_err(
                "Norn.sliceOf takes an object literal of slice entries",
                *entries_arg,
            ));
        }
        let next_depth = depth.saturating_add(1);
        let mut fields = Vec::new();
        let mut seen = HashSet::new();
        for &prop in obj.as_object_literal_expression().properties.nodes() {
            let (name, init) = Self::plain_prop(prop)?;
            if !seen.insert(name.clone()) {
                return Err(projection_err(
                    format!("duplicate sliceOf member {name}"),
                    prop,
                ));
            }
            let (inner, optional) = self.peel_optional_key(checker, init);
            let schema = self.read_slice_entry_value(checker, inner, next_depth)?;
            fields.push(StructField {
                name,
                schema,
                optional,
                node: prop,
            });
        }
        Ok(self.mk_node(SchemaNodeKind::Struct(fields), call))
    }

    /// Reads a `Norn.type`, `Norn.object`, `Norn.interfaceType`, or `Norn.extendType`
    /// handle into a closed struct [`SchemaNode`] preserving `Decimal` metadata.
    pub(crate) fn read_entity_record(
        &mut self,
        checker: &mut Checker,
        expr: P<Node>,
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let mut visiting = HashSet::new();
        let mut ordered = Vec::new();
        let mut positions: BTreeMap<String, usize> = BTreeMap::new();
        self.collect_entity_fields(
            checker,
            expr,
            depth,
            &mut visiting,
            &mut ordered,
            &mut positions,
        )?;
        Ok(self.mk_node(SchemaNodeKind::Struct(ordered), expr))
    }

    fn read_slice_entry_value(
        &mut self,
        checker: &mut Checker,
        node: P<Node>,
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let unwrapped = self.deref_const(checker, node)?;
        if unwrapped.kind() == Kind::CallExpression {
            let id = self.callee_identity(checker, unwrapped);
            let args = unwrapped.as_call_expression().arguments().nodes();
            if id.as_deref() == Some("effect/Schema#ArraySchema")
                && let Some(&elem) = args.first()
                && self.is_entity_handle(checker, elem)
            {
                let inner = self.read_entity_record(checker, elem, depth.saturating_add(1))?;
                return Ok(self.mk_node(SchemaNodeKind::Array(inner), unwrapped));
            }
            if id.as_deref() == Some("effect/Schema#NullOr")
                && let Some(&elem) = args.first()
                && self.is_entity_handle(checker, elem)
            {
                let inner = self.read_entity_record(checker, elem, depth.saturating_add(1))?;
                let null_node = self.mk_node(SchemaNodeKind::Null, unwrapped);
                return Ok(self.mk_node(SchemaNodeKind::Union(vec![inner, null_node]), unwrapped));
            }
            if Self::is_entity_call_id(id.as_deref()) {
                return self.read_entity_record(checker, unwrapped, depth);
            }
        }
        self.read_at(checker, node, depth)
    }

    fn is_entity_handle(&self, checker: &mut Checker, node: P<Node>) -> bool {
        let Ok(unwrapped) = self.deref_const(checker, node) else {
            return false;
        };
        if unwrapped.kind() != Kind::CallExpression {
            return false;
        }
        let id = self.callee_identity(checker, unwrapped);
        Self::is_entity_call_id(id.as_deref())
    }

    fn is_entity_call_id(id: Option<&str>) -> bool {
        let Some(id) = id else {
            return false;
        };
        ANY_TYPE.contains(&id) || id == EXTEND_TYPE
    }

    fn collect_entity_fields(
        &mut self,
        checker: &mut Checker,
        expr: P<Node>,
        depth: usize,
        visiting: &mut HashSet<P<Node>>,
        ordered: &mut Vec<StructField>,
        positions: &mut BTreeMap<String, usize>,
    ) -> Result<(), CompileError> {
        if depth > MAX_SCHEMA_DEPTH {
            return Err(CompileError::new(
                "NORN-FLOW-UNBOUNDED",
                "entity schema nesting exceeds the compiler bound",
                expr,
            ));
        }
        let call = self.deref_const(checker, expr)?;
        if call.kind() != Kind::CallExpression {
            return Err(projection_err(
                "expected a Norn.type, Norn.object, or Norn.interfaceType handle",
                expr,
            ));
        }
        let id = self.callee_identity(checker, call);
        let Some(id_str) = id.as_deref() else {
            return Err(projection_err(
                "expected a Norn.type, Norn.object, or Norn.interfaceType handle",
                expr,
            ));
        };
        if !Self::is_entity_call_id(Some(id_str)) {
            return Err(projection_err(
                "expected a Norn.type, Norn.object, or Norn.interfaceType handle",
                expr,
            ));
        }
        if !visiting.insert(call) {
            return Err(projection_err("cyclic type inheritance", expr));
        }
        let args = call.as_call_expression().arguments().nodes();
        let meta_node = if id_str == OBJECT {
            args.get(1).copied().or_else(|| args.first().copied())
        } else {
            args.first().copied()
        }
        .ok_or_else(|| projection_err("entity definition is missing metadata", call))?;
        let members = self.read_record_members(checker, meta_node)?;
        let next_depth = depth.saturating_add(1);

        if id_str == EXTEND_TYPE {
            if let Some(target) = members.get("target").copied() {
                self.collect_entity_fields(
                    checker, target, next_depth, visiting, ordered, positions,
                )?;
            }
        } else if id_str == INTERFACE {
            if let Some(ext_node) = members.get("extends").copied() {
                self.collect_entity_handle_list(
                    checker, ext_node, next_depth, visiting, ordered, positions,
                )?;
            }
        } else {
            if let Some(impls_node) = members.get("implements").copied() {
                self.collect_entity_handle_list(
                    checker, impls_node, next_depth, visiting, ordered, positions,
                )?;
            }
            if let Some(ext_node) = members.get("extends").copied()
                && self.is_entity_handle(checker, ext_node)
            {
                self.collect_entity_fields(
                    checker, ext_node, next_depth, visiting, ordered, positions,
                )?;
            }
        }

        if let Some(props_node) = members.get("properties").copied() {
            let read = self.read_at(checker, props_node, next_depth)?;
            let SchemaNodeKind::Struct(fields) = &read.kind else {
                return Err(projection_err(
                    "entity properties must be a struct",
                    props_node,
                ));
            };
            for field in fields {
                let lowered = self.lower_entity_field_schema(&field.schema, field.node)?;
                Self::upsert_field(
                    ordered,
                    positions,
                    StructField {
                        name: field.name.clone(),
                        schema: lowered,
                        optional: false,
                        node: field.node,
                    },
                );
            }
        }
        if let Some(fields_node) = members.get("fields").copied() {
            self.collect_fluent_fields(checker, fields_node, next_depth, ordered, positions)?;
        }
        visiting.remove(&call);
        Ok(())
    }

    fn collect_entity_handle_list(
        &mut self,
        checker: &mut Checker,
        list_node: P<Node>,
        depth: usize,
        visiting: &mut HashSet<P<Node>>,
        ordered: &mut Vec<StructField>,
        positions: &mut BTreeMap<String, usize>,
    ) -> Result<(), CompileError> {
        let list = self.deref_const(checker, list_node)?;
        if list.kind() != Kind::ArrayLiteralExpression {
            return Ok(());
        }
        for &item in list.as_array_literal_expression().elements.nodes() {
            if self.is_entity_handle(checker, item) {
                self.collect_entity_fields(checker, item, depth, visiting, ordered, positions)?;
            }
        }
        Ok(())
    }

    fn collect_fluent_fields(
        &mut self,
        checker: &mut Checker,
        fields_node: P<Node>,
        depth: usize,
        ordered: &mut Vec<StructField>,
        positions: &mut BTreeMap<String, usize>,
    ) -> Result<(), CompileError> {
        let obj = self.deref_const(checker, fields_node)?;
        if obj.kind() != Kind::ObjectLiteralExpression {
            return Err(projection_err(
                "fields must be an object literal",
                fields_node,
            ));
        }
        let mut has_measure = false;
        for &prop in obj.as_object_literal_expression().properties.nodes() {
            let (name, init) = Self::plain_prop(prop)?;
            let (base, nullable) = self.peel_field_modifiers(checker, init)?;
            if base.kind() == Kind::CallExpression {
                let id = self.callee_identity(checker, base);
                if id.as_deref() == Some("@norn/authoring#Norn.refTo") {
                    continue;
                }
                if id.as_deref() == Some("@norn/authoring#Norn.measure") {
                    let dec = Self::read_measure_decimal(base)?;
                    let dec_node = self.mk_node(
                        SchemaNodeKind::ValueType(PropertyType::Decimal(Box::new(dec))),
                        base,
                    );
                    let schema = if nullable {
                        let null_node = self.mk_node(SchemaNodeKind::Null, base);
                        self.mk_node(SchemaNodeKind::Union(vec![dec_node, null_node]), base)
                    } else {
                        dec_node
                    };
                    Self::upsert_field(
                        ordered,
                        positions,
                        StructField {
                            name,
                            schema,
                            optional: false,
                            node: prop,
                        },
                    );
                    has_measure = true;
                    continue;
                }
            }
            let read = self.read_at(checker, base, depth)?;
            let mut lowered = self.lower_entity_field_schema(&read, prop)?;
            if nullable {
                let null_node = self.mk_node(SchemaNodeKind::Null, prop);
                lowered = self.mk_node(SchemaNodeKind::Union(vec![lowered, null_node]), prop);
            }
            Self::upsert_field(
                ordered,
                positions,
                StructField {
                    name,
                    schema: lowered,
                    optional: false,
                    node: prop,
                },
            );
        }
        if has_measure {
            let measure_fields = [
                (
                    "unit_system",
                    SchemaNodeKind::Literals(vec!["ucum".to_owned(), "qudt".to_owned()]),
                ),
                ("unit_code", SchemaNodeKind::String),
                ("unit_precision", SchemaNodeKind::Int),
                ("amount_unscaled", SchemaNodeKind::String),
            ];
            for (name, kind) in measure_fields {
                if !positions.contains_key(name) {
                    let schema = self.mk_node(kind, fields_node);
                    Self::upsert_field(
                        ordered,
                        positions,
                        StructField {
                            name: name.to_owned(),
                            schema,
                            optional: false,
                            node: fields_node,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn read_measure_decimal(call: P<Node>) -> Result<DecimalType, CompileError> {
        let [arg] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "Norn.measure takes one options object { system, code, precision }",
                call,
            ));
        };
        let opts = Self::read_object_literal(*arg)?;
        let system =
            Self::read_string_literal(opts.get("system").copied(), *arg, "measure.system")?;
        if system != "ucum" && system != "qudt" {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "measure.system must be \"ucum\" or \"qudt\"",
                *arg,
            ));
        }
        let code = Self::read_string_literal(opts.get("code").copied(), *arg, "measure.code")?;
        let precision_node = opts.get("precision").copied().ok_or_else(|| {
            CompileError::new("NORN-FLOW-LITERAL", "measure.precision is required", *arg)
        })?;
        let scale = Self::read_non_neg_int_u32(
            precision_node,
            18,
            "measure.precision must be an integer literal from 0 to 18",
        )?;
        Ok(DecimalType {
            scale,
            denomination: DecimalDenomination {
                unit: Some(UnitRef { system, code }),
                currency_source: None,
                per_unit: None,
            },
            rounding: None,
            additivity: None,
            unit_source: Vec::new(),
        })
    }

    fn peel_field_modifiers(
        &self,
        checker: &mut Checker,
        input: P<Node>,
    ) -> Result<(P<Node>, bool), CompileError> {
        let mut expr = self.deref_const(checker, input)?;
        let mut nullable = false;
        for _ in 0..MAX_SCHEMA_DEPTH {
            if expr.kind() != Kind::CallExpression {
                return Ok((expr, nullable));
            }
            let id = self.callee_identity(checker, expr);
            let Some(method) = id
                .as_deref()
                .and_then(|s| s.strip_prefix("@norn/authoring#Norn.Field."))
            else {
                return Ok((expr, nullable));
            };
            if method == "optional" {
                nullable = true;
            }
            let callee = expr.as_call_expression().expression();
            if callee.kind() != Kind::PropertyAccessExpression {
                break;
            }
            expr =
                self.deref_const(checker, callee.as_property_access_expression().expression())?;
        }
        Ok((expr, nullable))
    }

    fn peel_optional_key(&self, checker: &mut Checker, input: P<Node>) -> (P<Node>, bool) {
        let expr = Self::unwrap(input);
        if expr.kind() == Kind::CallExpression
            && self.callee_identity(checker, expr).as_deref() == Some("effect/Schema#optionalKey")
            && let Some(&inner) = expr.as_call_expression().arguments().nodes().first()
        {
            return (inner, true);
        }
        (input, false)
    }

    fn lower_entity_field_schema(
        &mut self,
        node: &Rc<SchemaNode>,
        at: P<Node>,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        match &node.kind {
            SchemaNodeKind::Union(members) => {
                let mut lowered = Vec::with_capacity(members.len());
                for m in members {
                    lowered.push(self.lower_entity_field_schema(m, at)?);
                }
                Ok(self.mk_node(SchemaNodeKind::Union(lowered), at))
            }
            SchemaNodeKind::ValueType(declared) => {
                let resolved = match declared {
                    PropertyType::Ref { name, .. } => {
                        registry_value_type(name).unwrap_or_else(|| declared.clone())
                    }
                    PropertyType::Text { .. }
                    | PropertyType::Integer { .. }
                    | PropertyType::Decimal(_)
                    | PropertyType::DecimalBinding { .. }
                    | PropertyType::Boolean
                    | PropertyType::Timestamp { .. }
                    | PropertyType::Date
                    | PropertyType::Duration
                    | PropertyType::JsonExt
                    | PropertyType::Enum { .. } => declared.clone(),
                };
                let kind = match resolved {
                    PropertyType::Decimal(dec) if dec.scale <= 18 => {
                        SchemaNodeKind::ValueType(PropertyType::Decimal(dec))
                    }
                    PropertyType::Decimal(_) | PropertyType::DecimalBinding { .. } => {
                        SchemaNodeKind::Finite
                    }
                    PropertyType::Integer { .. } => SchemaNodeKind::Int,
                    PropertyType::Boolean => SchemaNodeKind::Boolean,
                    PropertyType::Enum { values } => {
                        SchemaNodeKind::Literals(values.into_iter().map(|v| v.value).collect())
                    }
                    PropertyType::JsonExt => SchemaNodeKind::JsonValue,
                    PropertyType::Text { .. }
                    | PropertyType::Timestamp { .. }
                    | PropertyType::Date
                    | PropertyType::Duration
                    | PropertyType::Ref { .. } => SchemaNodeKind::String,
                };
                Ok(self.mk_node(kind, at))
            }
            SchemaNodeKind::String
            | SchemaNodeKind::Int
            | SchemaNodeKind::Finite
            | SchemaNodeKind::Boolean
            | SchemaNodeKind::Null
            | SchemaNodeKind::Literals(_)
            | SchemaNodeKind::Struct(_)
            | SchemaNodeKind::Array(_)
            | SchemaNodeKind::JsonValue => Ok(Rc::clone(node)),
        }
    }

    fn upsert_field(
        ordered: &mut Vec<StructField>,
        positions: &mut BTreeMap<String, usize>,
        field: StructField,
    ) {
        if let Some(&idx) = positions.get(&field.name) {
            if let Some(slot) = ordered.get_mut(idx) {
                *slot = field;
            }
        } else {
            let idx = ordered.len();
            positions.insert(field.name.clone(), idx);
            ordered.push(field);
        }
    }

    fn callee_identity(&self, checker: &mut Checker, call: P<Node>) -> Option<String> {
        let callee = call.as_call_expression().expression();
        let target = if callee.kind() == Kind::PropertyAccessExpression {
            callee.as_property_access_expression().name()
        } else {
            callee
        };
        resolve_symbol(
            checker,
            self.intrinsics_module,
            self.effect_dist_prefix,
            self.vfs,
            target,
        )
        .id
    }

    fn deref_const(&self, checker: &mut Checker, input: P<Node>) -> Result<P<Node>, CompileError> {
        let mut expr = Self::unwrap(input);
        let mut hops = 0_usize;
        while expr.kind() == Kind::Identifier || expr.kind() == Kind::PropertyAccessExpression {
            if hops > 128 {
                return Err(CompileError::new(
                    "NORN-FLOW-UNBOUNDED",
                    "constant references exceed the compiler bound",
                    input,
                ));
            }
            hops = hops.saturating_add(1);
            let name = if expr.kind() == Kind::PropertyAccessExpression {
                expr.as_property_access_expression().name()
            } else {
                expr
            };
            let resolved = resolve_symbol(
                checker,
                self.intrinsics_module,
                self.effect_dist_prefix,
                self.vfs,
                name,
            );
            let Some(decl) = resolved.target.and_then(|s| s.value_declaration()) else {
                return Ok(expr);
            };
            if decl.kind() != Kind::VariableDeclaration {
                return Ok(expr);
            }
            if !decl
                .parent()
                .is_some_and(|p| p.flags().intersects(NodeFlags::Const))
            {
                return Ok(expr);
            }
            let Some(init) = decl.as_variable_declaration().initializer() else {
                return Ok(expr);
            };
            expr = Self::unwrap(init);
        }
        Ok(expr)
    }

    fn read_record_members(
        &self,
        checker: &mut Checker,
        node: P<Node>,
    ) -> Result<BTreeMap<String, P<Node>>, CompileError> {
        let obj = self.deref_const(checker, node)?;
        if obj.kind() != Kind::ObjectLiteralExpression {
            return Err(projection_err("expected an object literal", node));
        }
        let mut map = BTreeMap::new();
        for &prop in obj.as_object_literal_expression().properties.nodes() {
            let (name, init) = Self::plain_prop(prop)?;
            map.insert(name, init);
        }
        Ok(map)
    }

    fn plain_prop(prop: P<Node>) -> Result<(String, P<Node>), CompileError> {
        if prop.kind() == Kind::PropertyAssignment {
            let pa = prop.as_property_assignment();
            let name = pa.name();
            if name.kind() != Kind::Identifier && !is_string_literal_like(name) {
                return Err(projection_err("expected plain property name", prop));
            }
            return Ok((name.text().to_owned(), pa.initializer()));
        }
        if prop.kind() == Kind::ShorthandPropertyAssignment {
            let name = prop.as_shorthand_property_assignment().name();
            return Ok((name.text().to_owned(), name));
        }
        Err(projection_err("expected plain property assignment", prop))
    }
}
