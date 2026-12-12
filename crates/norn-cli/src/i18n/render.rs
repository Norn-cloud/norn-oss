//! Deterministic TypeScript `Norn.lexicon(...)` renderer, `<T>` UI string
//! scanner, and pluggable translation provider with strict `GlossaryLock`
//! enforcement.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use norn_authoring::v2::{LexiconDecl, LexiconLayer};
use norn_ir::{GlossaryLock, GlossaryMode, LabelEntry, LabelReview, LabelTarget, PluralForms};

/// One translation request sent to a pluggable [`TranslationProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TranslationRequest<'a> {
    /// Canonical target key (e.g. `objectType:sales.Invoice`).
    pub(crate) target_key: &'a str,
    /// Source BCP 47 locale tag (e.g. `"en"`).
    pub(crate) source_locale: &'a str,
    /// Target BCP 47 locale tag (e.g. `"ar-EG"`).
    pub(crate) target_locale: &'a str,
    /// Reference text in `source_locale`.
    pub(crate) source_text: &'a str,
    /// Active glossary locks applicable to this catalog.
    pub(crate) glossary: &'a [GlossaryLock],
}

/// Pluggable translation backend for `norn i18n sync`.
pub(crate) trait TranslationProvider {
    /// Translate a single entry into `request.target_locale`.
    ///
    /// # Errors
    /// Returns a human-readable error if the provider cannot translate the entry.
    fn translate(&self, request: &TranslationRequest<'_>) -> Result<String, String>;
}

/// Deterministic offline/dry-run default provider that applies `GlossaryLock`
/// substitutions and preserves placeholders without performing network I/O.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct DeterministicOfflineProvider;

impl TranslationProvider for DeterministicOfflineProvider {
    fn translate(&self, request: &TranslationRequest<'_>) -> Result<String, String> {
        let mut out = request.source_text.to_owned();
        for lock in request.glossary {
            if lock.term.trim().is_empty() {
                continue;
            }
            if let GlossaryMode::Fixed { by_locale } = &lock.mode
                && let Some(fixed) = lookup_locale_ci(by_locale, request.target_locale)
            {
                out = replace_term(&out, &lock.term, fixed, lock.case_sensitive);
            }
        }
        Ok(out)
    }
}

/// Verify that `translated` respects every applicable [`GlossaryLock`] present
/// in `source_text`.
///
/// # Errors
/// Returns an error describing the first violated glossary lock.
pub(crate) fn enforce_glossary_locks(
    source_text: &str,
    translated: &str,
    target_locale: &str,
    glossary: &[GlossaryLock],
) -> Result<(), String> {
    for lock in glossary {
        if lock.term.trim().is_empty()
            || !contains_term(source_text, &lock.term, lock.case_sensitive)
        {
            continue;
        }
        let required = match &lock.mode {
            GlossaryMode::DoNotTranslate => Some(lock.term.as_str()),
            GlossaryMode::Fixed { by_locale } => {
                lookup_locale_ci(by_locale, target_locale).map(String::as_str)
            }
        };
        if let Some(expected) = required
            && !contains_term(translated, expected, lock.case_sensitive)
        {
            return Err(format!(
                "glossary lock violation for term {:?} in {target_locale}: translated text {:?} is missing {:?}",
                lock.term, translated, expected
            ));
        }
    }
    Ok(())
}

/// Case-insensitive lookup in a BCP 47 locale-keyed map.
pub(crate) fn lookup_locale_ci<'a, V>(map: &'a BTreeMap<String, V>, tag: &str) -> Option<&'a V> {
    let exact = map.get(tag);
    if exact.is_some() {
        return exact;
    }
    for (key, value) in map {
        if key.eq_ignore_ascii_case(tag) {
            return Some(value);
        }
    }
    None
}

/// Case-insensitive upsert in a BCP 47 locale-keyed map.
pub(crate) fn upsert_locale_ci<V>(map: &mut BTreeMap<String, V>, tag: String, value: V) {
    let old_key = map
        .keys()
        .find(|key| key.eq_ignore_ascii_case(&tag))
        .cloned();
    if let Some(key) = old_key {
        map.remove(&key);
    }
    map.insert(tag, value);
}

fn contains_term(haystack: &str, needle: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        haystack.contains(needle)
    } else {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }
}

