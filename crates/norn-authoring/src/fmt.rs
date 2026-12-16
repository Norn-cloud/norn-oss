use std::collections::BTreeMap;

use tsrs_ast::{ExternalModuleIndicatorOptions, Kind, Node, SourceFile, SourceFileParseOptions};
use tsrs_core::arena::Region;
use tsrs_core::{P, ensure_script_kind_from_file_name, tspath};
use tsrs_parser::parse_source_file_owned;
use tsrs_scanner::{get_scanner_for_source_file, get_token_pos_of_node};

use crate::compiler::types::{node_end, node_start, node_text_static};
use crate::{AuthoringError, normalize_virtual_path};

#[doc = " Canonical Norn TypeScript formatting settings matching `FORMAT_SETTINGS`"]
#[doc = " in `tools/norn-ts/src/fmt.ts`."]
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors TypeScript FormatCodeSettings boolean switches"
)]
pub struct FormatCodeSettings {
    #[doc = " Spaces per indentation level (2)."]
    pub indent_size: usize,
    #[doc = " Spaces per tab stop (2)."]
    pub tab_size: usize,
    #[doc = " Line ending character (`\"\\n\"`)."]
    pub new_line_character: String,
    #[doc = " Remove optional trailing statement semicolons."]
    pub remove_semicolons: bool,
    #[doc = " Trim trailing horizontal whitespace on lines."]
    pub trim_trailing_whitespace: bool,
    #[doc = " Insert a single space after comma delimiters."]
    pub insert_space_after_comma_delimiter: bool,
    #[doc = " Insert a single space before and after binary operators."]
    pub insert_space_before_and_after_binary_operators: bool,
    #[doc = " Insert a single space after keywords in control-flow statements."]
    pub insert_space_after_keywords_in_control_flow_statements: bool,
    #[doc = " Insert a single space after `{` and before `}` in non-empty single-line braces."]
    pub insert_space_after_opening_and_before_closing_nonempty_braces: bool,
}

#[doc = " Returns the canonical Norn TypeScript [`FormatCodeSettings`] matching"]
#[doc = " `FORMAT_SETTINGS` in `tools/norn-ts/src/fmt.ts`."]
#[must_use]
pub fn norn_format_settings() -> FormatCodeSettings {
    FormatCodeSettings {
        indent_size: 2,
        tab_size: 2,
        new_line_character: "\n".to_owned(),
        remove_semicolons: true,
        trim_trailing_whitespace: true,
        insert_space_after_comma_delimiter: true,
        insert_space_before_and_after_binary_operators: true,
        insert_space_after_keywords_in_control_flow_statements: true,
        insert_space_after_opening_and_before_closing_nonempty_braces: true,
    }
}

#[doc = " Validates all byte-offset edits against the original `UTF-8` `source`,"]
#[doc = " rejects any out-of-bounds, non-char-boundary, or overlapping ranges, and"]
#[doc = " applies the validated batch in a single forward pass."]
fn apply_byte_edits(
    source: &str,
    mut edits: Vec<(usize, usize, String)>,
) -> Result<String, AuthoringError> {
    let len = source.len();
    for &(start, end, _) in &edits {
        if start > end
            || end > len
            || !source.is_char_boundary(start)
            || !source.is_char_boundary(end)
        {
            return Err(AuthoringError::InvalidEditRange { start, end, len });
        }
    }

    edits.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));

    for pair in edits.windows(2) {
        if let [first, second] = pair
            && first.1 > second.0
        {
            return Err(AuthoringError::OverlappingEdits {
                first_start: first.0,
                first_end: first.1,
                second_start: second.0,
                second_end: second.1,
            });
        }
    }

    let mut out = String::with_capacity(len);
    let mut cursor = 0_usize;
    for (start, end, replacement) in edits {
        let Some(unchanged) = source.get(cursor..start) else {
            return Err(AuthoringError::InvalidEditRange {
                start: cursor,
                end: start,
                len,
            });
        };
        out.push_str(unchanged);
        out.push_str(&replacement);
        cursor = end;
    }
    let Some(tail) = source.get(cursor..) else {
        return Err(AuthoringError::InvalidEditRange {
            start: cursor,
            end: len,
            len,
        });
    };
    out.push_str(tail);
    Ok(out)
}

