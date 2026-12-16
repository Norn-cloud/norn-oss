use std::path::Path;

use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind, strip_shebang};

use crate::ci::cache::Summaries;
use crate::violation;
use crate::workspace_policy::{FileEntry, Findings, read};

pub(crate) const GUARD: &str = "source-comments";

pub(crate) fn scan(text: &str) -> Vec<usize> {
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
        match cursor.advance_token().kind {
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {}
            TokenKind::Eof => return hits,
            _ => continue,
        }
        let consumed = previous.len().saturating_sub(remaining.len());
        if let Some(prefix) = previous.get(..consumed) {
            line = line.saturating_add(prefix.matches('\n').count());
        }
        hits.push(line);
        previous = remaining;
    }
}

pub(crate) fn check(root: &Path, files: &[FileEntry], summaries: &Summaries) -> Findings {
    let mut findings = Vec::new();
    for file in files.iter().filter(|f| f.path.ends_with(".rs")) {
        let rel = Path::new(&file.path);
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
            uncached = scan(&read(&path)?);
            &uncached
        };
        for line in lines {
            findings.push(violation(
                "source-comment",
                format!("{}:{line}: remove the source comment", file.path),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::scan;

    #[test]
    fn rejects_all_comments_but_accepts_literals_and_doc_attributes() {
        let source = concat!(
            "\u{feff}#!/usr/bin/env rust-script\n",
            "//! Module\n/// Item\n/** Item */\n",
            "fn f<'a>(s: &'a str) { let _ = (r#\"//\"#, \"/*\", b'/'); } // trailing\n",
            "/* outer\n /* inner */ */\n",
            "//// banner\n/***/\n// norn-guard: allow-float\n",
            "#[doc = \"/// example\"]\nstruct Foo;\n/*! inner */\n",
        );
        assert_eq!(scan(source), [2, 3, 4, 5, 6, 8, 9, 10, 13]);
    }
}
