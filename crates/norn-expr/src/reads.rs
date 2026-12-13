//! Structural extraction of first-level dependencies from a ZEN expression.
//!
//! This is used by lineage compilers to conservatively propagate metadata.
//! It relies on the maintained ZEN AST and deliberately exposes only Norn
//! types; it does not evaluate the expression or infer its value.

use std::collections::{BTreeMap, BTreeSet};

use zen_expression::functions::{ClosureFunction, FunctionKind};
use zen_expression::parser::Node;

use norn_ir::ResourceLimitProfile;

use crate::ExprError;

/// Root fields an expression may read, and whether it uses the whole root.
///
/// A whole-root read (for example a record pass-through) means consumers must
/// union every available root field. `fields` contains only first-level
/// fields, even when an expression traverses deeper members or closure aliases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpressionReads {
    /// First-level root fields read by the expression.
    pub fields: BTreeSet<String>,
    /// The expression reads or passes through the root as a whole.
    pub whole_root: bool,
}

impl ExpressionReads {
    fn extend(&mut self, other: &Self) {
        self.fields.extend(other.fields.iter().cloned());
        self.whole_root |= other.whole_root;
    }
}

/// Extracts first-level fields read from `root` using ZEN's parsed AST.
///
/// Static member reads such as `self[ 'email' ]` and nested alias reads such as
/// `map(self.orders as order, map(order.lines as line, line.sku))` are
/// attributed to their first root field. Dynamic root reads conservatively set
/// `whole_root`, so consumers can union all input-field metadata. Parsing and
/// the same source/AST bounds as expression checking are applied first.
///
/// # Errors
///
/// Returns [`ExprError::Compile`] when the source is malformed or exceeds the
/// checked expression source bounds.
pub fn expression_reads(source: &str, root: &str) -> Result<ExpressionReads, ExprError> {
    reads_in(source, root, false)
}

/// [`expression_reads`] for a JDM **unary test**: the cell of a decision-table
/// input column that declares a `field` (`> 100`, `'gold', 'silver'`), whose
/// implicit subject `$` is that field and reads nothing of `root`.
///
/// # Errors
///
/// Returns [`ExprError::Compile`] when the source is not a unary test or
/// exceeds the checked source bounds.
pub fn unary_test_reads(source: &str, root: &str) -> Result<ExpressionReads, ExprError> {
    reads_in(source, root, true)
}

