use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PinnedSpockModel {
    pub(super) model: String,
    pub(super) obligation_statements: BTreeMap<String, String>,
    pub(super) specification_sha256: String,
}

#[derive(Serialize)]
struct SpecPayload<'a> {
    helpers: &'a BTreeMap<String, String>,
    model_sha256: &'a str,
    obligations: &'a BTreeMap<String, String>,
}

pub(super) struct Registry(BTreeMap<String, PinnedSpockModel>);

fn sha256(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn canonical_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn word_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx.checked_sub(1)
        .and_then(|prev| bytes.get(prev))
        .is_none_or(|&byte| !is_ident_continue(byte))
}

fn slice<'a>(text: &'a str, range: std::ops::Range<usize>) -> Result<&'a str, String> {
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

fn find_matching(source: &str, start: usize, open: u8, close: u8) -> Result<usize, String> {
    let bytes = source.as_bytes();
    let mut depth = 0_usize;
    let mut i = start;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'"' {
            i = next_idx(i, 1)?;
            while let Some(&inner) = bytes.get(i) {
                if inner == b'"' {
                    break;
                }
                let step = if inner == b'\\' { 2 } else { 1 };
                i = next_idx(i, step)?;
            }
            if bytes.get(i) != Some(&b'"') {
                return Err("unclosed string literal".to_owned());
            }
        } else if byte == open {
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

fn is_trivial_body(body: &str) -> bool {
    let mut current = body.trim();
    while current.starts_with('(') && current.ends_with(')') {
        let Some(last) = current.len().checked_sub(1) else {
            break;
        };
        if find_matching(current, 0, b'(', b')').ok() == Some(last) {
            if let Some(inner) = current.get(1..last) {
                current = inner.trim();
            } else {
                break;
            }
        } else {
            break;
        }
    }
    matches!(current, "" | "true" | "false")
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
                            let item = raw.trim();
                            if item.is_empty() {
                                continue;
                            }
                            let Some(name) = item.strip_prefix("State::") else {
                                return Err(format!("{model}: invalid obligation {item}"));
                            };
                            let valid =
                                name.as_bytes().first().copied().is_some_and(is_ident_start)
                                    && name.bytes().all(is_ident_continue);
                            if !valid {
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

fn extract_fns(stripped: &str) -> Result<BTreeMap<String, (String, String)>, String> {
    let bytes = stripped.as_bytes();
    let mut fns = BTreeMap::new();
    let mut i = 0_usize;
    while let Some(rest) = bytes.get(i..) {
        if rest.starts_with(b"fn")
            && word_boundary_before(bytes, i)
            && bytes
                .get(i.saturating_add(2))
                .is_some_and(u8::is_ascii_whitespace)
        {
            let name_start = skip_ws(bytes, i.saturating_add(2));
            if let Some((name, after_name)) = read_ident(bytes, name_start) {
                let paren = skip_ws(bytes, after_name);
                if bytes.get(paren) == Some(&b'(') {
                    let paren_end = find_matching(stripped, paren, b'(', b')')?;
                    let after_paren = next_idx(paren_end, 1)?;
                    let brace_rel = slice_from(stripped, after_paren)?
                        .find('{')
                        .ok_or_else(|| format!("missing body for fn {name}"))?;
                    let brace_open = next_idx(after_paren, brace_rel)?;
                    let brace_end = find_matching(stripped, brace_open, b'{', b'}')?;
                    let after_brace = next_idx(brace_end, 1)?;
                    let body_start = next_idx(brace_open, 1)?;
                    let full = canonical_ws(slice(stripped, i..after_brace)?);
                    let body = canonical_ws(slice(stripped, body_start..brace_end)?);
                    if fns.insert(name.to_owned(), (full, body)).is_some() {
                        return Err(format!("duplicate fn {name}"));
                    }
                    i = after_brace;
                    continue;
                }
            }
        }
        i = next_idx(i, 1)?;
    }
    Ok(fns)
}

pub(super) fn extract(source: &str, model: &str) -> Result<PinnedSpockModel, String> {
    let stripped = strip_comments(source)?;
    let (model_block, model_body) = extract_model_block(&stripped, model)?;
    let obligations = extract_obligations(&model_body, model)?;
    let fns = extract_fns(&stripped)?;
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
    let helpers: BTreeMap<String, String> = fns
        .into_iter()
        .map(|(name, (full, _))| (name, sha256(&full)))
        .collect();
    let model_sha256 = sha256(&model_block);
    let payload = super::canonical_json(&SpecPayload {
        helpers: &helpers,
        model_sha256: &model_sha256,
        obligations: &obligation_statements,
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
        let parsed: BTreeMap<String, PinnedSpockModel> =
            serde_json::from_str(&raw).map_err(|error| format!("{path}: {error}"))?;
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

    #[test]
    fn trivial_invariant_or_weakened_helper_is_rejected() -> Result<(), String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let spec_path = root.join("verification/kernel-v2/models/quantity-ledger.spock");
        let source = std::fs::read_to_string(&spec_path).map_err(|e| e.to_string())?;
        let registry = Registry::read(
            &root,
            &[
                "spock:prove:approval",
                "spock:prove:commitment",
                "spock:prove:handoff",
                "spock:prove:outbox",
                "spock:prove:overlay",
                "spock:prove:quantity-ledger",
                "spock:prove:reconciliation",
                "spock:prove:timers",
                "spock:prove:visibility",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        )?;
        assert!(
            registry
                .check("spock:prove:quantity-ledger", "quantity", &source)
                .is_ok()
        );
        let gutted = source.replace(
            "fn partial(self) -> Bool { valid(self.data.gross) && valid(self.data.net) }",
            "fn partial(self) -> Bool { true }",
        );
        assert!(extract(&gutted, "quantity").is_err());
        let parenthesized = source.replace(
            "fn partial(self) -> Bool { valid(self.data.gross) && valid(self.data.net) }",
            "fn partial(self) -> Bool { (true) }",
        );
        assert!(extract(&parenthesized, "quantity").is_err());
        let gutted_helper = source.replace(
            "fn valid(r: Reservation) -> Bool {",
            "fn valid(r: Reservation) -> Bool { true } fn unused_orig(r: Reservation) -> Bool {",
        );
        assert!(
            registry
                .check("spock:prove:quantity-ledger", "quantity", &gutted_helper)
                .is_err()
        );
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
