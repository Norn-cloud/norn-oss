//! Static `TypeScript` relative module specifier extraction backed by `tsrs_parser`.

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

        let mut specifiers = Vec::new();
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
                specifiers.push(decoded.to_owned());
            }
        }
        specifiers
    }
}