/// Runs `f` on the AST of `source` once it passes the same source and AST
/// bounds as expression checking. The source is parsed exactly once.
pub(crate) fn with_validated_ast<T>(
    source: &str,
    unary: bool,
    f: impl FnOnce(&Node<'_>) -> T,
) -> Result<T, ExprError> {
    let limits = ResourceLimitProfile::norn_limits_v1();
    crate::check::with_bounded_ast(source, &limits, unary, f).map_err(|diagnostics| {
        ExprError::Compile {
            message: diagnostics
                .into_iter()
                .map(|diagnostic| diagnostic.to_string())
                .collect::<Vec<_>>()
                .join("; "),
        }
    })
}

fn reads_in(source: &str, root: &str, unary: bool) -> Result<ExpressionReads, ExprError> {
    with_validated_ast(source, unary, |ast| {
        let mut reads = ExpressionReads::default();
        collect(ast, root, &BTreeMap::new(), &[], &mut reads);
        reads
    })
}

/// Extract complete literal member paths rooted at `root` from the ZEN AST.
/// An empty path represents an unknown or whole-root dependency. Dynamic
/// selectors, aliases, closures and environment pointers fail closed; callers
/// must retain whole-object lineage for paths they cannot resolve exactly.
///
/// # Errors
/// Returns an expression error for malformed or over-budget source.
pub fn expression_read_paths(source: &str, root: &str) -> Result<BTreeSet<Vec<String>>, ExprError> {
    with_validated_ast(source, false, |ast| {
        let mut paths = BTreeSet::new();
        collect_paths(ast, root, &mut paths);
        paths
    })
}

/// Like [`expression_read_paths`], but descends into closure bodies passed to
/// collection builtins (`all`/`some`/`filter`/`map`/etc.) whose first argument
/// is a literal path under `root` and whose alias does not shadow `root`.
/// The collection path itself is recorded; any reference to `root` inside the
/// closure body is also extracted; unresolvable closures still fail closed to
/// the empty path.
///
/// # Errors
/// Returns an expression error for malformed or over-budget source.
pub fn expression_read_paths_with_closures(
    source: &str,
    root: &str,
) -> Result<BTreeSet<Vec<String>>, ExprError> {
    with_validated_ast(source, false, |ast| {
        let mut paths = BTreeSet::new();
        collect_paths_with_closures(ast, root, false, &mut paths);
        paths
    })
}

/// LAW-LINK-MANY-1: the member paths each closure builtin reads from the
/// elements of a collection below `root` (whether named directly or derived
/// from a computed collection such as `filter(self.lines, ...)`), keyed by
/// each underlying collection's path below `root`: `map(self.lines, #.amount)`
/// and `all(self.lines as line, line.amount > 0)` both read `[amount]` from
/// `[lines]`. An element read that is not a literal member path (the element
/// as a whole, a dynamic selector, anything inside a nested closure) is the
/// empty path, so a caller refuses what it cannot resolve exactly.
///
/// # Errors
/// Returns an expression error for malformed or over-budget source.
pub fn expression_element_paths(
    source: &str,
    root: &str,
) -> Result<BTreeMap<Vec<String>, BTreeSet<Vec<String>>>, ExprError> {
    with_validated_ast(source, false, |ast| {
        let found = std::cell::RefCell::new(BTreeMap::new());
        ast.walk(|node| {
            let Node::FunctionCall { arguments, .. } = node else {
                return;
            };
            let [collection, closure, ..] = arguments else {
                return;
            };
            let Node::Closure { body, alias } = closure else {
                return;
            };
            let mut sources = BTreeSet::new();
            collection_element_sources(collection, root, &mut sources);
            if sources.is_empty() {
                return;
            }
            let mut reads = BTreeSet::new();
            element_paths(body, *alias, &mut reads);
            let mut map = found.borrow_mut();
            for below in sources {
                map.entry(below)
                    .or_insert_with(BTreeSet::new)
                    .extend(reads.iter().cloned());
            }
        });
        found.into_inner()
    })
}

/// Underlying `root`-rooted collection paths whose elements flow into a
/// closure's collection argument, traversing element-preserving wrappers such
/// as `filter`, slices, conditionals, array literals, and `map`/`flatMap`
/// bodies without attributing scalar `map` projections back to the input list.
fn collection_element_sources(node: &Node<'_>, root: &str, output: &mut BTreeSet<Vec<String>>) {
    if let Some(path) = literal_path(node) {
        if let Some((first, below)) = path.split_first()
            && first == root
        {
            output.insert(below.to_vec());
        }
        return;
    }
    match node {
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::Identifier(_)
        | Node::Root
        | Node::Pointer
        | Node::Assignments { .. }
        | Node::Error { .. } => {}
        Node::Parenthesized(inner)
        | Node::Unary { node: inner, .. }
        | Node::Slice { node: inner, .. }
        | Node::Closure { body: inner, .. } => {
            collection_element_sources(inner, root, output);
        }
        Node::Conditional {
            on_true, on_false, ..
        } => {
            collection_element_sources(on_true, root, output);
            collection_element_sources(on_false, root, output);
        }
        Node::Array(parts) | Node::TemplateString(parts) => {
            for part in *parts {
                collection_element_sources(part, root, output);
            }
        }
        Node::Object(entries) => {
            for (_, value) in *entries {
                collection_element_sources(value, root, output);
            }
        }
        Node::Member {
            node: base,
            property,
        } => {
            collection_element_sources(base, root, output);
            collection_element_sources(property, root, output);
        }
        Node::Interval { left, right, .. } | Node::Binary { left, right, .. } => {
            collection_element_sources(left, root, output);
            collection_element_sources(right, root, output);
        }
        Node::FunctionCall { kind, arguments } => match kind {
            FunctionKind::Closure(ClosureFunction::Filter) => {
                if let Some(first) = arguments.first() {
                    collection_element_sources(first, root, output);
                }
            }
            FunctionKind::Closure(ClosureFunction::Map | ClosureFunction::FlatMap) => {
                if let Some(Node::Closure { body, .. }) = arguments.get(1) {
                    collection_element_sources(body, root, output);
                }
            }
            FunctionKind::Closure(
                ClosureFunction::All
                | ClosureFunction::Some
                | ClosureFunction::None
                | ClosureFunction::One
                | ClosureFunction::Count,
            ) => {}
            FunctionKind::Internal(_) | FunctionKind::Deprecated(_) => {
                for argument in *arguments {
                    collection_element_sources(argument, root, output);
                }
            }
        },
        Node::MethodCall {
            this, arguments, ..
        } => {
            collection_element_sources(this, root, output);
            for argument in *arguments {
                collection_element_sources(argument, root, output);
            }
        }
    }
}

/// Every element read in a closure body: a literal member path below the
/// closure's element (`#`, or its alias), or the empty path for a read this
/// cannot resolve (the whole element, a dynamic member, a nested closure,
/// whose `#` is another element).
fn element_paths(node: &Node<'_>, alias: Option<&str>, output: &mut BTreeSet<Vec<String>>) {
    let base = chain_base(node);
    let element = if let Node::Identifier(name) = base {
        alias == Some(*name)
    } else {
        alias.is_none() && matches!(base, Node::Pointer)
    };
    if element {
        output.insert(chain_members(node));
        return;
    }
    let members = chain_members(node);
    if !members.is_empty() {
        suffixed(
            base,
            &members,
            &|n| {
                matches!(n, Node::Identifier(name) if alias == Some(*name))
                    || (alias.is_none() && matches!(n, Node::Pointer))
            },
            output,
        );
    }
    match base {
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::Identifier(_)
        | Node::Root
        | Node::Pointer => {}
        Node::Closure { .. } | Node::Assignments { .. } | Node::Error { .. } => {
            output.insert(Vec::new());
        }
        Node::Parenthesized(inner) | Node::Unary { node: inner, .. } => {
            element_paths(inner, alias, output);
        }
        Node::Member { node, property } => {
            element_paths(node, alias, output);
            element_paths(property, alias, output);
        }
        Node::FunctionCall { arguments, .. } => {
            for argument in *arguments {
                element_paths(argument, alias, output);
            }
        }
        Node::MethodCall {
            this, arguments, ..
        } => {
            element_paths(this, alias, output);
            for argument in *arguments {
                element_paths(argument, alias, output);
            }
        }
        Node::TemplateString(parts) | Node::Array(parts) => {
            for part in *parts {
                element_paths(part, alias, output);
            }
        }
        Node::Object(entries) => {
            for (key, value) in *entries {
                element_paths(key, alias, output);
                element_paths(value, alias, output);
            }
        }
        Node::Slice { node, from, to } => {
            element_paths(node, alias, output);
            for bound in [from, to].into_iter().flatten() {
                element_paths(bound, alias, output);
            }
        }
        Node::Interval { left, right, .. } | Node::Binary { left, right, .. } => {
            element_paths(left, alias, output);
            element_paths(right, alias, output);
        }
        Node::Conditional {
            condition,
            on_true,
            on_false,
        } => {
            for branch in [condition, on_true, on_false] {
                element_paths(branch, alias, output);
            }
        }
    }
}

/// Where the member chain of `node` starts: the node below every literal
/// member (`.name`, `['name']`) and parenthesis around it. One pass, so a
/// chain of `h` members resolves in `O(h)` whatever its base is.
fn chain_base<'n, 'a>(node: &'n Node<'a>) -> &'n Node<'a> {
    let mut base = node;
    loop {
        let below: &'n Node<'a> = match base {
            Node::Parenthesized(inner) => inner,
            Node::Member {
                node: target,
                property: Node::String(_),
            } => target,
            Node::Member { .. }
            | Node::Identifier(_)
            | Node::Null
            | Node::Bool(_)
            | Node::Number(_)
            | Node::String(_)
            | Node::TemplateString(_)
            | Node::Pointer
            | Node::Array(_)
            | Node::Object(_)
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
            | Node::Error { .. } => return base,
        };
        base = below;
    }
}

/// The literal members between `node` and its [`chain_base`], nearest the
/// base first: `[a, b]` for `(x.a)['b']`.
fn chain_members(node: &Node<'_>) -> Vec<String> {
    let mut members = Vec::new();
    let mut current = node;
    loop {
        let below: &Node<'_> = match current {
            Node::Parenthesized(inner) => inner,
            Node::Member {
                node: target,
                property: Node::String(member),
            } => {
                members.push((*member).to_owned());
                target
            }
            Node::Member { .. }
            | Node::Identifier(_)
            | Node::Null
            | Node::Bool(_)
            | Node::Number(_)
            | Node::String(_)
            | Node::TemplateString(_)
            | Node::Pointer
            | Node::Array(_)
            | Node::Object(_)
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
            | Node::Error { .. } => break,
        };
        current = below;
    }
    members.reverse();
    members
}

