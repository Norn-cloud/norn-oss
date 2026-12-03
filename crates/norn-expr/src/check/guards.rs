//! Explicit null guards: the reads a condition proves non-null, keyed by
//! literal path or by the structure of a pure computed read.
use std::rc::Rc;

use zen_expression::functions::{FunctionKind, InternalFunction};
use zen_expression::intellisense::IntelliSense;
use zen_expression::lexer::{ComparisonOperator, LogicalOperator, Operator};
use zen_expression::parser::Node;
use zen_expression::variable::VariableType;

use super::unparenthesized;
use crate::Expression;

/// Apply `condition_null_guards` assumed non-null paths to the zen upstream
/// root type so `check_expression_under` narrows both Norn's checker and zen's
/// strict cross-check consistently.
pub(super) fn narrow_zen_assumed(root: &VariableType, assumed: &[Vec<String>]) -> VariableType {
    if assumed.is_empty() {
        return root.clone();
    }
    let mut paths: Vec<&[String]> = assumed.iter().map(Vec::as_slice).collect();
    paths.sort_by_key(|path| path.len());
    let mut current = root.clone();
    for path in paths {
        current = narrow_zen_path(&current, path);
    }
    current
}

fn narrow_zen_path(ty: &VariableType, path: &[String]) -> VariableType {
    let Some((head, tail)) = path.split_first() else {
        return if let VariableType::Nullable(inner) = ty {
            inner.as_ref().clone()
        } else {
            ty.clone()
        };
    };
    let VariableType::Object(members) = ty else {
        return ty.clone();
    };
    let cloned = VariableType::empty_object();
    if let VariableType::Object(target) = &cloned {
        let mut out = target.borrow_mut();
        for (name, field) in members.borrow().iter() {
            let next = if name.as_ref() == head.as_str() {
                narrow_zen_path(field, tail)
            } else {
                field.clone()
            };
            out.insert(Rc::clone(name), next);
        }
    }
    cloned
}

