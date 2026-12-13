//! Effect Schema syntax → `EntityIR` v2 properties and closed
//! [`super::value_schema::ValueSchema`] projection.
//!
//! Reads Effect Schema AST calls and value references by resolved profile
//! symbol identity, never by spelling, and never executes authored code, so a
//! lookalike `Schema` import cannot change what a property lowers to.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use tsrs_ast::{Kind, Node, NodeFlags, is_const_type_reference};
use tsrs_checker::Checker;
use tsrs_core::P;

use crate::BoundedVfs;
use crate::checker::resolve::{node_text, resolve_symbol};

use super::types::{CompileError, CompilerInstant, CompilerLimits, is_string_literal_like};
use super::value_types::PropertyType;

pub(crate) const MAX_SCHEMA_DEPTH: usize = 32;

type StructEntry = (String, P<Node>, P<Node>);

/// Nullable admission mode for [`SchemaProjection::closed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NullableMode {
    /// Admit no `Schema.NullOr`.
    None,
    /// Admit `Schema.NullOr` of scalar types only (`ActionIR` input/output).
    Scalar,
    /// Admit any `Schema.NullOr` (`RuleIR` contracts and expression inputs).
    Any,
}

/// How [`SchemaProjection::closed`] projects `Norn.timestamp` and `Norn.date`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemporalWire {
    /// Refuse temporal value types.
    Refuse,
    /// Project temporal value types to untyped wire strings.
    Text,
    /// Project temporal value types to typed temporal strings.
    Typed,
}

impl TemporalWire {
    /// [`Self::Text`] when `wire` holds, else [`Self::Refuse`].
    #[must_use]
    pub(crate) const fn text_if(wire: bool) -> Self {
        if wire { Self::Text } else { Self::Refuse }
    }
}

/// Structural reading of an Effect Schema AST expression.
#[derive(Debug)]
pub(crate) enum SchemaNodeKind {
    String,
    Int,
    Finite,
    Boolean,
    Null,
    Literals(Vec<String>),
    Struct(Vec<StructField>),
    Array(Rc<SchemaNode>),
    Union(Vec<Rc<SchemaNode>>),
    ValueType(PropertyType),
    JsonValue,
}

/// Shared structural schema DAG node carrying its originating AST node for diagnostics.
#[derive(Debug)]
pub(crate) struct SchemaNode {
    pub(crate) id: usize,
    pub(crate) height: usize,
    pub(crate) kind: SchemaNodeKind,
    pub(crate) node: P<Node>,
}

/// One field of a `Schema.Struct` / `Schema.Class` / `Schema.TaggedStruct`.
#[derive(Debug)]
pub(crate) struct StructField {
    pub(crate) name: String,
    pub(crate) schema: Rc<SchemaNode>,
    pub(crate) optional: bool,
    pub(crate) node: P<Node>,
}

/// `EntityIR` v2 property projection result.
#[derive(Clone, Debug)]
pub(crate) struct PropertyProjection {
    pub(crate) prop_type: PropertyType,
    pub(crate) nullable: bool,
}

/// Projected property entry in declaration order.
#[derive(Clone, Debug)]
pub(crate) struct ProjectedProperty {
    pub(crate) id: String,
    pub(crate) projection: PropertyProjection,
}

pub(crate) fn projection_err(message: impl Into<String>, node: P<Node>) -> CompileError {
    CompileError::new("NORN-FLOW-SCHEMA-PROJECTION", message, node)
}

/// Memoized expanded node count and escaped JSON byte lower bound for a schema DAG node.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExpandedCost {
    pub(crate) nodes: usize,
    pub(crate) bytes: usize,
}

/// Structural Effect Schema reader and projector (`SchemaProjection` in `schema.ts`).
pub(crate) struct SchemaProjection<'a> {
    pub(super) intrinsics_module: &'a str,
    pub(super) effect_dist_prefix: Option<&'a str>,
    pub(super) vfs: &'a BoundedVfs,
    started: CompilerInstant,
    max_millis: u64,
    pub(crate) max_expanded: usize,
    pub(crate) max_output_bytes: usize,
    memo: HashMap<P<Node>, Rc<SchemaNode>>,
    active: HashSet<P<Node>>,
    pub(crate) sizes: HashMap<usize, ExpandedCost>,
    next_id: usize,
}

