use std::ffi::OsStr;
use std::path::Path;

use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind, strip_shebang};
use syn::visit::Visit;

use crate::ci::cache::Summaries;
use crate::workspace_policy::{FileEntry, Findings, read};
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "source-comments";

fn lexical_comments(text: &str) -> Vec<usize> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let body = text
        .get(strip_shebang(text).unwrap_or_default()..)
        .unwrap_or(text);
    let mut cursor = Cursor::new(body, FrontmatterAllowed::Yes);
    let mut previous = text;
    let mut line = 1usize;
    let mut hits = Vec::new();
    loop {
        let remaining = cursor.as_str();
        let kind = cursor.advance_token().kind;
        if kind == TokenKind::Eof {
            return hits;
        }
        if !matches!(
            kind,
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            continue;
        }
        let consumed = previous.len().saturating_sub(remaining.len());
        if let Some(prefix) = previous.get(..consumed) {
            line = line.saturating_add(prefix.matches('\n').count());
        }
        hits.push(line);
        previous = remaining;
    }
}

fn binding(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("wasm_bindgen")
            || attr
                .path()
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .eq(["utoipa", "path"])
        {
            return true;
        }
        attr.path().is_ident("derive")
            && attr
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|paths| {
                    paths.iter().any(|path| {
                        path.segments.last().is_some_and(|s| {
                            matches!(
                                s.ident.to_string().as_str(),
                                "Args"
                                    | "Parser"
                                    | "Subcommand"
                                    | "ValueEnum"
                                    | "JsonSchema"
                                    | "ToSchema"
                                    | "IntoParams"
                                    | "ToResponse"
                                    | "IntoResponses"
                                    | "OpenApi"
                            )
                        })
                    })
                })
    })
}

fn executable(value: &syn::Expr) -> bool {
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(lit),
        ..
    }) = value
    else {
        return false;
    };
    let text = lit.value();
    let Some((fence, rest)) = text.split_once('\n') else {
        return false;
    };
    let compile_fail = fence
        .strip_prefix("```compile_fail,E")
        .is_some_and(|code| code.len() == 4 && code.bytes().all(|b| b.is_ascii_digit()));
    if !matches!(fence, "```" | "```rust" | "```compile_fail") && !compile_fail {
        return false;
    }
    let Some(code) = rest.strip_suffix("\n```") else {
        return false;
    };
    let src = code
        .lines()
        .map(|line| line.strip_prefix("# ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    lexical_comments(&src).is_empty()
        && syn::parse_str::<syn::Block>(&format!("{{\n{src}\n}}"))
            .is_ok_and(|block| !block.stmts.is_empty())
}

fn derived(attr: &syn::Attribute, value: &syn::Expr, lines: &[&str], member: bool) -> bool {
    if let syn::Expr::Macro(expr) = value {
        return matches!(attr.style, syn::AttrStyle::Inner(_))
            && expr.mac.path.is_ident("module_path")
            && expr.mac.tokens.is_empty();
    }
    let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(lit),
        ..
    }) = value
    else {
        return false;
    };
    let Some([line, rest @ ..]) = lines.get(attr.bracket_token.span.close().end().line..) else {
        return false;
    };
    let first = line.trim();
    let mut signature = first.to_owned();
    if first.starts_with("pub ") || member {
        if first.ends_with('(') && first.contains("fn ") {
            for part in rest {
                signature.push(' ');
                signature.push_str(part.trim());
                if part.contains('{') || (member && part.ends_with(';')) {
                    break;
                }
            }
        }
    } else if !first.ends_with(',') || !first.starts_with(char::is_uppercase) {
        return false;
    }
    let signature = signature.replace("( ", "(").replace(", )", ")");
    let signature = signature.trim_end_matches(['{', ',', ';', ' ']);
    let signature = signature
        .split_once(" = ")
        .map_or(signature, |(decl, _)| decl);
    let mut doc = format!("`{signature}`");
    if let Some((_, result)) = signature.rsplit_once(" -> ")
        && (result.starts_with("Result<") || result.starts_with("std::io::Result<"))
    {
        doc.push_str("\n\n# Errors\n\n`");
        doc.push_str(result);
        doc.push('`');
    }
    lit.value() == doc
}

