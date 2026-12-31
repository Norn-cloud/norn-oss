use std::collections::{BTreeMap, BTreeSet};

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectDependencies {
    pub ui: Option<String>,
    pub host: Option<String>,
    pub stack: Option<String>,
}

#[must_use]
pub fn is_ui_dependency(specifier: &str) -> bool {
    names_package(specifier, ui_package)
}

#[must_use]
pub fn is_stack_dependency(specifier: &str) -> bool {
    names_package(specifier, stack_package)
}

fn is_host_module(specifier: &str) -> bool {
    matches!(specifier, "bun:sqlite" | "node:sqlite" | "node:http")
}

fn names_package(specifier: &str, matches: fn(&str) -> bool) -> bool {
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
            .any(matches);
    }
    matches(specifier)
}

fn stack_package(specifier: &str) -> bool {
    let candidate = specifier.strip_prefix("npm:").unwrap_or(specifier);
    let scoped = [
        "@prisma/client",
        "@libsql/client",
        "@hono/node-server",
        "@nestjs/core",
    ];
    if candidate.starts_with('@') {
        return scoped
            .iter()
            .filter_map(|name| candidate.strip_prefix(*name))
            .any(|rest| rest.is_empty() || rest.starts_with(['/', '@']));
    }
    matches!(
        candidate.split(['/', '@']).next(),
        Some(
            "better-sqlite3"
                | "sqlite3"
                | "pg"
                | "postgres"
                | "mysql"
                | "mysql2"
                | "mongodb"
                | "mongoose"
                | "knex"
                | "kysely"
                | "typeorm"
                | "sequelize"
                | "duckdb"
                | "drizzle-orm"
                | "prisma"
                | "express"
                | "fastify"
                | "hono"
                | "koa"
        )
    )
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

#[derive(Default)]
struct AngleSyntax {
    openings: BTreeMap<u32, Option<u32>>,
    boundaries: BTreeSet<u32>,
    closings: BTreeSet<u32>,
    recovered: bool,
}

impl AngleSyntax {
    fn record(&mut self, file: P<SourceFile>, node: P<Node>) {
        match node.kind() {
            Kind::VariableDeclaration
            | Kind::FunctionDeclaration
            | Kind::ClassDeclaration
            | Kind::ReturnStatement
            | Kind::ThrowStatement => {
                self.boundaries.insert(node_start(file, node));
            }
            Kind::TypeAssertionExpression => {
                self.openings.insert(node_start(file, node), None);
            }
            Kind::ArrowFunction if node.as_arrow_function().type_parameters().is_some() => {
                self.openings
                    .insert(node_start(file, node), Some(node_end(node)));
            }
            Kind::RegularExpressionLiteral => {
                if let Some(offset) = node_start(file, node).checked_sub(1)
                    && let Ok(index) = usize::try_from(offset)
                    && file.get().text().as_bytes().get(index) == Some(&b'<')
                {
                    self.closings.insert(offset);
                }
            }
            _ => {}
        }
    }

    fn paired(&self, file: P<SourceFile>, node: P<Node>) -> bool {
        if self.recovered {
            return true;
        }
        let start = node_start(file, node);
        let Some(end) = self.openings.get(&start) else {
            return false;
        };
        let close = node_start(file, node.as_jsx_element().closing_element);
        self.closings.contains(&close)
            && end.is_none_or(|limit| close < limit)
            && self
                .boundaries
                .range(..close)
                .next_back()
                .is_none_or(|boundary| *boundary <= start)
    }
}

fn complete_jsx(file: P<SourceFile>, node: P<Node>, hints: Option<&AngleSyntax>) -> bool {
    match node.kind() {
        Kind::JsxElement => {
            if hints.is_some_and(|syntax| !syntax.paired(file, node)) {
                return false;
            }
            let element = node.as_jsx_element();
            let open = element.opening_element;
            let close = element.closing_element;
            let tag = open.as_jsx_opening_element().tag_name;
            let end_tag = close.as_jsx_closing_element().tag_name();
            let arrow_span = hints.is_some_and(|syntax| {
                syntax
                    .openings
                    .get(&node_start(file, node))
                    .is_some_and(Option::is_some)
            });
            (!open.flags().intersects(NodeFlags::ThisNodeHasError) || arrow_span)
                && node_text_static(file, open).ends_with('>')
                && !close.flags().intersects(NodeFlags::ThisNodeHasError)
                && !node_text_static(file, tag).is_empty()
                && node_text_static(file, close).ends_with('>')
                && tag_names_are_equivalent(tag, end_tag)
        }
        Kind::JsxSelfClosingElement => {
            hints.is_none_or(|syntax| syntax.recovered)
                && node_text_static(file, node).ends_with("/>")
                && !node_text_static(file, node.as_jsx_self_closing_element().tag_name).is_empty()
        }
        Kind::JsxFragment => {
            hints.is_none_or(|syntax| syntax.recovered)
                && !node_text_static(file, node.as_jsx_fragment().closing_fragment).is_empty()
        }
        _ => false,
    }
}

pub fn scan_project_dependencies(
    file_name: &str,
    source: &str,
) -> Result<ProjectDependencies, &'static str> {
    if source.len() > MAX_PROJECT_UI_SCAN_BYTES {
        return Err("project source exceeds the UI scan byte limit");
    }
    let syntax = match synthetic_virtual_file_name(file_name) {
        "/input.tsx" | "/input.jsx" => "/input.ts",
        other => other,
    };
    let mut remaining = MAX_PROJECT_UI_SCAN_NODES;
    let (mut found, angles) = scan_ts_syntax(source, syntax, None, &mut remaining)?;
    if found.ui.is_none()
        && (angles.recovered || (!angles.openings.is_empty() && !angles.closings.is_empty()))
    {
        let (recovered, _) = scan_ts_syntax(source, "/input.tsx", Some(&angles), &mut remaining)?;
        found.ui = recovered.ui;
        found.host = found.host.or(recovered.host);
        found.stack = found.stack.or(recovered.stack);
    }
    Ok(found)
}