impl<'a> SchemaProjection<'a> {
    pub(crate) fn new(
        intrinsics_module: &'a str,
        effect_dist_prefix: Option<&'a str>,
        vfs: &'a BoundedVfs,
        started: CompilerInstant,
        limits: CompilerLimits,
    ) -> Self {
        Self {
            intrinsics_module,
            effect_dist_prefix,
            vfs,
            started,
            max_millis: limits.max_millis,
            max_expanded: limits.max_nodes,
            max_output_bytes: limits.max_output_bytes,
            memo: HashMap::new(),
            active: HashSet::new(),
            sizes: HashMap::new(),
            next_id: 0,
        }
    }

    pub(crate) fn mk_node(&mut self, kind: SchemaNodeKind, node: P<Node>) -> Rc<SchemaNode> {
        let height = match &kind {
            SchemaNodeKind::Struct(fields) => fields
                .iter()
                .map(|f| f.schema.height.saturating_add(1))
                .max()
                .unwrap_or(0),
            SchemaNodeKind::Array(items) => items.height.saturating_add(1),
            SchemaNodeKind::Union(members) => members
                .iter()
                .map(|m| m.height.saturating_add(1))
                .max()
                .unwrap_or(0),
            SchemaNodeKind::String
            | SchemaNodeKind::Int
            | SchemaNodeKind::Finite
            | SchemaNodeKind::Boolean
            | SchemaNodeKind::Null
            | SchemaNodeKind::Literals(_)
            | SchemaNodeKind::ValueType(_)
            | SchemaNodeKind::JsonValue => 0,
        };
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        Rc::new(SchemaNode {
            id,
            height,
            kind,
            node,
        })
    }

    pub(crate) fn guard(&self, node: P<Node>) -> Result<(), CompileError> {
        if self.started.elapsed() >= Duration::from_millis(self.max_millis) {
            return Err(CompileError::new(
                "NORN-FLOW-UNBOUNDED",
                "compiler time bound exceeded",
                node,
            ));
        }
        Ok(())
    }

    fn identity(&self, checker: &mut Checker, node: P<Node>) -> Option<String> {
        resolve_symbol(
            checker,
            self.intrinsics_module,
            self.effect_dist_prefix,
            self.vfs,
            node,
        )
        .id
    }

    pub(crate) fn unwrap(mut expr: P<Node>) -> P<Node> {
        loop {
            let kind = expr.kind();
            if kind == Kind::ParenthesizedExpression {
                expr = expr.as_parenthesized_expression().expression();
            } else if kind == Kind::SatisfiesExpression {
                expr = expr.as_satisfies_expression().expression;
            } else if kind == Kind::AsExpression {
                let as_expr = expr.as_as_expression();
                if is_const_type_reference(as_expr.type_) {
                    expr = as_expr.expression;
                } else {
                    return expr;
                }
            } else {
                return expr;
            }
        }
    }

    fn callee_name(call: P<Node>) -> P<Node> {
        let callee = call.as_call_expression().expression();
        if callee.kind() == Kind::PropertyAccessExpression {
            callee.as_property_access_expression().name()
        } else {
            callee
        }
    }

    fn const_array(&self, checker: &mut Checker, input: P<Node>) -> Result<P<Node>, CompileError> {
        let mut expr = Self::unwrap(input);
        let mut hops = 0_usize;
        while expr.kind() == Kind::Identifier {
            if hops > 128 {
                return Err(CompileError::new(
                    "NORN-FLOW-UNBOUNDED",
                    "constant references exceed the compiler bound",
                    input,
                ));
            }
            hops = hops.saturating_add(1);
            let sym = resolve_symbol(
                checker,
                self.intrinsics_module,
                self.effect_dist_prefix,
                self.vfs,
                expr,
            )
            .target;
            let decl = sym.and_then(|s| s.value_declaration());
            let Some(decl) = decl else {
                break;
            };
            if decl.kind() != Kind::VariableDeclaration {
                break;
            }
            let Some(parent) = decl.parent() else {
                break;
            };
            if !parent.flags().intersects(NodeFlags::Const) {
                break;
            }
            let Some(init) = decl.as_variable_declaration().initializer() else {
                break;
            };
            expr = Self::unwrap(init);
        }
        self.guard(expr)?;
        Ok(expr)
    }

