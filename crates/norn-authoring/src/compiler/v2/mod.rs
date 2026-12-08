//! Typed TypeScript SDK v2 authoring: lowers `Norn.rule`, `Norn.law` and
//! `Norn.affine` declarations written against `@norn/authoring/v2` to
//! canonical [`norn_ir::v2`] payloads (`ruleVersion: "3"`,
//! `actionVersion: "2"`) plus an out-of-band [`OriginMap`].
//!
//! A v2 module is a closed grammar checked syntactically on the `tsrs` AST:
//! imports come only from [`SDK_MODULE`], top-level statements are imports,
//! type declarations and `const` bindings, and every value is a builder call
//! or an exact literal. Before lowering, the guard pass refuses casts onto Norn
//! brand and witness types, every `any`, and every lint or type-check
//! suppression directive, so no `eslint-disable` or `@ts-ignore` can forge a
//! brand the compiler will accept. Brands are author and agent guardrails;
//! Cedar and Ring 0 stay the runtime authority.
//!
//! v1 modules never reach this pass, so every v1 artifact keeps its bytes.

mod defs;
mod expr;
mod guard;
mod syntax;
mod types;

use std::collections::BTreeSet;

use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::v2::proof::OriginMap;
use serde::Serialize;
use tsrs_ast::{Kind, Node, NodeFlags, SourceFile};
use tsrs_core::P;

use crate::compiler::types::{CompileError, CompilerLimits};
use crate::{AuthoringError, AuthoringProgram, BoundedVfs, Profile, ProfileDiagnostic};

use self::syntax::{Builder, Scope};

/// The module specifier every v2 authoring import names.
pub const SDK_MODULE: &str = "@norn/authoring/v2";

/// Options for one v2 compile.
#[derive(Clone, Debug)]
pub struct Options {
    /// Virtual root that origin and diagnostic paths are relative to.
    pub tool_root: String,
    /// Compiler resource ceilings.
    pub limits: CompilerLimits,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tool_root: "/".to_owned(),
            limits: CompilerLimits::default(),
        }
    }
}

/// Which builder declared a [`Definition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DefinitionKind {
    /// `Norn.rule`: a typed core-program rule.
    Rule,
    /// `Norn.law`: a boolean core-program rule that must hold.
    Law,
    /// `Norn.affine`: an action's durable claim contract.
    Affine,
}

/// The canonical payload one definition lowers to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Payload {
    /// A `RuleIR` v3 payload (`Norn.rule` or `Norn.law`).
    Rule(RulePayloadV3),
    /// A v2 action claim contract (`Norn.affine`).
    Action(ActionContractV2),
}

/// One lowered top-level v2 definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    /// The `const` binding that declared it.
    pub binding: String,
    /// The declaring builder.
    pub kind: DefinitionKind,
    /// The canonical payload.
    pub payload: Payload,
}

/// Every definition of one module and where each came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    /// Definitions in declaration order.
    pub definitions: Vec<Definition>,
    /// Source spans keyed by `<file>#<binding>[.<member>]`, never hashed.
    pub origins: OriginMap,
}

/// The result of compiling one v2 module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum Outcome {
    /// Every definition lowered.
    Ok(Box<Output>),
    /// The module was refused; each diagnostic points at its exact TS span.
    Err {
        /// Diagnostics in source order.
        diagnostics: Vec<ProfileDiagnostic>,
    },
}

/// Compiles `file` of `program` as a v2 authoring module.
///
/// # Errors
///
/// Returns [`AuthoringError`] if `file` is missing or invalid in `program`.
pub fn compile_program(
    program: &AuthoringProgram,
    file: &str,
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let source = program.source_file(file)?;
    Ok(compile_source_file(source, options))
}

/// Builds a one-file program over `text` at virtual path `file` and compiles it.
///
/// # Errors
///
/// Returns [`AuthoringError`] if the path is invalid, the source exceeds the
/// virtual filesystem quota, or the embedded profile fails to load.
pub fn compile_source(
    file: &str,
    text: &str,
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let mut vfs = BoundedVfs::default();
    let path = vfs.add_file(file, text)?;
    let program = AuthoringProgram::new(vfs, &[path.as_str()], Profile::load()?)?;
    compile_program(&program, &path, options)
}