fn scan_ts_syntax(
    source: &str,
    effective_name: &str,
    hints: Option<&AngleSyntax>,
    remaining: &mut usize,
) -> Result<(ProjectDependencies, AngleSyntax), &'static str> {
    let region = Region::new_scratch(64_usize.saturating_mul(1_024));
    let _scope = region.enter();
    let opts = SourceFileParseOptions {
        file_name: effective_name.to_owned(),
        path: tspath::to_path(effective_name, "/", true),
        external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
    };
    let script_kind = ensure_script_kind_from_file_name(effective_name);
    let file = parse_source_file_owned(opts, source.to_owned(), script_kind);
    *remaining = remaining
        .checked_sub(file.node_count.get())
        .ok_or("project source exceeds the UI scan node limit")?;
    let mut angles = AngleSyntax {
        recovered: !file.diagnostics().is_empty(),
        ..AngleSyntax::default()
    };
    let record = hints.is_none() && !angles.recovered && source.contains("</");
    let mut found = ProjectDependencies::default();
    let mut pending = file.statements.nodes().to_vec();
    while let Some(node) = pending.pop() {
        if found.ui.is_none() && complete_jsx(file, node, hints) {
            found.ui = Some(JSX_UI_MARKER.to_owned());
        }
        if let Some(specifier) =
            statement_module_specifier(node).or_else(|| call_module_specifier(node))
            && crate::compiler::types::is_string_literal_like(specifier)
        {
            let name = specifier.text();
            if found.ui.is_none() && is_ui_dependency(name) {
                found.ui = Some(name.to_owned());
            }
            if found.host.is_none() && is_host_module(name) {
                found.host = Some(name.to_owned());
            }
            if found.stack.is_none() && is_stack_dependency(name) {
                found.stack = Some(name.to_owned());
            }
        }
        if found.ui.is_some() && found.host.is_some() && found.stack.is_some() {
            break;
        }
        if record {
            angles.record(file, node);
        }
        node.for_each_child(&mut |child| {
            pending.push(child);
            false
        });
    }
    Ok((found, angles))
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
    use super::{
        JSX_UI_MARKER, ProjectDependencies, is_stack_dependency, is_ui_dependency,
        scan_project_dependencies,
    };

    fn project_ui_dependency(name: &str, source: &str) -> Result<Option<String>, &'static str> {
        scan_project_dependencies(name, source).map(|found| found.ui)
    }

    #[test]
    fn project_dependencies_report_the_stack_beside_the_frontend() {
        for (input, ui, stack) in [
            (
                "import Database from 'better-sqlite3'",
                None,
                Some("better-sqlite3"),
            ),
            ("const app = require('express')()", None, Some("express")),
            (
                "import { drizzle } from 'drizzle-orm/node-postgres'",
                None,
                Some("drizzle-orm/node-postgres"),
            ),
            (
                "import { PrismaClient } from '@prisma/client'",
                None,
                Some("@prisma/client"),
            ),
            (
                "import 'https://esm.sh/hono@4'",
                None,
                Some("https://esm.sh/hono@4"),
            ),
            (
                "import pg from 'npm:pg@8'\nimport 'react'",
                Some("react"),
                Some("npm:pg@8"),
            ),
            (
                "import koa from 'koa'\nconst app = <label>Allowed</label>; // explanation",
                Some(JSX_UI_MARKER),
                Some("koa"),
            ),
            (
                "import { route } from './express'\nconst note = \"import 'pg'\"",
                None,
                None,
            ),
        ] {
            let expected = ProjectDependencies {
                ui: ui.map(str::to_owned),
                host: None,
                stack: stack.map(str::to_owned),
            };
            assert_eq!(
                scan_project_dependencies("entry.ts", input),
                Ok(expected),
                "{input}"
            );
        }
        for name in ["pgx", "@types/pg", "expressive", "@prisma/clients"] {
            assert!(!is_stack_dependency(name), "{name}");
        }
        for name in [
            "postgres",
            "mysql",
            "mongodb",
            "mongoose",
            "knex",
            "kysely",
            "typeorm",
            "sequelize",
            "@libsql/client/web",
            "@hono/node-server@1",
            "@nestjs/core",
        ] {
            assert!(is_stack_dependency(name), "{name}");
        }
        for name in ["bun:sqlite", "node:sqlite", "node:http"] {
            let source = format!("import {{ open }} from '{name}'\nimport pg from 'pg'");
            let found = scan_project_dependencies("entry.ts", &source).unwrap();
            assert_eq!(found.host.as_deref(), Some(name));
            assert_eq!(found.stack.as_deref(), Some("pg"));
        }
    }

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
    fn project_ui_recovery_charges_both_parses_and_does_not_rescan_ranges() {
        let source = "const app = <label>Allowed</label>; // explanation";
        let mut budget = super::MAX_PROJECT_UI_SCAN_NODES;
        let (found, angles) =
            super::scan_ts_syntax(source, "/input.ts", None, &mut budget).unwrap();
        assert_eq!(found, ProjectDependencies::default());
        let used = super::MAX_PROJECT_UI_SCAN_NODES - budget;
        assert!(used > 0);
        let mut tight = used;
        let _ = super::scan_ts_syntax(source, "/input.ts", None, &mut tight).unwrap();
        assert_eq!(tight, 0);
        assert!(super::scan_ts_syntax(source, "/input.tsx", Some(&angles), &mut tight).is_err());
        let repeated = "const clone = <T>(x: T) => x; const ok = a</T>/g;\n".repeat(256);
        assert_eq!(project_ui_dependency("a.ts", &repeated), Ok(None));
        let nested = format!("{repeated}const app = <label><i>Allowed</i></label>; // note");
        assert_eq!(
            project_ui_dependency("a.ts", &nested).unwrap().as_deref(),
            Some(JSX_UI_MARKER)
        );
        let too_large = " ".repeat(super::MAX_PROJECT_UI_SCAN_BYTES + 1);
        assert!(project_ui_dependency("a.ts", &too_large).is_err());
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
            "const value = <T>input; const ok = a</T>/g;",
            "const value = <T>input, ok = a</T>/g;",
            "function f() { const value = <T>input; return a</T>/g }",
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
                "const copy = <T,>(input: T) => input; const labels: Record<string, string> = {}",
                "const copy = <T,>(input: T) => input; const rendered = '<Widget />'",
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
