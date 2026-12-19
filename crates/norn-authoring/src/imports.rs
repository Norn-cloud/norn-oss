use tsrs_ast::{ExternalModuleIndicatorOptions, Kind, Node, SourceFile, SourceFileParseOptions};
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
        let alternative = if syntax == "/input.tsx" {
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
    let mut remaining = MAX_PROJECT_UI_SCAN_NODES;
    while let Some(node) = pending.pop() {
        remaining = remaining
            .checked_sub(1)
            .ok_or("project source exceeds the UI scan node limit")?;
        if matches!(
            node.kind(),
            Kind::JsxElement | Kind::JsxSelfClosingElement | Kind::JsxFragment
        ) && !has_parse_error_in_span(source_file, node_start(source_file, node), node_end(node))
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
        node.for_each_child(&mut |child| {
            pending.push(child);
            false
        });
    }
    Ok((None, !source_file.diagnostics().is_empty()))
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
        for name in ["entry.tsx", "entry.TSX", "entry.jsx"] {
            assert_eq!(
                project_ui_dependency(name, "const app = <label>Allowed</label>; // explanation")
                    .unwrap()
                    .as_deref(),
                Some(JSX_UI_MARKER)
            );
        }
        assert!(!is_ui_dependency("reactish"));
        assert!(!is_ui_dependency("@norn/authoring/v2"));
        assert!(is_ui_dependency("npm:react@18.0.0"));
        assert!(is_ui_dependency("@angular/core/testing"));
    }
}