fn parse_for_format(file_name: &str, text: &str, region: &Region) -> P<SourceFile> {
    let _scope = region.enter();
    let path = tspath::to_path(file_name, "/", true);
    let opts = SourceFileParseOptions {
        file_name: file_name.to_owned(),
        path,
        external_module_indicator_options: ExternalModuleIndicatorOptions::default(),
    };
    let script_kind = ensure_script_kind_from_file_name(file_name);
    parse_source_file_owned(opts, text.to_owned(), script_kind)
}

fn contains_comment(slice: &str) -> bool {
    slice.contains("//") || slice.contains("/*")
}

fn leading_whitespace(line: &str) -> &str {
    let ws_len = line.len().saturating_sub(line.trim_start().len());
    line.get(..ws_len).unwrap_or("")
}

fn sort_named_imports_in_stmt(
    source_file: P<SourceFile>,
    stmt: P<Node>,
    source: &str,
) -> Option<String> {
    let import_decl = stmt.as_import_declaration();
    let clause = import_decl.import_clause?;
    let bindings = clause.as_import_clause().named_bindings?;
    if bindings.kind() != Kind::NamedImports {
        return None;
    }
    let elements = bindings.as_named_imports().elements().nodes();
    if elements.len() < 2 {
        return None;
    }
    let stmt_start = usize::try_from(node_start(source_file, stmt)).ok()?;
    let stmt_end = usize::try_from(node_end(stmt)).ok()?;
    let bindings_start = usize::try_from(node_start(source_file, bindings)).ok()?;
    let bindings_end = usize::try_from(node_end(bindings)).ok()?;
    let bindings_text = source.get(bindings_start..bindings_end)?;
    if contains_comment(bindings_text) {
        return None;
    }

    let mut items: Vec<(String, String, String)> = Vec::with_capacity(elements.len());
    for &elem in elements {
        let e_start = usize::try_from(node_start(source_file, elem)).ok()?;
        let e_end = usize::try_from(node_end(elem)).ok()?;
        let raw = source.get(e_start..e_end)?.trim().to_owned();
        let sort_key_raw = if elem.kind() == Kind::ImportSpecifier {
            let spec = elem.as_import_specifier();
            let key_node = spec.property_name().unwrap_or_else(|| spec.name());
            node_text_static(source_file, key_node).to_owned()
        } else {
            raw.clone()
        };
        let lower = sort_key_raw.to_ascii_lowercase();
        items.push((lower, sort_key_raw, raw));
    }
    let already_sorted = items.windows(2).all(|pair| {
        if let [first, second] = pair {
            (&first.0, &first.1, &first.2) <= (&second.0, &second.1, &second.2)
        } else {
            true
        }
    });
    if already_sorted {
        return None;
    }
    items.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));

    let is_multiline = bindings_text.contains('\n');
    let has_trailing_comma = bindings_text
        .trim_end_matches(|c: char| c.is_whitespace() || c == '}')
        .ends_with(',');

    let replacement_bindings = if is_multiline {
        let first_line_indent = bindings_text
            .lines()
            .nth(1)
            .map_or("  ", leading_whitespace);
        let close_indent = bindings_text.lines().last().map_or("", leading_whitespace);
        let mut buf = String::from("{\n");
        let last_idx = items.len().saturating_sub(1);
        for (idx, (_, _, raw)) in items.iter().enumerate() {
            buf.push_str(first_line_indent);
            buf.push_str(raw);
            if idx < last_idx || has_trailing_comma {
                buf.push(',');
            }
            buf.push('\n');
        }
        buf.push_str(close_indent);
        buf.push('}');
        buf
    } else {
        let joined = items
            .iter()
            .map(|(_, _, raw)| raw.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        format!("{{ {joined} }}")
    };

    let rel_start = bindings_start.checked_sub(stmt_start)?;
    let rel_end = bindings_end.checked_sub(stmt_start)?;
    let stmt_text = source.get(stmt_start..stmt_end)?;
    let mut updated = String::with_capacity(stmt_text.len());
    updated.push_str(stmt_text.get(..rel_start)?);
    updated.push_str(&replacement_bindings);
    updated.push_str(stmt_text.get(rel_end..)?);
    Some(updated)
}

