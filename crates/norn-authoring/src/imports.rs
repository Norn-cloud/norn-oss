use std::collections::BTreeMap;

use tsrs_ast::{
    ExternalModuleIndicatorOptions, Kind, Node, NodeFlags, SourceFile, SourceFileParseOptions,
    tag_names_are_equivalent,
};
use tsrs_core::arena::Region;
use tsrs_core::{P, ensure_script_kind_from_file_name, tspath};
use tsrs_parser::parse_source_file_owned;

use crate::compiler::types::{node_end, node_start, node_text_static};

const MAX_PROJECT_UI_SCAN_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROJECT_UI_SCAN_NODES: usize = 100_000;
const JSX_UI_MARKER: &str = "<jsx>";

fn is_properly_terminated_string_literal(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    if bytes.len() < 2 || (first != b'"' && first != b'\'') || last != first {
        return false;
    }
    let Some(inner) = bytes.get(1..bytes.len().saturating_sub(1)) else {
        return false;
    };
    let trailing_backslashes = inner
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'\\')
        .count();
    trailing_backslashes.is_multiple_of(2)
}

fn has_parse_error_in_span(sf: P<SourceFile>, start: u32, end: u32) -> bool {
    sf.diagnostics().iter().any(|&diag| {
        let Some(diag_start) = diag.pos() else {
            return false;
        };
        let diag_end = diag.end().unwrap_or(diag_start);
        if diag_end > diag_start {
            diag_start < end && diag_end > start
        } else {
            diag_start >= start && diag_start < end
        }
    })
}

fn statement_module_specifier(stmt: P<Node>) -> Option<P<Node>> {
    if stmt.kind() == Kind::ImportDeclaration {
        Some(stmt.as_import_declaration().module_specifier)
    } else if stmt.kind() == Kind::ExportDeclaration {
        stmt.as_export_declaration().module_specifier
    } else {
        None
    }
}

fn call_module_specifier(node: P<Node>) -> Option<P<Node>> {
    if node.kind() == Kind::ExternalModuleReference {
        return Some(node.as_external_module_reference().expression());
    }
    if node.kind() != Kind::CallExpression {
        return None;
    }
    let call = node.as_call_expression();
    let callee = call.expression();
    if !(callee.kind() == Kind::ImportKeyword
        || callee.kind() == Kind::Identifier && callee.text() == "require")
    {
        return None;
    }
    call.arguments().nodes().first().copied()
}

#[must_use]
pub fn is_ui_dependency(specifier: &str) -> bool {
    if let Some(location) = specifier
        .strip_prefix("https://")
        .or_else(|| specifier.strip_prefix("http://"))
        && let Some((_, path)) = location.split_once('/')
    {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        return path
            .match_indices('/')
            .map(|(index, _)| path.get(index.saturating_add(1)..).unwrap_or_default())
            .chain(std::iter::once(path))
            .any(ui_package);
    }
    ui_package(specifier)
}

fn ui_package(specifier: &str) -> bool {
    let candidate = specifier.strip_prefix("npm:").unwrap_or(specifier);
    let Some((_, rest)) = candidate
        .split_once('/')
        .filter(|_| candidate.starts_with('@'))
    else {
        return matches!(
            candidate.split(['/', '@']).next(),
            Some(
                "react"
                    | "react-dom"
                    | "react-native"
                    | "next"
                    | "preact"
                    | "vue"
                    | "svelte"
                    | "solid-js"
                    | "lit"
                    | "lit-html"
                    | "ember-source"
                    | "gatsby"
                    | "astro"
                    | "nuxt"
                    | "alpinejs"
                    | "mithril"
                    | "inferno"
            )
        );
    };
    let scope = candidate.split('/').next().unwrap_or_default();
    let name = rest.split(['/', '@']).next().unwrap_or_default();
    matches!(
        (scope, name),
        (
            "@angular",
            "core" | "platform-browser" | "elements" | "router"
        ) | ("@builder.io", "qwik")
            | ("@stencil", "core")
            | ("@remix-run" | "@lit", "react")
            | ("@solidjs", "router" | "start")
            | (
                "@vue",
                "runtime-core" | "runtime-dom" | "compiler-sfc" | "server-renderer"
            )
            | ("@sveltejs", "kit")
            | ("@ember", "component" | "application")
    )
}

fn is_jsx_virtual_name(effective_name: &str) -> bool {
    matches!(effective_name, "/input.tsx" | "/input.jsx")
}