struct Documentation<'a>(
    &'a mut Vec<usize>,
    Vec<&'a str>,
    std::collections::BTreeSet<usize>,
);

impl<'ast> Visit<'ast> for Documentation<'_> {
    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if !binding(&item.attrs) {
            syn::visit::visit_item_struct(self, item);
        }
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        if !binding(&item.attrs) {
            if matches!(item.vis, syn::Visibility::Public(_)) {
                for variant in &item.variants {
                    self.2.insert(variant.ident.span().start().line);
                    for field in &variant.fields {
                        if let Some(name) = &field.ident {
                            self.2.insert(name.span().start().line);
                        }
                    }
                }
            }
            syn::visit::visit_item_enum(self, item);
        }
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if matches!(item.vis, syn::Visibility::Public(_)) {
            for member in &item.items {
                if let syn::TraitItem::Fn(method) = member {
                    self.2.insert(method.sig.fn_token.span.start().line);
                }
            }
        }
        syn::visit::visit_item_trait(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if binding(&item.attrs) {
            self.visit_block(&item.block);
        } else {
            syn::visit::visit_item_fn(self, item);
        }
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if let syn::Meta::NameValue(meta) = &attr.meta
            && meta.path.is_ident("doc")
            && !executable(&meta.value)
            && !derived(
                attr,
                &meta.value,
                &self.1,
                self.2
                    .contains(&attr.bracket_token.span.close().end().line.saturating_add(1)),
            )
        {
            let [pound] = attr.pound_token.spans;
            self.0.push(pound.start().line);
        }
    }
}

pub(crate) fn scan(text: &str, syntax: &syn::File) -> Vec<usize> {
    let mut hits = lexical_comments(text);
    if text.contains("doc") {
        Documentation(
            &mut hits,
            text.lines().collect(),
            std::collections::BTreeSet::new(),
        )
        .visit_file(syntax);
        hits.sort_unstable();
        hits.dedup();
    }
    hits
}

fn is_dockerfile(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.split('.').next() == Some("Dockerfile"))
}

fn docker_comments(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            line.trim_start()
                .starts_with('#')
                .then_some(idx.saturating_add(1))
        })
        .collect()
}

fn scan_double_quoted(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut pos = start.saturating_add(1);
    let mut newlines = 0usize;
    while let Some(&byte) = bytes.get(pos) {
        if byte == b'"' {
            return Some((pos.saturating_add(1), newlines));
        }
        if byte == b'\\' {
            let next = bytes.get(pos.saturating_add(1))?;
            if *next == b'\n' {
                return None;
            }
            pos = pos.saturating_add(2);
            continue;
        }
        if byte == b'\n' {
            newlines = newlines.saturating_add(1);
        }
        pos = pos.saturating_add(1);
    }
    None
}

fn skip_block_comment(
    bytes: &[u8],
    mut pos: usize,
    mut line: usize,
    block_pat: &[u8],
    end_pat: &[u8],
) -> Result<(usize, usize), &'static str> {
    let mut depth = 1usize;
    while depth > 0 {
        let Some(&byte) = bytes.get(pos) else {
            return Err("unclosed block comment");
        };
        if bytes
            .get(pos..)
            .is_some_and(|rest| rest.starts_with(block_pat))
        {
            depth = depth.saturating_add(1);
            pos = pos.saturating_add(block_pat.len());
        } else if bytes
            .get(pos..)
            .is_some_and(|rest| rest.starts_with(end_pat))
        {
            depth = depth.saturating_sub(1);
            pos = pos.saturating_add(end_pat.len());
        } else {
            if byte == b'\n' {
                line = line.saturating_add(1);
            }
            pos = pos.saturating_add(1);
        }
    }
    Ok((pos, line))
}

