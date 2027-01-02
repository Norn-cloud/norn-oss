use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinnedSpockModel {
    pub(crate) model: String,
    pub(crate) obligation_statements: BTreeMap<String, String>,
    pub(crate) specification_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPinnedSpockModel {
    model: String,
    obligation_statements: StrictMap<String>,
    specification_sha256: String,
}

struct StrictMap<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for StrictMap<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for MapVisitor<T> {
            type Value = StrictMap<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map with unique string keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut values = BTreeMap::new();
                while let Some((key, value)) = access.next_entry::<String, T>()? {
                    if values.insert(key.clone(), value).is_some() {
                        return Err(de::Error::custom(format!("duplicate key {key}")));
                    }
                }
                Ok(StrictMap(values))
            }
        }

        deserializer.deserialize_map(MapVisitor(std::marker::PhantomData))
    }
}

#[derive(Serialize)]
struct SpecPayload<'a> {
    actions: &'a BTreeMap<String, String>,
    helpers: &'a BTreeMap<String, String>,
    model_sha256: &'a str,
    obligations: &'a BTreeMap<String, String>,
    source_sha256: &'a str,
}

#[derive(Clone, Copy)]
enum CmpOp {
    Eq,
    Ne,
    Le,
    Ge,
    Lt,
    Gt,
}

pub(super) struct Registry(BTreeMap<String, PinnedSpockModel>);

fn sha256(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn trim_ascii_ws(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_ascii_whitespace())
}

fn canonical_ws(text: &str) -> String {
    text.split(|ch: char| ch.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_valid_ident(name: &str) -> bool {
    name.as_bytes().first().copied().is_some_and(is_ident_start)
        && name.bytes().all(is_ident_continue)
}

fn is_valid_state_ref(item: &str) -> bool {
    item.strip_prefix("State::").is_some_and(is_valid_ident)
}

pub(crate) fn parse_spock_obligations(
    source: &str,
) -> Result<BTreeMap<String, PinnedSpockModel>, String> {
    let StrictMap(raw): StrictMap<RawPinnedSpockModel> = serde_json::from_str(source)
        .map_err(|error| format!("{}: {error}", super::PINNED_SPOCK_OBLIGATIONS))?;
    if raw.is_empty() {
        return Err(format!(
            "{}: empty Spock obligation registry",
            super::PINNED_SPOCK_OBLIGATIONS
        ));
    }
    let mut parsed = BTreeMap::new();
    for (unit_id, entry) in raw {
        let model_ok = is_valid_ident(&entry.model);
        let unit_ok = unit_id.starts_with("spock:prove:") && trim_ascii_ws(&unit_id) == unit_id;
        let obls_ok = !entry.obligation_statements.0.is_empty()
            && entry
                .obligation_statements
                .0
                .iter()
                .all(|(k, v)| is_valid_state_ref(k) && is_sha256_hex(v));
        if !unit_ok || !model_ok || !obls_ok || !is_sha256_hex(&entry.specification_sha256) {
            return Err(format!(
                "{}: malformed Spock obligation entry for {unit_id}",
                super::PINNED_SPOCK_OBLIGATIONS
            ));
        }
        parsed.insert(
            unit_id,
            PinnedSpockModel {
                model: entry.model,
                obligation_statements: entry.obligation_statements.0,
                specification_sha256: entry.specification_sha256,
            },
        );
    }
    Ok(parsed)
}

fn word_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx.checked_sub(1)
        .and_then(|prev| bytes.get(prev))
        .is_none_or(|&byte| !is_ident_continue(byte))
}

fn slice(text: &str, range: std::ops::Range<usize>) -> Result<&str, String> {
    text.get(range)
        .ok_or_else(|| "invalid Spock slice bounds".to_owned())
}

fn slice_from(text: &str, start: usize) -> Result<&str, String> {
    text.get(start..)
        .ok_or_else(|| "invalid Spock slice offset".to_owned())
}

fn next_idx(idx: usize, step: usize) -> Result<usize, String> {
    idx.checked_add(step)
        .ok_or_else(|| "Spock parser offset overflow".to_owned())
}

fn strip_comments(source: &str) -> Result<String, String> {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        let rest = slice_from(source, i)?;
        if byte == b'"' {
            out.push('"');
            i = next_idx(i, 1)?;
            while let Some(&inner) = bytes.get(i) {
                if inner == b'"' {
                    break;
                }
                let inner_rest = slice_from(source, i)?;
                if inner == b'\\' {
                    let mut chars = inner_rest.chars();
                    let first = chars.next().ok_or("invalid UTF-8")?;
                    out.push(first);
                    i = next_idx(i, first.len_utf8())?;
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                        i = next_idx(i, escaped.len_utf8())?;
                    }
                } else {
                    let ch = inner_rest.chars().next().ok_or("invalid UTF-8")?;
                    out.push(ch);
                    i = next_idx(i, ch.len_utf8())?;
                }
            }
            if bytes.get(i) != Some(&b'"') {
                return Err("unclosed string literal".to_owned());
            }
            out.push('"');
            i = next_idx(i, 1)?;
        } else if rest.starts_with("//") {
            match rest.find('\n') {
                Some(offset) => i = next_idx(i, offset)?,
                None => i = bytes.len(),
            }
        } else if rest.starts_with("/*") {
            let after_open = next_idx(i, 2)?;
            let offset = slice_from(source, after_open)?
                .find("*/")
                .ok_or("unclosed block comment")?;
            out.push(' ');
            i = next_idx(after_open, next_idx(offset, 2)?)?;
        } else {
            let ch = rest.chars().next().ok_or("invalid UTF-8")?;
            out.push(ch);
            i = next_idx(i, ch.len_utf8())?;
        }
    }
    Ok(out)
}