fn is_valid_jsx_node(source_file: P<SourceFile>, node: P<Node>) -> bool {
    if node.flags().intersects(NodeFlags::ThisNodeHasError)
        || has_parse_error_in_span(source_file, node_start(source_file, node), node_end(node))
    {
        return false;
    }
    if node.kind() == Kind::JsxElement {
        let element = node.as_jsx_element();
        let opening = element.opening_element;
        let closing = element.closing_element;
        let opening_tag = opening.as_jsx_opening_element().tag_name;
        let closing_tag = closing.as_jsx_closing_element().tag_name();
        return !opening.flags().intersects(NodeFlags::ThisNodeHasError)
            && !closing.flags().intersects(NodeFlags::ThisNodeHasError)
            && !node_text_static(source_file, opening_tag).is_empty()
            && tag_names_are_equivalent(opening_tag, closing_tag);
    }
    if node.kind() == Kind::JsxSelfClosingElement {
        let tag = node.as_jsx_self_closing_element().tag_name;
        return !tag.flags().intersects(NodeFlags::ThisNodeHasError)
            && !node_text_static(source_file, tag).is_empty();
    }
    if node.kind() == Kind::JsxFragment {
        let fragment = node.as_jsx_fragment();
        return !fragment
            .opening_fragment
            .flags()
            .intersects(NodeFlags::ThisNodeHasError)
            && !fragment
                .closing_fragment
                .flags()
                .intersects(NodeFlags::ThisNodeHasError);
    }
    false
}

fn normalize_jsx_tag_name(raw: &str) -> Option<String> {
    let mut normalized = String::new();
    for segment in raw.split('.') {
        let part = segment.trim();
        let first = part.chars().next()?;
        if !(first == '_' || first == '$' || first.is_alphabetic()) {
            return None;
        }
        if !part
            .chars()
            .all(|ch| ch == '_' || ch == '$' || ch == '-' || ch.is_alphanumeric())
        {
            return None;
        }
        if !normalized.is_empty() {
            normalized.push('.');
        }
        normalized.push_str(part);
    }
    (!normalized.is_empty()).then_some(normalized)
}

fn opening_tag_candidate(source_file: P<SourceFile>, node: P<Node>) -> Option<(u32, u32, String)> {
    if node.kind() == Kind::TypeAssertionExpression {
        let ty = node.as_type_assertion().type_();
        let tag_node = if ty.kind() == Kind::TypeReference {
            ty.as_type_reference_node().type_name()
        } else {
            ty
        };
        let tag = normalize_jsx_tag_name(node_text_static(source_file, tag_node))?;
        return Some((node_start(source_file, node), u32::MAX, tag));
    }
    if node.kind() == Kind::ArrowFunction {
        let arrow = node.as_arrow_function();
        if arrow.modifiers().is_some() {
            return None;
        }
        let type_params = arrow.type_parameters()?;
        if type_params.has_trailing_comma() {
            return None;
        }
        let &[param] = type_params.nodes() else {
            return None;
        };
        let decl = param.as_type_parameter_declaration();
        if decl.modifiers().is_some()
            || decl.constraint().is_some()
            || decl.default_type().is_some()
        {
            return None;
        }
        let tag = normalize_jsx_tag_name(node_text_static(source_file, decl.name()))?;
        return Some((node_start(source_file, node), node_end(node), tag));
    }
    None
}

fn leftmost_regex_at(
    source_file: P<SourceFile>,
    mut node: P<Node>,
    expected_start: u32,
) -> Option<P<Node>> {
    loop {
        if node_start(source_file, node) != expected_start {
            return None;
        }
        if node.kind() == Kind::RegularExpressionLiteral {
            return Some(node);
        }
        let mut first_child = None;
        node.for_each_child(&mut |child| {
            first_child = Some(child);
            true
        });
        node = first_child?;
    }
}

fn closing_tag_from_regex(raw: &str, regex_start: u32) -> Option<(u32, String)> {
    let body = raw.strip_prefix('/')?;
    let gt_offset = body.find('>')?;
    let tag_raw = body.get(..gt_offset)?;
    let tag = normalize_jsx_tag_name(tag_raw)?;
    let close_len = u32::try_from(gt_offset).ok()?.checked_add(2)?;
    let close_end = regex_start.checked_add(close_len)?;
    Some((close_end, tag))
}

