use std::path::Path;

use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind, strip_shebang};
use syn::visit::Visit;

use crate::ci::cache::Summaries;
use crate::violation;
use crate::workspace_policy::{FileEntry, Findings, read};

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

pub(crate) fn check(root: &Path, files: &[FileEntry], summaries: &Summaries) -> Findings {
    let mut findings = Vec::new();
    for file in files {
        let rel = Path::new(&file.path);
        if rel
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("rs"))
        {
            continue;
        }
        let uncached;
        let lines = if let Some(summary) = summaries.get(rel) {
            &summary.facts.comments
        } else {
            let path = root.join(rel);
            match path.symlink_metadata() {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => continue,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(format!("{}: {err}", file.path)),
            }
            let text = read(&path)?;
            uncached = if text.contains("doc") && text.contains('#') {
                let syntax = syn::parse_file(&text).map_err(|e| format!("{}: {e}", file.path))?;
                scan(&text, &syntax)
            } else {
                lexical_comments(&text)
            };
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
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::{lexical_comments, scan};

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