fn skip_string_opt(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start.checked_add(1)?;
    while let Some(&inner) = bytes.get(i) {
        if inner == b'"' {
            return i.checked_add(1);
        }
        i = i.checked_add(if inner == b'\\' { 2 } else { 1 })?;
    }
    None
}

fn find_matching(source: &str, start: usize, open: u8, close: u8) -> Result<usize, String> {
    let bytes = source.as_bytes();
    let mut depth = 0_usize;
    let mut i = start;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'"' {
            i = skip_string_opt(bytes, i).ok_or("unclosed string literal")?;
            continue;
        }
        if byte == open {
            depth = next_idx(depth, 1)?;
        } else if byte == close {
            depth = depth.checked_sub(1).ok_or("unbalanced delimiters")?;
            if depth == 0 {
                return Ok(i);
            }
        }
        i = next_idx(i, 1)?;
    }
    Err(format!("unclosed {}", char::from(open)))
}

fn peel_wrappers(expr: &str) -> &str {
    let mut current = trim_ascii_ws(expr);
    loop {
        let pair = if current.starts_with('(') && current.ends_with(')') {
            Some((b'(', b')'))
        } else if current.starts_with('{') && current.ends_with('}') {
            Some((b'{', b'}'))
        } else {
            None
        };
        let Some((open, close)) = pair else {
            break;
        };
        let Some(last) = current.len().checked_sub(1) else {
            break;
        };
        if find_matching(current, 0, open, close).ok() == Some(last)
            && let Some(inner) = current.get(1..last)
        {
            current = trim_ascii_ws(inner);
        } else {
            break;
        }
    }
    current
}

fn split_top_level_implies(expr: &str) -> Option<(&str, &str)> {
    let bytes = expr.as_bytes();
    let mut depth = 0_usize;
    let mut found = None;
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'"' {
            i = skip_string_opt(bytes, i)?;
            continue;
        }
        match byte {
            b'(' | b'{' | b'[' => depth = depth.checked_add(1)?,
            b')' | b'}' | b']' => depth = depth.checked_sub(1)?,
            b';' if depth == 0 => return None,
            _ if depth == 0 && expr.get(i..).is_some_and(|r| r.starts_with("==>")) => {
                if found.is_none() {
                    found = Some(i);
                }
                i = i.checked_add(3)?;
                continue;
            }
            _ => {}
        }
        i = i.checked_add(1)?;
    }
    let pos = found?;
    let rhs_start = pos.checked_add(3)?;
    Some((expr.get(..pos)?, expr.get(rhs_start..)?))
}

