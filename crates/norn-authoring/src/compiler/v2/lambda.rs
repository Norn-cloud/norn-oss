//! Pure lambdas: one plain identifier parameter and either an expression body
//! or a block of `const` bindings ending in one `return`. Anything else
//! (async, defaults, rest parameters, statements with effects) is refused.

use std::collections::BTreeMap;

use tsrs_ast::{Kind, Node, NodeFlags};
use tsrs_core::P;

use super::anf::flatten;
use super::syntax::Scope;
use crate::compiler::types::CompileError;

/// One parsed lambda.
pub(super) struct Lambda {
    /// The arrow function node.
    pub(super) node: P<Node>,
    /// The parameter name (`ctx`, or the row alias).
    pub(super) param: &'static str,
    /// Block-local `const` initializers by name.
    pub(super) locals: BTreeMap<&'static str, P<Node>>,
    /// The returned expression.
    pub(super) result: P<Node>,
}

/// Parses `input` as a pure single-parameter arrow function.
pub(super) fn lambda(scope: &Scope, input: P<Node>) -> Result<Lambda, CompileError> {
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
    let [param] = node.parameters() else {
        return Err(refused(node, "a lambda takes exactly one parameter"));
    };
    let declaration = param.as_parameter_declaration();
    let name = declaration.name();
    if is_async
        || name.kind() != Kind::Identifier
        || declaration.initializer().is_some()
        || declaration.dot_dot_dot_token().is_some()
    {
        return Err(refused(
            *param,
            "a lambda is synchronous and takes one plain identifier parameter",
        ));
    }
    let Some(body) = node.body() else {
        return Err(refused(node, "a lambda needs a body"));
    };
    let param = name.text();
    let mut locals = BTreeMap::new();
    let result = if body.kind() == Kind::Block {
        block(body, param, &mut locals)?
    } else {
        body
    };
    Ok(Lambda {
        node,
        param,
        locals,
        result,
    })
}

fn block(
    body: P<Node>,
    param: &str,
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
        let list = stmt.as_variable_statement().declaration_list;
        if !list.flags().intersects(NodeFlags::Const) {
            return Err(refused(stmt, "lambda bindings are const"));
        }
        for &decl in list.as_variable_declaration_list().declarations.nodes() {
            let declaration = decl.as_variable_declaration();
            let name = declaration.name();
            let Some(init) = declaration.initializer() else {
                return Err(refused(decl, "a lambda const needs an initializer"));
            };
            if name.kind() != Kind::Identifier
                || name.text() == param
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

/// Every `<param>.input.<name>` the lambda reads, first use per name.
pub(super) fn input_uses(lambda: &Lambda) -> BTreeMap<&'static str, P<Node>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![lambda.node];
    while let Some(node) = pending.pop() {
        if node.kind() == Kind::PropertyAccessExpression
            && let Some((root, segments)) = flatten(node)
            && root.text() == lambda.param
            && let ["input", name] = segments.as_slice()
        {
            out.entry(*name).or_insert(node);
        }
        node.for_each_child(&mut |child| {
            pending.push(child);
            false
        });
    }
    out
}

fn refused(node: P<Node>, message: &str) -> CompileError {
    CompileError::new("NORN-V2-LAMBDA", message, node)
}
