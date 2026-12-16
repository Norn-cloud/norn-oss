#![doc = " The v2 anti-forgery pass, enforced on the `tsrs` AST before lowering: no"]
#![doc = " `as` or `<T>` cast onto a Norn brand or witness type (or onto a local type"]
#![doc = " that contains one), no `any`, and no lint or type-check suppression"]
#![doc = " directive. A linter rule can be disabled in place; this pass cannot."]
#![doc = ""]
#![doc = " The same pass keeps authoring functional and law-first: no `class` or"]
#![doc = " `extends`, and no `Story` API (exploratory replay belongs in the CLI and"]
#![doc = " runtime, universal laws in `Norn.law`)."]

use std::collections::BTreeSet;

use tsrs_ast::{Kind, Node, SourceFile, is_const_type_reference};
use tsrs_core::P;

use super::SDK_MODULE;
use crate::ProfileDiagnostic;
use crate::compiler::types::{CompilerLimits, diagnostic_for_node, pos_of};

const BRAND_TYPES: [&str; 9] = [
    "ObjectId",
    "Currency",
    "ClaimHandle",
    "Proof",
    "Brand",
    "Decimal",
    "CalendarDate",
    "ActionHookState",
    "SubmitActionCmd",
];
const SUPPRESSIONS: [&str; 6] = [
    "@ts-ignore",
    "@ts-nocheck",
    "@ts-expect-error",
    "eslint-disable",
    "oxlint-disable",
    "biome-ignore",
];

#[doc = " Whether `name` is an SDK brand or witness type name."]
fn is_brand_name(name: &str) -> bool {
    BRAND_TYPES.contains(&name) || name.ends_with("Proof") || name.ends_with("Witness")
}

#[doc = " Every forgery finding of `source`, in source order."]
pub(super) fn check(source: P<SourceFile>, limits: CompilerLimits) -> Vec<ProfileDiagnostic> {
    let mut out = suppressions(source);
    let banned = brand_aliases(source);
    let mut pending = vec![(source.as_node(), false)];
    let mut seen = 0_usize;
    while let Some((node, in_cast_chain)) = pending.pop() {
        seen = seen.saturating_add(1);
        if seen > limits.max_nodes {
            out.push(diagnostic_for_node(
                source.as_node(),
                "NORN-V2-UNBOUNDED",
                "the module exceeds the compiler node bound",
            ));
            break;
        }
        let kind = node.kind();
        if kind == Kind::AnyKeyword {
            out.push(diagnostic_for_node(
                node,
                "NORN-V2-ANY",
                "`any` erases Norn brand and witness types; v2 authoring modules may not use it",
            ));
        } else if matches!(kind, Kind::ClassDeclaration | Kind::ClassExpression) {
            out.push(diagnostic_for_node(
                node,
                "NORN-V2-CLASS",
                "v2 authoring is functional: declare with Norn.* value builders, never a class",
            ));
            continue;
        } else if kind == Kind::HeritageClause {
            out.push(diagnostic_for_node(
                node,
                "NORN-V2-CLASS",
                "v2 authoring is functional: compose types instead of extends",
            ));
        } else if is_story(node) {
            out.push(diagnostic_for_node(
                node,
                "NORN-V2-STORY",
                "@norn/authoring has no Story API: state universal laws with Norn.law; exploratory replay belongs in the CLI or runtime",
            ));
        } else if let Some((expr, target)) = forbidden_cast(node) {
            if !in_cast_chain {
                let message = match chain_brand_reference(node, &banned) {
                    Some(name) => format!(
                        "a cast cannot mint {name}; brands and proofs come only from the SDK calls that check them"
                    ),
                    None => "v2 authoring modules forbid type casts except `as const`; brands and proofs come only from the SDK calls that check them".to_owned(),
                };
                out.push(diagnostic_for_node(node, "NORN-V2-BRAND-CAST", &message));
            }
            pending.push((target, false));
            pending.push((expr, true));
            continue;
        }
        node.for_each_child(&mut |child| {
            pending.push((child, false));
            false
        });
    }
    out.sort_by_key(|diagnostic| (diagnostic.start.line, diagnostic.start.column));
    out
}

