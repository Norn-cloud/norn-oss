//! `NO-HARDCODED-LOCALE-MAPS`: forbids hardcoded per-locale bilingual maps
//! (`labelEn`/`labelAr`, `viewLabels`/`columnLabels`, `{ en: "...", ar: "..." }`)
//! in Studio, `OpenUI`, and downstream UI/app source files so all presentation
//! strings resolve from `GET /v1/labels?locale=...` (`LEXICON-1`) or `<T>`.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use crate::workspace_files::Entry;
use crate::workspace_policy::read;
use crate::{Violation, violation};

/// Stable guard rule name.
pub(crate) const GUARD: &str = "no-hardcoded-locale-maps";

/// Shrink-only baseline of legacy UI and Studio files still carrying hardcoded
/// locale maps. Currently drained to zero; new entries may never be added.
pub(crate) const KNOWN_LEGACY_LOCALE_MAPS: &[&str] = &[];

const FORBIDDEN_IDENTIFIERS: [&str; 10] = [
    "labelEn",
    "labelAr",
    "titleEn",
    "titleAr",
    "nameEn",
    "nameAr",
    "descriptionEn",
    "descriptionAr",
    "viewLabels",
    "columnLabels",
];

fn is_ui_surface_file(path: &str) -> bool {
    let in_surface = path.starts_with("apps/")
        || (path.starts_with("packages/") && !path.starts_with("packages/norn-sdk/src/generated/"));
    if !in_surface {
        return false;
    }
    if path.contains("/test/")
        || path.contains("/tests/")
        || path.contains("/__tests__/")
        || path.contains("/fixtures/")
        || path.ends_with(".test.ts")
        || path.ends_with(".test.tsx")
        || path.ends_with(".spec.ts")
        || path.ends_with(".spec.tsx")
    {
        return false;
    }
    Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "json"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Identifier(String),
    String(String),
    Punct(char),
}

#[derive(Clone, Debug)]
struct Token {
    line: usize,
    kind: TokenKind,
}