fn split_top_level_chain<'a>(expr: &'a str, op: &str) -> Option<Vec<&'a str>> {
    let bytes = expr.as_bytes();
    let mut depth = 0_usize;
    let mut parts = Vec::new();
    let mut start = 0_usize;
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'"' {
            i = skip_string_opt(bytes, i)?;
            continue;
        }
        match byte {
            b'(' | b'{' | b'[' => depth = depth.checked_add(1)?,
            b')' | b'}' | b']' => depth = depth.checked_sub(1)?,
            b';' if depth == 0 => return None,
            _ if depth == 0 && expr.get(i..).is_some_and(|r| r.starts_with(op)) => {
                parts.push(expr.get(start..i)?);
                i = i.checked_add(op.len())?;
                start = i;
                continue;
            }
            _ => {}
        }
        i = i.checked_add(1)?;
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(expr.get(start..)?);
    Some(parts)
}

fn match_cmp_op(expr: &str, bytes: &[u8], i: usize) -> Option<(CmpOp, usize)> {
    let rest = expr.get(i..)?;
    let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
    if rest.starts_with("==") {
        let next = i.checked_add(2).and_then(|idx| bytes.get(idx)).copied();
        if !matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) && !matches!(next, Some(b'=' | b'>')) {
            return Some((CmpOp::Eq, 2));
        }
    } else if rest.starts_with("!=") {
        let next = i.checked_add(2).and_then(|idx| bytes.get(idx)).copied();
        if !matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) && next != Some(b'=') {
            return Some((CmpOp::Ne, 2));
        }
    } else if rest.starts_with("<=") {
        let next = i.checked_add(2).and_then(|idx| bytes.get(idx)).copied();
        if !matches!(prev, Some(b'<' | b'=')) && next != Some(b'=') {
            return Some((CmpOp::Le, 2));
        }
    } else if rest.starts_with(">=") {
        let next = i.checked_add(2).and_then(|idx| bytes.get(idx)).copied();
        if !matches!(prev, Some(b'>' | b'=')) && next != Some(b'=') {
            return Some((CmpOp::Ge, 2));
        }
    } else if rest.starts_with('<') {
        let next = i.checked_add(1).and_then(|idx| bytes.get(idx)).copied();
        if prev != Some(b'<') && !matches!(next, Some(b'=' | b'<')) {
            return Some((CmpOp::Lt, 1));
        }
    } else if rest.starts_with('>') {
        let next = i.checked_add(1).and_then(|idx| bytes.get(idx)).copied();
        if !matches!(prev, Some(b'>' | b'=' | b'-')) && !matches!(next, Some(b'=' | b'>')) {
            return Some((CmpOp::Gt, 1));
        }
    }
    None
}

fn split_top_level_cmp(expr: &str) -> Option<(CmpOp, &str, &str)> {
    let bytes = expr.as_bytes();
    let mut depth = 0_usize;
    let mut found: Option<(CmpOp, usize, usize)> = None;
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'"' {
            i = skip_string_opt(bytes, i)?;
            continue;
        }
        match byte {
            b'(' | b'{' | b'[' => depth = depth.checked_add(1)?,
            b')' | b'}' | b']' => depth = depth.checked_sub(1)?,
            _ if depth == 0 => {
                let rest = expr.get(i..)?;
                if rest.starts_with("&&")
                    || rest.starts_with("||")
                    || rest.starts_with("==>")
                    || byte == b';'
                {
                    return None;
                }
                if let Some((op, width)) = match_cmp_op(expr, bytes, i) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some((op, i, width));
                    i = i.checked_add(width)?;
                    continue;
                }
            }
            _ => {}
        }
        i = i.checked_add(1)?;
    }
    let (op, pos, width) = found?;
    let rhs_start = pos.checked_add(width)?;
    Some((op, expr.get(..pos)?, expr.get(rhs_start..)?))
}