fn is_story(node: P<Node>) -> bool {
    let kind = node.kind();
    if kind == Kind::Identifier {
        return node.text() == "Story";
    }
    if kind != Kind::PropertyAccessExpression {
        return false;
    }
    let access = node.as_property_access_expression();
    let receiver = access.expression();
    access.name().text() == "story"
        && receiver.kind() == Kind::Identifier
        && receiver.text() == "Norn"
}

fn forbidden_cast(node: P<Node>) -> Option<(P<Node>, P<Node>)> {
    let kind = node.kind();
    if kind == Kind::AsExpression {
        let as_expr = node.as_as_expression();
        (!is_const_type_reference(as_expr.type_)).then_some((as_expr.expression, as_expr.type_))
    } else if kind == Kind::TypeAssertionExpression {
        let assertion = node.as_type_assertion();
        Some((assertion.expression, assertion.type_))
    } else {
        None
    }
}

fn chain_brand_reference(
    mut node: P<Node>,
    banned: &BTreeSet<&'static str>,
) -> Option<&'static str> {
    while let Some((expr, target)) = forbidden_cast(node) {
        if let Some(name) = brand_reference(target, banned) {
            return Some(name);
        }
        node = expr;
    }
    None
}

#[doc = " The first brand (or brand-carrying local type) a type node mentions."]
fn brand_reference(ty: P<Node>, banned: &BTreeSet<&'static str>) -> Option<&'static str> {
    let mut pending = vec![ty];
    while let Some(node) = pending.pop() {
        let name = if node.kind() == Kind::TypeReference {
            rightmost_name(node.as_type_reference_node().type_name())
        } else if node.kind() == Kind::ExpressionWithTypeArguments {
            rightmost_name(node.as_expression_with_type_arguments().expression)
        } else {
            None
        };
        if let Some(name) = name
            && is_banned(name, banned)
        {
            return Some(name);
        }
        node.for_each_child(&mut |child| {
            pending.push(child);
            false
        });
    }
    None
}

fn is_banned(name: &str, banned: &BTreeSet<&'static str>) -> bool {
    is_brand_name(name) || banned.contains(name)
}

fn rightmost_name(node: P<Node>) -> Option<&'static str> {
    let kind = node.kind();
    if kind == Kind::Identifier {
        Some(node.text())
    } else if kind == Kind::QualifiedName {
        Some(node.as_qualified_name().right.text())
    } else if kind == Kind::PropertyAccessExpression {
        Some(node.as_property_access_expression().name().text())
    } else {
        None
    }
}

#[doc = " Local names that denote a brand: renamed SDK imports, and type aliases or"]
#[doc = " interfaces whose structure carries a brand."]
fn brand_aliases(source: P<SourceFile>) -> BTreeSet<&'static str> {
    let statements = source.as_node().statements();
    let mut banned = BTreeSet::new();
    for &stmt in statements {
        if stmt.kind() != Kind::ImportDeclaration {
            continue;
        }
        let decl = stmt.as_import_declaration();
        if decl.module_specifier.text() != SDK_MODULE {
            continue;
        }
        let Some(named) = decl
            .import_clause
            .and_then(|clause| clause.as_import_clause().named_bindings())
            .filter(|bindings| bindings.kind() == Kind::NamedImports)
        else {
            continue;
        };
        for &spec in named.as_named_imports().elements.nodes() {
            let specifier = spec.as_import_specifier();
            let local = specifier.name().text();
            let imported = specifier.property_name().map_or(local, |name| name.text());
            if is_brand_name(imported) {
                banned.insert(local);
            }
        }
    }
    for _ in 0..=statements.len() {
        let before = banned.len();
        for &stmt in statements {
            let (name, body) = if stmt.kind() == Kind::TypeAliasDeclaration {
                let alias = stmt.as_type_alias_declaration();
                (alias.name().text(), alias.type_())
            } else if stmt.kind() == Kind::InterfaceDeclaration {
                (stmt.as_interface_declaration().name().text(), Some(stmt))
            } else {
                continue;
            };
            if body.is_some_and(|body| brand_reference(body, &banned).is_some()) {
                banned.insert(name);
            }
        }
        if banned.len() == before {
            break;
        }
    }
    banned
}