fn closing_tag_candidate(source_file: P<SourceFile>, node: P<Node>) -> Option<(u32, u32, String)> {
    if node.kind() != Kind::BinaryExpression {
        return None;
    }
    let binary = node.as_binary_expression();
    let operator = binary.operator_token();
    if operator.kind() != Kind::LessThanToken {
        return None;
    }
    let lt_start = node_start(source_file, operator);
    let op_end = node_end(operator);
    let regex = leftmost_regex_at(source_file, binary.right(), op_end)?;
    let (close_end, tag) = closing_tag_from_regex(node_text_static(source_file, regex), op_end)?;
    Some((lt_start, close_end, tag))
}

fn snippet_is_valid_jsx_element(
    snippet: &str,
    remaining: &mut usize,
) -> Result<bool, &'static str> {
    let region = Region::new_scratch(64_usize.saturating_mul(1_024));
    let _scope = region.enter();
    let opts = SourceFileParseOptions {
        file_name: "/input.tsx".to_owned(),
        path: tspath::to_path("/input.tsx", "/", true),
        external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
    };
    let script_kind = ensure_script_kind_from_file_name("/input.tsx");
    let source_file = parse_source_file_owned(opts, snippet.to_owned(), script_kind);
    if !source_file.diagnostics().is_empty() {
        return Ok(false);
    }
    let &[stmt] = source_file.statements.nodes() else {
        return Ok(false);
    };
    if stmt.kind() != Kind::ExpressionStatement {
        return Ok(false);
    }
    *remaining = remaining
        .checked_sub(1)
        .ok_or("project source exceeds the UI scan node limit")?;
    let expr = stmt.as_expression_statement().expression();
    Ok(expr.kind() == Kind::JsxElement && is_valid_jsx_node(source_file, expr))
}

fn has_ambiguous_jsx_element(
    source: &str,
    openings: &mut BTreeMap<String, Vec<(u32, u32)>>,
    closings: &mut [(u32, u32, String)],
    remaining: &mut usize,
) -> Result<bool, &'static str> {
    if openings.is_empty() || closings.is_empty() {
        return Ok(false);
    }
    for starts in openings.values_mut() {
        starts.sort_unstable_by_key(|&(start, _)| start);
    }
    closings.sort_unstable_by_key(|&(lt_start, _, _)| lt_start);
    let closings: &[_] = closings;
    let mut remaining_bytes = MAX_PROJECT_UI_SCAN_BYTES;
    for (lt_start, close_end, tag) in closings {
        let Some(starts) = openings.get(tag) else {
            continue;
        };
        let before = starts.partition_point(|&(start, _)| start < *lt_start);
        let Some(&(open_start, _)) = starts.get(..before).and_then(|prefix| {
            prefix
                .iter()
                .rev()
                .find(|&&(_, scope_end)| *lt_start < scope_end)
        }) else {
            continue;
        };
        let (Ok(start_idx), Ok(end_idx)) =
            (usize::try_from(open_start), usize::try_from(*close_end))
        else {
            continue;
        };
        let Some(snippet) = source.get(start_idx..end_idx) else {
            continue;
        };
        remaining_bytes = remaining_bytes
            .checked_sub(snippet.len())
            .ok_or("project source exceeds the UI scan byte limit")?;
        if snippet_is_valid_jsx_element(snippet, remaining)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn project_ui_dependency(
    file_name: &str,
    source: &str,
) -> Result<Option<String>, &'static str> {
    if source.len() > MAX_PROJECT_UI_SCAN_BYTES {
        return Err("project source exceeds the UI scan byte limit");
    }
    let syntax = synthetic_virtual_file_name(file_name);
    let (dependency, ambiguous) = scan_ui_syntax(source, syntax)?;
    if dependency.is_none() && ambiguous {
        let alternative = if is_jsx_virtual_name(syntax) {
            "/input.ts"
        } else {
            "/input.tsx"
        };
        return scan_ui_syntax(source, alternative).map(|(found, _)| found);
    }
    Ok(dependency)
}

