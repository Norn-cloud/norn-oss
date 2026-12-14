//! Flow narrowing for explicit null guards in authoring type checking.
//!
//! Mirrors `null_guards` in `norn-expr`'s checker: `p != null` proves `p`
//! non-null when it holds (`p == null` when it fails), a conjunction when it
//! holds, a disjunction when it fails, and negation flips. The right operand
//! of `&&`/`||` and each branch of `?:` see the narrowed read. Only reads
//! that render to a ZEN literal read path narrow, which are the reads the
//! ZEN checker narrows, so authoring and admission agree.

use serde_json::Value;

use super::expr::{Binding, CompareOp, Expr, LogicalOp, Scope};
use super::expr_type::{ResolvedBinding, resolve_binding};
use super::value_schema::ValueSchema;

/// `scope` with every read `condition` proves non-null when it evaluates to
/// `holds` narrowed to its non-null schema, or `None` when nothing narrows.
pub(crate) fn narrowed_scope(condition: &Expr, holds: bool, scope: &Scope) -> Option<Scope> {
    let mut guards = Vec::new();
    collect(condition, holds, &mut guards);
    let mut narrowed: Option<Scope> = None;
    for (name, path) in guards {
        let binding = {
            let current = narrowed.as_ref().unwrap_or(scope);
            let Some(binding) = current.get(name) else {
                continue;
            };
            let Ok((resolved, _)) = resolve_binding(Some(binding), name, path) else {
                continue;
            };
            if !is_literal_read_path(&resolved) {
                continue;
            }
            with_schema(binding, narrow_schema(binding.schema(), path))
        };
        narrowed
            .get_or_insert_with(|| scope.clone())
            .insert(name.to_owned(), binding);
    }
    narrowed
}

fn collect<'e>(expr: &'e Expr, holds: bool, out: &mut Vec<(&'e str, &'e [String])>) {
    match expr {
        Expr::Not(operand) => collect(operand, !holds, out),
        Expr::Compare {
            op: op @ (CompareOp::Eq | CompareOp::Ne),
            left,
            right,
        } => {
            if holds != (*op == CompareOp::Ne) {
                return;
            }
            let ((Expr::Literal(Value::Null), read) | (read, Expr::Literal(Value::Null))) =
                (&**left, &**right)
            else {
                return;
            };
            if let Expr::Input { name, path } = read {
                out.push((name.as_str(), path.as_slice()));
            }
        }
        Expr::Logical { op, left, right } if holds == (*op == LogicalOp::And) => {
            collect(left, holds, out);
            collect(right, holds, out);
        }
        Expr::Compare { .. }
        | Expr::Logical { .. }
        | Expr::Binary { .. }
        | Expr::Call { .. }
        | Expr::Closure { .. }
        | Expr::Conditional { .. }
        | Expr::Coalesce { .. }
        | Expr::Bound { .. }
        | Expr::Literal(_)
        | Expr::Input { .. }
        | Expr::List(_)
        | Expr::Record(_) => {}
    }
}

/// Whether `resolved` is a dotted identifier path. Closure elements and
/// computed inline values never narrow here.
fn is_literal_read_path(resolved: &ResolvedBinding) -> bool {
    let ResolvedBinding::Path { segments } = resolved else {
        return false;
    };
    !segments.is_empty()
        && segments.iter().all(|segment| {
            let mut chars = segment.chars();
            chars
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// `schema` with the read at `path` present and non-null. Every record on the
/// way is non-null too: a member read through `null` is `null`.
fn narrow_schema(schema: &ValueSchema, path: &[String]) -> ValueSchema {
    let inner = schema.non_null();
    let Some((head, tail)) = path.split_first() else {
        return inner.clone();
    };
    let ValueSchema::Object(object) = inner else {
        return schema.clone();
    };
    let Some(member) = object.properties.get(head) else {
        return schema.clone();
    };
    let mut object = object.as_ref().clone();
    object
        .properties
        .insert(head.clone(), narrow_schema(member, tail));
    if !object.required.contains(head) {
        let mut required: Vec<String> = object
            .property_order
            .iter()
            .filter(|name| *name == head || object.required.contains(name))
            .cloned()
            .collect();
        if !required.contains(head) {
            required.push(head.clone());
        }
        object.required = required;
    }
    ValueSchema::object(object)
}

fn with_schema(binding: &Binding, schema: ValueSchema) -> Binding {
    match binding {
        Binding::Zen { zen, limits, .. } => Binding::Zen {
            limits: *limits,
            zen: zen.clone(),
            schema,
        },
        Binding::Inline { inline, scope, .. } => Binding::Inline {
            inline: inline.clone(),
            scope: scope.clone(),
            schema,
        },
    }
}
