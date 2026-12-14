//! `DefinitionCompiler` non-law `CoreProgram` entry points, expression budget
//! accounting, and temporal/subject-narrowing helpers split out of [`super`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::Value;
use tsrs_ast::{Kind, Node, get_source_file_of_node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::super::def_helpers::{CALLER_ID, COMMIT_TIME, COMMIT_TIME_MILLIS, DefinitionCompiler};
use super::super::expr::{
    Binding, CallFn, CompareOp, Expr, ExprError, LogicalOp, Scope, TemporalKind, temporal_kind,
};
use super::super::expr_type::type_of;
use super::super::types::{CompileError, is_string_literal_like};
use super::super::value_schema::{BudgetExceeded, ExpansionBudget, ObjectSchema, ValueSchema};
use super::super::zen_reads::validate_core_program_value;
use super::{
    action_stamp_core_program, core_program_to_json, default_text_max_bytes,
    lower_expr_to_core_bool_json, lower_expr_to_core_json,
};

impl DefinitionCompiler<'_> {
    /// Compiles a non-law expression (`Norn.expression(...)` or typed wire [`CoreProgram`]).
    /// Raw ZEN strings and `Norn.unsafeZen(...)` are always refused.
    pub(crate) fn core_expr(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        root: &str,
        require_boolean: bool,
    ) -> Result<Value, CompileError> {
        let e = self.deref(checker, input)?;
        if is_string_literal_like(e) {
            return Err(CompileError::new(
                "NORN-AUTHORING-UNSAFE-ZEN",
                "raw ZEN strings are removed; use Norn.expression(Schema, input => ...) or a typed CoreProgram",
                input,
            ));
        }
        if e.kind() == Kind::CallExpression {
            let id = self.call_id(checker, e);
            let args = e.as_call_expression().arguments().nodes();
            match id.as_deref() {
                Some("@norn/authoring#Norn.unsafeZen") => {
                    return Err(CompileError::new(
                        "NORN-AUTHORING-UNSAFE-ZEN",
                        "unsafeZen is removed; use typed Norn.expression(...) or a typed CoreProgram",
                        e,
                    ));
                }
                Some(CALLER_ID) => {
                    return Self::compile_stamp_call(
                        e,
                        args,
                        "Norn.callerId",
                        ("actor", "subjectId"),
                        CoreType::Text {
                            max_bytes: default_text_max_bytes(),
                        },
                        require_boolean,
                    );
                }
                Some(COMMIT_TIME) => {
                    return Self::compile_stamp_call(
                        e,
                        args,
                        "Norn.commitTime",
                        ("clock", "nowIso"),
                        CoreType::Text {
                            max_bytes: default_text_max_bytes(),
                        },
                        require_boolean,
                    );
                }
                Some(COMMIT_TIME_MILLIS) => {
                    return Self::compile_stamp_call(
                        e,
                        args,
                        "Norn.commitTimeMillis",
                        ("clock", "nowMillis"),
                        CoreType::Int(IntRange {
                            lo: i64::MIN,
                            hi: i64::MAX,
                        }),
                        require_boolean,
                    );
                }
                Some("@norn/authoring#Norn.expression") => {
                    return self.compile_norn_expression_core(
                        checker,
                        expansion,
                        e,
                        args,
                        root,
                        require_boolean,
                    );
                }
                _ => {}
            }
        }
        if e.kind() == Kind::ObjectLiteralExpression {
            let wire = self.json(checker, expansion, e, 0)?;
            let program = validate_core_program_value(&wire, input, require_boolean)?;
            return core_program_to_json(&program, input);
        }
        Err(CompileError::new(
            "NORN-FLOW-EXPRESSION",
            "expected Norn.expression(Schema, input => ...) or a typed CoreProgram",
            input,
        ))
    }

    fn compile_stamp_call(
        call: P<Node>,
        args: &[P<Node>],
        name: &str,
        target: (&str, &str),
        field_ty: CoreType,
        require_boolean: bool,
    ) -> Result<Value, CompileError> {
        if !args.is_empty() {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                format!("{name}() takes no argument"),
                call,
            ));
        }
        if require_boolean {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "expected a boolean CoreProgram",
                call,
            ));
        }
        let stamp = action_stamp_core_program(target.0, target.1, field_ty);
        core_program_to_json(&stamp, call)
    }

    fn compile_norn_expression_core(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        args: &[P<Node>],
        root: &str,
        require_boolean: bool,
    ) -> Result<Value, CompileError> {
        let (Some(&schema_arg), Some(&body)) = (args.first(), args.get(1)) else {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                call,
            ));
        };
        let read = self.schemas.read(checker, schema_arg)?;
        let schema = self.schemas.expression_input(&read, expansion)?;
        let bk = body.kind();
        if bk != Kind::ArrowFunction && bk != Kind::FunctionExpression {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                call,
            ));
        }
        let Some(sf) = get_source_file_of_node(call) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                call,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(body, checker, expansion, None)?;
        self.warnings.extend(syntax.warnings);
        let Some(row) = rows.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                body,
            ));
        };
        if rows.len() != 1 {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                body,
            ));
        }
        let scope = if let Some(&options) = args.get(2) {
            self.build_context_option_scope(checker, options, &schema)?
        } else {
            let mut scope = Scope::new();
            scope.insert(
                "input".to_owned(),
                Binding::Zen {
                    limits: None,
                    zen: root.to_owned(),
                    schema,
                },
            );
            scope
        };
        if require_boolean {
            lower_expr_to_core_bool_json(&row.value, &scope, body)
        } else {
            lower_expr_to_core_json(&row.value, &scope, body)
        }
    }

    fn build_context_option_scope(
        &self,
        checker: &mut Checker,
        options: P<Node>,
        schema: &ValueSchema,
    ) -> Result<Scope, CompileError> {
        let opts = self.closed_record(checker, options, &["root"], &["root"])?;
        let root_val = self.string(checker, Self::member(&opts, "root", options)?)?;
        let ValueSchema::Object(obj) = schema else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a context expression needs a record schema and root: context",
                options,
            ));
        };
        if root_val != "context" {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a context expression needs a record schema and root: context",
                options,
            ));
        }
        validate_trusted_context_roots(obj, options)?;
        Ok(build_context_scope(obj))
    }

    /// Lowers an inline `(ctx) => ...` action expression lambda into a typed [`CoreProgram`].
    pub(crate) fn context_lambda_core(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        context_schema: &ObjectSchema,
        require_boolean: bool,
    ) -> Result<Value, CompileError> {
        let fn_node = self.deref(checker, input)?;
        if !matches!(
            fn_node.kind(),
            Kind::ArrowFunction | Kind::FunctionExpression
        ) {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                input,
            ));
        }
        if fn_node.parameters().len() > 1 {
            return Err(CompileError::new(
                "NORN-FLOW-UNSUPPORTED-SYNTAX",
                "an action expression callback takes at most one context parameter (ctx => ...)",
                fn_node,
            ));
        }
        let Some(sf) = get_source_file_of_node(fn_node) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                fn_node,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(fn_node, checker, expansion, None)?;
        self.warnings.append(&mut syntax.warnings);
        let Some(row) = rows.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                fn_node,
            ));
        };
        if rows.len() != 1 {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                fn_node,
            ));
        }
        let src_node = syntax.find_expression_source(&row.value).unwrap_or(fn_node);
        let outer = build_context_scope(context_schema);
        if require_boolean {
            let inferred = type_of(&row.value, &outer)
                .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
            if !matches!(inferred, ValueSchema::Boolean { .. }) {
                return Err(CompileError::new(
                    "NORN-FLOW-EXPRESSION",
                    "an action precondition lambda must be Boolean",
                    src_node,
                ));
            }
            return lower_expr_to_core_bool_json(&row.value, &outer, src_node);
        }
        lower_expr_to_core_json(&row.value, &outer, src_node)
    }

    /// Lowers an inline `(input) => ...` lambda against a known schema (used by views/transforms).
    pub(crate) fn inline_lambda_core(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        root: &str,
        schema: &ValueSchema,
        require_boolean: bool,
    ) -> Result<Value, CompileError> {
        let fn_node = self.deref(checker, input)?;
        if !matches!(
            fn_node.kind(),
            Kind::ArrowFunction | Kind::FunctionExpression
        ) {
            return self.core_expr(checker, expansion, input, root, require_boolean);
        }
        let Some(sf) = get_source_file_of_node(fn_node) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                fn_node,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(fn_node, checker, expansion, None)?;
        self.warnings.append(&mut syntax.warnings);
        let Some(row) = rows.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                fn_node,
            ));
        };
        if rows.len() != 1 {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                fn_node,
            ));
        }
        let src_node = syntax.find_expression_source(&row.value).unwrap_or(fn_node);
        let mut scope = Scope::new();
        scope.insert(
            "input".to_owned(),
            Binding::Zen {
                limits: None,
                zen: root.to_owned(),
                schema: schema.clone(),
            },
        );
        if require_boolean {
            lower_expr_to_core_bool_json(&row.value, &scope, src_node)
        } else {
            lower_expr_to_core_json(&row.value, &scope, src_node)
        }
    }
}

