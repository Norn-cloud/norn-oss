#![doc = " Pure lambdas: one parameter and either an expression body or a block of"]
#![doc = " `const` bindings ending in one `return`. The parameter is a plain"]
#![doc = " identifier (`ctx`, a row alias) or, for `decide`, a destructured context"]
#![doc = " (`({ input, vault, today }) => ...`) whose names resolve exactly as"]
#![doc = " `ctx.<name>` does. Anything else (async, defaults, rest parameters, nested"]
#![doc = " patterns, statements with effects) is refused."]

use std::collections::BTreeMap;

use tsrs_ast::{Kind, Node, NodeFlags};
use tsrs_core::P;

use super::anf::flatten;
use super::syntax::Scope;
use crate::compiler::types::CompileError;

#[doc = " The parameter name of a destructured context: never a source identifier."]
pub(super) const DESTRUCTURED: &str = "{ctx}";

#[doc = " One parsed lambda."]
pub(super) struct Lambda {
    #[doc = " The arrow function node."]
    pub(super) node: P<Node>,
    #[doc = " The parameter name (`ctx`, or the row alias), or [`DESTRUCTURED`]."]
    pub(super) param: &'static str,
    #[doc = " Destructured context names: local name to `ctx` member."]
    pub(super) members: BTreeMap<&'static str, &'static str>,
    #[doc = " Block-local `const` initializers by name."]
    pub(super) locals: BTreeMap<&'static str, P<Node>>,
    #[doc = " The returned expression."]
    pub(super) result: P<Node>,
}

#[doc = " A pure two-parameter `(acc, elem) => expression` fold step."]
pub(super) struct Step {
    #[doc = " The arrow function node."]
    pub(super) node: P<Node>,
    #[doc = " The accumulator and element parameter names."]
    pub(super) params: [&'static str; 2],
    #[doc = " The step expression."]
    pub(super) result: P<Node>,
}

#[doc = " Parses `input` as a pure single-parameter arrow function."]
pub(super) fn lambda(scope: &Scope, input: P<Node>) -> Result<Lambda, CompileError> {
    let (node, params, body) = arrow(scope, input, 1)?;
    let [param] = params.as_slice() else {
        return Err(refused(node, "a lambda takes exactly one parameter"));
    };
    let (param, members) = if param.kind() == Kind::ObjectBindingPattern {
        (DESTRUCTURED, destructured(*param)?)
    } else {
        (param.text(), BTreeMap::new())
    };
    let mut locals = BTreeMap::new();
    let result = if body.kind() == Kind::Block {
        block(body, param, &members, &mut locals)?
    } else {
        body
    };
    Ok(Lambda {
        node,
        param,
        members,
        locals,
        result,
    })
}

#[doc = " Parses `input` as a pure `(acc, elem) => expression` fold step."]
pub(super) fn step(scope: &Scope, input: P<Node>) -> Result<Step, CompileError> {
    let (node, params, body) = arrow(scope, input, 2)?;
    let [acc, elem] = params.as_slice() else {
        return Err(refused(node, "a fold step takes (acc, elem)"));
    };
    let plain = |param: &P<Node>| param.kind() == Kind::Identifier;
    if body.kind() == Kind::Block || !plain(acc) || !plain(elem) || acc.text() == elem.text() {
        return Err(refused(
            node,
            "a fold step is (acc, elem) => expression with two distinct parameters",
        ));
    }
    Ok(Step {
        node,
        params: [acc.text(), elem.text()],
        result: body,
    })
}

type Arrow = (P<Node>, Vec<P<Node>>, P<Node>);

fn arrow(scope: &Scope, input: P<Node>, arity: usize) -> Result<Arrow, CompileError> {
    let node = scope.deref(input);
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
        if is_async
            || (name.kind() != Kind::Identifier && !pattern)
            || declaration.initializer().is_some()
            || declaration.dot_dot_dot_token().is_some()
        {
            return Err(refused(
                *param,
                "a lambda is synchronous and takes plain identifier parameters or one destructured context",
            ));
        }
        params.push(name);
    }
    let Some(body) = node.body() else {
        return Err(refused(node, "a lambda needs a body"));
    };
    Ok((node, params, body))
}

#[doc = " `{ input, vault: v }`: each local name and the context member it binds."]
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
    param: &str,
    members: &BTreeMap<&'static str, &'static str>,
    locals: &mut BTreeMap<&'static str, P<Node>>,
) -> Result<P<Node>, CompileError> {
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
            if name.kind() != Kind::Identifier
                || name.text() == param
                || members.contains_key(name.text())
                || locals.insert(name.text(), init).is_some()
            {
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

#[doc = " The `ctx`-relative members `node` reads: `ctx.a.b`, or `a.b` and bare `a`"]
#[doc = " for a destructured member `a`."]
pub(super) fn ctx_path(
    param: &str,
    members: &BTreeMap<&'static str, &'static str>,
    node: P<Node>,
) -> Option<Vec<&'static str>> {
    let node = Scope::unwrap(node);
    if node.kind() == Kind::Identifier {
        return members.get(node.text()).map(|member| vec![*member]);
    }
    let (root, segments) = flatten(node)?;
    if root.text() == param {
        return Some(segments);
    }
    let member = members.get(root.text())?;
    Some(std::iter::once(*member).chain(segments).collect())
}

impl Lambda {
    #[doc = " The `ctx`-relative members `node` reads, if it is a context path."]
    pub(super) fn ctx_path(&self, node: P<Node>) -> Option<Vec<&'static str>> {
        ctx_path(self.param, &self.members, node)
    }

    #[doc = " Every context path the body reads in value position, with its node."]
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

#[doc = " Every `<ctx>.input.<name>` the lambda reads, first use per name."]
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