struct ImportItem {
    start: usize,
    end: usize,
    specifier: String,
    specifier_lower: String,
    is_relative: bool,
    rendered: String,
    changed_inside: bool,
}

fn flush_import_group(group: &mut Vec<ImportItem>, edits: &mut Vec<(usize, usize, String)>) {
    if group.is_empty() {
        return;
    }
    if group.len() == 1 {
        if let Some(item) = group.pop()
            && item.changed_inside
        {
            edits.push((item.start, item.end, item.rendered));
        }
        return;
    }
    let (Some(first), Some(last)) = (group.first(), group.last()) else {
        group.clear();
        return;
    };
    let group_start = first.start;
    let group_end = last.end;
    let any_inner_change = group.iter().any(|item| item.changed_inside);
    let mut order: Vec<usize> = (0..group.len()).collect();
    order.sort_by(|&a, &b| {
        let Some((left, right)) = group.get(a).zip(group.get(b)) else {
            return a.cmp(&b);
        };
        (
            left.is_relative,
            left.specifier_lower.as_str(),
            left.specifier.as_str(),
            a,
        )
            .cmp(&(
                right.is_relative,
                right.specifier_lower.as_str(),
                right.specifier.as_str(),
                b,
            ))
    });
    let order_changed = order.iter().enumerate().any(|(idx, &orig)| idx != orig);
    if order_changed || any_inner_change {
        let mut replacement = String::new();
        for (idx, orig) in order.into_iter().enumerate() {
            if let Some(item) = group.get(orig) {
                if idx > 0 {
                    replacement.push('\n');
                }
                replacement.push_str(&item.rendered);
            }
        }
        edits.push((group_start, group_end, replacement));
    }
    group.clear();
}

#[doc = " Non-destructively sorts contiguous top-level import groups and named import"]
#[doc = " specifiers using `tsrs_parser` without ever removing unused imports"]
#[doc = " (`FMT-SEMANTIC-1`)."]
fn sort_imports_non_destructive(file_name: &str, text: &str) -> Result<String, AuthoringError> {
    let region = Region::new_scratch(64_usize.saturating_mul(1_024));
    let edits = {
        let source_file = parse_for_format(file_name, text, &region);
        let stmts = source_file.statements.nodes();

        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        let mut group: Vec<ImportItem> = Vec::new();

        for &stmt in stmts {
            if stmt.kind() != Kind::ImportDeclaration {
                flush_import_group(&mut group, &mut edits);
                continue;
            }
            let decl = stmt.as_import_declaration();
            if decl.import_clause.is_none() {
                flush_import_group(&mut group, &mut edits);
                continue;
            }
            let Ok(start) = usize::try_from(node_start(source_file, stmt)) else {
                flush_import_group(&mut group, &mut edits);
                continue;
            };
            let Ok(end) = usize::try_from(node_end(stmt)) else {
                flush_import_group(&mut group, &mut edits);
                continue;
            };
            let Some(stmt_slice) = text.get(start..end) else {
                flush_import_group(&mut group, &mut edits);
                continue;
            };

            if let Some(prev) = group.last() {
                let between = text.get(prev.end..start).unwrap_or("");
                let blank_line = between.bytes().filter(|&b| b == b'\n').count() > 1;
                if blank_line || contains_comment(between) || !between.contains('\n') {
                    flush_import_group(&mut group, &mut edits);
                }
            }

            let specifier = if decl.module_specifier.kind() == Kind::StringLiteral {
                decl.module_specifier.text().to_owned()
            } else {
                String::new()
            };
            let specifier_lower = specifier.to_ascii_lowercase();
            let is_relative = specifier.starts_with("./") || specifier.starts_with("../");
            let (rendered, changed_inside) =
                match sort_named_imports_in_stmt(source_file, stmt, text) {
                    Some(sorted_stmt) => (sorted_stmt, true),
                    None => (stmt_slice.to_owned(), false),
                };

            group.push(ImportItem {
                start,
                end,
                specifier,
                specifier_lower,
                is_relative,
                rendered,
                changed_inside,
            });
        }
        flush_import_group(&mut group, &mut edits);
        edits
    };

    if edits.is_empty() {
        return Ok(text.to_owned());
    }
    apply_byte_edits(text, edits)
}

fn is_horizontal_ws(slice: &str) -> bool {
    slice.bytes().all(|b| b == b' ' || b == b'\t')
}