fn validate_trusted_context_roots(obj: &ObjectSchema, at: P<Node>) -> Result<(), CompileError> {
    if let Some(actor_schema) = obj.properties.get("actor") {
        let valid = matches!(
            actor_schema,
            ValueSchema::Object(actor_obj)
                if actor_obj.properties.iter().all(|(k, v)| {
                    k == "subjectId" && matches!(v, ValueSchema::String { enum_values: None, .. })
                }) && !actor_obj.properties.is_empty()
        );
        if !valid {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "reserved root `actor` may only bind the trusted authenticated principal ({ subjectId: string })",
                at,
            ));
        }
    }
    if let Some(clock_schema) = obj.properties.get("clock") {
        let valid = matches!(
            clock_schema,
            ValueSchema::Object(clock_obj)
                if clock_obj.properties.iter().all(|(k, v)| {
                    (k == "nowIso" && matches!(v, ValueSchema::String { enum_values: None, .. }))
                        || (k == "nowMillis" && matches!(v, ValueSchema::Integer { .. }))
                }) && !clock_obj.properties.is_empty()
        );
        if !valid {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "reserved root `clock` may only bind the trusted host commit clock ({ nowIso?: string, nowMillis?: integer })",
                at,
            ));
        }
    }
    Ok(())
}

fn build_context_scope(obj: &ObjectSchema) -> Scope {
    let mut context = Scope::new();
    let mut inline_fields = Vec::new();
    for (name, member) in &obj.properties {
        context.insert(
            name.clone(),
            Binding::Zen {
                limits: None,
                zen: name.clone(),
                schema: member.clone(),
            },
        );
        inline_fields.push((name.clone(), Expr::input(name.clone(), Vec::new())));
    }
    let mut outer = Scope::new();
    outer.insert(
        "input".to_owned(),
        Binding::Inline {
            inline: Expr::Record(inline_fields),
            scope: context,
            schema: ValueSchema::object(obj.clone()),
        },
    );
    outer
}