fn replace_term(text: &str, term: &str, replacement: &str, case_sensitive: bool) -> String {
    if term.is_empty() {
        return text.to_owned();
    }
    if case_sensitive {
        return text.replace(term, replacement);
    }
    let lower_text = text.to_lowercase();
    let lower_term = term.to_lowercase();
    if !lower_text.contains(&lower_term) {
        return text.to_owned();
    }
    if text.len() != lower_text.len() {
        return text.replace(term, replacement);
    }
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = lower_text.get(cursor..).and_then(|s| s.find(&lower_term)) {
        let match_start = cursor.saturating_add(offset);
        let match_end = match_start.saturating_add(lower_term.len());
        if let Some(prefix) = text.get(cursor..match_start) {
            result.push_str(prefix);
        }
        result.push_str(replacement);
        cursor = match_end;
    }
    if let Some(tail) = text.get(cursor..) {
        result.push_str(tail);
    }
    result
}

/// A scanned `<T>` UI string call site from `.tsx` / `.ts` source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtractedUiString {
    /// UI namespace (from `ns="..."` / `namespace="..."`, else `default_namespace`).
    pub(crate) namespace: String,
    /// Deterministic GT-compatible message id (`norn_ir::widget_message_id`).
    pub(crate) content_hash: String,
    /// Trimmed source text inside `<T>...</T>`.
    pub(crate) text: String,
}

/// Scan TypeScript/TSX source for `<T>` / `<T ...>text</T>` call sites.
#[must_use]
pub(crate) fn scan_t_call_sites(source: &str, default_namespace: &str) -> Vec<ExtractedUiString> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(tag_start) = next_t_tag(source, cursor) {
        let after_t = tag_start.saturating_add(2);
        let Some(open_end) = find_tag_end(source, after_t) else {
            cursor = after_t;
            continue;
        };
        let attrs = source.get(after_t..open_end).unwrap_or_default();
        if is_generic_parameter(source, tag_start, open_end, attrs)
            || attrs.trim_end().ends_with('/')
        {
            cursor = open_end.saturating_add(1);
            continue;
        }
        let content_start = open_end.saturating_add(1);
        let Some(close_offset) = source.get(content_start..).and_then(|s| s.find("</T>")) else {
            cursor = content_start;
            continue;
        };
        let content_end = content_start.saturating_add(close_offset);
        let text = normalize_whitespace(source.get(content_start..content_end).unwrap_or_default());
        if !text.is_empty() {
            let namespace = extract_attr(attrs, "ns")
                .or_else(|| extract_attr(attrs, "namespace"))
                .unwrap_or_else(|| default_namespace.to_owned());
            let explicit_id = extract_attr(attrs, "id");
            let context = extract_attr(attrs, "context");
            let content_hash = explicit_id
                .or_else(|| norn_ir::widget_message_id(&text, context.as_deref()))
                .unwrap_or_else(|| format!("m{:016x}", text.len()));
            out.push(ExtractedUiString {
                namespace,
                content_hash,
                text,
            });
        }
        cursor = content_end.saturating_add(4);
    }
    out
}

fn next_t_tag(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut index = start;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'/' if bytes.get(index.saturating_add(1)) == Some(&b'/') => {
                index = skip_line_comment(bytes, index.saturating_add(2));
            }
            b'/' if bytes.get(index.saturating_add(1)) == Some(&b'*') => {
                index = skip_block_comment(bytes, index.saturating_add(2));
            }
            b'\'' | b'"' | b'`' => index = skip_string(bytes, index, byte),
            b'<' if bytes.get(index.saturating_add(1)) == Some(&b'T')
                && matches!(
                    bytes.get(index.saturating_add(2)),
                    Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')
                ) =>
            {
                return Some(index);
            }
            _ => index = index.saturating_add(1),
        }
    }
    None
}

fn skip_line_comment(bytes: &[u8], mut index: usize) -> usize {
    while bytes.get(index).is_some_and(|byte| *byte != b'\n') {
        index = index.saturating_add(1);
    }
    index
}

fn skip_block_comment(bytes: &[u8], mut index: usize) -> usize {
    while let Some(tail) = bytes.get(index..) {
        if tail.starts_with(b"*/") {
            return index.saturating_add(2);
        }
        index = index.saturating_add(1);
    }
    bytes.len()
}

