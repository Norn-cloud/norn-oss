//! Static `TypeScript` module and JSX message extraction backed by `tsrs_parser`.

use tsrs_ast::{ExternalModuleIndicatorOptions, Kind, Node, SourceFile, SourceFileParseOptions};
use tsrs_core::arena::Region;
use tsrs_core::{P, ensure_script_kind_from_file_name, tspath};
use tsrs_parser::parse_source_file_owned;

use crate::checker::resolve::{node_end, node_start, node_text_static};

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

/// Top-level static module import metadata extracted from one `TypeScript` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleImports {
    /// Relative (`./` and `../`) module specifiers in source order.
    pub relative: Vec<String>,
    /// `true` when any `import`/`export ... from` targets an `effect` subpath or
    /// root export not covered by the embedded offline `effect` stub.
    pub needs_full_effect: bool,
}

fn stmt_needs_full_effect(stmt: P<Node>, specifier: &str) -> bool {
    if specifier == "effect" {
        if stmt.kind() == Kind::ImportDeclaration {
            let Some(clause) = stmt.as_import_declaration().import_clause else {
                return false;
            };
            let clause = clause.as_import_clause();
            if clause.name().is_some() {
                return true;
            }
            let Some(bindings) = clause.named_bindings() else {
                return false;
            };
            if bindings.kind() != Kind::NamedImports {
                return true;
            }
            return bindings
                .as_named_imports()
                .elements
                .nodes()
                .iter()
                .any(|&spec| {
                    let spec = spec.as_import_specifier();
                    let imported = spec
                        .property_name()
                        .map_or_else(|| spec.name().text(), |name| name.text());
                    !crate::effect_stub::STUBBED_EFFECT_ROOT_EXPORTS.contains(&imported)
                });
        }
        let Some(clause) = stmt.as_export_declaration().export_clause else {
            return true;
        };
        if clause.kind() != Kind::NamedExports {
            return true;
        }
        return clause
            .as_named_exports()
            .elements
            .nodes()
            .iter()
            .any(|&spec| {
                let spec = spec.as_export_specifier();
                let imported = spec
                    .property_name()
                    .map_or_else(|| spec.name().text(), |name| name.text());
                !crate::effect_stub::STUBBED_EFFECT_ROOT_EXPORTS.contains(&imported)
            });
    }
    specifier.starts_with("effect/")
        && !crate::effect_stub::STUBBED_EFFECT_SPECIFIERS.contains(&specifier)
}

/// Extracts static relative (`./` and `../`) module specifiers and whether the
/// file imports any `effect` symbol or subpath outside the embedded offline stub.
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

        let mut relative = Vec::new();
        let mut needs_full_effect = false;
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
            } else if !needs_full_effect && stmt_needs_full_effect(stmt, decoded) {
                needs_full_effect = true;
            }
        }
        ModuleImports {
            relative,
            needs_full_effect,
        }
    }
}

/// Extracts static relative (`./` and `../`) module specifiers from top-level
/// `TypeScript` `import` and `export ... from` declarations using `tsrs_parser`.
///
/// Parses `source` with the `ScriptKind` inferred from `file_name` (such as
/// `.ts` versus `.tsx`), walks top-level `ImportDeclaration` and
/// `ExportDeclaration` statements, skips missing, unterminated, or malformed
/// string literals, and returns the AST-decoded `UTF-8` specifiers (with
/// `ECMA-262` escapes such as `\x..`, `\uXXXX`, and `\u{...}` decoded) in
/// source order.
#[must_use]
pub fn extract_relative_module_specifiers(source: &str, file_name: &str) -> Vec<String> {
    extract_module_imports(source, file_name).relative
}

/// A scanned `<T>` UI string call site from `.tsx` / `.ts` source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedUiString {
    /// UI namespace (from `ns="..."` / `namespace="..."`, else `default_namespace`).
    pub namespace: String,
    /// Deterministic GT-compatible message id (`norn_ir::widget_message_id`).
    pub content_hash: String,
    /// Trimmed source text inside `<T>...</T>`.
    pub text: String,
}

/// Extract paired JSX `<T>` messages in source order, including literal expression attributes.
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
    let raw = crate::checker::resolve::slice_text_static(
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