fn insert_spacing_edit(
    edits: &mut BTreeMap<(usize, usize), String>,
    source: &str,
    start: usize,
    end: usize,
    want: &str,
) {
    if start > end || end > source.len() {
        return;
    }
    let Some(gap) = source.get(start..end) else {
        return;
    };
    if !is_horizontal_ws(gap) || gap == want {
        return;
    }
    for &(e_start, e_end) in edits.keys() {
        if !(end <= e_start || start >= e_end) {
            return;
        }
    }
    edits.insert((start, end), want.to_owned());
}

fn find_first_token_in_range(
    source_file: P<SourceFile>,
    from: u32,
    to: u32,
    target: Kind,
) -> Option<(usize, usize)> {
    let mut scanner = get_scanner_for_source_file(source_file, from);
    loop {
        let kind = scanner.scan();
        let tok_start = scanner.token_start();
        let tok_end = scanner.token_end();
        if kind == Kind::EndOfFile || tok_start >= to {
            return None;
        }
        if kind == target {
            return Some((
                usize::try_from(tok_start).ok()?,
                usize::try_from(tok_end).ok()?,
            ));
        }
    }
}

fn next_token_after(source_file: P<SourceFile>, pos: u32) -> (Kind, bool) {
    let mut scanner = get_scanner_for_source_file(source_file, pos);
    let kind = scanner.scan();
    let has_line_break = scanner.has_preceding_line_break();
    (kind, has_line_break)
}

fn is_asi_hazard_token(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::OpenParenToken
            | Kind::OpenBracketToken
            | Kind::NoSubstitutionTemplateLiteral
            | Kind::TemplateHead
            | Kind::PlusToken
            | Kind::MinusToken
            | Kind::PlusPlusToken
            | Kind::MinusMinusToken
            | Kind::SlashToken
            | Kind::SlashEqualsToken
            | Kind::RegularExpressionLiteral
    )
}

fn should_strip_semicolon(source_file: P<SourceFile>, text: &str, node: P<Node>) -> Option<usize> {
    let end = usize::try_from(node_end(node)).ok()?;
    let semi_pos = end.checked_sub(1)?;
    if text.as_bytes().get(semi_pos) != Some(&b';') {
        return None;
    }
    let (next_kind, has_line_break) = next_token_after(source_file, node_end(node));
    if next_kind == Kind::EndOfFile {
        return Some(semi_pos);
    }
    if !has_line_break && next_kind != Kind::CloseBraceToken {
        return None;
    }
    if is_asi_hazard_token(next_kind) {
        return None;
    }
    Some(semi_pos)
}

fn format_list_commas(
    source_file: P<SourceFile>,
    text: &str,
    nodes: &[P<Node>],
    edits: &mut BTreeMap<(usize, usize), String>,
) {
    for pair in nodes.windows(2) {
        let [first, second] = pair else {
            continue;
        };
        let left_end = node_end(*first);
        let right_start = node_start(source_file, *second);
        if let Some((comma_start, comma_end)) =
            find_first_token_in_range(source_file, left_end, right_start, Kind::CommaToken)
        {
            if let Ok(left_end_usize) = usize::try_from(left_end) {
                insert_spacing_edit(edits, text, left_end_usize, comma_start, "");
            }
            if let Ok(right_start_usize) = usize::try_from(right_start) {
                insert_spacing_edit(edits, text, comma_end, right_start_usize, " ");
            }
        }
    }
}

fn format_single_line_braces(
    source_file: P<SourceFile>,
    text: &str,
    node: P<Node>,
    is_empty: bool,
    edits: &mut BTreeMap<(usize, usize), String>,
) {
    let Ok(start) = usize::try_from(node_start(source_file, node)) else {
        return;
    };
    let Ok(end) = usize::try_from(node_end(node)) else {
        return;
    };
    let Some(slice) = text.get(start..end) else {
        return;
    };
    if slice.contains('\n') || !slice.starts_with('{') || !slice.ends_with('}') {
        return;
    }
    let inner_start = start.saturating_add(1);
    let inner_end = end.saturating_sub(1);
    if is_empty {
        insert_spacing_edit(edits, text, inner_start, inner_end, "");
        return;
    }
    let Some(inner) = text.get(inner_start..inner_end) else {
        return;
    };
    let lead_ws = inner
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let trail_ws = inner
        .bytes()
        .rev()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    insert_spacing_edit(
        edits,
        text,
        inner_start,
        inner_start.saturating_add(lead_ws),
        " ",
    );
    insert_spacing_edit(
        edits,
        text,
        inner_end.saturating_sub(trail_ws),
        inner_end,
        " ",
    );
}

