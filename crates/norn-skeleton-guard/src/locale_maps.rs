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

const LEXICON_CALL: &str = "Norn.lexicon(";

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

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn contains_identifier(line: &str, ident: &str) -> bool {
    let bytes = line.as_bytes();
    let mut offset = 0usize;
    while let Some(pos) = line.get(offset..).and_then(|slice| slice.find(ident)) {
        let start = offset.saturating_add(pos);
        let end = start.saturating_add(ident.len());
        let left_ok = start == 0
            || bytes
                .get(start.saturating_sub(1))
                .is_none_or(|b| !is_ident_byte(*b));
        let right_ok = bytes.get(end).is_none_or(|b| !is_ident_byte(*b));
        if left_ok && right_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$')
}

/// The object keys on `line`: a bare or quoted name directly before a `:`,
/// itself after `{`, `,` or the start of the line. `hidden:` is the key
/// `hidden`, so it never reads as `en`, and a ternary's `? en :` is no key.
fn object_keys(line: &str) -> impl Iterator<Item = &str> {
    line.match_indices(':').filter_map(move |(colon, _)| {
        let before = line.get(..colon)?.trim_end();
        let last = before.chars().next_back()?;
        let (key, lead) = if matches!(last, '"' | '\'') {
            let inner = before.strip_suffix(last)?;
            let open = inner.rfind(last)?;
            (inner.get(open.saturating_add(1)..)?, inner.get(..open)?)
        } else {
            let start = before
                .char_indices()
                .rev()
                .find(|(_, ch)| !is_key_char(*ch))
                .map_or(0, |(at, ch)| at.saturating_add(ch.len_utf8()));
            (before.get(start..)?, before.get(..start)?)
        };
        let opened = lead
            .trim_end()
            .chars()
            .next_back()
            .is_none_or(|ch| matches!(ch, '{' | ','));
        (opened && !key.is_empty()).then_some(key)
    })
}

fn is_locale_key(key: &str, language: &str) -> bool {
    key.get(..language.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(language))
        && key
            .get(language.len()..)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

fn has_inline_bilingual_map(line: &str) -> bool {
    let (mut en, mut ar) = (false, false);
    for key in object_keys(line) {
        en |= is_locale_key(key, "en");
        ar |= is_locale_key(key, "ar");
    }
    en && ar
}

/// Parenthesis depth after `line` inside a `Norn.lexicon(...)` call, given the
/// depth before it; quoted text is skipped.
fn lexicon_depth_after(line: &str, depth: usize) -> usize {
    let scanned = if depth > 0 {
        line
    } else if let Some(at) = line.find(LEXICON_CALL) {
        line.get(at.saturating_add(LEXICON_CALL.len()).saturating_sub(1)..)
            .unwrap_or_default()
    } else {
        return 0;
    };
    let (mut depth, mut quote, mut escaped) = (depth, None::<char>, false);
    for ch in scanned.chars() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == open {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' | '`' => quote = Some(ch),
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    depth
}

fn strip_line_comment(line: &str) -> &str {
    let trimmed = line.trim();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
        ""
    } else {
        trimmed
    }
}

/// Scan a single UI, Studio or `OpenUI` source file for hardcoded per-locale
/// maps. Only the lines of a `Norn.lexicon(...)` call are exempt.
#[must_use]
pub(crate) fn scan_source(path: &str, text: &str) -> Vec<Violation> {
    let mut findings = Vec::new();
    let mut lexicon_depth = 0;
    for (idx, raw_line) in text.lines().enumerate() {
        let code = strip_line_comment(raw_line);
        let in_lexicon = lexicon_depth > 0 || code.contains(LEXICON_CALL);
        lexicon_depth = lexicon_depth_after(code, lexicon_depth);
        if code.is_empty() || in_lexicon {
            continue;
        }
        let line_no = idx.saturating_add(1);
        for ident in FORBIDDEN_IDENTIFIERS {
            if contains_identifier(code, ident) {
                findings.push(violation(
                    GUARD,
                    format!(
                        "{path}:{line_no}: hardcoded locale map identifier `{ident}`; resolve labels from GET /v1/labels?locale=... (LEXICON-1) or <T>"
                    ),
                ));
            }
        }
        if has_inline_bilingual_map(code) {
            findings.push(violation(
                GUARD,
                format!(
                    "{path}:{line_no}: hardcoded inline bilingual locale map; resolve labels from GET /v1/labels?locale=... (LEXICON-1) or <T>"
                ),
            ));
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
        let after_lexicon = "Norn.lexicon({ en: 1 })\nconst m = { en: 'a', ar: 'b' }";
        for (source, flagged) in [(SOURCE, &["1", "2", "8", "8"][..]), (after_lexicon, &["2"])] {
            let lines: Vec<String> = super::scan_source("apps/studio/src/view.tsx", source)
                .into_iter()
                .filter_map(|found| Some(found.message.split(':').nth(1)?.to_owned()))
                .collect();
            assert_eq!(lines, flagged);
        }
    }
}