fn scan_ui_syntax(
    source: &str,
    effective_name: &str,
) -> Result<(Option<String>, bool), &'static str> {
    let is_jsx = is_jsx_virtual_name(effective_name);
    let mut openings: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    let mut closings = Vec::new();
    let mut remaining = MAX_PROJECT_UI_SCAN_NODES;
    let has_diagnostics = {
        let region = Region::new_scratch(64_usize.saturating_mul(1_024));
        let _scope = region.enter();
        let opts = SourceFileParseOptions {
            file_name: effective_name.to_owned(),
            path: tspath::to_path(effective_name, "/", true),
            external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
        };
        let script_kind = ensure_script_kind_from_file_name(effective_name);
        let source_file = parse_source_file_owned(opts, source.to_owned(), script_kind);
        let mut pending = source_file.statements.nodes().to_vec();
        while let Some(node) = pending.pop() {
            remaining = remaining
                .checked_sub(1)
                .ok_or("project source exceeds the UI scan node limit")?;
            if matches!(
                node.kind(),
                Kind::JsxElement | Kind::JsxSelfClosingElement | Kind::JsxFragment
            ) && is_valid_jsx_node(source_file, node)
            {
                return Ok((Some(JSX_UI_MARKER.to_owned()), false));
            }
            if let Some(specifier) =
                statement_module_specifier(node).or_else(|| call_module_specifier(node))
                && crate::compiler::types::is_string_literal_like(specifier)
                && is_ui_dependency(specifier.text())
            {
                return Ok((Some(specifier.text().to_owned()), false));
            }
            if !is_jsx {
                if let Some((start, scope_end, tag)) = opening_tag_candidate(source_file, node) {
                    openings.entry(tag).or_default().push((start, scope_end));
                }
                if let Some(closing) = closing_tag_candidate(source_file, node) {
                    closings.push(closing);
                }
            }
            node.for_each_child(&mut |child| {
                pending.push(child);
                false
            });
        }
        !source_file.diagnostics().is_empty()
    };
    if !is_jsx
        && !has_diagnostics
        && has_ambiguous_jsx_element(source, &mut openings, &mut closings, &mut remaining)?
    {
        return Ok((Some(JSX_UI_MARKER.to_owned()), false));
    }
    Ok((None, has_diagnostics))
}