fn trivial_truth_value(body: &str) -> Option<bool> {
    let current = peel_wrappers(body);
    if current.is_empty() || current == "true" {
        return Some(true);
    }
    if current == "false" {
        return Some(false);
    }
    if let Some((lhs, rhs)) = split_top_level_implies(current) {
        if trivial_truth_value(lhs) == Some(false) || trivial_truth_value(rhs) == Some(true) {
            return Some(true);
        }
        if trivial_truth_value(lhs) == Some(true) && trivial_truth_value(rhs) == Some(false) {
            return Some(false);
        }
        let left = canonical_ws(peel_wrappers(lhs));
        let right = canonical_ws(peel_wrappers(rhs));
        return (!left.is_empty() && left == right).then_some(true);
    }
    if let Some(parts) = split_top_level_chain(current, "||") {
        let mut all_false = true;
        for part in parts {
            match trivial_truth_value(part) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => all_false = false,
            }
        }
        return all_false.then_some(false);
    }
    if let Some(parts) = split_top_level_chain(current, "&&") {
        let mut all_true = true;
        for part in parts {
            match trivial_truth_value(part) {
                Some(false) => return Some(false),
                Some(true) => {}
                None => all_true = false,
            }
        }
        return all_true.then_some(true);
    }
    if let Some((op, lhs, rhs)) = split_top_level_cmp(current) {
        let left = canonical_ws(peel_wrappers(lhs));
        let right = canonical_ws(peel_wrappers(rhs));
        if !left.is_empty() && left == right {
            return Some(match op {
                CmpOp::Eq | CmpOp::Le | CmpOp::Ge => true,
                CmpOp::Ne | CmpOp::Lt | CmpOp::Gt => false,
            });
        }
        return None;
    }
    if let Some(rest) = current.strip_prefix('!') {
        return trivial_truth_value(rest).map(|value| !value);
    }
    None
}

fn is_trivial_body(body: &str) -> bool {
    trivial_truth_value(body).is_some()
}

fn split_top_level_commas(expr: &str) -> Vec<&str> {
    let bytes = expr.as_bytes();
    let mut depth = 0_usize;
    let mut parts = Vec::new();
    let mut start = 0_usize;
    let mut i = 0_usize;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'"' {
            if let Some(next) = skip_string_opt(bytes, i) {
                i = next;
                continue;
            }
            break;
        }
        match byte {
            b'(' | b'{' | b'[' => depth = depth.saturating_add(1),
            b')' | b'}' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if let Some(part) = expr.get(start..i) {
                    parts.push(part);
                }
                i = i.saturating_add(1);
                start = i;
                continue;
            }
            _ => {}
        }
        i = i.saturating_add(1);
    }
    if let Some(tail) = expr.get(start..) {
        parts.push(tail);
    }
    parts
}

fn is_trivial_next_body(body: &str) -> bool {
    let current = peel_wrappers(body);
    if matches!(current, "" | "self" | "true" | "false") {
        return true;
    }
    if let Some(after_any) = current.strip_prefix("any") {
        let rest = trim_ascii_ws(after_any);
        if rest.starts_with('{')
            && rest.ends_with('}')
            && let Some(last) = rest.len().checked_sub(1)
            && find_matching(rest, 0, b'{', b'}').ok() == Some(last)
            && let Some(inner) = rest.get(1..last)
        {
            return split_top_level_commas(inner)
                .into_iter()
                .all(is_trivial_next_body);
        }
    }
    false
}

fn skip_ws(bytes: &[u8], mut idx: usize) -> usize {
    while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
        idx = idx.saturating_add(1);
    }
    idx
}