fn compile_source_file(source: P<SourceFile>, options: &Options) -> Outcome {
    let limits = options.limits.clamped();
    let mut diagnostics = guard::check(source, limits);
    if !diagnostics.is_empty() {
        return Outcome::Err { diagnostics };
    }
    let scope = match Scope::new(source, &options.tool_root) {
        Ok(scope) => scope,
        Err(err) => {
            return Outcome::Err {
                diagnostics: vec![err.into_diagnostic()],
            };
        }
    };
    let mut output = Output::default();
    let mut ids = BTreeSet::new();
    for (binding, call, builder) in definitions(&scope, source, &mut diagnostics) {
        match defs::lower(&scope, builder, &binding, call, &mut output.origins) {
            Ok((kind, id, payload)) => {
                if ids.insert(id.clone()) {
                    output.definitions.push(Definition {
                        binding,
                        kind,
                        payload,
                    });
                } else {
                    diagnostics.push(
                        CompileError::new(
                            "NORN-V2-NAME",
                            format!("duplicate definition id {id:?}"),
                            call,
                        )
                        .into_diagnostic(),
                    );
                }
            }
            Err(err) => diagnostics.push(err.into_diagnostic()),
        }
    }
    if diagnostics.is_empty() {
        Outcome::Ok(Box::new(output))
    } else {
        Outcome::Err { diagnostics }
    }
}

fn definitions(
    scope: &Scope,
    source: P<SourceFile>,
    diagnostics: &mut Vec<ProfileDiagnostic>,
) -> Vec<(String, P<Node>, Builder)> {
    let mut out = Vec::new();
    for &stmt in source.as_node().statements() {
        let kind = stmt.kind();
        if kind == Kind::ImportDeclaration
            || kind == Kind::TypeAliasDeclaration
            || kind == Kind::InterfaceDeclaration
        {
            continue;
        }
        if kind != Kind::VariableStatement {
            diagnostics.push(statement_error(stmt));
            continue;
        }
        let list = stmt.as_variable_statement().declaration_list;
        if !list.flags().intersects(NodeFlags::Const) {
            diagnostics.push(statement_error(stmt));
            continue;
        }
        for &decl in list.as_variable_declaration_list().declarations.nodes() {
            let declaration = decl.as_variable_declaration();
            let Some(init) = declaration.initializer() else {
                diagnostics.push(statement_error(decl));
                continue;
            };
            if declaration.name().kind() != Kind::Identifier {
                diagnostics.push(statement_error(decl));
                continue;
            }
            let call = Scope::unwrap(init);
            if let Some(builder) = scope.definition_builder(call) {
                out.push((declaration.name().text().to_owned(), call, builder));
            } else {
                check_helper_const(scope, init, diagnostics);
            }
        }
    }
    out
}

fn check_helper_const(scope: &Scope, init: P<Node>, diagnostics: &mut Vec<ProfileDiagnostic>) {
    let mut pending = vec![init];
    while let Some(node) = pending.pop() {
        let kind = node.kind();
        if matches!(
            kind,
            Kind::NewExpression | Kind::ArrowFunction | Kind::FunctionExpression
        ) || (kind == Kind::CallExpression && scope.builder_call(node).is_none())
        {
            diagnostics.push(
                CompileError::new(
                    "NORN-V2-LITERAL",
                    "v2 authoring modules allow only SDK builder calls and exact literals; arbitrary calls and constructors are forbidden",
                    node,
                )
                .into_diagnostic(),
            );
            continue;
        }
        node.for_each_child(&mut |child| {
            pending.push(child);
            false
        });
    }
}

fn statement_error(node: P<Node>) -> ProfileDiagnostic {
    CompileError::new(
        "NORN-V2-STATEMENT",
        "a v2 authoring module holds only imports, type declarations and initialized const bindings",
        node,
    )
    .into_diagnostic()
}

#[cfg(test)]
mod tests {
    #[test]
    fn fixtures_lower_to_golden_payloads_or_source_mapped_refusals() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2");
        for name in ["accepted", "forgery", "refused"] {
            let text = std::fs::read_to_string(dir.join(format!("{name}.ts"))).unwrap();
            let out =
                super::compile_source(&format!("/{name}.ts"), &text, &super::Options::default());
            let actual =
                crate::canonical_json(&serde_json::to_value(out.unwrap()).unwrap()).unwrap();
            let golden = dir.join(format!("{name}.json"));
            assert_eq!(actual, std::fs::read_to_string(&golden).unwrap(), "{name}");
        }
    }
}