/// Records the literal path `node` reads below `root` when its member chain
/// starts at an identifier, and returns `None`; otherwise returns the chain's
/// base, whose own reads the caller still has to collect.
fn root_chain<'n, 'a>(
    node: &'n Node<'a>,
    root: &str,
    output: &mut BTreeSet<Vec<String>>,
) -> Option<&'n Node<'a>> {
    let base = chain_base(node);
    let Node::Identifier(name) = base else {
        let members = chain_members(node);
        if !members.is_empty() {
            suffixed(
                base,
                &members,
                &|n| matches!(n, Node::Identifier(name) if *name == root),
                output,
            );
        }
        return Some(base);
    };
    if *name == root {
        output.insert(chain_members(node));
    }
    None
}

fn suffixed(
    base: &Node<'_>,
    suffix: &[String],
    is_root: &dyn Fn(&Node<'_>) -> bool,
    output: &mut BTreeSet<Vec<String>>,
) {
    match base {
        Node::Conditional {
            on_true, on_false, ..
        } => {
            for branch in [on_true, on_false] {
                let start = chain_base(branch);
                let mut members = chain_members(branch);
                members.extend(suffix.iter().cloned());
                if is_root(start) {
                    output.insert(members);
                } else {
                    suffixed(start, &members, is_root, output);
                }
            }
        }
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::Identifier(_)
        | Node::Pointer
        | Node::Member { .. }
        | Node::Slice { .. } => {}
        Node::Parenthesized(_)
        | Node::TemplateString(_)
        | Node::Array(_)
        | Node::Object(_)
        | Node::Assignments { .. }
        | Node::Closure { .. }
        | Node::Root
        | Node::Interval { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => {
            output.insert(Vec::new());
        }
    }
}

pub(crate) fn literal_path(node: &Node<'_>) -> Option<Vec<String>> {
    match node {
        Node::Identifier(name) => Some(vec![(*name).to_owned()]),
        Node::Parenthesized(inner) => literal_path(inner),
        Node::Member { node, property } => {
            let Node::String(property) = property else {
                return None;
            };
            let mut path = literal_path(node)?;
            path.push((*property).to_owned());
            Some(path)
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
        | Node::Closure { .. }
        | Node::Root
        | Node::Slice { .. }
        | Node::Interval { .. }
        | Node::Conditional { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => None,
    }
}

fn collect_paths(node: &Node<'_>, root: &str, output: &mut BTreeSet<Vec<String>>) {
    let Some(base) = root_chain(node, root, output) else {
        return;
    };
    match base {
        Node::Null | Node::Bool(_) | Node::Number(_) | Node::String(_) | Node::Identifier(_) => {}
        Node::Root
        | Node::Pointer
        | Node::Closure { .. }
        | Node::Assignments { .. }
        | Node::Error { .. } => {
            output.insert(Vec::new());
        }
        Node::Parenthesized(inner) | Node::Unary { node: inner, .. } => {
            collect_paths(inner, root, output);
        }
        Node::Member { node, property } => {
            collect_paths(node, root, output);
            collect_paths(property, root, output);
        }
        Node::FunctionCall { arguments, .. } => {
            for argument in *arguments {
                collect_paths(argument, root, output);
            }
        }
        Node::TemplateString(parts) | Node::Array(parts) => {
            for part in *parts {
                collect_paths(part, root, output);
            }
        }
        Node::Object(entries) => {
            for (key, value) in *entries {
                collect_paths(key, root, output);
                collect_paths(value, root, output);
            }
        }
        Node::Slice { node, from, to } => {
            collect_paths(node, root, output);
            for bound in [from, to].into_iter().flatten() {
                collect_paths(bound, root, output);
            }
        }
        Node::Interval { left, right, .. } | Node::Binary { left, right, .. } => {
            collect_paths(left, root, output);
            collect_paths(right, root, output);
        }
        Node::Conditional {
            condition,
            on_true,
            on_false,
        } => {
            for branch in [condition, on_true, on_false] {
                collect_paths(branch, root, output);
            }
        }
        Node::MethodCall {
            this, arguments, ..
        } => {
            collect_paths(this, root, output);
            for argument in *arguments {
                collect_paths(argument, root, output);
            }
        }
    }
}

fn collect_paths_with_closures(
    node: &Node<'_>,
    root: &str,
    pointer_allowed: bool,
    output: &mut BTreeSet<Vec<String>>,
) {
    let Some(base) = root_chain(node, root, output) else {
        return;
    };
    match base {
        Node::Null | Node::Bool(_) | Node::Number(_) | Node::String(_) | Node::Identifier(_) => {}
        Node::Pointer => {
            if !pointer_allowed {
                output.insert(Vec::new());
            }
        }
        Node::Root | Node::Closure { .. } | Node::Assignments { .. } | Node::Error { .. } => {
            output.insert(Vec::new());
        }
        Node::Parenthesized(inner) | Node::Unary { node: inner, .. } => {
            collect_paths_with_closures(inner, root, pointer_allowed, output);
        }
        Node::Member { node, property } => {
            collect_paths_with_closures(node, root, pointer_allowed, output);
            collect_paths_with_closures(property, root, pointer_allowed, output);
        }
        Node::FunctionCall { arguments, .. } => {
            if let [collection, Node::Closure { body, alias }, rest @ ..] = *arguments
                && let Some(mut path) = literal_path(collection)
                && path.first().is_some_and(|name| name == root)
                && *alias != Some(root)
            {
                path.remove(0);
                output.insert(path);
                collect_paths_with_closures(body, root, true, output);
                for argument in rest {
                    collect_paths_with_closures(argument, root, pointer_allowed, output);
                }
                return;
            }
            for argument in *arguments {
                collect_paths_with_closures(argument, root, pointer_allowed, output);
            }
        }
        Node::TemplateString(parts) | Node::Array(parts) => {
            for part in *parts {
                collect_paths_with_closures(part, root, pointer_allowed, output);
            }
        }
        Node::Object(entries) => {
            for (key, value) in *entries {
                collect_paths_with_closures(key, root, pointer_allowed, output);
                collect_paths_with_closures(value, root, pointer_allowed, output);
            }
        }
        Node::Slice { node, from, to } => {
            collect_paths_with_closures(node, root, pointer_allowed, output);
            for bound in [from, to].into_iter().flatten() {
                collect_paths_with_closures(bound, root, pointer_allowed, output);
            }
        }
        Node::Interval { left, right, .. } | Node::Binary { left, right, .. } => {
            collect_paths_with_closures(left, root, pointer_allowed, output);
            collect_paths_with_closures(right, root, pointer_allowed, output);
        }
        Node::Conditional {
            condition,
            on_true,
            on_false,
        } => {
            for branch in [condition, on_true, on_false] {
                collect_paths_with_closures(branch, root, pointer_allowed, output);
            }
        }
        Node::MethodCall {
            this, arguments, ..
        } => {
            collect_paths_with_closures(this, root, pointer_allowed, output);
            for argument in *arguments {
                collect_paths_with_closures(argument, root, pointer_allowed, output);
            }
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "the exhaustive ZEN AST walk keeps each node's conservative dependency rule together"
)]
fn collect(
    node: &Node<'_>,
    root: &str,
    aliases: &BTreeMap<String, ExpressionReads>,
    pointers: &[ExpressionReads],
    output: &mut ExpressionReads,
) {
    match node {
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::Error { node: None, .. } => {}
        Node::Root => output.whole_root = true,
        Node::Identifier(name) if *name == root => output.whole_root = true,
        Node::Identifier(name) => {
            if let Some(reads) = aliases.get(*name) {
                output.extend(reads);
            }
        }
        Node::Pointer => {
            if let Some(reads) = pointers.last() {
                output.extend(reads);
            }
        }
        Node::Parenthesized(inner)
        | Node::Unary { node: inner, .. }
        | Node::Error {
            node: Some(inner), ..
        } => collect(inner, root, aliases, pointers, output),
        Node::Member {
            node: target,
            property,
        } => {
            if let Some(reads) = access(target, property, root, aliases, pointers, output) {
                output.extend(&reads);
            } else {
                collect(target, root, aliases, pointers, output);
                collect(property, root, aliases, pointers, output);
            }
        }
        Node::FunctionCall { arguments, .. } => {
            collect_call(arguments, root, aliases, pointers, output);
        }
        Node::Closure { body, alias } => {
            let mut nested_aliases = aliases.clone();
            if let Some(alias) = alias {
                nested_aliases.insert((*alias).to_owned(), ExpressionReads::default());
            }
            collect(body, root, &nested_aliases, pointers, output);
        }
        Node::TemplateString(parts) | Node::Array(parts) => {
            for part in *parts {
                collect(part, root, aliases, pointers, output);
            }
        }
        Node::Object(entries) => {
            for (key, value) in *entries {
                collect(key, root, aliases, pointers, output);
                collect(value, root, aliases, pointers, output);
            }
        }
        Node::Assignments {
            list,
            output: result,
        } => {
            for (key, value) in *list {
                collect(key, root, aliases, pointers, output);
                collect(value, root, aliases, pointers, output);
            }
            if let Some(result) = result {
                collect(result, root, aliases, pointers, output);
            }
        }
        Node::Slice { node, from, to } => {
            collect(node, root, aliases, pointers, output);
            if let Some(from) = from {
                collect(from, root, aliases, pointers, output);
            }
            if let Some(to) = to {
                collect(to, root, aliases, pointers, output);
            }
        }
        Node::Interval { left, right, .. } | Node::Binary { left, right, .. } => {
            collect(left, root, aliases, pointers, output);
            collect(right, root, aliases, pointers, output);
        }
        Node::Conditional {
            condition,
            on_true,
            on_false,
        } => {
            collect(condition, root, aliases, pointers, output);
            collect(on_true, root, aliases, pointers, output);
            collect(on_false, root, aliases, pointers, output);
        }
        Node::MethodCall {
            this, arguments, ..
        } => {
            collect(this, root, aliases, pointers, output);
            for argument in *arguments {
                collect(argument, root, aliases, pointers, output);
            }
        }
    }
}

fn collect_call(
    arguments: &[&Node<'_>],
    root: &str,
    aliases: &BTreeMap<String, ExpressionReads>,
    pointers: &[ExpressionReads],
    output: &mut ExpressionReads,
) {
    let Some((list, closures)) = arguments.split_first() else {
        return;
    };
    let mut list_reads = ExpressionReads::default();
    collect(list, root, aliases, pointers, &mut list_reads);
    output.extend(&list_reads);
    for argument in closures {
        if let Node::Closure { body, alias } = argument {
            let mut nested_aliases = aliases.clone();
            if let Some(alias) = alias {
                nested_aliases.insert((*alias).to_owned(), list_reads.clone());
            }
            let mut nested_pointers = pointers.to_vec();
            nested_pointers.push(list_reads.clone());
            collect(body, root, &nested_aliases, &nested_pointers, output);
        } else {
            collect(argument, root, aliases, pointers, output);
        }
    }
}

/// Resolves a member chain to the root-level dependency it represents,
/// collecting any dynamic selector expressions anywhere in the chain so
/// intermediate indices such as `self.a[self.b].c` are never dropped.
fn access(
    target: &Node<'_>,
    property: &Node<'_>,
    root: &str,
    aliases: &BTreeMap<String, ExpressionReads>,
    pointers: &[ExpressionReads],
    output: &mut ExpressionReads,
) -> Option<ExpressionReads> {
    let mut reads = root_access(target, root, aliases, pointers, output)?;
    if let Node::String(field) = property {
        if reads.fields.is_empty() && !reads.whole_root {
            reads.fields.insert((*field).to_owned());
        }
    } else {
        if reads.fields.is_empty() && !reads.whole_root {
            reads.whole_root = true;
        }
        collect(property, root, aliases, pointers, output);
    }
    Some(reads)
}

fn root_access(
    node: &Node<'_>,
    root: &str,
    aliases: &BTreeMap<String, ExpressionReads>,
    pointers: &[ExpressionReads],
    output: &mut ExpressionReads,
) -> Option<ExpressionReads> {
    match node {
        Node::Root => Some(ExpressionReads {
            fields: BTreeSet::new(),
            whole_root: true,
        }),
        Node::Identifier(name) if *name == root => Some(ExpressionReads {
            fields: BTreeSet::new(),
            whole_root: false,
        }),
        Node::Identifier(name) => aliases.get(*name).cloned(),
        Node::Pointer => pointers.last().cloned(),
        Node::Parenthesized(inner) => root_access(inner, root, aliases, pointers, output),
        Node::Member {
            node: target,
            property,
        } => access(target, property, root, aliases, pointers, output),
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::TemplateString(_)
        | Node::Array(_)
        | Node::Object(_)
        | Node::Assignments { .. }
        | Node::Closure { .. }
        | Node::Slice { .. }
        | Node::Interval { .. }
        | Node::Conditional { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ExpressionReads, expression_element_paths, expression_read_paths, expression_reads,
    };
    use std::collections::BTreeSet;

    /// LAW-LINK-MANY-1: what a closure reads from a collection's elements,
    /// by `#` or by alias; anything it cannot resolve is the empty path.
    #[test]
    fn element_paths_name_what_a_closure_reads_from_each_element() {
        crate::check_property(["lines", "items", "rows"], |collection| {
            let read = |source: &str| {
                expression_element_paths(&source.replace("lines", collection), "self")
                    .expect("parses")
                    .into_iter()
                    .map(|(collection, reads)| {
                        (
                            collection.join("."),
                            reads
                                .into_iter()
                                .map(|read| read.join("."))
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let one = |collection: &str, reads: &[&str]| {
                vec![(
                    collection.to_owned(),
                    reads
                        .iter()
                        .map(|read| (*read).to_owned())
                        .collect::<Vec<_>>(),
                )]
            };
            assert_eq!(
                read("self.total == sum(map(self.lines, #.amount))"),
                one(collection, &["amount"])
            );
            assert_eq!(
                read("all(self.lines as line, line.amount > 0)"),
                one(collection, &["amount"])
            );
            assert_eq!(
                read("sum(map(self.lines, #.document.total)) > 0"),
                one(collection, &["document.total"])
            );
            assert_eq!(read("len(map(self.lines, #)) > 0"), one(collection, &[""]));
            assert_eq!(
                read("len(map(self.lines, map(#.parts, #.x))) > 0"),
                one(collection, &["", "parts"])
            );
            assert_eq!(
                read("all(filter(self.lines, true), #.document != null)"),
                one(collection, &["document"])
            );
            assert_eq!(
                read("all(map(self.lines, #.amount), # > 0)"),
                one(collection, &["amount"])
            );
            assert_eq!(read("len(self.lines) > 0"), []);
        });
    }

    fn fields(values: &[&str]) -> ExpressionReads {
        ExpressionReads {
            fields: values
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<BTreeSet<_>>(),
            whole_root: false,
        }
    }

    #[test]
    fn unary_tests_read_only_what_they_name_and_never_the_subject() {
        crate::check_property(
            ["'principal', 'interest'", "> slice.principal_cap", "[1..5]"],
            |source| {
                assert_eq!(
                    super::unary_test_reads(source, "principal").expect("a unary test"),
                    ExpressionReads::default(),
                    "{source}"
                );
                assert!(expression_reads("> 5", "principal").is_err());
            },
        );
        let reads = super::unary_test_reads("< principal.limit, > principal.floor", "principal")
            .expect("a unary test");
        assert_eq!(
            reads.fields,
            BTreeSet::from(["floor".to_owned(), "limit".to_owned()])
        );
        assert!(!reads.whole_root);
    }

    #[test]
    fn intermediate_dynamic_index_is_collected() {
        crate::check_property(
            [
                "self.a[self.b].c",
                "self.a[ self.b ].c",
                "(self.a)[self.b].c",
            ],
            |source| {
                let reads = expression_reads(source, "self").expect("nested index parses");
                assert_eq!(reads, fields(&["a", "b"]));

                let chained = expression_reads("self.a[self.b][self.c].d", "self")
                    .expect("multi-level nested index parses");
                assert_eq!(chained, fields(&["a", "b", "c"]));

                let whole = expression_reads("self[self.k].x", "self").expect("root index parses");
                assert!(whole.whole_root);
                assert_eq!(whole.fields, BTreeSet::from(["k".to_owned()]));
            },
        );
    }

    #[test]
    fn precise_paths_preserve_literal_operands_and_flag_unknown_access() {
        let paths = expression_read_paths(
            "slice.invoice.status == 'Overdue' and slice['invoice'][ 'amount' ] > input.minimum",
            "slice",
        )
        .expect("static operands");
        assert_eq!(
            paths,
            BTreeSet::from([
                vec!["invoice".to_owned(), "amount".to_owned()],
                vec!["invoice".to_owned(), "status".to_owned()],
            ])
        );
        crate::check_property(
            [
                "slice",
                "$root",
                "slice[input.alias].status",
                "map([slice.invoice] as row, row.status)",
            ],
            |source| {
                assert!(
                    expression_read_paths(source, "slice")
                        .expect("bounded expression")
                        .contains(&Vec::new()),
                    "{source}"
                );
            },
        );
        assert_eq!(
            expression_read_paths("slice.invoice[input.property]", "slice")
                .expect("dynamic property"),
            BTreeSet::from([vec!["invoice".to_owned()]])
        );
        assert_eq!(
            expression_read_paths("input.status == 'Paid'", "slice")
                .expect("input only")
                .len(),
            0
        );
    }

    /// A member chain resolves in one pass whatever it starts at: a literal
    /// chain is one path, and a chain over a dynamic base reads only what the
    /// base reads.
    #[test]
    fn member_chains_resolve_from_their_base() {
        crate::check_property(["status", "value", "state"], |field| {
            let paths = |source: &str| {
                expression_read_paths(source, "slice")
                    .expect("bounded expression")
                    .into_iter()
                    .map(|path| path.join("."))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                paths(&format!("(slice.invoice).{field}")),
                [format!("invoice.{field}")]
            );
            assert_eq!(
                paths("len((slice.use_primary ? slice.primary : slice.backup).invoices) == 0"),
                [
                    "backup",
                    "backup.invoices",
                    "primary",
                    "primary.invoices",
                    "use_primary"
                ]
            );
            assert_eq!(paths("(slice.a ?? slice.b).invoice"), ["", "a", "b"]);
            assert_eq!(paths("(slice['invoice'])['status']"), ["invoice.status"]);
            assert_eq!(paths("slice.invoice[input.key].status"), ["invoice"]);
            assert_eq!(paths("slice[input.key].invoice.status"), [""]);
            assert_eq!(
                paths("(input.invoice).status == 'Paid'"),
                Vec::<String>::new()
            );
            assert_eq!(
                paths("len([slice.invoice.lines]) > input.floor.count"),
                ["invoice.lines"]
            );
            assert_eq!(
                super::expression_read_paths_with_closures(
                    "all(slice.rules, #.limit.amount <= slice.emp.salary)",
                    "slice"
                )
                .expect("closure over slice collection"),
                BTreeSet::from([
                    vec!["emp".to_owned(), "salary".to_owned()],
                    vec!["rules".to_owned()],
                ])
            );
            assert_eq!(
                expression_element_paths("sum(map(self.lines, (#.document).total)) > 0", "self")
                    .expect("parses"),
                std::collections::BTreeMap::from([(
                    vec!["lines".to_owned()],
                    BTreeSet::from([vec!["document".to_owned(), "total".to_owned()]]),
                )])
            );
        });
    }

    #[test]
    fn closure_paths_extract_collection_and_inner_root_reads_and_fail_closed() {
        let ok = super::expression_read_paths_with_closures(
            "slice.emp.status == 'active' and all(slice.rules as r, r.active == false or input.end <= r.limit)",
            "slice",
        )
        .expect("closure over slice collection");
        assert_eq!(
            ok,
            BTreeSet::from([
                vec!["emp".to_owned(), "status".to_owned()],
                vec!["rules".to_owned()],
            ])
        );

        let inner_root = super::expression_read_paths_with_closures(
            "all(slice.rules as r, r.limit <= slice.emp.salary)",
            "slice",
        )
        .expect("closure reading outer slice field");
        assert_eq!(
            inner_root,
            BTreeSet::from([
                vec!["emp".to_owned(), "salary".to_owned()],
                vec!["rules".to_owned()],
            ])
        );

        let pointer_ok = super::expression_read_paths_with_closures(
            "all(slice.rules, #.active == true)",
            "slice",
        )
        .expect("pointer closure over slice collection");
        assert_eq!(pointer_ok, BTreeSet::from([vec!["rules".to_owned()]]));

        crate::check_property(
            [
                "all(slice.rules as slice, slice.active == true)",
                "all([slice.emp] as r, r.status == 'active')",
                "all(slice.rules as r, $root.secret == r.id)",
                "all(slice.rules as r, some(r.nested as n, n.flag == true))",
                "slice[input.key].status == 'active'",
            ],
            |fail_closed| {
                assert!(
                    super::expression_read_paths_with_closures(fail_closed, "slice")
                        .expect("bounded expression")
                        .contains(&Vec::new()),
                    "expected fail-closed empty path for: {fail_closed}"
                );
            },
        );
    }
}