fn read_ident(bytes: &[u8], start: usize) -> Option<(&str, usize)> {
    let &first = bytes.get(start)?;
    if !is_ident_start(first) {
        return None;
    }
    let mut end = start.saturating_add(1);
    while bytes.get(end).copied().is_some_and(is_ident_continue) {
        end = end.saturating_add(1);
    }
    bytes
        .get(start..end)
        .and_then(|raw| std::str::from_utf8(raw).ok())
        .map(|name| (name, end))
}

fn extract_model_block(stripped: &str, model: &str) -> Result<(String, String), String> {
    let bytes = stripped.as_bytes();
    let mut found = None;
    let mut i = 0_usize;
    while let Some(rest) = bytes.get(i..) {
        if rest.starts_with(b"model")
            && word_boundary_before(bytes, i)
            && bytes
                .get(i.saturating_add(5))
                .is_some_and(u8::is_ascii_whitespace)
        {
            let name_start = skip_ws(bytes, i.saturating_add(5));
            if let Some((name, after_name)) = read_ident(bytes, name_start) {
                let brace_pos = skip_ws(bytes, after_name);
                if name == model && bytes.get(brace_pos) == Some(&b'{') {
                    let close = find_matching(stripped, brace_pos, b'{', b'}')?;
                    if found.is_some() {
                        return Err(format!("duplicate model {model}"));
                    }
                    let after_close = next_idx(close, 1)?;
                    let body_start = next_idx(brace_pos, 1)?;
                    found = Some((
                        canonical_ws(slice(stripped, i..after_close)?),
                        slice(stripped, body_start..close)?.to_owned(),
                    ));
                    i = after_close;
                    continue;
                }
            }
        }
        i = next_idx(i, 1)?;
    }
    found.ok_or_else(|| format!("missing model {model}"))
}

fn extract_model_binding(model_body: &str, model: &str, field: &str) -> Result<String, String> {
    let bytes = model_body.as_bytes();
    let mut found = None;
    let mut i = 0_usize;
    while let Some(rest) = bytes.get(i..) {
        let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
        if rest.starts_with(field.as_bytes())
            && word_boundary_before(bytes, i)
            && prev != Some(b':')
        {
            let after = next_idx(i, field.len())?;
            if bytes.get(after).copied().is_some_and(is_ident_continue) {
                i = next_idx(i, 1)?;
                continue;
            }
            let eq = skip_ws(bytes, after);
            if bytes.get(eq) == Some(&b'=') {
                let value_start = skip_ws(bytes, next_idx(eq, 1)?);
                let semi_rel = slice_from(model_body, value_start)?
                    .find(';')
                    .ok_or_else(|| format!("{model}: unterminated {field} binding"))?;
                let semi = next_idx(value_start, semi_rel)?;
                let target = trim_ascii_ws(slice(model_body, value_start..semi)?);
                let Some(action_name) = target.strip_prefix("State::") else {
                    return Err(format!("{model}: invalid {field} binding {target}"));
                };
                if !is_valid_ident(action_name) {
                    return Err(format!("{model}: invalid {field} binding {target}"));
                }
                if found.replace(action_name.to_owned()).is_some() {
                    return Err(format!("{model}: duplicate {field} binding"));
                }
                i = next_idx(semi, 1)?;
                continue;
            }
        }
        i = next_idx(i, 1)?;
    }
    found.ok_or_else(|| format!("{model}: missing {field} binding"))
}