#[doc = " Suppression directives inside line and block comments (skipping strings and template literals)."]
fn suppressions(source: P<SourceFile>) -> Vec<ProfileDiagnostic> {
    let text = source.get().text();
    let mut out = Vec::new();
    for (comment_start, comment_end) in comment_spans(text) {
        let Some(comment) = text.get(comment_start..comment_end) else {
            continue;
        };
        for directive in SUPPRESSIONS {
            for (rel, _) in comment.match_indices(directive) {
                let offset = comment_start.saturating_add(rel);
                let start = u32::try_from(offset).unwrap_or(u32::MAX);
                let end = u32::try_from(offset.saturating_add(directive.len())).unwrap_or(u32::MAX);
                out.push(ProfileDiagnostic {
                    code: "NORN-V2-SUPPRESS".to_owned(),
                    start: pos_of(source, start),
                    end: pos_of(source, end),
                    construct: directive.to_owned(),
                    message: format!(
                        "{directive} cannot switch off v2 authoring checks; the compiler still refuses what it would hide"
                    ),
                });
            }
        }
    }
    out
}

fn comment_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut template_braces: Vec<usize> = Vec::new();
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'/' if bytes.get(i.saturating_add(1)) == Some(&b'/') => {
                let start = i;
                i = i.saturating_add(2);
                while let Some(&next) = bytes.get(i) {
                    if next == b'\n' {
                        break;
                    }
                    i = i.saturating_add(1);
                }
                spans.push((start, i));
            }
            b'/' if bytes.get(i.saturating_add(1)) == Some(&b'*') => {
                let start = i;
                i = i.saturating_add(2);
                while let (Some(&cur), Some(&next)) = (bytes.get(i), bytes.get(i.saturating_add(1)))
                {
                    if cur == b'*' && next == b'/' {
                        break;
                    }
                    i = i.saturating_add(1);
                }
                i = bytes.len().min(i.saturating_add(2));
                spans.push((start, i));
            }
            b'\'' | b'"' => {
                let quote = byte;
                i = i.saturating_add(1);
                while let Some(&cur) = bytes.get(i) {
                    if cur == b'\\' {
                        i = i.saturating_add(2);
                    } else if cur == quote {
                        i = i.saturating_add(1);
                        break;
                    } else {
                        i = i.saturating_add(1);
                    }
                }
            }
            b'`' => {
                i = scan_template_chunk(bytes, i.saturating_add(1), &mut template_braces);
            }
            b'{' => {
                if let Some(depth) = template_braces.last_mut() {
                    *depth = depth.saturating_add(1);
                }
                i = i.saturating_add(1);
            }
            b'}' => {
                if let Some(depth) = template_braces.last_mut() {
                    if *depth == 0 {
                        template_braces.pop();
                        i = scan_template_chunk(bytes, i.saturating_add(1), &mut template_braces);
                    } else {
                        *depth = depth.saturating_sub(1);
                        i = i.saturating_add(1);
                    }
                } else {
                    i = i.saturating_add(1);
                }
            }
            _ => i = i.saturating_add(1),
        }
    }
    spans
}

fn scan_template_chunk(bytes: &[u8], mut i: usize, template_braces: &mut Vec<usize>) -> usize {
    while let Some(&cur) = bytes.get(i) {
        if cur == b'\\' {
            i = i.saturating_add(2);
        } else if cur == b'`' {
            return i.saturating_add(1);
        } else if cur == b'$' && bytes.get(i.saturating_add(1)) == Some(&b'{') {
            template_braces.push(0);
            return i.saturating_add(2);
        } else {
            i = i.saturating_add(1);
        }
    }
    i
}