fn model_comments(text: &str, lean: bool) -> Result<Vec<usize>, &'static str> {
    let (line_pat, block_pat, end_pat): (&[u8], &[u8], &[u8]) = if lean {
        (b"--", b"/-", b"-/")
    } else {
        (b"//", b"/*", b"*/")
    };
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut line = 1usize;
    let mut hits = Vec::new();
    while let Some(&byte) = bytes.get(pos) {
        if byte == b'"'
            && let Some((next_pos, newlines)) = scan_double_quoted(bytes, pos)
        {
            pos = next_pos;
            line = line.saturating_add(newlines);
            continue;
        }
        if bytes
            .get(pos..)
            .is_some_and(|rest| rest.starts_with(line_pat))
        {
            hits.push(line);
            pos = pos.saturating_add(line_pat.len());
            while let Some(&ch) = bytes.get(pos) {
                if ch == b'\n' {
                    break;
                }
                pos = pos.saturating_add(1);
            }
            continue;
        }
        if bytes
            .get(pos..)
            .is_some_and(|rest| rest.starts_with(block_pat))
        {
            hits.push(line);
            let after = pos.saturating_add(block_pat.len());
            (pos, line) = skip_block_comment(bytes, after, line, block_pat, end_pat)?;
            continue;
        }
        if byte == b'\n' {
            line = line.saturating_add(1);
        }
        pos = pos.saturating_add(1);
    }
    Ok(hits)
}

fn is_rivet_rust(path: &Path) -> bool {
    path.starts_with("crates/norn-cell-rivet")
}

fn is_rivet_root(path: &Path) -> bool {
    let file_is_root = path
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| matches!(name, "lib.rs" | "build.rs"));
    let parent_is_root = path
        .parent()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .is_some_and(|name| matches!(name, "tests" | "bin"));
    file_is_root || parent_is_root
}

fn is_word_char(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

fn is_rivet_enum_variant(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("    ") else {
        return false;
    };
    if !rest
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_uppercase())
    {
        return false;
    }
    let tail = rest.trim_start_matches(is_word_char);
    if matches!(tail, "," | " {") {
        return true;
    }
    tail.strip_prefix('(')
        .and_then(|inner| inner.strip_suffix("),"))
        .is_some_and(|inner| !inner.is_empty() && inner.chars().all(is_word_char))
}

fn is_rivet_enum_field(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("        ") else {
        return false;
    };
    let Some((field, ty)) = rest.split_once(": ") else {
        return false;
    };
    !field.is_empty()
        && field.chars().all(is_word_char)
        && ty.strip_suffix(',').is_some_and(|inner| !inner.is_empty())
}

fn is_rivet_trait_method(line: &str) -> bool {
    line.starts_with("    fn ") || line.starts_with("    async fn ")
}

fn format_rivet_doc_attr(
    line: &str,
    decl: &str,
    rest: &[&str],
    method: bool,
) -> Result<String, String> {
    let mut full = decl.to_owned();
    if full.ends_with('(') && full.contains("fn ") {
        for part in rest {
            full.push(' ');
            full.push_str(part.trim());
            if part.contains('{') || (method && part.ends_with(';')) {
                break;
            }
        }
    }
    let trimmed = full.trim_end_matches(['{', ',', ';', ' ']);
    let base = trimmed.split_once(" = ").map_or(trimmed, |(left, _)| left);
    let clean = base.replace("( ", "(").replace(", )", ")");
    let mut doc = format!("`{clean}`");
    if let Some((_, result)) = clean.rsplit_once(" -> ")
        && (result.starts_with("Result<") || result.starts_with("std::io::Result<"))
    {
        doc.push_str("\n\n# Errors\n\n`");
        doc.push_str(result);
        doc.push('`');
    }
    let escaped =
        serde_json::to_string(&doc).map_err(|err| format!("serialize rivet doc: {err}"))?;
    let indent_len = line.len().saturating_sub(line.trim_start().len());
    let indent = line.get(..indent_len).unwrap_or_default();
    Ok(format!("{indent}#[doc = {escaped}]"))
}