fn extract_obligations(model_body: &str, model: &str) -> Result<BTreeSet<String>, String> {
    let bytes = model_body.as_bytes();
    let mut obligations = BTreeSet::new();
    for field in ["invariants", "inductive", "step_properties"] {
        let mut i = 0_usize;
        while let Some(rest) = bytes.get(i..) {
            if rest.starts_with(field.as_bytes()) && word_boundary_before(bytes, i) {
                let after = next_idx(i, field.len())?;
                if bytes.get(after).copied().is_some_and(is_ident_continue) {
                    i = next_idx(i, 1)?;
                    continue;
                }
                let eq = skip_ws(bytes, after);
                if bytes.get(eq) == Some(&b'=') {
                    let open = skip_ws(bytes, next_idx(eq, 1)?);
                    if bytes.get(open) == Some(&b'[') {
                        let close = find_matching(model_body, open, b'[', b']')?;
                        let list_start = next_idx(open, 1)?;
                        for raw in slice(model_body, list_start..close)?.split(',') {
                            let item = trim_ascii_ws(raw);
                            if item.is_empty() {
                                continue;
                            }
                            if !is_valid_state_ref(item) {
                                return Err(format!("{model}: invalid obligation {item}"));
                            }
                            obligations.insert(item.to_owned());
                        }
                        i = next_idx(close, 1)?;
                        continue;
                    }
                }
            }
            i = next_idx(i, 1)?;
        }
    }
    if obligations.is_empty() {
        return Err(format!("{model}: no declared obligations"));
    }
    Ok(obligations)
}

fn extract_items(
    stripped: &str,
    keyword: &str,
) -> Result<BTreeMap<String, (String, String)>, String> {
    let bytes = stripped.as_bytes();
    let kw = keyword.as_bytes();
    let mut items = BTreeMap::new();
    let mut i = 0_usize;
    while let Some(rest) = bytes.get(i..) {
        if rest.starts_with(kw)
            && word_boundary_before(bytes, i)
            && bytes
                .get(next_idx(i, kw.len())?)
                .is_some_and(u8::is_ascii_whitespace)
        {
            let name_start = skip_ws(bytes, next_idx(i, kw.len())?);
            if let Some((name, after_name)) = read_ident(bytes, name_start) {
                let paren = skip_ws(bytes, after_name);
                if bytes.get(paren) == Some(&b'(') {
                    let paren_end = find_matching(stripped, paren, b'(', b')')?;
                    let after_paren = next_idx(paren_end, 1)?;
                    let brace_rel = slice_from(stripped, after_paren)?
                        .find('{')
                        .ok_or_else(|| format!("missing body for {keyword} {name}"))?;
                    let brace_open = next_idx(after_paren, brace_rel)?;
                    let brace_end = find_matching(stripped, brace_open, b'{', b'}')?;
                    let after_brace = next_idx(brace_end, 1)?;
                    let body_start = next_idx(brace_open, 1)?;
                    let full = canonical_ws(slice(stripped, i..after_brace)?);
                    let body = canonical_ws(slice(stripped, body_start..brace_end)?);
                    if items.insert(name.to_owned(), (full, body)).is_some() {
                        return Err(format!("duplicate {keyword} {name}"));
                    }
                    i = after_brace;
                    continue;
                }
            }
        }
        i = next_idx(i, 1)?;
    }
    Ok(items)
}

pub(super) fn extract(source: &str, model: &str) -> Result<PinnedSpockModel, String> {
    let stripped = strip_comments(source)?;
    let (model_block, model_body) = extract_model_block(&stripped, model)?;
    let init_binding = extract_model_binding(&model_body, model, "init")?;
    let next_binding = extract_model_binding(&model_body, model, "next")?;
    if init_binding != "init" || next_binding != "next" {
        return Err(format!(
            "{model}: init and next bindings must reference State::init and State::next"
        ));
    }
    let obligations = extract_obligations(&model_body, model)?;
    let fns = extract_items(&stripped, "fn")?;
    let raw_actions = extract_items(&stripped, "action")?;
    let Some((_, init_body)) = raw_actions.get(&init_binding) else {
        return Err(format!("{model}: missing init action"));
    };
    let Some((_, next_body)) = raw_actions.get(&next_binding) else {
        return Err(format!("{model}: missing next action"));
    };
    if peel_wrappers(init_body).is_empty() {
        return Err(format!("{model}: empty init action body"));
    }
    if is_trivial_next_body(next_body) {
        return Err(format!("{model}: trivial or empty next action body"));
    }
    let mut obligation_statements = BTreeMap::new();
    for obligation in obligations {
        let fn_name = obligation
            .strip_prefix("State::")
            .ok_or_else(|| format!("invalid obligation {obligation}"))?;
        let (full, body) = fns
            .get(fn_name)
            .ok_or_else(|| format!("missing obligation fn {obligation}"))?;
        if is_trivial_body(body) {
            return Err(format!("trivial obligation body for {obligation}"));
        }
        obligation_statements.insert(obligation, sha256(full));
    }
    let actions: BTreeMap<String, String> = raw_actions
        .into_iter()
        .map(|(name, (full, _))| (name, sha256(&full)))
        .collect();
    let helpers: BTreeMap<String, String> = fns
        .into_iter()
        .map(|(name, (full, _))| (name, sha256(&full)))
        .collect();
    let model_sha256 = sha256(&model_block);
    let source_sha256 = sha256(&canonical_ws(&stripped));
    let payload = super::canonical_json(&SpecPayload {
        actions: &actions,
        helpers: &helpers,
        model_sha256: &model_sha256,
        obligations: &obligation_statements,
        source_sha256: &source_sha256,
    })?;
    Ok(PinnedSpockModel {
        model: model.to_owned(),
        obligation_statements,
        specification_sha256: sha256(&payload),
    })
}

