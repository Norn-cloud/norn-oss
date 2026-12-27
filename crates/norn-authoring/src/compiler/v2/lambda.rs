use std::collections::{BTreeMap, BTreeSet};

use tsrs_ast::{Kind, Node, NodeFlags, is_node_descendant_of};
use tsrs_core::P;

use super::anf::flatten;
use super::syntax::Scope;
use crate::compiler::types::CompileError;

pub(super) const DESTRUCTURED: &str = "{ctx}";

pub(super) struct Lambda {
    pub(super) node: P<Node>,
    pub(super) param: &'static str,
    pub(super) members: BTreeMap<&'static str, &'static str>,
    pub(super) locals: BTreeMap<&'static str, P<Node>>,
    pub(super) result: P<Node>,
}

pub(super) struct Step<const N: usize> {
    pub(super) node: P<Node>,
    pub(super) params: [&'static str; N],
    pub(super) locals: Vec<(&'static str, P<Node>)>,
    pub(super) result: P<Node>,
}

pub(super) fn lambda(scope: &Scope, input: P<Node>) -> Result<Lambda, CompileError> {
    let (node, params, body) = arrow(scope.deref(input), 1)?;
    let [param] = params.as_slice() else {
        return Err(refused(node, "a lambda takes exactly one parameter"));
    };
    let (param, members) = if param.kind() == Kind::ObjectBindingPattern {
        (DESTRUCTURED, destructured(*param)?)
    } else {
        (param.text(), BTreeMap::new())
    };
    let mut locals = BTreeMap::new();
    let result = block(body, |name, init| {
        name != param && !members.contains_key(name) && locals.insert(name, init).is_none()
    })?;
    Ok(Lambda {
        node,
        param,
        members,
        locals,
        result,
    })
}

pub(super) fn step<const N: usize>(input: P<Node>) -> Result<Step<N>, CompileError> {
    let (node, args, body) = arrow(Scope::unwrap(input), N)?;
    let mut names = BTreeSet::new();
    let mut params = [""; N];
    for (param, arg) in params.iter_mut().zip(args) {
        if arg.kind() != Kind::Identifier || !names.insert(arg.text()) {
            return Err(refused(arg, "a callback takes distinct plain identifiers"));
        }
        *param = arg.text();
    }
    let mut locals = Vec::new();
    let result = block(body, |name, init| {
        locals.push((name, init));
        names.insert(name)
    })?;
    Ok(Step {
        node,
        params,
        locals,
        result,
    })
}

type Arrow = (P<Node>, Vec<P<Node>>, P<Node>);

fn arrow(node: P<Node>, arity: usize) -> Result<Arrow, CompileError> {
    if node.kind() != Kind::ArrowFunction {
        return Err(refused(
            node,
            "expected a pure arrow function such as (ctx) => ...",
        ));
    }
    let is_async = node
        .as_arrow_function()
        .modifiers()
        .is_some_and(|list| list.nodes().iter().any(|m| m.kind() == Kind::AsyncKeyword));
    if is_async {
        return Err(refused(node, "a lambda is synchronous"));
    }
    if node.parameters().len() != arity {
        let what = if arity == 1 {
            "exactly one parameter"
        } else {
            "exactly two parameters"
        };
        return Err(refused(node, &format!("this lambda takes {what}")));
    }
    let mut params = Vec::new();
    for param in node.parameters() {
        let declaration = param.as_parameter_declaration();
        let name = declaration.name();
        let pattern = name.kind() == Kind::ObjectBindingPattern && arity == 1;
        if (name.kind() != Kind::Identifier && !pattern)
            || declaration.initializer().is_some()
            || declaration.dot_dot_dot_token().is_some()
        {
            return Err(refused(
                *param,
                "a lambda takes plain identifier parameters or one destructured context",
            ));
        }
        params.push(name);
    }
    let Some(body) = node.body() else {
        return Err(refused(node, "a lambda needs a body"));
    };
    Ok((node, params, body))
}

fn destructured(pattern: P<Node>) -> Result<BTreeMap<&'static str, &'static str>, CompileError> {
    let mut out = BTreeMap::new();
    for &element in pattern.as_binding_pattern().elements().nodes() {
        let binding = element.as_binding_element();
        let name = binding
            .name()
            .filter(|name| name.kind() == Kind::Identifier);
        let member = match binding.property_name() {
            Some(property) if property.kind() == Kind::Identifier => Some(property.text()),
            Some(_) => None,
            None => name.map(|name| name.text()),
        };
        let (Some(name), Some(member)) = (name, member) else {
            return Err(refused(
                element,
                "destructure context members by name: ({ input, vault }) => ...",
            ));
        };
        if binding.initializer().is_some()
            || binding.dot_dot_dot_token().is_some()
            || out.insert(name.text(), member).is_some()
        {
            return Err(refused(
                element,
                "a destructured context member has no default or rest and binds one new name",
            ));
        }
    }
    Ok(out)
}

fn block(
    body: P<Node>,
    mut declare: impl FnMut(&'static str, P<Node>) -> bool,
) -> Result<P<Node>, CompileError> {
    if body.kind() != Kind::Block {
        return Ok(body);
    }
    let Some((last, init)) = body.statements().split_last() else {
        return Err(refused(body, "a lambda block ends in a return"));
    };
    for &stmt in init {
        if stmt.kind() != Kind::VariableStatement {
            return Err(refused(
                stmt,
                "a lambda block holds only const bindings and one final return",
            ));
        }
        let consts = stmt.as_variable_statement().declaration_list;
        if !consts.flags().intersects(NodeFlags::Const) {
            return Err(refused(stmt, "lambda bindings are const"));
        }
        for &decl in consts.as_variable_declaration_list().declarations.nodes() {
            let declaration = decl.as_variable_declaration();
            let name = declaration.name();
            let Some(init) = declaration.initializer() else {
                return Err(refused(decl, "a lambda const needs an initializer"));
            };
            if name.kind() != Kind::Identifier || !declare(name.text(), init) {
                return Err(refused(
                    decl,
                    "a lambda const binds one new plain name, shadowing nothing",
                ));
            }
        }
    }
    if last.kind() != Kind::ReturnStatement {
        return Err(refused(*last, "a lambda block ends in a return"));
    }
    last.as_return_statement()
        .expression()
        .ok_or_else(|| refused(*last, "return the decided value"))
}

impl Lambda {
    pub(super) fn contains(&self, node: P<Node>) -> bool {
        is_node_descendant_of(node, self.node)
    }

    pub(super) fn binds(&self, name: &str) -> bool {
        self.param == name || self.members.contains_key(name) || self.locals.contains_key(name)
    }

    pub(super) fn ctx_path(&self, node: P<Node>) -> Option<Vec<&'static str>> {
        let node = Scope::unwrap(node);
        if !self.contains(node) {
            return None;
        }
        if node.kind() == Kind::Identifier {
            return self.members.get(node.text()).map(|member| vec![*member]);
        }
        let (root, segments) = flatten(node)?;
        if root.text() == self.param {
            return Some(segments);
        }
        let member = self.members.get(root.text())?;
        Some(std::iter::once(*member).chain(segments).collect())
    }

    pub(super) fn ctx_paths(&self) -> Vec<(Vec<&'static str>, P<Node>)> {
        let mut out = Vec::new();
        let mut pending: Vec<P<Node>> = self.locals.values().copied().collect();
        pending.push(self.result);
        while let Some(node) = pending.pop() {
            let kind = node.kind();
            if matches!(kind, Kind::PropertyAccessExpression | Kind::Identifier)
                && let Some(path) = self.ctx_path(node)
            {
                out.push((path, node));
                continue;
            }
            if kind == Kind::PropertyAccessExpression {
                pending.push(node.as_property_access_expression().expression());
            } else if kind == Kind::PropertyAssignment {
                pending.push(node.as_property_assignment().initializer());
            } else if kind == Kind::ShorthandPropertyAssignment {
                pending.push(node.as_shorthand_property_assignment().name());
            } else {
                node.for_each_child(&mut |child| {
                    pending.push(child);
                    false
                });
            }
        }
        out
    }
}

pub(super) fn input_uses(lambda: &Lambda) -> BTreeMap<&'static str, P<Node>> {
    let mut out = BTreeMap::new();
    for (path, node) in lambda.ctx_paths() {
        if let ["input", name] = path.as_slice() {
            out.entry(*name).or_insert(node);
        }
    }
    out
}

fn refused(node: P<Node>, message: &str) -> CompileError {
    CompileError::new("NORN-V2-LAMBDA", message, node)
}