fn expected_rivet_docs(rel: &Path, text: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut output = Vec::new();
    let mut start = 0usize;
    if is_rivet_root(rel) {
        output.push(String::from("#![doc = module_path!()]"));
        if lines.get(start) == Some(&"#![doc = module_path!()]") {
            start = start.saturating_add(1);
            if lines.get(start) == Some(&"") {
                start = start.saturating_add(1);
            }
        }
        if !lines.get(start).is_some_and(|line| line.starts_with("#![")) {
            output.push(String::new());
        }
    }
    let body = lines.get(start..).unwrap_or_default();
    let mut in_enum = false;
    let mut in_trait = false;
    for (idx, line) in body.iter().enumerate() {
        let decl = line.trim();
        if line.starts_with("pub enum ") {
            in_enum = true;
        } else if line.starts_with("pub trait ") {
            in_trait = true;
        } else if *line == "}" {
            in_enum = false;
            in_trait = false;
        }
        if decl.starts_with("#[doc = \"`") && decl.ends_with("`\"]") {
            continue;
        }
        let variant = in_enum && is_rivet_enum_variant(line);
        let field = in_enum && is_rivet_enum_field(line);
        let method = in_trait && is_rivet_trait_method(line);
        if line.starts_with("pub ") || line.starts_with("    pub ") || variant || field || method {
            let rest = body.get(idx.saturating_add(1)..).unwrap_or_default();
            output.push(format_rivet_doc_attr(line, decl, rest, method)?);
        }
        output.push((*line).to_owned());
    }
    let mut rendered = output.join("\n");
    rendered.push('\n');
    Ok(rendered)
}

fn rivet_doc_mismatch(rel: &Path, text: &str) -> Result<Option<(usize, String)>, String> {
    let expected = expected_rivet_docs(rel, text)?;
    if text == expected {
        return Ok(None);
    }
    let mut actual_lines = text.lines();
    let mut expected_lines = expected.lines();
    let mut line_no = 1usize;
    loop {
        match (actual_lines.next(), expected_lines.next()) {
            (Some(a), Some(e)) if a == e => {
                line_no = line_no.saturating_add(1);
            }
            (_, Some(e)) => return Ok(Some((line_no, e.to_owned()))),
            (Some(_), None) => return Ok(Some((line_no, String::from("end of file")))),
            (None, None) => {
                return Ok(Some((
                    line_no.saturating_sub(1).max(1),
                    String::from("trailing newline"),
                )));
            }
        }
    }
}

fn read_regular_file(root: &Path, rel: &str) -> Result<Option<String>, String> {
    let path = root.join(rel);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => read(&path).map(Some),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{rel}: {err}")),
    }
}

fn check_rust_file(
    root: &Path,
    file: &FileEntry,
    summaries: &Summaries,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let rel = Path::new(&file.path);
    let mut loaded: Option<String> = None;
    let uncached;
    let lines = if let Some(summary) = summaries.get(rel) {
        &summary.facts.comments
    } else {
        let Some(text) = read_regular_file(root, &file.path)? else {
            return Ok(());
        };
        uncached = if text.contains("doc") && text.contains('#') {
            let syntax = syn::parse_file(&text).map_err(|e| format!("{}: {e}", file.path))?;
            scan(&text, &syntax)
        } else {
            lexical_comments(&text)
        };
        loaded = Some(text);
        &uncached
    };
    for line in lines {
        findings.push(violation(
            "source-comment",
            format!(
                "{}:{line}: remove narration or encode the constraint in code",
                file.path
            ),
        ));
    }
    if is_rivet_rust(rel) {
        let text = if let Some(text) = loaded {
            text
        } else {
            let Some(text) = read_regular_file(root, &file.path)? else {
                return Ok(());
            };
            text
        };
        if let Some((line, expected_line)) = rivet_doc_mismatch(rel, &text)? {
            findings.push(violation(
                "rivet-doc",
                format!(
                    "{}:{line}: missing or stale derived API doc attribute (expected `{expected_line}`)",
                    file.path
                ),
            ));
        }
    }
    Ok(())
}