impl Registry {
    pub(super) fn read(root: &Path, expected_ids: &[String]) -> Result<Self, String> {
        let path = super::PINNED_SPOCK_OBLIGATIONS;
        let raw = crate::workspace_policy::read(&root.join(path))?;
        let parsed = parse_spock_obligations(&raw)?;
        let expected: BTreeSet<&str> = expected_ids.iter().map(String::as_str).collect();
        let actual: BTreeSet<&str> = parsed.keys().map(String::as_str).collect();
        if actual != expected {
            return Err(format!(
                "{path}: pinned Spock units differ from enrolled protocol models"
            ));
        }
        Ok(Self(parsed))
    }

    pub(super) fn check(
        &self,
        unit_id: &str,
        model: &str,
        source: &str,
    ) -> Result<PinnedSpockModel, String> {
        let pinned = self
            .0
            .get(unit_id)
            .ok_or_else(|| format!("{unit_id}: missing pinned Spock obligations"))?;
        let extracted = extract(source, model).map_err(|error| format!("{unit_id}: {error}"))?;
        if extracted != *pinned {
            return Err(format!(
                "{unit_id}: Spock obligation statements or specification digest drifted from {}",
                super::PINNED_SPOCK_OBLIGATIONS
            ));
        }
        Ok(extracted)
    }
}

#[cfg(test)]
mod tests {
    use super::{Registry, extract};
    use std::path::Path;