fn skip_string(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start.saturating_add(1);
    while let Some(&byte) = bytes.get(index) {
        if byte == b'\\' {
            index = index.saturating_add(2);
        } else if byte == quote {
            return index.saturating_add(1);
        } else {
            index = index.saturating_add(1);
        }
    }
    bytes.len()
}

fn find_tag_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let (mut index, mut quote, mut braces) = (start, None, 0usize);
    while let Some(&byte) = bytes.get(index) {
        if let Some(active) = quote {
            if byte == b'\\' {
                index = index.saturating_add(2);
                continue;
            }
            if byte == active {
                quote = None;
            }
        } else {
            match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'{' => braces = braces.saturating_add(1),
                b'}' => braces = braces.saturating_sub(1),
                b'>' if braces == 0 => return Some(index),
                _ => {}
            }
        }
        index = index.saturating_add(1);
    }
    None
}

fn is_generic_parameter(source: &str, start: usize, end: usize, attrs: &str) -> bool {
    let attrs = attrs.trim_start();
    if attrs.starts_with("extends ") || attrs.starts_with('=') || attrs.starts_with(',') {
        return true;
    }
    let next = source
        .get(end.saturating_add(1)..)
        .and_then(|tail| tail.trim_start().chars().next());
    let previous = source
        .get(..start)
        .and_then(|head| head.chars().next_back());
    matches!(next, Some('(' | '='))
        || previous.is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ']' | ')'))
}

fn normalize_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_attr(attrs: &str, wanted: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut index = 0usize;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'{' => index = skip_braced_expression(bytes, index),
            b'\'' | b'"' | b'`' => index = skip_string(bytes, index, byte),
            _ if is_attr_name_start(byte) => {
                let begin = index;
                index = index.saturating_add(1);
                while bytes
                    .get(index)
                    .is_some_and(|byte| is_attr_name_continue(*byte))
                {
                    index = index.saturating_add(1);
                }
                let name = attrs.get(begin..index)?;
                let mut value_start = index;
                while bytes.get(value_start).is_some_and(u8::is_ascii_whitespace) {
                    value_start = value_start.saturating_add(1);
                }
                if bytes.get(value_start) == Some(&b'=') {
                    value_start = value_start.saturating_add(1);
                    while bytes.get(value_start).is_some_and(u8::is_ascii_whitespace) {
                        value_start = value_start.saturating_add(1);
                    }
                    if let Some(quote @ (b'\'' | b'"')) = bytes.get(value_start).copied() {
                        let value_end = skip_string(bytes, value_start, quote);
                        if name == wanted {
                            return attrs
                                .get(value_start.saturating_add(1)..value_end.saturating_sub(1))
                                .map(str::to_owned);
                        }
                        index = value_end;
                        continue;
                    }
                }
                if name == wanted {
                    return None;
                }
            }
            _ => index = index.saturating_add(1),
        }
    }
    None
}

fn is_attr_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$')
}
fn is_attr_name_continue(byte: u8) -> bool {
    is_attr_name_start(byte) || byte.is_ascii_digit() || matches!(byte, b'-' | b':' | b'.')
}

fn skip_braced_expression(bytes: &[u8], start: usize) -> usize {
    let mut index = start.saturating_add(1);
    let mut depth = 1usize;
    while depth > 0 {
        let Some(&byte) = bytes.get(index) else { break };
        match byte {
            b'\'' | b'"' | b'`' => index = skip_string(bytes, index, byte),
            b'/' if bytes.get(index.saturating_add(1)) == Some(&b'/') => {
                index = skip_line_comment(bytes, index.saturating_add(2));
            }
            b'/' if bytes.get(index.saturating_add(1)) == Some(&b'*') => {
                index = skip_block_comment(bytes, index.saturating_add(2));
            }
            b'{' => {
                depth = depth.saturating_add(1);
                index = index.saturating_add(1);
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                index = index.saturating_add(1);
            }
            _ => index = index.saturating_add(1),
        }
    }
    index
}