type EditMap = BTreeMap<(usize, usize), String>;
type SpanList = Vec<(usize, usize)>;

fn format_decl_node_edits(
    source_file: P<SourceFile>,
    text: &str,
    node: P<Node>,
    edits: &mut EditMap,
) {
    let kind = node.kind();
    if kind == Kind::VariableDeclaration {
        let decl = node.as_variable_declaration();
        if let Some(ty) = decl.type_() {
            let after_name = node_end(decl.name);
            let ty_start = node_start(source_file, ty);
            if let Some((colon_start, colon_end)) =
                find_first_token_in_range(source_file, after_name, ty_start, Kind::ColonToken)
            {
                if let Ok(an) = usize::try_from(after_name) {
                    insert_spacing_edit(edits, text, an, colon_start, "");
                }
                if let Ok(ts) = usize::try_from(ty_start) {
                    insert_spacing_edit(edits, text, colon_end, ts, " ");
                }
            }
        }
        if let Some(init) = decl.initializer() {
            let before_eq = decl.type_().map_or_else(|| node_end(decl.name), node_end);
            let init_start = node_start(source_file, init);
            if let Some((eq_start, eq_end)) =
                find_first_token_in_range(source_file, before_eq, init_start, Kind::EqualsToken)
            {
                if let Ok(be) = usize::try_from(before_eq) {
                    insert_spacing_edit(edits, text, be, eq_start, " ");
                }
                if let Ok(is) = usize::try_from(init_start) {
                    insert_spacing_edit(edits, text, eq_end, is, " ");
                }
            }
        }
    } else if kind == Kind::TypeAliasDeclaration {
        let decl = node.as_type_alias_declaration();
        let before_eq = node_end(decl.name());
        if let Some(ty) = decl.type_() {
            let ty_start = node_start(source_file, ty);
            if let Some((eq_start, eq_end)) =
                find_first_token_in_range(source_file, before_eq, ty_start, Kind::EqualsToken)
            {
                if let Some(prev_non_ws) = text
                    .get(..eq_start)
                    .map(|s| s.trim_end_matches([' ', '\t']).len())
                {
                    insert_spacing_edit(edits, text, prev_non_ws, eq_start, " ");
                }
                if let Ok(ts) = usize::try_from(ty_start) {
                    insert_spacing_edit(edits, text, eq_end, ts, " ");
                }
            }
        }
    }
}

fn format_control_flow_keyword(
    source_file: P<SourceFile>,
    text: &str,
    node: P<Node>,
    edits: &mut EditMap,
) {
    let start_pos = get_token_pos_of_node(node, source_file, false);
    let mut scanner = get_scanner_for_source_file(source_file, start_pos);
    let kw = scanner.scan();
    let kw_end = scanner.token_end();
    if kw != Kind::EndOfFile {
        let next = scanner.scan();
        if next == Kind::OpenParenToken
            && let (Ok(ke), Ok(ps)) = (
                usize::try_from(kw_end),
                usize::try_from(scanner.token_start()),
            )
        {
            insert_spacing_edit(edits, text, ke, ps, " ");
        }
    }
}