/// The literal read paths `node` proves non-null when it evaluates to
/// `holds`: `p != null` (`p == null` when false), a conjunction when true, a
/// disjunction when false, and negation. Nothing else is a guard.
pub(super) fn null_guards(node: &Node<'_>, holds: bool) -> Vec<Vec<String>> {
    match node {
        Node::Parenthesized(inner) => null_guards(inner, holds),
        Node::Unary {
            node: operand,
            operator: Operator::Logical(LogicalOperator::Not),
        } => null_guards(operand, !holds),
        Node::Binary {
            left,
            operator:
                Operator::Comparison(
                    comparison @ (ComparisonOperator::Equal | ComparisonOperator::NotEqual),
                ),
            right,
        } => {
            let proves = holds == matches!(comparison, ComparisonOperator::NotEqual);
            let path = match (unparenthesized(left), unparenthesized(right)) {
                (Node::Null, other) | (other, Node::Null) => guard_key(other, &mut Vec::new()),
                _ => None,
            };
            path.filter(|_| proves).into_iter().collect()
        }
        Node::Binary {
            left,
            operator: Operator::Logical(logical @ (LogicalOperator::And | LogicalOperator::Or)),
            right,
        } if holds == matches!(logical, LogicalOperator::And) => {
            let mut guards = null_guards(left, holds);
            guards.extend(null_guards(right, holds));
            guards
        }
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::TemplateString(_)
        | Node::Pointer
        | Node::Array(_)
        | Node::Object(_)
        | Node::Assignments { .. }
        | Node::Identifier(_)
        | Node::Closure { .. }
        | Node::Root
        | Node::Member { .. }
        | Node::Slice { .. }
        | Node::Interval { .. }
        | Node::Conditional { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => Vec::new(),
    }
}

/// Leading element of a computed guard key; never an identifier, so it never
/// matches a literal read path or narrows a ZEN cross-check root.
const COMPUTED_GUARD: &str = "\u{0}computed";

/// The key under which a `!= null` test on `node` narrows later reads: the
/// literal read path (`input.amount`), or a structural encoding of a pure
/// computed read built only from literals, identifiers, member reads and
/// record/list literals (`({sale: input.amount})[input.kind]`). ZEN
/// expressions have no side effects, so the same structure under the same
/// bindings evaluates to the same value at both sites. Pointers, closures,
/// calls and operators are not keyed. `roots` receives every identifier the
/// key reads, so a closure alias of the same name invalidates the guard.
pub(super) fn guard_key(node: &Node<'_>, roots: &mut Vec<String>) -> Option<Vec<String>> {
    if let Some(path) = crate::reads::literal_path(node) {
        roots.extend(path.first().cloned());
        return Some(path);
    }
    let mut key = vec![COMPUTED_GUARD.to_owned()];
    encode_pure_read(node, &mut key, roots).then_some(key)
}

/// Pre-order encoding of a pure read: every tag has a fixed arity, so two
/// encodings are equal only for structurally equal expressions.
fn encode_pure_read(node: &Node<'_>, key: &mut Vec<String>, roots: &mut Vec<String>) -> bool {
    match node {
        Node::Parenthesized(inner) => encode_pure_read(inner, key, roots),
        Node::Null => {
            key.push("null".to_owned());
            true
        }
        Node::Bool(value) => {
            key.push(if *value { "true" } else { "false" }.to_owned());
            true
        }
        Node::Number(number) => {
            key.extend(["n".to_owned(), number.to_string()]);
            true
        }
        Node::String(text) => {
            key.extend(["s".to_owned(), (*text).to_owned()]);
            true
        }
        Node::Identifier(name) => {
            roots.push((*name).to_owned());
            key.extend(["i".to_owned(), (*name).to_owned()]);
            true
        }
        Node::Member { node, property } => {
            key.push("m".to_owned());
            encode_pure_read(node, key, roots) && encode_pure_read(property, key, roots)
        }
        Node::Array(items) => {
            key.extend(["a".to_owned(), items.len().to_string()]);
            items.iter().all(|item| encode_pure_read(item, key, roots))
        }
        Node::Object(entries) => {
            key.extend(["o".to_owned(), entries.len().to_string()]);
            entries.iter().all(|(name, value)| {
                encode_pure_read(name, key, roots) && encode_pure_read(value, key, roots)
            })
        }
        Node::FunctionCall {
            kind:
                FunctionKind::Internal(
                    function @ (InternalFunction::Trim
                    | InternalFunction::Lower
                    | InternalFunction::Upper),
                ),
            arguments,
        } => {
            let name: &'static str = (*function).into();
            key.extend(["f".to_owned(), name.to_owned(), arguments.len().to_string()]);
            arguments
                .iter()
                .all(|argument| encode_pure_read(argument, key, roots))
        }
        Node::TemplateString(_)
        | Node::Pointer
        | Node::Assignments { .. }
        | Node::Closure { .. }
        | Node::Root
        | Node::Slice { .. }
        | Node::Interval { .. }
        | Node::Conditional { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => false,
    }
}

/// The literal read paths a condition proves non-null when it holds. A law's
/// response is checked under its condition (`when: self.link != null`).
#[must_use]
pub fn condition_null_guards(condition: &Expression) -> Vec<Vec<String>> {
    IntelliSense::new()
        .with_ast(condition.source(), false, |ast, _| null_guards(ast, true))
        .unwrap_or_default()
}

/// A currency equality constraint proved by a guarding boolean condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CurrencyGuard {
    /// `path == "EGP"` (where `"EGP"` is a 3-letter uppercase ISO-4217 code).
    EqualsCode { path: Vec<String>, code: String },
    /// `left == right` (two distinct instance paths).
    EqualPaths {
        left: Vec<String>,
        right: Vec<String>,
    },
}

/// Currency equality constraints `node` proves when it evaluates to `holds`:
/// `p == "EGP"` or `p == q` (`!=` when false), a conjunction when true, a
/// disjunction when false, and negation. Nothing else narrows currency.
pub(super) fn currency_guards(
    node: &Node<'_>,
    holds: bool,
    resolve_alias: &impl Fn(&str) -> Option<usize>,
    innermost_scope: Option<usize>,
) -> Vec<CurrencyGuard> {
    match node {
        Node::Parenthesized(inner) => currency_guards(inner, holds, resolve_alias, innermost_scope),
        Node::Unary {
            node: operand,
            operator: Operator::Logical(LogicalOperator::Not),
        } => currency_guards(operand, !holds, resolve_alias, innermost_scope),
        Node::Binary {
            left,
            operator:
                Operator::Comparison(
                    comparison @ (ComparisonOperator::Equal | ComparisonOperator::NotEqual),
                ),
            right,
        } => {
            let proves = holds == matches!(comparison, ComparisonOperator::Equal);
            if !proves {
                return Vec::new();
            }
            match (unparenthesized(left), unparenthesized(right)) {
                (Node::String(code), other) | (other, Node::String(code)) => {
                    if !super::units::is_iso_currency_code(code) {
                        return Vec::new();
                    }
                    super::units::instance_path(other, resolve_alias, innermost_scope)
                        .map(|path| CurrencyGuard::EqualsCode {
                            path,
                            code: (*code).to_owned(),
                        })
                        .into_iter()
                        .collect()
                }
                (left_node, right_node) => {
                    let Some(left_path) =
                        super::units::instance_path(left_node, resolve_alias, innermost_scope)
                    else {
                        return Vec::new();
                    };
                    let Some(right_path) =
                        super::units::instance_path(right_node, resolve_alias, innermost_scope)
                    else {
                        return Vec::new();
                    };
                    if left_path == right_path {
                        return Vec::new();
                    }
                    vec![CurrencyGuard::EqualPaths {
                        left: left_path,
                        right: right_path,
                    }]
                }
            }
        }
        Node::Binary {
            left,
            operator: Operator::Logical(logical @ (LogicalOperator::And | LogicalOperator::Or)),
            right,
        } if holds == matches!(logical, LogicalOperator::And) => {
            let mut guards = currency_guards(left, holds, resolve_alias, innermost_scope);
            guards.extend(currency_guards(
                right,
                holds,
                resolve_alias,
                innermost_scope,
            ));
            guards
        }
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::TemplateString(_)
        | Node::Pointer
        | Node::Array(_)
        | Node::Object(_)
        | Node::Assignments { .. }
        | Node::Identifier(_)
        | Node::Closure { .. }
        | Node::Root
        | Node::Member { .. }
        | Node::Slice { .. }
        | Node::Interval { .. }
        | Node::Conditional { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => Vec::new(),
    }
}

pub(super) fn condition_currency_guards(condition: &Expression) -> Vec<CurrencyGuard> {
    IntelliSense::new()
        .with_ast(condition.source(), false, |ast, _| {
            currency_guards(ast, true, &|_| None, None)
        })
        .unwrap_or_default()
}