pub(crate) fn check(root: &Path, files: &[FileEntry], summaries: &Summaries) -> Findings {
    let mut findings = Vec::new();
    for file in files {
        let rel = Path::new(&file.path);
        let ext = rel.extension().and_then(OsStr::to_str);
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("rs")) {
            check_rust_file(root, file, summaries, &mut findings)?;
            continue;
        }
        let lines = if is_dockerfile(rel) {
            let Some(text) = read_regular_file(root, &file.path)? else {
                continue;
            };
            docker_comments(&text)
        } else if ext.is_some_and(|e| {
            e.eq_ignore_ascii_case("qnt")
                || e.eq_ignore_ascii_case("spock")
                || e.eq_ignore_ascii_case("lean")
        }) {
            let Some(text) = read_regular_file(root, &file.path)? else {
                continue;
            };
            let is_lean = ext.is_some_and(|e| e.eq_ignore_ascii_case("lean"));
            model_comments(&text, is_lean).map_err(|err| format!("{}: {err}", file.path))?
        } else {
            continue;
        };
        for line in lines {
            findings.push(violation(
                "source-comment",
                format!(
                    "{}:{line}: remove narration or encode the constraint in code",
                    file.path
                ),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        docker_comments, expected_rivet_docs, is_dockerfile, lexical_comments, model_comments,
        rivet_doc_mismatch, scan,
    };

    #[test]
    fn rejects_comments_but_accepts_literals() {
        let source = concat!(
            "\u{feff}#!/usr/bin/env rust-script\n",
            "//! Module\n/// Item\n/** Item */\n",
            "fn f<'a>(s: &'a str) { let _ = (r#\"//\"#, \"/*\", b'/'); } // trailing\n",
            "/* outer\n /* inner */ */\n",
            "//// banner\n/***/\n// norn-guard: allow-float\n",
            "const S: &str = \"/// example\";\nstruct Foo;\n/*! inner */\n",
        );
        assert_eq!(lexical_comments(source), [2, 3, 4, 5, 6, 8, 9, 10, 13]);
    }

    #[test]
    fn dockerfile_comments_report_each_hash_line() {
        assert!(is_dockerfile(Path::new("Dockerfile")));
        assert!(is_dockerfile(Path::new("ops/Dockerfile.prod")));
        assert!(!is_dockerfile(Path::new("ops/app.Dockerfile")));
        let text = "# header\nFROM scratch\n  # indented\nRUN echo '# ok'\n";
        assert_eq!(docker_comments(text), [1, 3]);
    }

    #[test]
    fn model_comments_handle_lean_quint_spock_strings_and_unclosed_blocks() {
        let lean = "def a := \"-- not a comment\"\ndef b := 1 -- line\n/- outer\n /- inner -/\n-/\ndef c := \"/- ok -/\"\n";
        assert_eq!(model_comments(lean, true), Ok(vec![2, 3]));
        assert_eq!(
            model_comments("/- unclosed", true),
            Err("unclosed block comment")
        );

        let qnt = "val a = \"// not a comment\"\nval b = 1 // line\n/* outer\n /* inner */\n*/\nval c = \"/* ok */\"\n";
        assert_eq!(model_comments(qnt, false), Ok(vec![2, 3]));
        assert_eq!(
            model_comments("/* unclosed", false),
            Err("unclosed block comment")
        );
    }

    #[test]
    fn rivet_docs_accepts_valid_and_rejects_missing_stale_and_errors() -> Result<(), String> {
        let root_path = Path::new("crates/norn-cell-rivet/src/lib.rs");
        let valid_root = concat!(
            "#![doc = module_path!()]\n\n",
            "#[doc = \"`pub mod api`\"]\n",
            "pub mod api;\n",
        );
        assert_eq!(rivet_doc_mismatch(root_path, valid_root)?, None);

        let missing_root = "#[doc = \"`pub mod api`\"]\npub mod api;\n";
        assert_eq!(
            rivet_doc_mismatch(root_path, missing_root)?,
            Some((1, String::from("#![doc = module_path!()]")))
        );

        let mod_path = Path::new("crates/norn-cell-rivet/src/sample.rs");
        let valid_mod = concat!(
            "#[doc = \"`pub fn open(path: &str) -> std::io::Result<u8>`\\n\\n# Errors\\n\\n`std::io::Result<u8>`\"]\n",
            "pub fn open(\n",
            "    path: &str,\n",
            ") -> std::io::Result<u8> {\n",
            "    Ok(path.len() as u8)\n",
            "}\n",
            "#[doc = \"`pub enum State`\"]\n",
            "pub enum State {\n",
            "    #[doc = \"`Idle`\"]\n",
            "    Idle,\n",
            "    #[doc = \"`Active`\"]\n",
            "    Active {\n",
            "        #[doc = \"`id: u64`\"]\n",
            "        id: u64,\n",
            "    },\n",
            "}\n",
            "#[doc = \"`pub trait Store`\"]\n",
            "pub trait Store {\n",
            "    #[doc = \"`async fn get(&self) -> Result<u8, ()>`\\n\\n# Errors\\n\\n`Result<u8, ()>`\"]\n",
            "    async fn get(&self) -> Result<u8, ()>;\n",
            "}\n",
        );
        assert_eq!(expected_rivet_docs(mod_path, valid_mod)?, valid_mod);
        assert_eq!(rivet_doc_mismatch(mod_path, valid_mod)?, None);

        let missing_item = "pub fn ping() {\n}\n";
        assert_eq!(
            rivet_doc_mismatch(mod_path, missing_item)?,
            Some((1, String::from("#[doc = \"`pub fn ping()`\"]")))
        );

        let stale_item = "#[doc = \"`pub fn old()`\"]\npub fn ping() {\n}\n";
        assert_eq!(
            rivet_doc_mismatch(mod_path, stale_item)?,
            Some((1, String::from("#[doc = \"`pub fn ping()`\"]")))
        );

        let missing_errors = "#[doc = \"`pub fn read() -> Result<u8, ()>`\"]\npub fn read() -> Result<u8, ()> {\n    Ok(1)\n}\n";
        assert_eq!(
            rivet_doc_mismatch(mod_path, missing_errors)?,
            Some((
                1,
                String::from(
                    "#[doc = \"`pub fn read() -> Result<u8, ()>`\\n\\n# Errors\\n\\n`Result<u8, ()>`\"]"
                )
            ))
        );
        Ok(())
    }

    #[test]
    fn derived_docs_must_match_the_declaration() -> syn::Result<()> {
        let text = r#"#![doc = module_path!()]
#[doc = "`pub fn read() -> Result<u8, E>`\n\n# Errors\n\n`Result<u8, E>`"]
pub fn read() -> Result<u8, E> {
    Ok(1)
}
#[doc = "`pub const N: u16`"]
pub const N: u8 = 2;"#;
        assert_eq!(scan(text, &syn::parse_file(text)?), [6]);
        Ok(())
    }

    #[test]
    fn member_metadata_matches_only_public_api_declarations() -> syn::Result<()> {
        let text = r#"pub trait Store {
    #[doc = "`async fn put(&self, n: u8)`"]
    async fn put(
        &self,
        n: u8,
    );
    #[doc = "`fn old(&self)`"]
    fn new(&self);
}
pub enum Target {
    #[doc = "`Repo`"]
    Repo {
        #[doc = "`id: u8`"]
        id: u8,
        #[doc = "`wrong: u8`"]
        other: u8,
    },
}
#[doc = "`fn private()`"]
fn private() {}"#;
        assert_eq!(scan(text, &syn::parse_file(text)?), [7, 15, 19]);
        Ok(())
    }

    #[test]
    fn doc_attributes_require_a_consumer_or_doctest() -> syn::Result<()> {
        let text = r##"#[doc = "always do this"]
fn workaround() {}
#[doc = "CLI help"]
#[derive(clap::Args)]
struct Args { #[doc = "path"] path: String }
#[doc = r#"```
assert!(true);
```"#]
fn example() {}
#[doc = "```text\nprose\n```"]
struct Other;
#[doc(hidden)]
struct Hidden;"##;
        assert_eq!(scan(text, &syn::parse_file(text)?), [1, 10]);
        Ok(())
    }
}