/// Charges `expr`'s expanded size to `budget` before lowering.
///
/// # Errors
///
/// Returns [`BudgetExceeded`] if work or byte bounds are exceeded.
pub(crate) fn assert_expression_budget(
    expr: &Expr,
    scope: &Scope,
    budget: &mut ExpansionBudget,
) -> Result<(), BudgetExceeded> {
    let (nodes, bytes) = expression_cost(expr, scope, budget, 0)?;
    budget.charge_expr_cost(nodes, bytes)
}

fn expression_cost(
    expr: &Expr,
    scope: &Scope,
    budget: &mut ExpansionBudget,
    depth: usize,
) -> Result<(usize, usize), BudgetExceeded> {
    if depth > 64 {
        return Err(BudgetExceeded(
            "expression expansion exceeds the nesting bound".to_owned(),
        ));
    }
    let mut acc = (1_usize, 8_usize);
    let mut add = |acc: &mut (usize, usize),
                   child: &Expr,
                   child_scope: &Scope|
     -> Result<(), BudgetExceeded> {
        let (n, b) = expression_cost(child, child_scope, budget, depth.saturating_add(1))?;
        acc.0 = acc.0.saturating_add(n);
        acc.1 = acc.1.saturating_add(b);
        budget.charge_expr_cost(acc.0, acc.1)
    };
    match expr {
        Expr::Literal(val) => {
            acc.1 = acc.1.saturating_add(val.to_string().len());
        }
        Expr::Bound { path, .. } => {
            for seg in path {
                acc.1 = acc.1.saturating_add(seg.len().saturating_add(1));
            }
        }
        Expr::Input { name, path } => {
            if let Some(Binding::Inline {
                inline,
                scope: inner_scope,
                ..
            }) = scope.get(name)
            {
                let target = resolve_inline_cost_target(inline, path);
                add(&mut acc, &target, inner_scope)?;
            } else {
                acc.1 = acc.1.saturating_add(name.len());
                for seg in path {
                    acc.1 = acc.1.saturating_add(seg.len().saturating_add(1));
                }
            }
        }
        Expr::Binary { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::Logical { left, right, .. } => {
            add(&mut acc, left, scope)?;
            add(&mut acc, right, scope)?;
        }
        Expr::Call { args, .. } => {
            for arg in args {
                add(&mut acc, arg, scope)?;
            }
        }
        Expr::Closure { list, body, .. } => {
            add(&mut acc, list, scope)?;
            add(&mut acc, body, scope)?;
        }
        Expr::Conditional { condition, yes, no } => {
            add(&mut acc, condition, scope)?;
            add(&mut acc, yes, scope)?;
            add(&mut acc, no, scope)?;
        }
        Expr::Coalesce { value, fallback } => {
            add(&mut acc, value, scope)?;
            add(&mut acc, fallback, scope)?;
        }
        Expr::Not(operand) => add(&mut acc, operand, scope)?,
        Expr::List(items) => {
            for item in items {
                add(&mut acc, item, scope)?;
            }
        }
        Expr::Record(fields) => {
            for (name, val) in fields {
                acc.1 = acc.1.saturating_add(name.len());
                add(&mut acc, val, scope)?;
            }
        }
    }
    Ok(acc)
}

fn resolve_inline_cost_target(inline: &Expr, path: &[String]) -> Expr {
    let mut val = inline.clone();
    for (idx, segment) in path.iter().enumerate() {
        match val {
            Expr::Record(fields) => {
                let Some((_, f)) = fields.into_iter().find(|(k, _)| k == segment) else {
                    return Expr::Record(Vec::new());
                };
                val = f;
            }
            Expr::Input {
                name: in_name,
                path: mut in_path,
            } => {
                if let Some(rest) = path.get(idx..) {
                    in_path.extend(rest.iter().cloned());
                }
                return Expr::Input {
                    name: in_name,
                    path: in_path,
                };
            }
            other @ (Expr::Binary { .. }
            | Expr::Call { .. }
            | Expr::Closure { .. }
            | Expr::Conditional { .. }
            | Expr::Coalesce { .. }
            | Expr::Bound { .. }
            | Expr::Literal(_)
            | Expr::Compare { .. }
            | Expr::Logical { .. }
            | Expr::Not(_)
            | Expr::List(_)) => return other,
        }
    }
    val
}

fn temporal_kind_of(e: &Expr, temporal: &BTreeMap<String, TemporalKind>) -> Option<TemporalKind> {
    if let Expr::Input { name, path } = e
        && name == "input"
    {
        return temporal.get(&path.join(".")).copied();
    }
    temporal_kind(e)
}

fn parsed_temporal_compare(
    op: CompareOp,
    left: Expr,
    right: Expr,
    temporal: &BTreeMap<String, TemporalKind>,
) -> Result<Expr, ExprError> {
    let left = parsed_temporal(left, temporal)?;
    let right = parsed_temporal(right, temporal)?;
    if matches!(op, CompareOp::Eq | CompareOp::Ne) {
        return Ok(Expr::compare(op, left, right));
    }
    let left_kind = temporal_kind_of(&left, temporal);
    let right_kind = temporal_kind_of(&right, temporal);
    if let (Some(lk), Some(rk)) = (left_kind, right_kind)
        && lk != rk
    {
        return Err(ExprError::new(
            "NORN-FLOW-TYPE",
            format!(
                "ordering compares a {} with a {}; convert one side explicitly",
                lk.wire_str(),
                rk.wire_str()
            ),
        ));
    }
    let Some(kind) = left_kind.or(right_kind) else {
        return Ok(Expr::compare(op, left, right));
    };
    let parse_side = |side: Expr| -> Expr {
        if temporal_kind(&side).is_some() {
            return side;
        }
        let needs_wrap = (matches!(side, Expr::Input { .. })
            && temporal_kind_of(&side, temporal).is_some())
            || matches!(side, Expr::Literal(Value::String(_)));
        if needs_wrap {
            match kind {
                TemporalKind::Date => Expr::call(CallFn::Date, vec![side]),
                TemporalKind::Timestamp => Expr::call(CallFn::Timestamp, vec![side]),
            }
        } else {
            side
        }
    };
    Ok(Expr::compare(op, parse_side(left), parse_side(right)))
}

/// Rewrites raw date/timestamp comparisons into explicit `date(...)` / `timestamp(...)` calls.
///
/// # Errors
///
/// Returns [`ExprError`] (`NORN-FLOW-TYPE`) if a date is ordered against a timestamp.
pub(crate) fn parsed_temporal(
    expr: Expr,
    temporal: &BTreeMap<String, TemporalKind>,
) -> Result<Expr, ExprError> {
    match expr {
        Expr::Compare { op, left, right } => parsed_temporal_compare(op, *left, *right, temporal),
        Expr::Binary { op, left, right } => Ok(Expr::binary(
            op,
            parsed_temporal(*left, temporal)?,
            parsed_temporal(*right, temporal)?,
        )),
        Expr::Logical { op, left, right } => Ok(Expr::Logical {
            op,
            left: Box::new(parsed_temporal(*left, temporal)?),
            right: Box::new(parsed_temporal(*right, temporal)?),
        }),
        Expr::Not(inner) => Ok(Expr::not(parsed_temporal(*inner, temporal)?)),
        Expr::Conditional { condition, yes, no } => Ok(Expr::conditional(
            parsed_temporal(*condition, temporal)?,
            parsed_temporal(*yes, temporal)?,
            parsed_temporal(*no, temporal)?,
        )),
        Expr::Coalesce { value, fallback } => Ok(Expr::coalesce(
            parsed_temporal(*value, temporal)?,
            parsed_temporal(*fallback, temporal)?,
        )),
        Expr::Call { func, args } => {
            let mut out = Vec::with_capacity(args.len());
            for arg in args {
                out.push(parsed_temporal(arg, temporal)?);
            }
            Ok(Expr::call(func, out))
        }
        Expr::Closure {
            func,
            list,
            binder,
            body,
        } => Ok(Expr::Closure {
            func,
            list: Box::new(parsed_temporal(*list, temporal)?),
            binder,
            body: Box::new(parsed_temporal(*body, temporal)?),
        }),
        Expr::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(parsed_temporal(item, temporal)?);
            }
            Ok(Expr::List(out))
        }
        Expr::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                out.push((k, parsed_temporal(v, temporal)?));
            }
            Ok(Expr::Record(out))
        }
        other @ (Expr::Literal(_) | Expr::Input { .. } | Expr::Bound { .. }) => Ok(other),
    }
}