    /// Reads an Effect Schema AST expression into a shared immutable DAG node.
    pub(crate) fn read(
        &mut self,
        checker: &mut Checker,
        expression: P<Node>,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        self.read_at(checker, expression, 0)
    }

    pub(super) fn read_at(
        &mut self,
        checker: &mut Checker,
        input: P<Node>,
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        self.guard(input)?;
        if depth > MAX_SCHEMA_DEPTH {
            return Err(CompileError::new(
                "NORN-FLOW-UNBOUNDED",
                "schema nesting exceeds the compiler bound",
                input,
            ));
        }
        let expr = Self::unwrap(input);
        if let Some(known) = self.memo.get(&expr) {
            if depth.saturating_add(known.height) > MAX_SCHEMA_DEPTH {
                return Err(CompileError::new(
                    "NORN-FLOW-UNBOUNDED",
                    "schema nesting exceeds the compiler bound",
                    expr,
                ));
            }
            return Ok(Rc::clone(known));
        }
        if self.active.contains(&expr) {
            return Err(projection_err(
                "recursive schemas (suspend/lazy) have no EntityIR projection",
                expr,
            ));
        }
        self.active.insert(expr);
        let res = if expr.kind() == Kind::CallExpression {
            self.read_call(checker, expr, depth)
        } else {
            self.read_reference(checker, expr, depth)
        };
        self.active.remove(&expr);
        let node = res?;
        self.memo.insert(expr, Rc::clone(&node));
        Ok(node)
    }

    fn read_reference(
        &mut self,
        checker: &mut Checker,
        expr: P<Node>,
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        if expr.kind() != Kind::Identifier && expr.kind() != Kind::PropertyAccessExpression {
            return Err(projection_err(
                format!("{:?} is not a schema in the structural subset", expr.kind()),
                expr,
            ));
        }
        let target_node = if expr.kind() == Kind::PropertyAccessExpression {
            expr.as_property_access_expression().name()
        } else {
            expr
        };
        let resolved = resolve_symbol(
            checker,
            self.intrinsics_module,
            self.effect_dist_prefix,
            self.vfs,
            target_node,
        );
        if let Some(id) = resolved.id.as_deref() {
            let kind = match id {
                "@norn/units#Money" => {
                    SchemaNodeKind::ValueType(PropertyType::money(2, "currency".to_owned()))
                }
                "@norn/units#Quantity" => SchemaNodeKind::ValueType(PropertyType::Ref {
                    name: "core.quantity".to_owned(),
                    additivity: None,
                    unit_source: Vec::new(),
                }),
                "effect/Schema#String" => SchemaNodeKind::String,
                "effect/Schema#Int" => SchemaNodeKind::Int,
                "effect/Schema#Finite" => SchemaNodeKind::Finite,
                "effect/Schema#Boolean" => SchemaNodeKind::Boolean,
                "effect/Schema#Null" => SchemaNodeKind::Null,
                other => {
                    return Err(projection_err(
                        format!("{other} has no EntityIR projection"),
                        expr,
                    ));
                }
            };
            return Ok(self.mk_node(kind, expr));
        }
        let decl = resolved.target.and_then(|sym| {
            sym.value_declaration()
                .or_else(|| sym.declarations().first().copied())
        });
        if let Some(decl) = decl {
            if decl.kind() == Kind::VariableDeclaration
                && decl
                    .parent()
                    .is_some_and(|p| p.flags().intersects(NodeFlags::Const))
                && let Some(init) = decl.as_variable_declaration().initializer()
            {
                return self.read_at(checker, init, depth.saturating_add(1));
            }
            if decl.kind() == Kind::ClassDeclaration
                && let Some(clauses) = decl.as_class_declaration().heritage_clauses()
                && let Some(&first_clause) = clauses.nodes().first()
                && let Some(&first_type) = first_clause.as_heritage_clause().types().nodes().first()
            {
                let heritage = first_type.as_expression_with_type_arguments().expression();
                if heritage.kind() == Kind::CallExpression {
                    let outer = heritage.as_call_expression();
                    let inner = outer.expression();
                    if inner.kind() == Kind::CallExpression
                        && self.identity(checker, Self::callee_name(inner)).as_deref()
                            == Some("effect/Schema#Class")
                    {
                        let Some(&fields_arg) = outer.arguments().nodes().first() else {
                            return Err(projection_err(
                                "Schema.Class needs its field struct",
                                heritage,
                            ));
                        };
                        let fields = self.read_fields(checker, fields_arg, depth)?;
                        return Ok(self.mk_node(SchemaNodeKind::Struct(fields), expr));
                    }
                }
            }
        }
        let text = tsrs_ast::get_source_file_of_node(expr)
            .map_or_else(String::new, |sf| node_text(sf, expr));
        Err(CompileError::new(
            "NORN-FLOW-VALUE",
            format!(
                "{text} is not a schema definition (a top-level const Schema value or a Schema.Class)"
            ),
            expr,
        ))
    }