    fn load_registry(root: &Path) -> Result<Registry, String> {
        Registry::read(
            root,
            &[
                "spock:prove:approval",
                "spock:prove:commitment",
                "spock:prove:derived-aggregate",
                "spock:prove:external-work",
                "spock:prove:handoff",
                "spock:prove:outbox",
                "spock:prove:overlay",
                "spock:prove:quantity-ledger",
                "spock:prove:reconciliation",
                "spock:prove:reversal-chain",
                "spock:prove:reversal-race",
                "spock:prove:search-deletions",
                "spock:prove:tallies",
                "spock:prove:timers",
                "spock:prove:visibility",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn all_enrolled_spock_models_match_pins() -> Result<(), String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = load_registry(&root)?;
        for (unit_id, rel, model) in [
            (
                "spock:prove:commitment",
                "formal/spock/commitment.spock",
                "transfer",
            ),
            (
                "spock:prove:reconciliation",
                "formal/spock/reconciliation.spock",
                "reconcile",
            ),
            (
                "spock:prove:handoff",
                "formal/spock/handoff.spock",
                "handoff",
            ),
            (
                "spock:prove:quantity-ledger",
                "verification/kernel-v2/models/quantity-ledger.spock",
                "quantity",
            ),
            (
                "spock:prove:approval",
                "verification/kernel-v2/models/approval.spock",
                "approval",
            ),
            (
                "spock:prove:visibility",
                "verification/kernel-v2/models/visibility.spock",
                "visibility",
            ),
            (
                "spock:prove:timers",
                "verification/kernel-v2/models/timers.spock",
                "timers",
            ),
            (
                "spock:prove:overlay",
                "verification/kernel-v2/models/overlay.spock",
                "overlay",
            ),
            (
                "spock:prove:outbox",
                "verification/kernel-v2/models/outbox.spock",
                "outbox",
            ),
            (
                "spock:prove:external-work",
                "verification/kernel-v2/models/external-work.spock",
                "external_work",
            ),
            (
                "spock:prove:search-deletions",
                "verification/kernel-v2/models/search-deletions.spock",
                "search_deletions",
            ),
            (
                "spock:prove:derived-aggregate",
                "verification/kernel-v2/models/derived-aggregate.spock",
                "derived_aggregate",
            ),
            (
                "spock:prove:reversal-chain",
                "verification/kernel-v2/models/reversal-chain.spock",
                "reversal_chain",
            ),
            (
                "spock:prove:reversal-race",
                "verification/kernel-v2/models/reversal-race.spock",
                "reversal_race",
            ),
            (
                "spock:prove:tallies",
                "verification/kernel-v2/models/tallies.spock",
                "tallies",
            ),
        ] {
            let text = std::fs::read_to_string(root.join(rel)).map_err(|e| e.to_string())?;
            assert!(registry.check(unit_id, model, &text).is_ok(), "{unit_id}");
        }
        Ok(())
    }

    #[test]
    fn trivial_invariant_or_weakened_helper_is_rejected() -> Result<(), String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = load_registry(&root)?;
        let spec_path = root.join("verification/kernel-v2/models/quantity-ledger.spock");
        let source = std::fs::read_to_string(&spec_path).map_err(|e| e.to_string())?;
        for trivial in [
            "true",
            "(true)",
            "{ true }",
            "{ ( { true } ) }",
            "!false",
            "!{ (false) }",
            "1 == 1",
            "{ (1) == { 1 } }",
            "true && true",
            "true || valid(self.data.gross)",
            "valid(self.data.gross) || true",
            "valid(self.data.gross) ==> true",
            "self.data.now <= self.data.now",
            "self.data.now >= self.data.now",
            "!(self.data.now != self.data.now)",
        ] {
            let gutted = source.replace(
                "fn partial(self) -> Bool { valid(self.data.gross) && valid(self.data.net) }",
                &format!("fn partial(self) -> Bool {{ {trivial} }}"),
            );
            assert!(extract(&gutted, "quantity").is_err(), "{trivial}");
        }
        let gutted_helper = source.replace(
            "fn valid(r: Reservation) -> Bool {",
            "fn valid(r: Reservation) -> Bool { true } fn unused_orig(r: Reservation) -> Bool {",
        );
        assert!(
            registry
                .check("spock:prove:quantity-ledger", "quantity", &gutted_helper)
                .is_err()
        );
        let noop_next = source.replace(
            "action next(self) -> State {",
            "action next(self) -> State { self } action unused_next(self) -> State {",
        );
        assert!(extract(&noop_next, "quantity").is_err());
        let any_noop_next = source.replace(
            "action next(self) -> State {",
            "action next(self) -> State { any { self } } action unused_next(self) -> State {",
        );
        assert!(extract(&any_noop_next, "quantity").is_err());
        let idle_binding = source.replace("next = State::next;", "next = State::idle;");
        assert!(extract(&idle_binding, "quantity").is_err());
        let idle_init_binding = source.replace("init = State::init;", "init = State::idle;");
        assert!(extract(&idle_init_binding, "quantity").is_err());
        let dropped = source.replace(
            "invariants = [State::conserved, State::funded, State::remainders, State::partial];",
            "invariants = [State::conserved, State::funded, State::remainders];",
        );
        assert!(
            registry
                .check("spock:prove:quantity-ledger", "quantity", &dropped)
                .is_err()
        );
        Ok(())
    }
}