fn collect_node_format_edits(
    source_file: P<SourceFile>,
    text: &str,
    node: P<Node>,
    edits: &mut EditMap,
) {
    let kind = node.kind();

    if matches!(
        kind,
        Kind::ImportDeclaration
            | Kind::ExportDeclaration
            | Kind::ExportAssignment
            | Kind::VariableStatement
            | Kind::ExpressionStatement
            | Kind::ReturnStatement
            | Kind::ThrowStatement
            | Kind::BreakStatement
            | Kind::ContinueStatement
            | Kind::DebuggerStatement
            | Kind::TypeAliasDeclaration
    ) && let Some(semi_pos) = should_strip_semicolon(source_file, text, node)
    {
        edits.insert((semi_pos, semi_pos.saturating_add(1)), String::new());
    }

    if kind == Kind::BinaryExpression {
        let bin = node.as_binary_expression();
        let op = bin.operator_token;
        if op.kind() != Kind::CommaToken
            && let (Ok(le), Ok(os), Ok(oe), Ok(rs)) = (
                usize::try_from(node_end(bin.left())),
                usize::try_from(node_start(source_file, op)),
                usize::try_from(node_end(op)),
                usize::try_from(node_start(source_file, bin.right())),
            )
        {
            insert_spacing_edit(edits, text, le, os, " ");
            insert_spacing_edit(edits, text, oe, rs, " ");
        }
    } else if matches!(kind, Kind::VariableDeclaration | Kind::TypeAliasDeclaration) {
        format_decl_node_edits(source_file, text, node, edits);
    } else if kind == Kind::PropertyAssignment {
        let prop = node.as_property_assignment();
        let name_end = node_end(prop.name());
        let init_start = node_start(source_file, prop.initializer());
        if let Some((colon_start, colon_end)) =
            find_first_token_in_range(source_file, name_end, init_start, Kind::ColonToken)
        {
            if let Ok(ne) = usize::try_from(name_end) {
                insert_spacing_edit(edits, text, ne, colon_start, "");
            }
            if let Ok(is) = usize::try_from(init_start) {
                insert_spacing_edit(edits, text, colon_end, is, " ");
            }
        }
    } else if kind == Kind::ArrowFunction {
        let arrow = node.as_arrow_function();
        if let Some(tok) = arrow.equals_greater_than_token()
            && let (Ok(ts), Ok(te)) = (
                usize::try_from(node_start(source_file, tok)),
                usize::try_from(node_end(tok)),
            )
        {
            if let Some(prev_non_ws) = text
                .get(..ts)
                .map(|s| s.trim_end_matches([' ', '\t']).len())
            {
                insert_spacing_edit(edits, text, prev_non_ws, ts, " ");
            }
            if let Some(next_ws) = text
                .get(te..)
                .map(|s| s.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
            {
                insert_spacing_edit(edits, text, te, te.saturating_add(next_ws), " ");
            }
        }
    } else if kind == Kind::ObjectLiteralExpression {
        let obj = node.as_object_literal_expression();
        let props = obj.properties().nodes();
        format_list_commas(source_file, text, props, edits);
        format_single_line_braces(source_file, text, node, props.is_empty(), edits);
    } else if kind == Kind::TypeLiteral {
        let lit = node.as_type_literal_node();
        let members = lit.members().nodes();
        format_single_line_braces(source_file, text, node, members.is_empty(), edits);
    } else if kind == Kind::NamedImports {
        let imports = node.as_named_imports();
        let elems = imports.elements().nodes();
        format_list_commas(source_file, text, elems, edits);
        format_single_line_braces(source_file, text, node, elems.is_empty(), edits);
    } else if matches!(
        kind,
        Kind::IfStatement
            | Kind::WhileStatement
            | Kind::ForStatement
            | Kind::ForInStatement
            | Kind::ForOfStatement
            | Kind::SwitchStatement
            | Kind::CatchClause
    ) {
        format_control_flow_keyword(source_file, text, node, edits);
    }
}

fn collect_ast_format_edits(source_file: P<SourceFile>, text: &str) -> (EditMap, SpanList) {
    let mut edits: BTreeMap<(usize, usize), String> = BTreeMap::new();
    let mut protected_spans: Vec<(usize, usize)> = Vec::new();

    let mut stack: Vec<P<Node>> = source_file.statements.nodes().to_vec();
    while let Some(node) = stack.pop() {
        let kind = node.kind();

        if matches!(
            kind,
            Kind::StringLiteral
                | Kind::NoSubstitutionTemplateLiteral
                | Kind::TemplateHead
                | Kind::TemplateMiddle
                | Kind::TemplateTail
                | Kind::RegularExpressionLiteral
                | Kind::JsxText
        ) {
            if let (Ok(s), Ok(e)) = (
                usize::try_from(node_start(source_file, node)),
                usize::try_from(node_end(node)),
            ) {
                protected_spans.push((s, e));
            }
            continue;
        }

        collect_node_format_edits(source_file, text, node, &mut edits);

        node.for_each_child(&mut |child| {
            stack.push(child);
            false
        });
    }

    (edits, protected_spans)
}

fn normalize_whitespace_lines(text: &str, protected_spans: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut offset = 0_usize;
    let is_protected = |pos: usize| {
        protected_spans
            .iter()
            .any(|&(start, end)| pos >= start && pos < end)
    };
    for line in text.split('\n') {
        if offset > 0 {
            out.push('\n');
        }
        let line_start = offset;
        let line_end = offset.saturating_add(line.len());
        if is_protected(line_start) {
            out.push_str(line);
        } else {
            let trimmed = if line_end > line_start && is_protected(line_end.saturating_sub(1)) {
                line
            } else {
                line.trim_end_matches([' ', '\t'])
            };
            let leading_tabs = trimmed.bytes().take_while(|&b| b == b'\t').count();
            if leading_tabs > 0 {
                for _ in 0..leading_tabs {
                    out.push_str("  ");
                }
                if let Some(rest) = trimmed.get(leading_tabs..) {
                    out.push_str(rest);
                }
            } else {
                out.push_str(trimmed);
            }
        }
        offset = line_end.saturating_add(1);
    }
    out
}

fn format_document_pass(file_name: &str, text: &str) -> Result<String, AuthoringError> {
    let region = Region::new_scratch(64_usize.saturating_mul(1_024));
    let (edits, protected_spans) = {
        let source_file = parse_for_format(file_name, text, &region);
        collect_ast_format_edits(source_file, text)
    };

    let after_ast = if edits.is_empty() {
        text.to_owned()
    } else {
        let vec_edits: Vec<(usize, usize, String)> = edits
            .into_iter()
            .map(|((start, end), replacement)| (start, end, replacement))
            .collect();
        apply_byte_edits(text, vec_edits)?
    };

    if after_ast == text {
        Ok(normalize_whitespace_lines(&after_ast, &protected_spans))
    } else {
        Ok(after_ast)
    }
}

const MAX_FORMAT_PASSES: usize = 4;

fn normalize_lf_and_trailing_newline(text: &str) -> String {
    let lf = text.replace("\r\n", "\n");
    let trimmed = lf.trim_end_matches('\n');
    let mut out = String::with_capacity(trimmed.len().saturating_add(1));
    out.push_str(trimmed);
    out.push('\n');
    out
}

fn converge_format_passes<F>(
    initial: String,
    max_passes: usize,
    mut step: F,
) -> Result<String, AuthoringError>
where
    F: FnMut(&str) -> Result<String, AuthoringError>,
{
    let mut current = initial;
    for _ in 0..max_passes {
        let formatted = step(&current)?;
        let next = normalize_lf_and_trailing_newline(&formatted);
        if next == current {
            return Ok(current);
        }
        current = next;
    }
    Err(AuthoringError::FormatFailed(format!(
        "formatter did not reach a fixed point within {max_passes} passes"
    )))
}

#[doc = " Formats a Norn TypeScript source file in memory without executing code."]
#[doc = ""]
#[doc = " Upholds `FMT-SEMANTIC-1`:"]
#[doc = " - Never executes authored source."]
#[doc = " - Non-destructively sorts imports using `tsrs_parser` without removing"]
#[doc = "   unused imports."]
#[doc = " - Applies canonical Norn formatting settings (2-space indent, semicolons"]
#[doc = "   removed, brace and operator spacing)."]
#[doc = " - Normalizes `CRLF` to `LF` and emits a single trailing newline."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`AuthoringError::InvalidPath`] if `file_name` is not a valid"]
#[doc = " virtual path, or [`AuthoringError::FormatFailed`] /"]
#[doc = " [`AuthoringError::InvalidEditRange`] if formatting fails or fails to reach"]
#[doc = " a fixed point."]
pub fn format_source(file_name: &str, text: &str) -> Result<String, AuthoringError> {
    let normalized_file = normalize_virtual_path(file_name)?;
    let normalized_input = normalize_lf_and_trailing_newline(text);
    let sorted = sort_imports_non_destructive(&normalized_file, &normalized_input)?;
    let initial = normalize_lf_and_trailing_newline(&sorted);

    converge_format_passes(initial, MAX_FORMAT_PASSES, |source| {
        format_document_pass(&normalized_file, source)
    })
}
