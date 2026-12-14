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

#[derive(Default)]
struct LexicalContext {
    interpolations: Vec<usize>,
    elements: usize,
    braces: usize,
    opening: Option<bool>,
}

impl LexicalContext {
    fn quote(&mut self, ch: char, next: Option<char>) -> Option<char> {
        if let Some(depth) = self.interpolations.last_mut() {
            match ch {
                '{' => *depth = depth.saturating_add(1),
                '}' => *depth = depth.saturating_sub(1),
                _ => {}
            }
            if *depth == 0 {
                self.interpolations.pop();
                return Some('`');
            }
        }
        match ch {
            '<' if next.is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '>') => {
                self.opening = Some(next != Some('/'));
            }
            '/' if next == Some('>') => self.opening = None,
            '>' => match self.opening.take() {
                Some(true) => self.elements = self.elements.saturating_add(1),
                Some(false) => self.elements = self.elements.saturating_sub(1),
                None => {}
            },
            '{' if self.elements > 0 => self.braces = self.braces.saturating_add(1),
            '}' => self.braces = self.braces.saturating_sub(1),
            '\'' if self.elements > 0
                && self.opening.is_none()
                && self.braces == 0
                && self.interpolations.is_empty() => {}
            '\'' | '"' | '`' => return Some(ch),
            _ => {}
        }
        None
    }
}

fn tokens(source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = source.char_indices().peekable();
    let mut line = 1usize;
    let mut block_comment = false;
    let mut context = LexicalContext::default();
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
        if let Some(quote) = context.quote(ch, chars.peek().map(|(_, c)| *c)) {
            let token_line = line;
            let mut value = String::new();
            let mut escaped = false;
            while let Some((_, next)) = chars.next() {
                if next == '\n' {
                    line = line.saturating_add(1);
                }
                if escaped {
                    value.push(next);
                    escaped = false;
                } else if next == '\\' {
                    escaped = true;
                } else if quote == '`' && next == '$' && chars.next_if(|(_, c)| *c == '{').is_some()
                {
                    context.interpolations.push(1);
                    break;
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
    let mut end = 0;
    for (start, window) in tokens.windows(4).enumerate() {
        if start < end {
            continue;
        }
        let [name, dot, member, open] = window else {
            continue;
        };
        if !matches!(&name.kind, TokenKind::Identifier(id) if id == "Norn")
            || dot.kind != TokenKind::Punct('.')
            || !matches!(&member.kind, TokenKind::Identifier(id) if id == "lexicon")
            || open.kind != TokenKind::Punct('(')
        {
            continue;
        }
        let mut depth = 1usize;
        end = start.saturating_add(window.len());
        for token in tokens.iter().skip(end) {
            end = end.saturating_add(1);
            match token.kind {
                TokenKind::Punct('(') => depth = depth.saturating_add(1),
                TokenKind::Punct(')') => depth = depth.saturating_sub(1),
                TokenKind::Punct(_) | TokenKind::Identifier(_) | TokenKind::String(_) => {}
            }
            if depth == 0 {
                break;
            }
        }
        exempt.extend(start..end);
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
                if before_previous.is_some_and(|t| matches!(t.kind, TokenKind::Punct('{' | ',')))
                    && let (Some(key), Some((en, ar, _))) =
                        (previous.and_then(token_name), objects.last_mut())
                {
                    *en |= is_locale_key(key, "en");
                    *ar |= is_locale_key(key, "ar");
                }
            }
            TokenKind::Identifier(key) | TokenKind::String(key)
                if is_forbidden(key)
                    && (matches!(token.kind, TokenKind::Identifier(_))
                        || (previous
                            .is_some_and(|t| matches!(t.kind, TokenKind::Punct('{' | ',')))
                            && tokens
                                .get(index.saturating_add(1))
                                .is_some_and(|t| t.kind == TokenKind::Punct(':'))))
                    && emitted.insert((token.line, key.as_str())) =>
            {
                findings.push(violation(GUARD, format!(
                    "{path}:{}: hardcoded locale map identifier `{key}`; resolve labels from GET /v1/labels?locale=... (LEXICON-1) or <T>", token.line
                )));
            }
            TokenKind::Punct(_) | TokenKind::Identifier(_) | TokenKind::String(_) => {}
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
    use super::*;
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    #[test]
    fn locale_maps_are_flagged_by_key_outside_lexicon_calls_only() {
        Hegel::new(|tc| {
            let kinds = tc.draw(gs::vecs(gs::integers::<u8>().max_value(9)).min_size(1).max_size(6));
            let k = tc.draw(gs::integers::<usize>().max_value(FORBIDDEN_IDENTIFIERS.len().saturating_sub(1)));
            let region = tc.draw(gs::from_regex("[A-Z]{2}"));
            let val = tc.draw(gs::from_regex("[a-z]{1,4}"));
            let bad = FORBIDDEN_IDENTIFIERS[k];
            let stmts = [
                format!("const a = {{ {bad}: \"{val}\" }};"),
                format!("const b = {{ \"{bad}\": \"{val}\" }};"),
                format!("const c = {{ en: \"{val}\", \"ar-{region}\": \"{val}\" }};"),
                format!("const d = `${{props.{bad}}}`;"),
                format!("const e = \"{bad}\";"),
                "const f = { en: 1, nested: { ar: 2 } };".to_owned(),
                format!("const g = Norn.lexicon({{ label: {{ en: \"({val})\", ar: \"{val}\" }}, {bad}: 1 }});"),
                format!("const h = {{ en: 1, /* ar: 2 */ }}; // {bad}"),
                format!("const u = <h1>Don't {val}</h1>;"),
                format!("const ok = {{ en: open ? en : ar, {bad}X: 1 }};"),
            ];
            let src = kinds.iter().map(|&i| stmts[usize::from(i)].as_str()).collect::<Vec<_>>().join("\n");
            let want: Vec<_> = kinds
                .iter()
                .enumerate()
                .filter_map(|(i, &m)| (m <= 3).then_some(i.saturating_add(1)))
                .collect();
            let got: Vec<usize> = scan_source("apps/studio/src/view.tsx", &src)
                .into_iter()
                .filter_map(|v| v.message.split(':').nth(1)?.parse().ok())
                .collect();
            assert_eq!(got, want);
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