    fn read_call(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let id = self.identity(checker, Self::callee_name(call));
        let args = call.as_call_expression().arguments().nodes();
        let arg = |idx: usize| -> Result<P<Node>, CompileError> {
            args.get(idx).copied().ok_or_else(|| {
                projection_err(
                    format!("{} is missing an argument", id.as_deref().unwrap_or("call")),
                    call,
                )
            })
        };
        let next_depth = depth.saturating_add(1);
        match id.as_deref() {
            Some("effect/Schema#Struct") => {
                let fields = self.read_fields(checker, arg(0)?, depth)?;
                Ok(self.mk_node(SchemaNodeKind::Struct(fields), call))
            }
            Some("effect/Schema#TaggedStruct") => {
                self.read_tagged_struct_call(checker, call, arg(0)?, arg(1)?, depth)
            }
            Some("effect/Schema#Literal") => {
                let lit = Self::read_string_enum_literal(arg(0)?)?;
                Ok(self.mk_node(SchemaNodeKind::Literals(vec![lit]), call))
            }
            Some("effect/Schema#Literals" | "@norn/authoring#Norn.literals") => {
                self.read_literals_call(checker, call, arg(0)?)
            }
            Some("effect/Schema#NullOr") => {
                let inner = self.read_at(checker, arg(0)?, next_depth)?;
                let null_node = self.mk_node(SchemaNodeKind::Null, call);
                Ok(self.mk_node(SchemaNodeKind::Union(vec![inner, null_node]), call))
            }
            Some("effect/Schema#Union") => {
                self.read_union_call(checker, call, arg(0)?, args.get(1).copied(), next_depth)
            }
            Some("effect/Schema#ArraySchema") => {
                let items = self.read_at(checker, arg(0)?, next_depth)?;
                Ok(self.mk_node(SchemaNodeKind::Array(items), call))
            }
            Some("effect/Schema#TaggedUnion") => Err(projection_err(
                "discriminated unions have no qualified EntityIR or closed-schema projection in v1",
                call,
            )),
            Some("effect/Schema#optionalKey") => Err(projection_err(
                "Schema.optionalKey marks a struct member; use it only as a Schema.Struct field",
                call,
            )),
            Some("effect/Pipeable#Pipeable.pipe" | "effect/Function#pipe") => self.read_pipe_call(
                checker,
                call,
                args,
                id.as_deref() == Some("effect/Function#pipe"),
                next_depth,
            ),
            Some(_) | None => self.read_norn_call(checker, call, args, id, next_depth),
        }
    }

    fn read_tagged_struct_call(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        tag_arg: P<Node>,
        fields_arg: P<Node>,
        depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let tag = Self::unwrap(tag_arg);
        if tag.kind() != Kind::StringLiteral {
            return Err(projection_err(
                "TaggedStruct tags project only as string literals",
                tag,
            ));
        }
        let mut fields = self.read_fields(checker, fields_arg, depth)?;
        if fields.iter().any(|f| f.name == "_tag") {
            return Err(projection_err(
                "TaggedStruct fields cannot redeclare _tag",
                call,
            ));
        }
        let tag_schema = self.mk_node(SchemaNodeKind::Literals(vec![tag.text().to_owned()]), tag);
        let tag_field = StructField {
            name: "_tag".to_owned(),
            schema: tag_schema,
            optional: false,
            node: tag,
        };
        fields.insert(0, tag_field);
        Ok(self.mk_node(SchemaNodeKind::Struct(fields), call))
    }