fn synthetic_virtual_file_name(file_name: &str) -> &'static str {
    let ext = file_name.rsplit_once('.').map_or("", |(_, suffix)| suffix);
    if ext.eq_ignore_ascii_case("tsx") {
        "/input.tsx"
    } else if ext.eq_ignore_ascii_case("mts") {
        "/input.mts"
    } else if ext.eq_ignore_ascii_case("cts") {
        "/input.cts"
    } else if ext.eq_ignore_ascii_case("jsx") {
        "/input.jsx"
    } else if ext.eq_ignore_ascii_case("mjs") {
        "/input.mjs"
    } else if ext.eq_ignore_ascii_case("cjs") {
        "/input.cjs"
    } else if ext.eq_ignore_ascii_case("js") {
        "/input.js"
    } else {
        "/input.ts"
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleImports {
    pub relative: Vec<String>,
    pub needs_full_effect: bool,
}

#[must_use]
pub(crate) fn extract_module_imports_from_sf(source_file: P<SourceFile>) -> ModuleImports {
    let mut relative = Vec::new();
    for &stmt in source_file.statements.nodes() {
        let Some(specifier) = statement_module_specifier(stmt) else {
            continue;
        };
        if specifier.kind() != Kind::StringLiteral {
            continue;
        }
        let raw = node_text_static(source_file, specifier);
        if !is_properly_terminated_string_literal(raw) {
            continue;
        }
        let start = node_start(source_file, specifier);
        let end = node_end(specifier);
        if has_parse_error_in_span(source_file, start, end) {
            continue;
        }
        let decoded = specifier.text();
        if decoded.starts_with("./") || decoded.starts_with("../") {
            relative.push(decoded.to_owned());
        }
    }
    ModuleImports {
        relative,
        needs_full_effect: false,
    }
}

#[must_use]
pub fn extract_module_imports(source: &str, file_name: &str) -> ModuleImports {
    let effective_name = synthetic_virtual_file_name(file_name);
    let region = Region::new_scratch(64_usize.saturating_mul(1_024));
    {
        let _scope = region.enter();
        let path = tspath::to_path(effective_name, "/", true);
        let opts = SourceFileParseOptions {
            file_name: effective_name.to_owned(),
            path,
            external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
        };
        let script_kind = ensure_script_kind_from_file_name(effective_name);
        let source_file = parse_source_file_owned(opts, source.to_owned(), script_kind);
        extract_module_imports_from_sf(source_file)
    }
}

#[must_use]
pub fn extract_relative_module_specifiers(source: &str, file_name: &str) -> Vec<String> {
    extract_module_imports(source, file_name).relative
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedUiString {
    pub namespace: String,
    pub content_hash: String,
    pub text: String,
}

#[must_use]
pub fn scan_t_call_sites(source: &str, default_namespace: &str) -> Vec<ExtractedUiString> {
    let effective_name = "/input.tsx";
    let region = Region::new_scratch(64_usize.saturating_mul(1_024));
    {
        let _scope = region.enter();
        let path = tspath::to_path(effective_name, "/", true);
        let opts = SourceFileParseOptions {
            file_name: effective_name.to_owned(),
            path,
            external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
        };
        let script_kind = ensure_script_kind_from_file_name(effective_name);
        let source_file = parse_source_file_owned(opts, source.to_owned(), script_kind);

        let mut pending = source_file.statements.nodes().to_vec();
        pending.reverse();
        let mut messages = Vec::new();
        while let Some(node) = pending.pop() {
            if node.kind() == Kind::JsxElement
                && let Some(message) = jsx_message(source_file, node, default_namespace)
            {
                messages.push(message);
            }
            let start = pending.len();
            node.for_each_child(&mut |child| {
                pending.push(child);
                false
            });
            if let Some(children) = pending.get_mut(start..) {
                children.reverse();
            }
        }
        messages
    }
}

fn jsx_message(
    sf: P<SourceFile>,
    node: P<Node>,
    default_namespace: &str,
) -> Option<ExtractedUiString> {
    let element = node.as_jsx_element();
    let opening = element.opening_element.as_jsx_opening_element();
    let closing = element.closing_element.as_jsx_closing_element();
    if node_text_static(sf, opening.tag_name) != "T"
        || node_text_static(sf, closing.tag_name()) != "T"
    {
        return None;
    }
    let raw = crate::compiler::types::slice_text_static(
        sf,
        node_end(element.opening_element),
        node_start(sf, element.closing_element),
    );
    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    let attr = |wanted: &str| {
        opening
            .attributes
            .as_jsx_attributes()
            .properties()
            .nodes()
            .iter()
            .find_map(|&property| {
                if property.kind() != Kind::JsxAttribute {
                    return None;
                }
                let attribute = property.as_jsx_attribute();
                if node_text_static(sf, attribute.name) != wanted {
                    return None;
                }
                let value = attribute.initializer?;
                let literal = if value.kind() == Kind::JsxExpression {
                    value.as_jsx_expression().expression?
                } else {
                    value
                };
                (literal.kind() == Kind::StringLiteral).then(|| literal.text().to_owned())
            })
    };
    let namespace = attr("ns")
        .or_else(|| attr("namespace"))
        .unwrap_or_else(|| default_namespace.to_owned());
    let context = attr("context");
    let content_hash = attr("id")
        .or_else(|| norn_ir::widget_message_id(&text, context.as_deref()))
        .unwrap_or_else(|| format!("m{:016x}", text.len()));
    Some(ExtractedUiString {
        namespace,
        content_hash,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::{JSX_UI_MARKER, is_ui_dependency, project_ui_dependency};

    #[test]
    fn project_ui_imports_are_syntax_not_text() {
        for (input, expected) in [
            ("import type { Component } from 'react'", Some("react")),
            ("import React = require('react')", Some("react")),
            ("import Storage = require('./storage')", None),
            (
                "import('https://esm.sh/react@19?dev')",
                Some("https://esm.sh/react@19?dev"),
            ),
            (
                "import 'https://cdn.example/npm/@vue/runtime-dom@3/index.js'",
                Some("https://cdn.example/npm/@vue/runtime-dom@3/index.js"),
            ),
            ("import 'https://example.org/reactive?package=react'", None),
            ("export { createApp } from 'vue'", Some("vue")),
            (
                "const app = require('@angular/core')",
                Some("@angular/core"),
            ),
            ("const app = import('solid-js/web')", Some("solid-js/web")),
            (
                "const app = import(`react-dom/client`)",
                Some("react-dom/client"),
            ),
            ("const app = <Widget />", Some(JSX_UI_MARKER)),
            ("// import 'react'\nconst note = '<Widget />'", None),
            ("const value = <T>input", None),
            (
                "const copy = <T>(x: T): T => x; const entries: Record<string, unknown> = {}",
                None,
            ),
            (
                "const copy = <T>(x: T): T => x; const ids = new Map<string, number>()",
                None,
            ),
            (
                "const copy = <T,>(x: T) => x; const app = <Widget />",
                Some(JSX_UI_MARKER),
            ),
            ("const app = <label>Allowed</label>", Some(JSX_UI_MARKER)),
            ("const id = <T>(x: T) => x; import 'react'", Some("react")),
            ("const app = <>text</>", Some(JSX_UI_MARKER)),
            ("import { rule } from '@norn/authoring/v2'", None),
        ] {
            assert_eq!(
                project_ui_dependency("entry.ts", input).unwrap().as_deref(),
                expected
            );
        }
        for name in [
            "entry.ts",
            "entry.TS",
            "entry.mts",
            "entry.MTS",
            "entry.cts",
            "entry.CTS",
            "entry.tsx",
            "entry.TSX",
            "entry.jsx",
            "entry.js",
            "entry.mjs",
            "entry.cjs",
        ] {
            assert_eq!(
                project_ui_dependency(name, "const app = <label>Allowed</label>; // explanation")
                    .unwrap()
                    .as_deref(),
                Some(JSX_UI_MARKER),
                "{name}"
            );
        }
        assert!(!is_ui_dependency("reactish"));
        assert!(!is_ui_dependency("@norn/authoring/v2"));
        assert!(is_ui_dependency("npm:react@18.0.0"));
        assert!(is_ui_dependency("@angular/core/testing"));
    }

    #[test]
    fn project_ui_distinguishes_ambiguous_jsx_from_generics_and_assertions() {
        let jsx_cases = [
            "const app = <label>Allowed</label>; // explanation",
            "const app = <Ui.Label>Allowed</Ui.Label>; // explanation",
            "const app = <List<string>>Allowed</List>; // explanation",
            "const app = <label>{name}</label>; // explanation",
            "const app = <label>a + b</label>; // explanation",
            "const app = <label>a; b</label>; // explanation",
            "const app = <label>\nAllowed\n</label>; // explanation",
            "const app = <label>Allowed</label >; // explanation",
            "const app = <string>Allowed</string>; // explanation",
            "const app = <T>(x) => x</T>; // explanation",
            "const fn = () => <label>Allowed</label>; // explanation",
            "const copy = <T>(x: T): T => x; const app = <label>Allowed</label>; // explanation",
            "const x = <i>a</i> + <i>b</i> + 1;",
            "const app = <div><span>Allowed</span></div> + 1;",
            "function f() { return <i>a</i> + <i>b</i> + 1; }",
        ];
        for name in ["entry.ts", "entry.mts", "entry.cts"] {
            for input in jsx_cases {
                assert_eq!(
                    project_ui_dependency(name, input).unwrap().as_deref(),
                    Some(JSX_UI_MARKER),
                    "{name}: {input}"
                );
            }
        }
        let non_jsx_cases = [
            "const value = <T>input; // explanation",
            "const value = <Ns.Type>input; // explanation",
            "const value = <number>a / b; // explanation",
            "const ok = <number>a < b / c; // explanation",
            "const ok = <string>a < /foo/g.source; // explanation",
            "const ok = <label>Allowed < /label>; // explanation",
            "const ok = <label>Allowed</other>; // explanation",
            "const value = <Config>{ a: 1 }; // explanation",
            "const ok = f<A>(x) < g<B>(y); // explanation",
            "const ok = a < b && c > d; // explanation",
            "const ok = a < b / c > d; // explanation",
            "const s = '<label>Allowed</label>'; // explanation",
            "const s = `<label>Allowed</label>`; // explanation",
            "// const app = <label>Allowed</label>; // explanation",
            "const re = /<label>Allowed<\\/label>/; // explanation",
            "const copy = <T>(x: T): T => x;\nconst note = '<Widget />'",
            "const copy = <T>(x: T): T => x;\n// example: <Widget />",
            "const copy = <T>(x: T): T => x;\nconst ok = a</T>/g",
            "const value = <T>input;\nconst note = '</T>'",
        ];
        for name in ["entry.ts", "entry.mts", "entry.cts"] {
            for input in non_jsx_cases {
                assert_eq!(
                    project_ui_dependency(name, input).unwrap().as_deref(),
                    None,
                    "{name}: {input}"
                );
            }
        }
        for name in ["entry.ts", "entry.mts", "entry.cts", "entry.tsx"] {
            for input in [
                "const copy = <T>(x: T): T => x; const entries: Record<string, unknown> = {}",
                "const copy = <T>(x: T): T => x; const ids = new Map<string, number>()",
                "const copy = <T>(x: T): T => x; const ok = a < b",
            ] {
                assert_eq!(
                    project_ui_dependency(name, input).unwrap().as_deref(),
                    None,
                    "{name}: {input}"
                );
            }
        }
    }
}