/// Narrows top-level `self.<prop> != null` conjuncts from a `when` condition.
#[must_use]
pub(crate) fn narrow_subject_schema(condition: &Expr, schema: &ValueSchema) -> ValueSchema {
    let mut narrowed = BTreeSet::new();
    collect_non_null_guards(condition, &mut narrowed);
    if narrowed.is_empty() {
        return schema.clone();
    }
    let ValueSchema::Object(obj) = schema else {
        return schema.clone();
    };
    let mut properties = obj.properties.clone();
    for field in narrowed {
        if let Some(existing) = properties.get(&field).cloned() {
            properties.insert(field, existing.non_null().clone());
        }
    }
    ValueSchema::object(ObjectSchema::record(properties, &[]))
}

fn collect_non_null_guards(expr: &Expr, out: &mut BTreeSet<String>) {
    match expr {
        Expr::Logical {
            op: LogicalOp::And,
            left,
            right,
        } => {
            collect_non_null_guards(left, out);
            collect_non_null_guards(right, out);
        }
        Expr::Compare {
            op: CompareOp::Ne,
            left,
            right,
        } => {
            let check = |cand: &Expr, other: &Expr, out: &mut BTreeSet<String>| {
                if matches!(other, Expr::Literal(Value::Null))
                    && let Expr::Input { name, path } = cand
                    && name == "input"
                    && path.len() == 1
                    && let Some(prop) = path.first()
                {
                    out.insert(prop.clone());
                }
            };
            check(left, right, out);
            check(right, left, out);
        }
        Expr::Logical {
            op: LogicalOp::Or, ..
        }
        | Expr::Compare { .. }
        | Expr::Binary { .. }
        | Expr::Call { .. }
        | Expr::Closure { .. }
        | Expr::Conditional { .. }
        | Expr::Coalesce { .. }
        | Expr::Bound { .. }
        | Expr::Literal(_)
        | Expr::Input { .. }
        | Expr::Not(_)
        | Expr::List(_)
        | Expr::Record(_) => {}
    }
}