    fn read_literals_call(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        list_arg: P<Node>,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let list = self.const_array(checker, list_arg)?;
        if list.kind() != Kind::ArrayLiteralExpression {
            return Err(projection_err(
                "Schema.Literals takes a non-empty literal array",
                list,
            ));
        }
        let elems = list.as_array_literal_expression().elements.nodes();
        if elems.is_empty() {
            return Err(projection_err(
                "Schema.Literals takes a non-empty literal array",
                list,
            ));
        }
        let mut vals = Vec::with_capacity(elems.len());
        for &el in elems {
            vals.push(Self::read_string_enum_literal(el)?);
        }
        Ok(self.mk_node(SchemaNodeKind::Literals(vals), call))
    }

    fn read_union_call(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        list_arg: P<Node>,
        extra: Option<P<Node>>,
        next_depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let list = Self::unwrap(list_arg);
        if list.kind() != Kind::ArrayLiteralExpression {
            return Err(projection_err(
                "Schema.Union takes a non-empty literal array of members",
                list,
            ));
        }
        let elems = list.as_array_literal_expression().elements.nodes();
        if elems.is_empty() {
            return Err(projection_err(
                "Schema.Union takes a non-empty literal array of members",
                list,
            ));
        }
        if let Some(extra_arg) = extra {
            return Err(projection_err(
                "Schema.Union options have no EntityIR projection",
                extra_arg,
            ));
        }
        let mut members = Vec::with_capacity(elems.len());
        for &el in elems {
            members.push(self.read_at(checker, el, next_depth)?);
        }
        Ok(self.mk_node(SchemaNodeKind::Union(members), call))
    }

    fn read_pipe_call(
        &mut self,
        checker: &mut Checker,
        call: P<Node>,
        args: &[P<Node>],
        is_fn_pipe: bool,
        next_depth: usize,
    ) -> Result<Rc<SchemaNode>, CompileError> {
        let base = if is_fn_pipe {
            args.first().copied().ok_or_else(|| {
                projection_err("effect/Function#pipe is missing an argument", call)
            })?
        } else {
            call.as_call_expression()
                .expression()
                .as_property_access_expression()
                .expression()
        };
        let operators = if is_fn_pipe {
            args.get(1..).unwrap_or(&[])
        } else {
            args
        };
        for &op in operators {
            let o = Self::unwrap(op);
            if o.kind() != Kind::CallExpression
                || self.identity(checker, Self::callee_name(o)).as_deref()
                    != Some("effect/Schema#brand")
            {
                return Err(projection_err(
                    "only Schema.brand may be piped onto a schema (checks and transforms have no projection)",
                    o,
                ));
            }
            let brand_arg = o
                .as_call_expression()
                .arguments()
                .nodes()
                .first()
                .map(|&n| Self::unwrap(n));
            if brand_arg.is_none_or(|n| n.kind() != Kind::StringLiteral) {
                return Err(projection_err("Schema.brand takes a string literal", o));
            }
        }
        self.read_at(checker, base, next_depth)
    }

    fn read_fields(
        &mut self,
        checker: &mut Checker,
        input: P<Node>,
        depth: usize,
    ) -> Result<Vec<StructField>, CompileError> {
        let entries = Self::read_struct_entries(input)?;
        let mut fields = Vec::with_capacity(entries.len());
        let next_depth = depth.saturating_add(1);
        for (name, value, node) in entries {
            let v = Self::unwrap(value);
            if v.kind() == Kind::CallExpression
                && self.identity(checker, Self::callee_name(v)).as_deref()
                    == Some("effect/Schema#optionalKey")
            {
                let Some(&inner) = v.as_call_expression().arguments().nodes().first() else {
                    return Err(projection_err("Schema.optionalKey needs a schema", v));
                };
                let schema = self.read_at(checker, inner, next_depth)?;
                fields.push(StructField {
                    name,
                    schema,
                    optional: true,
                    node,
                });
            } else {
                let schema = self.read_at(checker, v, next_depth)?;
                fields.push(StructField {
                    name,
                    schema,
                    optional: false,
                    node,
                });
            }
        }
        Ok(fields)
    }

