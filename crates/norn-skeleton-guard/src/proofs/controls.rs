use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use proc_macro2::{TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::contracts::unique_keys;
use super::results;
use std::time::Duration;

use super::tools::{Resolved, capture_with_timeout};
use super::units::Execution;

pub(crate) const MANIFEST_PATH: &str = "verification/engine/formal-controls.json";
pub(super) const POLICY_PATH: &str = "crates/norn-checker/src/proof_policy.json";
pub(super) const CONTROL_FLAGS: [&str; 6] = [
    "--crate-type=lib",
    "--edition=2024",
    "--no-cheating",
    "--num-threads",
    "1",
    "-Zcrate-attr=verus::untrusted",
];
const VERUS_CONTRACT_ATTR: &str = "#[cfg_attr(verus_keep_ghost, verus_spec(";
const REPORT_SCOPE: &str = "sampled implementation mutations";

static WORK_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Manifest {
    pub(super) schema: u32,
    pub(super) policy: String,
    pub(super) controls: Vec<ControlCase>,
    #[serde(deserialize_with = "unique_keys")]
    pub(super) bridges: BTreeMap<String, BridgeSpec>,
    #[serde(deserialize_with = "unique_keys")]
    pub(super) local_compositions: BTreeMap<String, BridgeSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct ControlCase {
    pub(super) name: String,
    pub(super) law: String,
    pub(super) module: String,
    pub(super) function: String,
    pub(super) before: String,
    pub(super) after: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct FaultSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) target: Option<String>,
    pub(super) before: String,
    pub(super) after: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct QuerySpec {
    pub(super) mode: String,
    #[serde(default, deserialize_with = "unique_keys")]
    pub(super) faults: BTreeMap<String, FaultSpec>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum FailureKind {
    #[default]
    Postcondition,
    AssertionOrPostcondition,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct BridgeSpec {
    pub(super) path: String,
    pub(super) link: String,
    pub(super) files: Vec<String>,
    pub(super) scope: String,
    #[serde(deserialize_with = "unique_keys")]
    pub(super) queries: BTreeMap<String, QuerySpec>,
    pub(super) assumptions: Vec<String>,
    pub(super) open_steps: Vec<String>,
    #[serde(default)]
    pub(super) failure_kind: FailureKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum BridgeGroup {
    Handoff,
    LocalComposition,
}

impl BridgeGroup {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Handoff => "handoff",
            Self::LocalComposition => "local_composition",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ControlRecord {
    pub law: String,
    pub module: String,
    pub function: String,
    pub mutant_sha256: String,
    pub failure: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct QueryRecord {
    pub mode: String,
    pub statement_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RejectedMutantRecord {
    pub function: String,
    pub mutant_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct BridgeRecord {
    pub link: String,
    pub scope: String,
    pub inputs_sha256: BTreeMap<String, String>,
    pub queries: BTreeMap<String, QueryRecord>,
    pub rejected_mutants: BTreeMap<String, RejectedMutantRecord>,
    pub assumptions: Vec<String>,
    pub open_steps: Vec<String>,
    pub implementation_correspondence: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ControlsReport {
    pub scope: String,
    pub policy_sha256: String,
    pub modules: BTreeMap<String, String>,
    pub controls: BTreeMap<String, ControlRecord>,
    pub handoffs: BTreeMap<String, BridgeRecord>,
    pub local_compositions: BTreeMap<String, BridgeRecord>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum CachedPayload {
    ControlModule {
        module: String,
        module_sha256: String,
        controls: BTreeMap<String, ControlRecord>,
    },
    ControlBridge {
        group: BridgeGroup,
        name: String,
        bridge: Box<BridgeRecord>,
    },
}

#[derive(Deserialize)]
struct Policy {
    laws: BTreeMap<String, serde_json::Value>,
}

pub(super) struct LoadedManifest {
    pub(super) policy_sha256: String,
    pub(super) modules: BTreeMap<String, Vec<ControlCase>>,
    pub(super) bridges: BTreeMap<String, BridgeSpec>,
    pub(super) local_compositions: BTreeMap<String, BridgeSpec>,
}

struct TempWorkDir(PathBuf);

impl TempWorkDir {
    fn create(prefix: &str) -> Result<Self, String> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64_u32 {
            let seq = WORK_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("{prefix}-{pid}-{seq}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(format!("create temp dir {}: {err}", path.display())),
            }
        }
        Err(format!("failed to allocate temp dir for {prefix}"))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let manifest: Manifest =
        serde_json::from_str(text).map_err(|err| format!("{MANIFEST_PATH}: {err}"))?;
    if manifest.schema != 1 {
        return Err(format!(
            "{MANIFEST_PATH}: unsupported schema {}",
            manifest.schema
        ));
    }
    if manifest.controls.is_empty()
        || manifest.bridges.is_empty()
        || manifest.local_compositions.is_empty()
    {
        return Err(format!("{MANIFEST_PATH}: empty control list"));
    }
    let mut names = BTreeSet::new();
    if let Some(case) = manifest
        .controls
        .iter()
        .find(|case| !names.insert(&case.name))
    {
        return Err(format!("{MANIFEST_PATH}: duplicate control {}", case.name));
    }
    Ok(manifest)
}

pub(super) fn load_manifest(
    root: &Path,
    enrolled_modules: &[String],
) -> Result<LoadedManifest, String> {
    let manifest = parse_manifest(&crate::workspace_policy::read(&root.join(MANIFEST_PATH))?)?;
    if manifest.policy != POLICY_PATH {
        return Err(format!(
            "{MANIFEST_PATH}: unexpected policy path {}",
            manifest.policy
        ));
    }
    let policy_bytes = std::fs::read(root.join(POLICY_PATH))
        .map_err(|err| format!("read {POLICY_PATH}: {err}"))?;
    let policy: Policy =
        serde_json::from_slice(&policy_bytes).map_err(|err| format!("{POLICY_PATH}: {err}"))?;
    let policy_laws: BTreeSet<&str> = policy.laws.keys().map(String::as_str).collect();
    let control_laws: BTreeSet<&str> = manifest.controls.iter().map(|c| c.law.as_str()).collect();
    if control_laws != policy_laws {
        return Err("each required law needs a negative control".to_owned());
    }
    let enrolled: BTreeSet<&str> = enrolled_modules.iter().map(String::as_str).collect();
    let mut modules: BTreeMap<String, Vec<ControlCase>> = BTreeMap::new();
    for case in manifest.controls {
        if !enrolled.contains(case.module.as_str()) {
            return Err(format!("{}: unregistered module", case.name));
        }
        modules.entry(case.module.clone()).or_default().push(case);
    }
    if manifest
        .bridges
        .keys()
        .any(|key| manifest.local_compositions.contains_key(key))
    {
        return Err("ambiguous composition identity".to_owned());
    }
    Ok(LoadedManifest {
        policy_sha256: sha256_hex(&policy_bytes),
        modules,
        bridges: manifest.bridges,
        local_compositions: manifest.local_compositions,
    })
}

fn line_number(source: &str, offset: usize) -> Result<usize, String> {
    let prefix = source
        .get(..offset)
        .ok_or_else(|| "offset out of bounds".to_owned())?;
    let newlines = prefix.bytes().filter(|&b| b == b'\n').count();
    newlines
        .checked_add(1)
        .ok_or_else(|| "line number overflow".to_owned())
}

fn next_char_boundary(source: &str, start: usize) -> usize {
    let mut cursor = start;
    while cursor < source.len() && !source.is_char_boundary(cursor) {
        cursor = cursor.saturating_add(1);
    }
    cursor
}

fn find_fn_decl(source: &str, name: &str) -> Result<(usize, usize), String> {
    let needle = format!("fn {name}");
    let mut hits = Vec::new();
    let mut search_from = 0_usize;
    while let Some(tail) = source.get(search_from..) {
        let Some(rel) = tail.find(&needle) else {
            break;
        };
        let Some(idx) = search_from.checked_add(rel) else {
            return Err(format!("{name}: offset overflow"));
        };
        search_from = match idx.checked_add(1) {
            Some(next) => next_char_boundary(source, next),
            None => break,
        };
        let word_boundary = source
            .get(..idx)
            .and_then(|before| before.chars().next_back())
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if !word_boundary {
            continue;
        }
        let Some(after) = idx.checked_add(needle.len()) else {
            continue;
        };
        let Some(rest) = source.get(after..) else {
            continue;
        };
        if rest.starts_with('(') {
            if let Some(end) = after.checked_add(1) {
                hits.push((idx, end));
            }
        } else if let Some(after_lt) = rest.strip_prefix('<') {
            let mut close = None;
            for (offset, ch) in after_lt.char_indices() {
                if ch == '\n' {
                    break;
                }
                if ch == '>' {
                    close = Some(offset);
                    break;
                }
            }
            if let Some(close_offset) = close
                && close_offset > 0
                && let Some(after_gt_rel) = close_offset.checked_add(1)
                && after_lt
                    .get(after_gt_rel..)
                    .is_some_and(|s| s.starts_with('('))
                && let Some(end) = after
                    .checked_add(1)
                    .and_then(|v| v.checked_add(after_gt_rel))
                    .and_then(|v| v.checked_add(1))
            {
                hits.push((idx, end));
            }
        }
    }
    match hits.as_slice() {
        [single] => Ok(*single),
        _ => Err(format!(
            "{name}: expected one executable function declaration, found {}",
            hits.len()
        )),
    }
}

pub(super) fn declares(source: &str, function: &str) -> Result<bool, String> {
    let tokens: TokenStream = source
        .parse()
        .map_err(|error| format!("{function}: {error}"))?;
    Ok(declared(tokens, function))
}

fn declared(tokens: TokenStream, function: &str) -> bool {
    let mut keyword = false;
    for token in tokens {
        let found = match &token {
            TokenTree::Ident(ident) => keyword && crate::production_ast::name(ident) == function,
            TokenTree::Group(group) => declared(group.stream(), function),
            TokenTree::Punct(_) | TokenTree::Literal(_) => false,
        };
        if found {
            return true;
        }
        keyword = matches!(&token, TokenTree::Ident(ident) if ident == "fn");
    }
    false
}

pub(super) fn mutate_body(
    source: &str,
    function: &str,
    before: &str,
    after: &str,
) -> Result<(String, usize), String> {
    if before.is_empty() || before == after {
        return Err(format!(
            "{function}: expected one executable function and a nontrivial change"
        ));
    }
    let (start, _) = find_fn_decl(source, function)?;
    let prefix = source
        .get(..start)
        .ok_or_else(|| format!("{function}: invalid start offset"))?;
    let line_start = prefix.rfind('\n').map_or(0, |pos| pos.saturating_add(1));
    let indent_slice = source
        .get(line_start..start)
        .ok_or_else(|| format!("{function}: invalid indent slice"))?;
    let indent_len = indent_slice
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = indent_slice
        .get(..indent_len)
        .ok_or_else(|| format!("{function}: invalid indent"))?;
    let close_marker = format!("\n{indent}}}");
    let tail = source
        .get(start..)
        .ok_or_else(|| format!("{function}: invalid tail slice"))?;
    let rel_end = tail
        .find(&close_marker)
        .ok_or_else(|| format!("{function}: closing brace not found"))?;
    let end = start
        .checked_add(rel_end)
        .ok_or_else(|| format!("{function}: end offset overflow"))?;
    let body = source
        .get(start..end)
        .ok_or_else(|| format!("{function}: invalid body slice"))?;
    if body.matches(before).count() != 1 {
        return Err(format!("{function}: mutation site changed"));
    }
    let head = source
        .get(..start)
        .ok_or_else(|| format!("{function}: invalid head slice"))?;
    let rest = source
        .get(end..)
        .ok_or_else(|| format!("{function}: invalid rest slice"))?;
    let mut result = String::with_capacity(
        source
            .len()
            .saturating_sub(before.len())
            .saturating_add(after.len()),
    );
    result.push_str(head);
    result.push_str(&body.replacen(before, after, 1));
    result.push_str(rest);
    Ok((result, start))
}

pub(super) fn mutate(
    source: &str,
    function: &str,
    before: &str,
    after: &str,
) -> Result<(String, RangeInclusive<usize>), String> {
    let (result, start) = mutate_body(source, function, before, after)?;
    let prefix = source
        .get(..start)
        .ok_or_else(|| format!("{function}: invalid start offset"))?;
    let contract = prefix
        .rfind(VERUS_CONTRACT_ATTR)
        .ok_or_else(|| format!("{function}: missing verus_spec attribute"))?;
    let first_line = line_number(source, contract)?;
    let last_line = line_number(source, start)?;
    Ok((result, first_line..=last_line))
}

fn bridge_function(source: &str, symbol: &str) -> Result<(usize, usize, usize), String> {
    let (decl_start, decl_end) = find_fn_decl(source, symbol)?;
    let after_decl = source
        .get(decl_end..)
        .ok_or_else(|| format!("{symbol}: invalid declaration offset"))?;
    let rel_start = after_decl
        .find("\n    {")
        .ok_or_else(|| format!("{symbol}: missing bridge function body open"))?;
    let start = decl_end
        .checked_add(rel_start)
        .ok_or_else(|| format!("{symbol}: body start overflow"))?;
    let after_start = source
        .get(start..)
        .ok_or_else(|| format!("{symbol}: invalid body start"))?;
    let rel_end = after_start
        .find("\n    }")
        .ok_or_else(|| format!("{symbol}: missing bridge function body close"))?;
    let end = start
        .checked_add(rel_end)
        .ok_or_else(|| format!("{symbol}: body end overflow"))?;
    Ok((decl_start, start, end))
}

pub(super) fn mutate_bridge(
    source: &str,
    symbol: &str,
    fault: &FaultSpec,
) -> Result<String, String> {
    let (_, left, right) = bridge_function(source, fault.target.as_deref().unwrap_or(symbol))?;
    let invalid = || format!("{symbol}: invalid implementation slice");
    let implementation = source.get(left..right).ok_or_else(invalid)?;
    if fault.before.is_empty()
        || fault.before == fault.after
        || implementation.matches(&fault.before).count() != 1
    {
        return Err(format!("{symbol}: missing, inert or ambiguous edit"));
    }
    let head = source.get(..left).ok_or_else(invalid)?;
    let tail = source.get(right..).ok_or_else(invalid)?;
    let changed = implementation.replacen(&fault.before, &fault.after, 1);
    Ok([head, &changed, tail].concat())
}

pub(super) fn bridge_material(
    root: &Path,
    key: &str,
    spec: &BridgeSpec,
) -> Result<(BridgeRecord, BTreeMap<String, String>), String> {
    let source = crate::workspace_policy::read(&root.join(&spec.path))?;
    let mut inputs_sha256 = BTreeMap::new();
    for file in &spec.files {
        let bytes = std::fs::read(root.join(file)).map_err(|err| format!("read {file}: {err}"))?;
        inputs_sha256.insert(file.clone(), sha256_hex(&bytes));
    }
    let mut queries = BTreeMap::new();
    let mut mutants = BTreeMap::new();
    let mut rejected_mutants = BTreeMap::new();
    for (symbol, query) in &spec.queries {
        let (decl_start, body_start, _) = bridge_function(&source, symbol)?;
        let statement = source
            .get(decl_start..body_start)
            .ok_or_else(|| format!("{key}: invalid statement slice for {symbol}"))?;
        if !statement.contains("ensures") || (query.mode == "exec" && query.faults.is_empty()) {
            return Err(format!("{key}: no contract or mutations for {symbol}"));
        }
        queries.insert(
            symbol.clone(),
            QueryRecord {
                mode: query.mode.clone(),
                statement_sha256: sha256_hex(statement.as_bytes()),
            },
        );
        for (fault_name, fault) in &query.faults {
            let changed = mutate_bridge(&source, symbol, fault)
                .map_err(|error| format!("{fault_name}: {error}"))?;
            if mutants.contains_key(fault_name) {
                return Err(format!("{fault_name}: duplicate handoff control"));
            }
            rejected_mutants.insert(
                fault_name.clone(),
                RejectedMutantRecord {
                    function: symbol.clone(),
                    mutant_sha256: sha256_hex(changed.as_bytes()),
                },
            );
            mutants.insert(fault_name.clone(), changed);
        }
    }
    let record = BridgeRecord {
        link: spec.link.clone(),
        scope: spec.scope.clone(),
        inputs_sha256,
        queries,
        rejected_mutants,
        assumptions: spec.assumptions.clone(),
        open_steps: spec.open_steps.clone(),
        implementation_correspondence: "structural".to_owned(),
    };
    Ok((record, mutants))
}

fn parse_ascii_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_verus_summaries(output: &str) -> Vec<(u64, u64)> {
    let mut summaries = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let Some(rest) = line.strip_prefix("verification results:: ") else {
            continue;
        };
        let Some((verified_str, err_part)) = rest.split_once(" verified, ") else {
            continue;
        };
        let Some(errors_str) = err_part
            .strip_suffix(" errors")
            .or_else(|| err_part.strip_suffix(" error"))
        else {
            continue;
        };
        if let (Some(verified), Some(errors)) =
            (parse_ascii_u64(verified_str), parse_ascii_u64(errors_str))
        {
            summaries.push((verified, errors));
        }
    }
    summaries
}

fn diagnostic_header(line: &str) -> Option<(&'static str, &str)> {
    for kind in ["error", "warning", "note"] {
        let Some(rest) = line.strip_prefix(kind) else {
            continue;
        };
        if let Some(after) = rest.strip_prefix(": ") {
            return Some((kind, after));
        }
        if let Some(bracketed) = rest.strip_prefix('[')
            && let Some((code, after)) = bracketed.split_once("]: ")
            && !code.contains('\n')
        {
            return Some((kind, after));
        }
    }
    None
}

fn parse_location_line(line: &str, file_name: &str) -> Option<usize> {
    let after_arrow = line.trim_start().strip_prefix("-->")?;
    if !after_arrow.starts_with(char::is_whitespace) {
        return None;
    }
    let loc = after_arrow.trim_start();
    let marker = format!("{file_name}:");
    let mut search_from = 0_usize;
    while let Some(tail) = loc.get(search_from..) {
        let rel = tail.find(&marker)?;
        let idx = search_from.checked_add(rel)?;
        let boundary = idx == 0
            || loc
                .get(..idx)
                .and_then(|before| before.bytes().next_back())
                .is_some_and(|b| b == b'/' || b == b'\\');
        if boundary
            && let Some(after) = idx.checked_add(marker.len())
            && let Some(rest) = loc.get(after..)
            && let Some((line_str, col_rest)) = rest.split_once(':')
            && !line_str.is_empty()
            && line_str.bytes().all(|b| b.is_ascii_digit())
            && col_rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && let Ok(parsed) = line_str.parse::<usize>()
        {
            return Some(parsed);
        }
        let next = idx.checked_add(1)?;
        search_from = next_char_boundary(loc, next);
    }
    None
}

fn fails_postcondition(output: &str, file_name: &str, lines: &RangeInclusive<usize>) -> bool {
    let mut errors: Vec<Vec<&str>> = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for raw_line in output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some((kind, rest)) = diagnostic_header(line) {
            if let Some(block) = current.take() {
                errors.push(block);
            }
            if kind == "error" {
                current = Some(vec![rest]);
            }
        } else if let Some(block) = current.as_mut() {
            block.push(line);
        }
    }
    if let Some(block) = current {
        errors.push(block);
    }
    errors.retain(|block| {
        block
            .first()
            .is_some_and(|first| !first.starts_with("aborting due to "))
    });
    if errors.is_empty() {
        return false;
    }
    errors.iter().all(|block| {
        let is_postcondition = block.len() >= 2
            && block
                .first()
                .is_some_and(|first| *first == "postcondition not satisfied");
        let located = block
            .iter()
            .find_map(|line| parse_location_line(line, file_name))
            .is_some_and(|num| lines.contains(&num));
        is_postcondition && located
    })
}

fn contains_file_line(text: &str, file_name: &str, lines: &RangeInclusive<usize>) -> bool {
    let marker = format!("{file_name}:");
    let mut search_from = 0_usize;
    while let Some(tail) = text.get(search_from..) {
        let Some(rel) = tail.find(&marker) else {
            break;
        };
        let Some(idx) = search_from.checked_add(rel) else {
            break;
        };
        if let Some(after) = idx.checked_add(marker.len())
            && let Some(rest) = text.get(after..)
            && let Some((line_str, _)) = rest.split_once(':')
            && !line_str.is_empty()
            && line_str.bytes().all(|b| b.is_ascii_digit())
            && let Ok(parsed) = line_str.parse::<usize>()
            && lines.contains(&parsed)
        {
            return true;
        }
        let Some(next) = idx.checked_add(1) else {
            break;
        };
        search_from = next_char_boundary(text, next);
    }
    false
}

fn fails_assertion_or_postcondition(
    output: &str,
    file_name: &str,
    lines: &RangeInclusive<usize>,
) -> bool {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for raw_line in output.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("error") || line.starts_with("warning") || line.starts_with("note") {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            if let Some(rest) = line.strip_prefix("error: ") {
                current = Some(rest.to_owned());
            }
        } else if let Some(block) = current.as_mut() {
            block.push('\n');
            block.push_str(line);
        }
    }
    if let Some(block) = current {
        blocks.push(block);
    }
    blocks.iter().any(|block| {
        (block.starts_with("postcondition not satisfied") || block.starts_with("assertion failed"))
            && contains_file_line(block, file_name, lines)
    })
}

const MAX_CONTROL_DIAGNOSTIC_BYTES: usize = 16_384;

fn format_control_diagnostic(name: &str, status_code: Option<i32>, output: &str) -> String {
    let status_label = match status_code {
        Some(code) => format!("exit {code}"),
        None => "terminated without exit code".to_owned(),
    };
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return format!("{name}: Verus {status_label} (no output)");
    }
    let tail = if trimmed.len() > MAX_CONTROL_DIAGNOSTIC_BYTES {
        let start = next_char_boundary(
            trimmed,
            trimmed.len().saturating_sub(MAX_CONTROL_DIAGNOSTIC_BYTES),
        );
        let kept = trimmed.get(start..).unwrap_or("");
        format!("... (truncated)\n{kept}")
    } else {
        trimmed.to_owned()
    };
    format!("{name}: Verus {status_label}\n{tail}")
}

fn require_rejection(
    name: &str,
    file_name: &str,
    lines: &RangeInclusive<usize>,
    status_code: Option<i32>,
    output: &str,
    kind: FailureKind,
) -> Result<(), String> {
    let summaries = parse_verus_summaries(output);
    let has_errors = matches!(summaries.as_slice(), [(_, errors)] if *errors > 0);
    let matched = match kind {
        FailureKind::Postcondition => fails_postcondition(output, file_name, lines),
        FailureKind::AssertionOrPostcondition => {
            fails_assertion_or_postcondition(output, file_name, lines)
        }
    };
    if status_code != Some(1) || !has_errors || !matched {
        return Err(format!(
            "{name}: expected the named contract to reject this change in {file_name}"
        ));
    }
    Ok(())
}

const VERUS_CONTROL_TIMEOUT: Duration = Duration::from_secs(120);

fn run_verus(
    resolved: &Resolved,
    work_dir: &Path,
    extra_flags: &[&str],
    file: &Path,
) -> Result<(Option<i32>, String, String), String> {
    let file_str = file
        .to_str()
        .ok_or_else(|| format!("non-utf8 path: {}", file.display()))?;
    let mut args = Vec::with_capacity(
        extra_flags
            .len()
            .saturating_add(CONTROL_FLAGS.len())
            .saturating_add(1),
    );
    args.extend_from_slice(extra_flags);
    args.extend_from_slice(&CONTROL_FLAGS);
    args.push(file_str);
    let output = capture_with_timeout(
        &resolved.binary,
        &args,
        work_dir,
        Some(resolved),
        VERUS_CONTROL_TIMEOUT,
    )?;
    Ok((
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

fn module_control_record(module: &str, case: &ControlCase, mutated: &str) -> ControlRecord {
    ControlRecord {
        law: case.law.clone(),
        module: module.to_owned(),
        function: case.function.clone(),
        mutant_sha256: sha256_hex(mutated.as_bytes()),
        failure: "postcondition".to_owned(),
    }
}

pub(super) fn expected_module_payload(
    root: &Path,
    module: &str,
    cases: &[ControlCase],
) -> Result<CachedPayload, String> {
    let source = crate::workspace_policy::read(&root.join(module))?;
    let mut records = BTreeMap::new();
    for case in cases {
        let (changed, _) = mutate(&source, &case.function, &case.before, &case.after)?;
        records.insert(
            case.name.clone(),
            module_control_record(module, case, &changed),
        );
    }
    Ok(CachedPayload::ControlModule {
        module: module.to_owned(),
        module_sha256: sha256_hex(source.as_bytes()),
        controls: records,
    })
}

pub(super) fn expected_bridge_payload(
    root: &Path,
    group: BridgeGroup,
    key: &str,
    spec: &BridgeSpec,
) -> Result<CachedPayload, String> {
    let (material, _) = bridge_material(root, key, spec)?;
    Ok(CachedPayload::ControlBridge {
        group,
        name: key.to_owned(),
        bridge: Box::new(material),
    })
}

pub(super) fn execute_module(
    root: &Path,
    module: &str,
    cases: &[ControlCase],
    resolved: &Resolved,
) -> Execution {
    let run = || -> Result<CachedPayload, (String, String)> {
        let work = TempWorkDir::create("norn-control-mod").map_err(|e| (e, String::new()))?;
        let original = root.join(module);
        let source =
            crate::workspace_policy::read(&original).map_err(|err| (err, String::new()))?;
        let (status, stdout, stderr) =
            run_verus(resolved, work.path(), &[], &original).map_err(|e| (e, String::new()))?;
        let combined = format!("{stdout}\n{stderr}");
        let summaries = parse_verus_summaries(&combined);
        let clean_ok =
            status == Some(0) && matches!(summaries.as_slice(), [(verified, 0)] if *verified > 0);
        if !clean_ok {
            return Err((
                format!("{module}: clean program did not prove"),
                format_control_diagnostic(module, status, &combined),
            ));
        }
        let file_name = Path::new(module)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| (format!("{module}: missing file name"), String::new()))?;
        let mutant_path = work.path().join(file_name);
        let mut records = BTreeMap::new();
        for case in cases {
            let (changed, lines) = mutate(&source, &case.function, &case.before, &case.after)
                .map_err(|e| (e, String::new()))?;
            std::fs::write(&mutant_path, changed.as_bytes()).map_err(|err| {
                (
                    format!("write {}: {err}", mutant_path.display()),
                    String::new(),
                )
            })?;
            let (m_status, m_stdout, m_stderr) =
                run_verus(resolved, work.path(), &[], &mutant_path)
                    .map_err(|e| (format!("{}: {e}", case.name), String::new()))?;
            let m_combined = format!("{m_stdout}\n{m_stderr}");
            require_rejection(
                &case.name,
                file_name,
                &lines,
                m_status,
                &m_combined,
                FailureKind::Postcondition,
            )
            .map_err(|e| {
                (
                    e,
                    format_control_diagnostic(&case.name, m_status, &m_combined),
                )
            })?;
            records.insert(
                case.name.clone(),
                module_control_record(module, case, &changed),
            );
        }
        Ok(CachedPayload::ControlModule {
            module: module.to_owned(),
            module_sha256: sha256_hex(source.as_bytes()),
            controls: records,
        })
    };
    match run() {
        Ok(payload) => Execution {
            failure: None,
            output: String::new(),
            payload: Some(payload),
        },
        Err((failure, output)) => Execution {
            failure: Some(failure),
            output,
            payload: None,
        },
    }
}

pub(super) fn execute_bridge(
    root: &Path,
    group: BridgeGroup,
    key: &str,
    spec: &BridgeSpec,
    resolved: &Resolved,
) -> Execution {
    let run = || -> Result<CachedPayload, (String, String)> {
        let (material, mutants) =
            bridge_material(root, key, spec).map_err(|e| (e, String::new()))?;
        let work = TempWorkDir::create("norn-control-bridge").map_err(|e| (e, String::new()))?;
        for (rel_path, expected_digest) in &material.inputs_sha256 {
            let data = std::fs::read(root.join(rel_path))
                .map_err(|err| (format!("read {rel_path}: {err}"), String::new()))?;
            if sha256_hex(&data) != *expected_digest {
                return Err((format!("changed handoff input {rel_path}"), String::new()));
            }
            let target = work.path().join(rel_path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| (format!("mkdir {}: {err}", parent.display()), String::new()))?;
            }
            std::fs::write(&target, &data)
                .map_err(|err| (format!("write {}: {err}", target.display()), String::new()))?;
        }
        let harness = work.path().join(&spec.path);
        let file_name = Path::new(&spec.path)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| (format!("{}: missing file name", spec.path), String::new()))?;
        let (status, stdout, stderr) = run_verus(
            resolved,
            work.path(),
            &["--time", "--output-json"],
            &harness,
        )
        .map_err(|e| (e, String::new()))?;
        if status != Some(0) {
            return Err((
                format!("{key}: clean handoff did not prove"),
                format_control_diagnostic(key, status, &stderr),
            ));
        }
        let expected_modes: BTreeMap<String, String> = material
            .queries
            .iter()
            .map(|(sym, rec)| (sym.clone(), rec.mode.clone()))
            .collect();
        results::verify_queries(&spec.path, &stdout, &expected_modes)
            .map_err(|e| (e, format_control_diagnostic(key, status, &stderr)))?;
        for (name, changed) in &mutants {
            std::fs::write(&harness, changed.as_bytes())
                .map_err(|err| (format!("write {}: {err}", harness.display()), String::new()))?;
            let symbol = material
                .rejected_mutants
                .get(name)
                .map(|r| r.function.as_str())
                .ok_or_else(|| (format!("{name}: missing target symbol"), String::new()))?;
            let (decl_start, body_start, _) =
                bridge_function(changed, symbol).map_err(|e| (e, String::new()))?;
            let first_line = line_number(changed, decl_start).map_err(|e| (e, String::new()))?;
            let last_line = line_number(changed, body_start).map_err(|e| (e, String::new()))?;
            let lines = first_line..=last_line;
            let (m_status, m_stdout, m_stderr) = run_verus(resolved, work.path(), &[], &harness)
                .map_err(|e| (format!("{name}: {e}"), String::new()))?;
            let m_combined = format!("{m_stdout}\n{m_stderr}");
            require_rejection(
                name,
                file_name,
                &lines,
                m_status,
                &m_combined,
                spec.failure_kind,
            )
            .map_err(|e| (e, format_control_diagnostic(name, m_status, &m_combined)))?;
        }
        Ok(CachedPayload::ControlBridge {
            group,
            name: key.to_owned(),
            bridge: Box::new(material),
        })
    };
    match run() {
        Ok(payload) => Execution {
            failure: None,
            output: String::new(),
            payload: Some(payload),
        },
        Err((failure, output)) => Execution {
            failure: Some(failure),
            output,
            payload: None,
        },
    }
}

pub(super) fn assemble_report(
    policy_sha256: String,
    payloads: &[CachedPayload],
) -> Result<ControlsReport, String> {
    let mut modules = BTreeMap::new();
    let mut controls = BTreeMap::new();
    let mut handoffs = BTreeMap::new();
    let mut local_compositions = BTreeMap::new();
    for payload in payloads {
        match payload {
            CachedPayload::ControlModule {
                module,
                module_sha256,
                controls: module_controls,
            } => {
                if modules
                    .insert(module.clone(), module_sha256.clone())
                    .is_some()
                {
                    return Err(format!("duplicate control module result for {module}"));
                }
                for (name, record) in module_controls {
                    if controls.insert(name.clone(), record.clone()).is_some() {
                        return Err(format!("duplicate control result for {name}"));
                    }
                }
            }
            CachedPayload::ControlBridge {
                group,
                name,
                bridge,
            } => {
                let target = match group {
                    BridgeGroup::Handoff => &mut handoffs,
                    BridgeGroup::LocalComposition => &mut local_compositions,
                };
                if target
                    .insert(name.clone(), bridge.as_ref().clone())
                    .is_some()
                {
                    return Err(format!("duplicate composition result for {name}"));
                }
            }
        }
    }
    Ok(ControlsReport {
        scope: REPORT_SCOPE.to_owned(),
        policy_sha256,
        modules,
        controls,
        handoffs,
        local_compositions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proofs::{self, Mode, Options, Outcome, Stages};

    struct Written {
        modules: BTreeSet<String>,
        controls: BTreeSet<String>,
        handoffs: BTreeMap<String, [BTreeSet<String>; 2]>,
        compositions: BTreeMap<String, [BTreeSet<String>; 2]>,
    }

    impl Written {
        fn read(root: &Path) -> Self {
            let text = std::fs::read_to_string(root.join(MANIFEST_PATH)).unwrap();
            let raw: serde_json::Value = serde_json::from_str(&text).unwrap();
            let listed = raw["controls"].as_array().unwrap();
            let column = |field: &str| -> BTreeSet<String> {
                listed
                    .iter()
                    .map(|case| case[field].as_str().unwrap().to_owned())
                    .collect()
            };
            let bridges = |field: &str| {
                let named = |spec: &serde_json::Value| {
                    let queries = spec["queries"].as_object().unwrap();
                    let faults = queries
                        .values()
                        .filter_map(|query| query.get("faults"))
                        .flat_map(|faults| faults.as_object().unwrap().keys().cloned());
                    [queries.keys().cloned().collect(), faults.collect()]
                };
                let specs = raw[field].as_object().unwrap();
                specs
                    .iter()
                    .map(|(name, spec)| (name.clone(), named(spec)))
                    .collect()
            };
            let written = Self {
                modules: column("module"),
                controls: column("name"),
                handoffs: bridges("bridges"),
                compositions: bridges("local_compositions"),
            };
            assert_eq!(written.controls.len(), listed.len());
            written
        }

        fn check(&self, report: &ControlsReport) {
            assert!(report.modules.keys().eq(&self.modules));
            assert!(report.controls.keys().eq(&self.controls));
            for (reported, written) in [
                (&report.handoffs, &self.handoffs),
                (&report.local_compositions, &self.compositions),
            ] {
                assert!(reported.keys().eq(written.keys()));
                for (name, record) in reported {
                    let [queries, faults] = &written[name];
                    assert!(record.queries.keys().eq(queries), "{name}");
                    assert!(record.rejected_mutants.keys().eq(faults), "{name}");
                }
            }
        }

        fn units(&self) -> usize {
            self.modules
                .iter()
                .chain(self.handoffs.keys())
                .chain(self.compositions.keys())
                .count()
        }
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn copy_tree_file(src_root: &Path, dst_root: &Path, rel: &str) {
        let target = dst_root.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::copy(src_root.join(rel), target).unwrap();
    }

    fn create_fake_verus(dir: &Path) -> PathBuf {
        let bin_dir = dir.join("verus-bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let verus = bin_dir.join("verus");
        std::fs::write(&verus, b"#!/bin/sh\nexit 0\n").unwrap();
        let z3 = bin_dir.join("z3");
        std::fs::write(&z3, b"#!/bin/sh\nexit 0\n").unwrap();
        verus
    }

    fn build_all_payloads(root: &Path, loaded: &LoadedManifest) -> Vec<(String, CachedPayload)> {
        let mut payloads = Vec::new();
        for (module, cases) in &loaded.modules {
            let source = crate::workspace_policy::read(&root.join(module)).unwrap();
            let mut records = BTreeMap::new();
            for case in cases {
                let (mutated, lines) =
                    mutate(&source, &case.function, &case.before, &case.after).unwrap();
                assert_ne!(mutated, source);
                assert!(*lines.start() >= 1 && lines.start() <= lines.end());
                records.insert(
                    case.name.clone(),
                    ControlRecord {
                        law: case.law.clone(),
                        module: module.clone(),
                        function: case.function.clone(),
                        mutant_sha256: sha256_hex(mutated.as_bytes()),
                        failure: "postcondition".to_owned(),
                    },
                );
            }
            payloads.push((
                format!("verus-control:module:{module}"),
                CachedPayload::ControlModule {
                    module: module.clone(),
                    module_sha256: sha256_hex(source.as_bytes()),
                    controls: records,
                },
            ));
        }
        for (group, entries) in [
            (BridgeGroup::Handoff, &loaded.bridges),
            (BridgeGroup::LocalComposition, &loaded.local_compositions),
        ] {
            for (key, spec) in entries {
                let (record, mutants) = bridge_material(root, key, spec).unwrap();
                assert_eq!(record.implementation_correspondence, "structural");
                assert_eq!(record.inputs_sha256.len(), spec.files.len());
                assert_eq!(record.queries.len(), spec.queries.len());
                assert_eq!(record.rejected_mutants.len(), mutants.len());
                for (name, changed) in &mutants {
                    let symbol = &record.rejected_mutants[name].function;
                    let (decl_start, body_start, body_end) =
                        bridge_function(changed, symbol).unwrap();
                    assert!(decl_start < body_start && body_start < body_end);
                }
                payloads.push((
                    format!("verus-control:{}:{key}", group.label()),
                    CachedPayload::ControlBridge {
                        group,
                        name: key.clone(),
                        bridge: Box::new(record),
                    },
                ));
            }
        }
        payloads
    }

    #[test]
    fn manifest_parses_and_every_module_and_bridge_mutates_cleanly() {
        let root = repo_root();
        let enrolled = super::super::units::verus_modules(&root).unwrap();
        let loaded = load_manifest(&root, &enrolled).unwrap();
        let payloads: Vec<CachedPayload> = build_all_payloads(&root, &loaded)
            .into_iter()
            .map(|(_, payload)| payload)
            .collect();
        let report = assemble_report(loaded.policy_sha256, &payloads).unwrap();
        assert_eq!(report.scope, REPORT_SCOPE);
        Written::read(&root).check(&report);
        let value = serde_json::to_value(&report).unwrap();
        let top_keys: BTreeSet<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            top_keys,
            BTreeSet::from([
                "controls",
                "handoffs",
                "local_compositions",
                "modules",
                "policy_sha256",
                "scope",
            ])
        );
    }

    #[test]
    fn rejection_parser_sweeps_postcondition_and_assertion_diagnostics() {
        for (line_num, expect_ok) in [
            (9_usize, false),
            (10, true),
            (15, true),
            (20, true),
            (21, false),
        ] {
            let output = format!(
                "error: postcondition not satisfied\n  --> /tmp/work/sample.rs:{line_num}:5\n   |\n{line_num} | ensures result\n\nerror: aborting due to 1 previous error\n\nverification results:: 3 verified, 1 errors\n"
            );
            let res = require_rejection(
                "case",
                "sample.rs",
                &(10..=20),
                Some(1),
                &output,
                FailureKind::Postcondition,
            );
            assert_eq!(res.is_ok(), expect_ok, "line {line_num}");
        }
        let first_outside_second_inside = "error: postcondition not satisfied\n  --> /tmp/work/sample.rs:5:1\n   |\n5  | ensures other\n  --> /tmp/work/sample.rs:15:5\n\nverification results:: 3 verified, 1 errors\n";
        assert!(
            require_rejection(
                "case",
                "sample.rs",
                &(10..=20),
                Some(1),
                first_outside_second_inside,
                FailureKind::Postcondition,
            )
            .is_err()
        );
        let first_inside_second_outside = "error: postcondition not satisfied\n  --> /tmp/work/sample.rs:15:5\n   |\n15 | ensures target\n  --> /tmp/work/sample.rs:5:1\n\nverification results:: 3 verified, 1 errors\n";
        assert!(
            require_rejection(
                "case",
                "sample.rs",
                &(10..=20),
                Some(1),
                first_inside_second_outside,
                FailureKind::Postcondition,
            )
            .is_ok()
        );
        let wrong_file = "error: postcondition not satisfied\n  --> /tmp/work/other_sample.rs:12:5\n\nverification results:: 3 verified, 1 errors\n";
        assert!(
            require_rejection(
                "case",
                "sample.rs",
                &(10..=20),
                Some(1),
                wrong_file,
                FailureKind::Postcondition,
            )
            .is_err()
        );
        let assertion = "error: assertion failed\n  --> checked_batch.rs:14:9\n\nverification results:: 5 verified, 1 errors\n";
        assert!(
            require_rejection(
                "rollback",
                "checked_batch.rs",
                &(10..=20),
                Some(1),
                assertion,
                FailureKind::Postcondition,
            )
            .is_err()
        );
        assert!(
            require_rejection(
                "rollback",
                "checked_batch.rs",
                &(10..=20),
                Some(1),
                assertion,
                FailureKind::AssertionOrPostcondition,
            )
            .is_ok()
        );
    }

    fn unit_keys(ws: &Path, resolved: &Resolved) -> BTreeMap<String, String> {
        let opts = Options {
            cache: None,
            cold: false,
            stages: Stages::CONTROLS,
            mode: Mode::PrintKey,
            jobs: Some(1),
            spock: None,
        };
        let report = proofs::run_with_verus_for_test(ws, &opts, resolved).unwrap();
        assert!(report.ok);
        report.units.into_iter().map(|u| (u.id, u.key)).collect()
    }

    fn copy_control_workspace(src_root: &Path, ws: &Path, loaded: &LoadedManifest) {
        copy_tree_file(src_root, ws, crate::soundness_guards::VERUS_MANIFEST_PATH);
        copy_tree_file(src_root, ws, MANIFEST_PATH);
        copy_tree_file(src_root, ws, POLICY_PATH);
        for module in loaded.modules.keys() {
            copy_tree_file(src_root, ws, module);
        }
        for spec in loaded
            .bridges
            .values()
            .chain(loaded.local_compositions.values())
        {
            for file in &spec.files {
                copy_tree_file(src_root, ws, file);
            }
        }
    }

    fn expected_invalidated(loaded: &LoadedManifest, rel_path: &str) -> BTreeSet<String> {
        let mut expected = BTreeSet::new();
        if loaded.modules.contains_key(rel_path) {
            expected.insert(format!("verus-control:module:{rel_path}"));
        }
        for (group, entries) in [
            (BridgeGroup::Handoff, &loaded.bridges),
            (BridgeGroup::LocalComposition, &loaded.local_compositions),
        ] {
            for (name, spec) in entries {
                if spec.files.iter().any(|f| f == rel_path) {
                    expected.insert(format!("verus-control:{}:{name}", group.label()));
                }
            }
        }
        expected
    }

    #[test]
    fn one_byte_mutation_law_across_all_modules_bridges_and_manifest_slices() {
        let src_root = repo_root();
        let enrolled = super::super::units::verus_modules(&src_root).unwrap();
        let loaded = load_manifest(&src_root, &enrolled).unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        copy_control_workspace(&src_root, &ws, &loaded);
        let fake_verus = create_fake_verus(tmp.path());
        let resolved = Resolved {
            binary: fake_verus,
            node: None,
            extra_path: None,
            verus_z3: None,
            fingerprint: "a".repeat(64),
        };

        let baseline = unit_keys(&ws, &resolved);
        assert_eq!(baseline.len(), Written::read(&src_root).units());
        assert_eq!(unit_keys(&ws, &resolved), baseline);

        let all_inputs: BTreeSet<&str> = loaded
            .modules
            .keys()
            .map(String::as_str)
            .chain(
                loaded
                    .bridges
                    .values()
                    .chain(loaded.local_compositions.values())
                    .map(|spec| spec.path.as_str()),
            )
            .collect();
        for rel_path in all_inputs {
            let path = ws.join(rel_path);
            let original = std::fs::read(&path).unwrap();
            let mut mutated = original.clone();
            mutated.push(b'\n');
            std::fs::write(&path, &mutated).unwrap();
            let after = unit_keys(&ws, &resolved);
            std::fs::write(&path, &original).unwrap();

            let actual: BTreeSet<String> = baseline
                .iter()
                .filter(|(id, key)| after.get(*id) != Some(*key))
                .map(|(id, _)| id.clone())
                .collect();
            assert_eq!(
                actual,
                expected_invalidated(&loaded, rel_path),
                "invalidation set for {rel_path}"
            );
        }

        let manifest_path = ws.join(MANIFEST_PATH);
        let original_manifest = std::fs::read_to_string(&manifest_path).unwrap();
        let mut parsed: Manifest = serde_json::from_str(&original_manifest).unwrap();
        let target_module = parsed.controls[0].module.clone();
        parsed.controls[0].after.push(' ');
        std::fs::write(&manifest_path, serde_json::to_string(&parsed).unwrap()).unwrap();
        let after_manifest = unit_keys(&ws, &resolved);
        std::fs::write(&manifest_path, &original_manifest).unwrap();
        let changed_manifest: Vec<&String> = baseline
            .iter()
            .filter(|(id, key)| after_manifest.get(*id) != Some(*key))
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            changed_manifest,
            vec![&format!("verus-control:module:{target_module}")]
        );
    }

    #[test]
    fn cached_only_roundtrip_emits_exact_controls_report_and_misses_when_cold() {
        let src_root = repo_root();
        let enrolled = super::super::units::verus_modules(&src_root).unwrap();
        let loaded = load_manifest(&src_root, &enrolled).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        let fake_verus = create_fake_verus(tmp.path());
        let resolved = Resolved {
            binary: fake_verus,
            node: None,
            extra_path: None,
            verus_z3: None,
            fingerprint: "b".repeat(64),
        };

        let cold_opts = Options {
            cache: Some(&cache_dir),
            cold: false,
            stages: Stages::CONTROLS,
            mode: Mode::CachedOnly,
            jobs: Some(1),
            spock: None,
        };
        let cold = proofs::run_with_verus_for_test(&src_root, &cold_opts, &resolved).unwrap();
        assert!(!cold.ok);
        let written = Written::read(&src_root);
        assert_eq!(cold.count(Outcome::Missing), written.units());
        assert!(cold.controls.is_none());

        let key_by_id: BTreeMap<String, String> = cold
            .units
            .iter()
            .map(|u| (u.id.clone(), u.key.clone()))
            .collect();
        for (id, payload) in build_all_payloads(&src_root, &loaded) {
            proofs::write_cached_verdict_for_test(&cache_dir, &id, &key_by_id[&id], payload);
        }

        let warm = proofs::run_with_verus_for_test(&src_root, &cold_opts, &resolved).unwrap();
        assert!(warm.ok);
        assert_eq!(warm.count(Outcome::Cached), written.units());
        assert_eq!(warm.count(Outcome::Missing), 0);
        let controls = warm.controls.expect("cached controls report");
        assert_eq!(controls.policy_sha256, loaded.policy_sha256);
        written.check(&controls);
    }

    struct CachedRunFixture<'a> {
        src_root: &'a Path,
        cache_dir: &'a Path,
        opts: &'a Options<'a>,
        resolved: &'a Resolved,
        key_by_id: &'a BTreeMap<String, String>,
    }

    impl CachedRunFixture<'_> {
        fn assert_single_miss(&self, target_id: &str, bad: CachedPayload, valid: &CachedPayload) {
            proofs::write_cached_verdict_for_test(
                self.cache_dir,
                target_id,
                &self.key_by_id[target_id],
                bad,
            );
            let res =
                proofs::run_with_verus_for_test(self.src_root, self.opts, self.resolved).unwrap();
            assert!(!res.ok);
            assert_eq!(
                res.count(Outcome::Cached),
                Written::read(self.src_root).units().saturating_sub(1)
            );
            assert_eq!(res.count(Outcome::Missing), 1);
            let missed: Vec<&str> = res
                .units
                .iter()
                .filter(|u| u.outcome == Outcome::Missing)
                .map(|u| u.id.as_str())
                .collect();
            assert_eq!(missed, vec![target_id]);
            proofs::write_cached_verdict_for_test(
                self.cache_dir,
                target_id,
                &self.key_by_id[target_id],
                valid.clone(),
            );
        }
    }

    fn corrupted_module_payloads(payload: &CachedPayload) -> Vec<CachedPayload> {
        let CachedPayload::ControlModule {
            module,
            module_sha256,
            controls,
        } = payload
        else {
            unreachable!("expected control module payload");
        };
        let first_name = controls.keys().next().unwrap().clone();
        let mut missing_entry = controls.clone();
        missing_entry.remove(&first_name);

        let mut wrong_digest = controls.clone();
        wrong_digest.get_mut(&first_name).unwrap().mutant_sha256 = "0".repeat(64);
        assert_eq!(wrong_digest.len(), controls.len());

        vec![
            CachedPayload::ControlModule {
                module: module.clone(),
                module_sha256: module_sha256.clone(),
                controls: missing_entry,
            },
            CachedPayload::ControlModule {
                module: module.clone(),
                module_sha256: module_sha256.clone(),
                controls: wrong_digest,
            },
            CachedPayload::ControlModule {
                module: module.clone(),
                module_sha256: "0".repeat(64),
                controls: controls.clone(),
            },
        ]
    }

    fn corrupted_bridge_payloads(payload: &CachedPayload) -> Vec<CachedPayload> {
        let CachedPayload::ControlBridge {
            group,
            name,
            bridge,
        } = payload
        else {
            unreachable!("expected control bridge payload");
        };
        let first_mutant = bridge.rejected_mutants.keys().next().unwrap().clone();
        let mut missing_mutant = bridge.as_ref().clone();
        missing_mutant.rejected_mutants.remove(&first_mutant);

        let mut wrong_mutant_digest = bridge.as_ref().clone();
        wrong_mutant_digest
            .rejected_mutants
            .get_mut(&first_mutant)
            .unwrap()
            .mutant_sha256 = "0".repeat(64);
        assert_eq!(
            wrong_mutant_digest.rejected_mutants.len(),
            bridge.rejected_mutants.len()
        );

        vec![
            CachedPayload::ControlBridge {
                group: *group,
                name: name.clone(),
                bridge: Box::new(missing_mutant),
            },
            CachedPayload::ControlBridge {
                group: *group,
                name: name.clone(),
                bridge: Box::new(wrong_mutant_digest),
            },
        ]
    }

    #[test]
    fn cached_control_misses_on_missing_entry_or_wrong_digest() {
        let src_root = repo_root();
        let enrolled = super::super::units::verus_modules(&src_root).unwrap();
        let loaded = load_manifest(&src_root, &enrolled).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        let fake_verus = create_fake_verus(tmp.path());
        let resolved = Resolved {
            binary: fake_verus,
            node: None,
            extra_path: None,
            verus_z3: None,
            fingerprint: "c".repeat(64),
        };
        let opts = Options {
            cache: Some(&cache_dir),
            cold: false,
            stages: Stages::CONTROLS,
            mode: Mode::CachedOnly,
            jobs: Some(1),
            spock: None,
        };
        let key_by_id = unit_keys(&src_root, &resolved);
        let all_payloads: BTreeMap<String, CachedPayload> =
            build_all_payloads(&src_root, &loaded).into_iter().collect();
        for (id, payload) in &all_payloads {
            proofs::write_cached_verdict_for_test(&cache_dir, id, &key_by_id[id], payload.clone());
        }

        let fixture = CachedRunFixture {
            src_root: &src_root,
            cache_dir: &cache_dir,
            opts: &opts,
            resolved: &resolved,
            key_by_id: &key_by_id,
        };
        let (mod_id, mod_payload) = all_payloads
            .iter()
            .find(|(_, p)| matches!(p, CachedPayload::ControlModule { .. }))
            .unwrap();
        for bad in corrupted_module_payloads(mod_payload) {
            fixture.assert_single_miss(mod_id, bad, mod_payload);
        }

        let (bridge_id, bridge_payload) = all_payloads
            .iter()
            .find(|(_, p)| {
                matches!(
                    p,
                    CachedPayload::ControlBridge { bridge, .. }
                        if !bridge.rejected_mutants.is_empty()
                )
            })
            .unwrap();
        for bad in corrupted_bridge_payloads(bridge_payload) {
            fixture.assert_single_miss(bridge_id, bad, bridge_payload);
        }

        let restored = proofs::run_with_verus_for_test(&src_root, &opts, &resolved).unwrap();
        assert!(restored.ok);
        assert_eq!(
            restored.count(Outcome::Cached),
            Written::read(&src_root).units()
        );
        assert_eq!(restored.count(Outcome::Missing), 0);
    }

    #[test]
    fn control_diagnostic_includes_exit_code_and_preserves_bounded_tail() {
        let verified = format_control_diagnostic(
            "accept-wrong-certificate",
            Some(0),
            "verification results:: 12 verified, 0 errors\n",
        );
        assert!(verified.starts_with("accept-wrong-certificate: Verus exit 0\n"));
        assert!(verified.contains("verification results:: 12 verified, 0 errors"));

        let signal = format_control_diagnostic("accept-wrong-certificate", None, "");
        assert_eq!(
            signal,
            "accept-wrong-certificate: Verus terminated without exit code (no output)"
        );

        let prefix = "x".repeat(MAX_CONTROL_DIAGNOSTIC_BYTES + 2048);
        let tail_summary = "verification results:: 11 verified, 1 errors";
        let oversized = format!("{prefix}\n{tail_summary}\n");
        let bounded =
            format_control_diagnostic("accept-negative-farkas-multiplier", Some(1), &oversized);
        assert!(bounded.starts_with("accept-negative-farkas-multiplier: Verus exit 1\n"));
        assert!(bounded.contains("... (truncated)\n"));
        assert!(bounded.ends_with(tail_summary));
        assert!(bounded.len() <= MAX_CONTROL_DIAGNOSTIC_BYTES + 256);
    }
}