fn tokens(source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = source.char_indices().peekable();
    let mut line = 1usize;
    let mut block_comment = false;
    while let Some((at, ch)) = chars.next() {
        if ch == '\n' {
            line = line.saturating_add(1);
            continue;
        }
        if block_comment {
            if ch == '*' && chars.peek().is_some_and(|(_, next)| *next == '/') {
                chars.next();
                block_comment = false;
            }
            continue;
        }
        if ch.is_whitespace() {
            continue;
        }
        if ch == '/' {
            match chars.peek().map(|(_, next)| *next) {
                Some('/') => {
                    chars.next();
                    for (_, next) in chars.by_ref() {
                        if next == '\n' {
                            line = line.saturating_add(1);
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    block_comment = true;
                    continue;
                }
                _ => {}
            }
        }
        if matches!(ch, '\'' | '"' | '`') {
            let quote = ch;
            let token_line = line;
            let mut value = String::new();
            let mut escaped = false;
            for (_, next) in chars.by_ref() {
                if next == '\n' {
                    line = line.saturating_add(1);
                }
                if escaped {
                    value.push(next);
                    escaped = false;
                } else if next == '\\' {
                    escaped = true;
                } else if next == quote {
                    break;
                } else {
                    value.push(next);
                }
            }
            out.push(Token {
                line: token_line,
                kind: TokenKind::String(value),
            });
            continue;
        }
        if ch.is_ascii_alphabetic() || matches!(ch, '_' | '$') {
            let mut end = at.saturating_add(ch.len_utf8());
            while let Some((next_at, next)) = chars.peek().copied() {
                if next.is_ascii_alphanumeric() || matches!(next, '_' | '$') {
                    chars.next();
                    end = next_at.saturating_add(next.len_utf8());
                } else {
                    break;
                }
            }
            out.push(Token {
                line,
                kind: TokenKind::Identifier(source.get(at..end).unwrap_or_default().to_owned()),
            });
            continue;
        }
        out.push(Token {
            line,
            kind: TokenKind::Punct(ch),
        });
    }
    out
}

fn is_forbidden(ident: &str) -> bool {
    FORBIDDEN_IDENTIFIERS.contains(&ident)
}

fn lexicon_exemptions(tokens: &[Token]) -> BTreeSet<usize> {
    let mut exempt = BTreeSet::new();
    let mut index = 0usize;
    while index + 3 < tokens.len() {
        let is_call = matches!(&tokens[index].kind, TokenKind::Identifier(name) if name == "Norn")
            && matches!(
                tokens.get(index + 1).map(|token| &token.kind),
                Some(TokenKind::Punct('.'))
            )
            && matches!(tokens.get(index + 2).map(|token| &token.kind), Some(TokenKind::Identifier(name)) if name == "lexicon")
            && matches!(
                tokens.get(index + 3).map(|token| &token.kind),
                Some(TokenKind::Punct('('))
            );
        if !is_call {
            index += 1;
            continue;
        }
        let start = index;
        let mut depth = 1usize;
        index += 4;
        while index < tokens.len() {
            match &tokens[index].kind {
                TokenKind::Punct('(') => depth = depth.saturating_add(1),
                TokenKind::Punct(')') => depth = depth.saturating_sub(1),
                _ => {}
            }
            index += 1;
            if depth == 0 {
                break;
            }
        }
        exempt.extend(start..index);
    }
    exempt
}

fn token_name(token: &Token) -> Option<&str> {
    match &token.kind {
        TokenKind::Identifier(name) | TokenKind::String(name) => Some(name),
        TokenKind::Punct(_) => None,
    }
}

fn is_locale_key(key: &str, language: &str) -> bool {
    key.get(..language.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(language))
        && key
            .get(language.len()..)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

/// Scan source tokens so object keys can span lines without mixing nested objects.
#[must_use]
pub(crate) fn scan_source(path: &str, text: &str) -> Vec<Violation> {
    let all = tokens(text);
    let exempt = lexicon_exemptions(&all);
    let tokens: Vec<&Token> = all
        .iter()
        .enumerate()
        .filter_map(|(index, token)| (!exempt.contains(&index)).then_some(token))
        .collect();
    let mut findings = Vec::new();
    let mut emitted = BTreeSet::new();
    let mut objects: Vec<(bool, bool, usize)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let previous = index.checked_sub(1).and_then(|i| tokens.get(i)).copied();
        let before_previous = index.checked_sub(2).and_then(|i| tokens.get(i)).copied();
        match &token.kind {
            TokenKind::Punct('{') => objects.push((false, false, token.line)),
            TokenKind::Punct('}') => {
                if let Some((en, ar, line)) = objects.pop()
                    && en
                    && ar
                    && emitted.insert((line, "map"))
                {
                    findings.push(violation(GUARD, format!(
                        "{path}:{line}: hardcoded inline bilingual locale map; resolve labels from GET /v1/labels?locale=... (LEXICON-1) or <T>"
                    )));
                }
            }
            TokenKind::Punct(':') => {
                let valid_key = previous.and_then(token_name).is_some()
                    && before_previous
                        .is_some_and(|token| matches!(&token.kind, TokenKind::Punct('{' | ',')));
                if valid_key {
                    if let (Some(key), Some((en, ar, _))) =
                        (previous.and_then(token_name), objects.last_mut())
                    {
                        *en |= is_locale_key(key, "en");
                        *ar |= is_locale_key(key, "ar");
                    }
                }
            }
            TokenKind::Identifier(ref ident) if is_forbidden(ident) => {
                if emitted.insert((token.line, ident.as_str())) {
                    findings.push(violation(GUARD, format!(
                        "{path}:{}: hardcoded locale map identifier `{ident}`; resolve labels from GET /v1/labels?locale=... (LEXICON-1) or <T>", token.line
                    )));
                }
            }
            TokenKind::String(ref key)
                if is_forbidden(key)
                    && previous.is_some_and(|token| {
                        matches!(&token.kind, TokenKind::Punct('{' | ','))
                    })
                    && tokens
                        .get(index + 1)
                        .is_some_and(|token| matches!(&token.kind, TokenKind::Punct(':'))) =>
            {
                if emitted.insert((token.line, key.as_str())) {
                    findings.push(violation(GUARD, format!(
                        "{path}:{}: hardcoded locale map identifier `{key}`; resolve labels from GET /v1/labels?locale=... (LEXICON-1) or <T>", token.line
                    )));
                }
            }
            _ => {}
        }
    }
    findings
}

/// Check all UI, Studio and `OpenUI` files in the workspace against `NO-HARDCODED-LOCALE-MAPS`.
///
/// # Errors
/// Returns an error if a file cannot be read.
pub(crate) fn check(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let allowed: BTreeSet<&str> = KNOWN_LEGACY_LOCALE_MAPS.iter().copied().collect();
    let mut findings = Vec::new();
    for entry in files {
        let path = entry.path.as_str();
        if !is_ui_surface_file(path) || allowed.contains(path) {
            continue;
        }
        let abs = root.join(path);
        let text = match abs.symlink_metadata() {
            Ok(meta) if meta.is_file() => read(&abs)?,
            Ok(_) => continue,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("{path}: {err}")),
        };
        findings.extend(scan_source(path, &text));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    const SOURCE: &str = r#"const x = { labelEn: 'Invoice' }
const m = { en: "Invoice", "ar-EG": "فاتورة" }
const ok = { hidden: true, sidebar: open ? en : ar, labelEnabled: 1 }
// labelEn and { en: "a", ar: "b" }
const l = Norn.lexicon({
  entries: [{ label: { en: "A (1)", ar: "أ" } }],
})
const viewLabels = { en: 'a', ar: 'b' }"#;

    #[test]
    fn locale_maps_are_flagged_by_key_outside_lexicon_calls_only() {
        let layered = "const multiline = {\n  en: \"Invoice\",\n  \"ar-EG\": \"فاتورة\",\n}\nconst unrelated = { en: enabled, nested: { ar: archived } }\nconst hint = \"labelEn\"\nconst quoted = { \"labelEn\": \"Invoice\" }\nconst x = Norn.lexicon ({\n  entries: [{ label: { en: \"A (1)\", ar: \"أ\" } }], // ( keeps no depth\n}); const after = { labelAr: \"Invoice\" }\nconst tail = { labelEn: \"Invoice\" } // labelEn is ignored\nconst commentOnly = { en: 1, /* ar: 2 */ }\n";
        let after_lexicon = "Norn.lexicon ({ en: 1 })\nconst m = { en: 'a', ar: 'b' }";
        for (source, expected) in [
            (SOURCE, &[1, 2, 8, 8][..]),
            (after_lexicon, &[2]),
            (layered, &[1, 7, 9, 10]),
        ] {
            let lines: Vec<usize> = super::scan_source("apps/studio/src/view.tsx", source)
                .into_iter()
                .filter_map(|finding| finding.message.split(':').nth(1)?.parse().ok())
                .collect();
            assert_eq!(lines, expected);
        }
    }
}