    fn read_struct_entries(input: P<Node>) -> Result<Vec<StructEntry>, CompileError> {
        let obj = Self::unwrap(input);
        if obj.kind() != Kind::ObjectLiteralExpression {
            return Err(projection_err(
                "struct fields must be an inline object literal",
                obj,
            ));
        }
        let mut out = Vec::new();
        for &prop in obj.as_object_literal_expression().properties.nodes() {
            let entry = if prop.kind() == Kind::PropertyAssignment {
                let pa = prop.as_property_assignment();
                let nk = pa.name().kind();
                if nk != Kind::Identifier && nk != Kind::StringLiteral {
                    return Err(projection_err(
                        "struct members are plain name: schema entries",
                        prop,
                    ));
                }
                (pa.name().text().to_owned(), pa.initializer(), prop)
            } else if prop.kind() == Kind::ShorthandPropertyAssignment {
                let sp = prop.as_shorthand_property_assignment();
                (sp.name().text().to_owned(), sp.name(), prop)
            } else {
                return Err(projection_err(
                    "struct members are plain name: schema entries",
                    prop,
                ));
            };
            if entry.0 == "__proto__" {
                return Err(projection_err(
                    "__proto__ is not a portable member name",
                    prop,
                ));
            }
            out.push(entry);
        }
        Ok(out)
    }

    pub(crate) fn read_object_literal(
        input: P<Node>,
    ) -> Result<BTreeMap<String, P<Node>>, CompileError> {
        let obj = Self::unwrap(input);
        if obj.kind() != Kind::ObjectLiteralExpression {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "expected an inline object literal",
                obj,
            ));
        }
        let mut out = BTreeMap::new();
        for &prop in obj.as_object_literal_expression().properties.nodes() {
            if prop.kind() != Kind::PropertyAssignment {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "expected plain name: value members",
                    prop,
                ));
            }
            let pa = prop.as_property_assignment();
            let nk = pa.name().kind();
            if nk != Kind::Identifier && nk != Kind::StringLiteral {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "expected plain name: value members",
                    prop,
                ));
            }
            out.insert(pa.name().text().to_owned(), pa.initializer());
        }
        Ok(out)
    }

    pub(crate) fn read_string_literal(
        input: Option<P<Node>>,
        at: P<Node>,
        what: &str,
    ) -> Result<String, CompileError> {
        let unwrapped = input.map(Self::unwrap);
        let Some(node) = unwrapped.filter(|&n| is_string_literal_like(n)) else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                format!("{what} must be a string literal"),
                unwrapped.unwrap_or(at),
            ));
        };
        Ok(node.text().to_owned())
    }

    fn read_string_enum_literal(input: P<Node>) -> Result<String, CompileError> {
        let expr = Self::unwrap(input);
        if is_string_literal_like(expr) {
            return Ok(expr.text().to_owned());
        }
        Err(projection_err(
            "only string literals project (as enum values); numeric, boolean, and bigint literals have no exact projection",
            expr,
        ))
    }

    pub(crate) fn read_non_neg_int_u32(
        input: P<Node>,
        max: u32,
        msg: &str,
    ) -> Result<u32, CompileError> {
        let expr = Self::unwrap(input);
        if expr.kind() != Kind::NumericLiteral {
            return Err(CompileError::new("NORN-FLOW-LITERAL", msg, expr));
        }
        let raw = tsrs_ast::get_source_file_of_node(expr)
            .map_or_else(String::new, |sf| node_text(sf, expr));
        let valid_plain = raw == "0"
            || (raw
                .bytes()
                .next()
                .is_some_and(|b| (b'1'..=b'9').contains(&b))
                && raw.bytes().all(|b| b.is_ascii_digit()));
        if !valid_plain {
            return Err(CompileError::new("NORN-FLOW-LITERAL", msg, expr));
        }
        let Ok(value) = raw.parse::<u32>() else {
            return Err(CompileError::new("NORN-FLOW-LITERAL", msg, expr));
        };
        if value > max {
            return Err(CompileError::new("NORN-FLOW-LITERAL", msg, expr));
        }
        Ok(value)
    }
}

pub(crate) fn flatten_union(schema: &SchemaNode) -> Vec<&SchemaNode> {
    match &schema.kind {
        SchemaNodeKind::Union(members) => {
            let mut out = Vec::new();
            for m in members {
                out.extend(flatten_union(m));
            }
            out
        }
        SchemaNodeKind::String
        | SchemaNodeKind::Int
        | SchemaNodeKind::Finite
        | SchemaNodeKind::Boolean
        | SchemaNodeKind::Null
        | SchemaNodeKind::Literals(_)
        | SchemaNodeKind::Struct(_)
        | SchemaNodeKind::Array(_)
        | SchemaNodeKind::ValueType(_)
        | SchemaNodeKind::JsonValue => vec![schema],
    }
}
