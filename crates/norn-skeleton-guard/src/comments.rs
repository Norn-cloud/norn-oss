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

struct Documentation<'a>(&'a mut Vec<usize>);

impl<'ast> Visit<'ast> for Documentation<'_> {
    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if !binding(&item.attrs) {
            syn::visit::visit_item_struct(self, item);
        }
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        if !binding(&item.attrs) {
            syn::visit::visit_item_enum(self, item);
        }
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
        {
            let [pound] = attr.pound_token.spans;
            self.0.push(pound.start().line);
        }
    }
}

pub(crate) fn scan(text: &str, syntax: &syn::File) -> Vec<usize> {
    let mut hits = lexical_comments(text);
    if text.contains("doc") {
        Documentation(&mut hits).visit_file(syntax);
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