/// Convert a `snake_case`, `PascalCase`, or dotted identifier into a readable default label.
#[must_use]
pub(crate) fn humanize_identifier(raw: &str) -> String {
    let tail = raw.rsplit('.').next().unwrap_or(raw);
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in tail.chars() {
        if ch == '_' || ch == '-' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if ch.is_ascii_uppercase() && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
        .into_iter()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut titled = first.to_uppercase().to_string();
                    titled.push_str(&chars.as_str().to_lowercase());
                    titled
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Render a [`LexiconDecl`] deterministically as typed `@norn/authoring/v2`
/// TypeScript source (`Norn.lexicon(...)`).
#[must_use]
pub(crate) fn render_lexicon_ts(decl: &LexiconDecl) -> String {
    let mut entries: Vec<&LabelEntry> = Vec::new();
    let mut ui_strings: Vec<&LabelEntry> = Vec::new();
    for entry in &decl.entries {
        if matches!(entry.target, LabelTarget::UiString { .. }) {
            ui_strings.push(entry);
        } else {
            entries.push(entry);
        }
    }
    entries.sort_by_key(|e| e.target.key());
    ui_strings.sort_by_key(|e| e.target.key());

    let mut out = String::new();
    out.push_str("import { Norn } from \"@norn/authoring/v2\"\n\n");
    out.push_str("export const lexicon = Norn.lexicon({\n");
    let _written = writeln!(out, "  id: {},", ts_str(&decl.id));
    if decl.title != decl.id {
        let _written = writeln!(out, "  title: {},", ts_str(&decl.title));
    }
    let _written = writeln!(out, "  version: {},", ts_str(&decl.version));
    let _written = writeln!(out, "  layer: {},", ts_str(decl.layer.as_str()));
    if !decl.required_locales.is_empty() {
        let list = decl
            .required_locales
            .iter()
            .map(|tag| ts_str(tag))
            .collect::<Vec<_>>()
            .join(", ");
        let _written = writeln!(out, "  requiredLocales: [{list}],");
    }
    out.push_str("  entries: [\n");
    for entry in entries {
        render_entry(&mut out, entry);
    }
    out.push_str("  ],\n");
    if !ui_strings.is_empty() {
        out.push_str("  uiStrings: [\n");
        for entry in ui_strings {
            render_ui_string(&mut out, entry);
        }
        out.push_str("  ],\n");
    }
    if !decl.glossary.is_empty() {
        out.push_str("  glossary: [\n");
        for lock in &decl.glossary {
            render_glossary_lock(&mut out, lock);
        }
        out.push_str("  ],\n");
    }
    out.push_str("})\n");
    out
}

fn render_entry(out: &mut String, entry: &LabelEntry) {
    out.push_str("    {\n");
    let _written = writeln!(out, "      target: {},", render_target(&entry.target));
    render_entry_fields(out, entry);
    out.push_str("    },\n");
}

fn render_ui_string(out: &mut String, entry: &LabelEntry) {
    let LabelTarget::UiString {
        namespace,
        content_hash,
    } = &entry.target
    else {
        return;
    };
    out.push_str("    {\n");
    let _written = writeln!(out, "      namespace: {},", ts_str(namespace));
    let _written = writeln!(out, "      contentHash: {},", ts_str(content_hash));
    render_entry_fields(out, entry);
    out.push_str("    },\n");
}

fn render_entry_fields(out: &mut String, entry: &LabelEntry) {
    let _written = writeln!(out, "      label: {},", render_locale_map(&entry.label.0));
    if let Some(description) = &entry.description
        && !description.0.is_empty()
    {
        let _written = writeln!(
            out,
            "      description: {},",
            render_locale_map(&description.0)
        );
    }
    if !entry.review.is_empty() {
        let pairs = entry
            .review
            .iter()
            .map(|(tag, status)| {
                let value = match status {
                    LabelReview::NeedsReview => "needs_review",
                    LabelReview::Reviewed => "reviewed",
                };
                format!("{}: {}", ts_key(tag), ts_str(value))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _written = writeln!(out, "      review: {{ {pairs} }},");
    }
    if !entry.aliases.is_empty() {
        let pairs = entry
            .aliases
            .iter()
            .map(|(tag, list)| {
                let items = list
                    .iter()
                    .map(|item| ts_str(item))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{}: [{items}]", ts_key(tag))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _written = writeln!(out, "      aliases: {{ {pairs} }},");
    }
    if !entry.plural.is_empty() {
        let pairs = entry
            .plural
            .iter()
            .map(|(tag, forms)| format!("{}: {}", ts_key(tag), render_plural_forms(forms)))
            .collect::<Vec<_>>()
            .join(", ");
        let _written = writeln!(out, "      plural: {{ {pairs} }},");
    }
}

fn render_target(target: &LabelTarget) -> String {
    match target {
        LabelTarget::ObjectType { object_type } => {
            format!(
                "{{ kind: \"objectType\", objectType: {} }}",
                ts_str(object_type)
            )
        }
        LabelTarget::Property {
            object_type,
            property,
        } => format!(
            "{{ kind: \"property\", objectType: {}, property: {} }}",
            ts_str(object_type),
            ts_str(property)
        ),
        LabelTarget::EnumValue {
            object_type,
            property,
            value,
        } => format!(
            "{{ kind: \"enumValue\", objectType: {}, property: {}, value: {} }}",
            ts_str(object_type),
            ts_str(property),
            ts_str(value)
        ),
        LabelTarget::Action { action_id } => {
            format!("{{ kind: \"action\", actionId: {} }}", ts_str(action_id))
        }
        LabelTarget::Rule { rule_id } => {
            format!("{{ kind: \"rule\", ruleId: {} }}", ts_str(rule_id))
        }
        LabelTarget::Law { law_id } => format!("{{ kind: \"law\", lawId: {} }}", ts_str(law_id)),
        LabelTarget::Page { widget_id, page_id } => format!(
            "{{ kind: \"page\", widgetId: {}, pageId: {} }}",
            ts_str(widget_id),
            ts_str(page_id)
        ),
        LabelTarget::UiString {
            namespace,
            content_hash,
        } => format!(
            "{{ kind: \"uiString\", namespace: {}, contentHash: {} }}",
            ts_str(namespace),
            ts_str(content_hash)
        ),
    }
}

fn render_plural_forms(forms: &PluralForms) -> String {
    let pairs: Vec<String> = [
        ("zero", forms.numbered.zero.as_deref()),
        ("one", forms.numbered.one.as_deref()),
        ("two", forms.numbered.two.as_deref()),
        ("few", forms.remaining.few.as_deref()),
        ("many", forms.remaining.many.as_deref()),
        ("other", forms.remaining.other.as_deref()),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.map(|text| format!("{k}: {}", ts_str(text))))
    .collect();
    format!("{{ {} }}", pairs.join(", "))
}

fn render_glossary_lock(out: &mut String, lock: &GlossaryLock) {
    let mode = match &lock.mode {
        GlossaryMode::DoNotTranslate => "{ kind: \"do_not_translate\" }".to_owned(),
        GlossaryMode::Fixed { by_locale } => format!(
            "{{ kind: \"fixed\", byLocale: {} }}",
            render_locale_map(by_locale)
        ),
    };
    if lock.case_sensitive {
        let _written = writeln!(
            out,
            "    {{ term: {}, mode: {mode}, caseSensitive: true }},",
            ts_str(&lock.term)
        );
    } else {
        let _written = writeln!(out, "    {{ term: {}, mode: {mode} }},", ts_str(&lock.term));
    }
}

fn render_locale_map(map: &BTreeMap<String, String>) -> String {
    let pairs = map
        .iter()
        .map(|(tag, text)| format!("{}: {}", ts_key(tag), ts_str(text)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{{ {pairs} }}")
}

fn ts_key(key: &str) -> String {
    let plain = key
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain { key.to_owned() } else { ts_str(key) }
}

fn ts_str(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_err| "\"\"".to_owned())
}

/// Parse a CLI layer string into [`LexiconLayer`].
///
/// # Errors
/// Returns an error if the layer is not `base`, `industry`, or `tenant`.
pub(crate) fn parse_layer_flag(raw: &str) -> Result<LexiconLayer, String> {
    match raw {
        "base" => Ok(LexiconLayer::Base),
        "industry" => Ok(LexiconLayer::Industry),
        "tenant" => Ok(LexiconLayer::Tenant),
        other => Err(format!(
            "invalid lexicon layer {other:?}; expected base, industry, or tenant"
        )),
    }
}
