//! Diagnostic code lookup, `--base` context merging, honest live law rendering, and the grouped compact text for `norn explain`.

use norn_ir::explain::{ExplainProof, ExplainReport, ExplainedLaw, LawWriter};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const COMPACT_LAW_DETAIL_CAP: usize = 4;
const COMPACT_WRITER_CAP: usize = 8;
const COMPACT_READ_CAP: usize = 8;
const COMPACT_EFFECT_CAP: usize = 12;
const COMPACT_INTERPRETATION_CAP: usize = 8;
const COMPACT_LAW_CAP: usize = 8;

/// Typed per-law runtime enforcement and proof record from `norn_checker_wasm::law_honesty_json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LawHonestyEntry {
    pub(crate) artifact_id: String,
    pub(crate) law_id: String,
    pub(crate) enforcement: String,
    pub(crate) proof: String,
    pub(crate) evidence_digest: Option<String>,
    pub(crate) reason: Option<String>,
    /// `GRADE-1` grade and its reason, from `norn_checker_wasm::rule_grades_json`.
    pub(crate) grade: Option<String>,
}

impl LawHonestyEntry {
    fn from_json_value(value: &Value) -> Result<Self, String> {
        let field = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("law honesty entry missing string field `{key}`"))
        };
        let optional_field = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Ok(Self {
            artifact_id: field("artifactId")?,
            law_id: field("lawId")?,
            enforcement: field("enforcement")?,
            proof: field("proof")?,
            evidence_digest: optional_field("evidenceDigest"),
            reason: optional_field("reason"),
            grade: None,
        })
    }
}

/// Returns `true` when `token` looks like a diagnostic code (dotted checker code or `NORN-*`).
pub(crate) fn looks_like_diagnostic_code(token: &str) -> bool {
    !token.is_empty() && (token.contains('.') || token.starts_with("NORN-"))
}

fn authoring_profile_code(code: &str) -> Option<Value> {
    if !code.starts_with("NORN-") {
        return None;
    }
    let profile = norn_authoring::Profile::load().ok()?;
    let doc = profile.diagnostics.get(code)?;
    Some(json!({
        "format": "norn/explain-diagnostic@1",
        "found": true,
        "code": code,
        "tier": "T0",
        "severity": "error",
        "message": doc.summary,
        "since": profile.profile,
        "fix": doc.fix,
        "no_fix": Value::Null,
    }))
}

fn render_diagnostic_text(value: &Value) -> String {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default();
    let found = value.get("found").and_then(Value::as_bool) == Some(true);
    let code = text("code");
    if !found {
        return format!("Unknown diagnostic code: {code}");
    }
    let mut lines = vec![
        format!("Diagnostic {code}"),
        format!("  severity: {}", text("severity")),
        format!("  tier: {}", text("tier")),
        format!("  since: {}", text("since")),
        format!("  message: {}", text("message")),
    ];
    let fix = text("fix");
    if !fix.is_empty() {
        lines.push(format!("  fix: {fix}"));
    }
    let no_fix = text("no_fix");
    if !no_fix.is_empty() {
        lines.push(format!("  no_fix: {no_fix}"));
    }
    lines.join("\n")
}

/// Looks up `code` in the checker registry (and `NORN-*` authoring profile) and returns `(fix, no_fix)`.
pub(crate) fn lookup_diagnostic_advice(code: &str) -> (Option<String>, Option<String>) {
    if code.is_empty() {
        return (None, None);
    }
    let raw = norn_checker_wasm::explain_code_json(code);
    let mut parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    if parsed.get("found").and_then(Value::as_bool) != Some(true)
        && let Some(profile_doc) = authoring_profile_code(code)
    {
        parsed = profile_doc;
    }
    let non_empty = |key: &str| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    (non_empty("fix"), non_empty("no_fix"))
}

/// Classifies candidate artifacts with `LAW-HONESTY-1` and full checker context
/// (`base`, `registry`, `tenant`); `None` when the set cannot be classified.
pub(crate) fn load_candidate_law_honesty_with_context(
    artifacts_json: &str,
    context_json: &str,
) -> Option<Vec<LawHonestyEntry>> {
    let raw =
        norn_checker_wasm::law_honesty_with_context_json(artifacts_json, context_json).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    parsed
        .as_array()?
        .iter()
        .map(LawHonestyEntry::from_json_value)
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

/// Formats one [`LawWriter`] concisely without raw JSON noise.
fn format_writer_compact(writer: &LawWriter) -> String {
    match writer {
        LawWriter::Artifact { artifact_id } => artifact_id.clone(),
        LawWriter::Transition {
            object_type,
            property,
            transition,
        } => format!("{object_type}.{property}::{transition}"),
    }
}

/// Looks up `code` in the checker registry (and `NORN-*` authoring profile) and renders text or JSON.
pub(crate) fn execute_diagnostic(code: &str, format: &str) -> Result<(String, bool), String> {
    let raw = norn_checker_wasm::explain_code_json(code);
    let mut value: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let mut found = value.get("found").and_then(Value::as_bool) == Some(true);
    if !found && let Some(profile_doc) = authoring_profile_code(code) {
        value = profile_doc;
        found = true;
    }
    if format == "json" {
        let rendered = serde_json::to_string(&value).map_err(|error| error.to_string())?;
        return Ok((rendered, found));
    }
    Ok((render_diagnostic_text(&value), found))
}

fn parse_strict_context_object(path: &Path, raw: &str) -> Result<Map<String, Value>, String> {
    if raw.trim().is_empty() {
        return Err(format!(
            "{}: explain --context must be a JSON object",
            path.display()
        ));
    }
    let parsed: Value =
        serde_json::from_str(raw).map_err(|error| format!("{}: {error}", path.display()))?;
    let Value::Object(map) = parsed else {
        return Err("explain --context must be a JSON object".to_owned());
    };
    if let Some(base_val) = map.get("base")
        && !base_val.is_array()
    {
        return Err("explain context.base must be a JSON array".to_owned());
    }
    Ok(map)
}

/// Builds the explain checker context JSON by merging optional `--context` with repeatable `--base` inputs.
pub(crate) fn build_context_json(
    context_path: Option<&Path>,
    base_paths: &[PathBuf],
    read_file: fn(&Path) -> Result<String, String>,
    read_defs: fn(&Path) -> Result<String, String>,
) -> Result<String, String> {
    if base_paths.is_empty() {
        return match context_path {
            Some(path) => {
                let raw = read_file(path)?;
                drop(parse_strict_context_object(path, &raw)?);
                Ok(raw)
            }
            None => Ok("{}".to_owned()),
        };
    }
    let mut context_obj = match context_path {
        Some(path) => {
            let raw = read_file(path)?;
            parse_strict_context_object(path, &raw)?
        }
        None => Map::new(),
    };
    let mut base_items = match context_obj.remove("base") {
        None => Vec::new(),
        Some(Value::Array(items)) => items,
        Some(
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_),
        ) => return Err("explain context.base must be a JSON array".to_owned()),
    };
    let mut loaded_foundation = false;
    for base_path in base_paths {
        let raw_base = if crate::authoring::base_packs::is_foundation_alias(base_path) {
            if loaded_foundation {
                continue;
            }
            loaded_foundation = true;
            crate::authoring::base_packs::FOUNDATION_ARTIFACTS_JSON.to_owned()
        } else {
            read_defs(base_path)?
        };
        let parsed: Value = serde_json::from_str(&raw_base)
            .map_err(|error| format!("{}: {error}", base_path.display()))?;
        match parsed {
            Value::Array(items) => base_items.extend(items),
            Value::Object(map) => base_items.push(Value::Object(map)),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                return Err(format!(
                    "{}: --base input must be a JSON artifact object, array, or directory of JSON files",
                    base_path.display()
                ));
            }
        }
    }
    context_obj.insert("base".to_owned(), Value::Array(base_items));
    serde_json::to_string(&Value::Object(context_obj)).map_err(|error| error.to_string())
}

fn classify_honesty_into(
    artifacts_json: &str,
    context_json: &str,
    map: &mut BTreeMap<(String, String), LawHonestyEntry>,
) -> Result<(), String> {
    let raw = norn_checker_wasm::law_honesty_with_context_json(artifacts_json, context_json)
        .map_err(|error| error.to_string())?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let Value::Array(items) = parsed else {
        return Err("law honesty response must be a JSON array".to_owned());
    };
    for item in &items {
        let entry = LawHonestyEntry::from_json_value(item)?;
        map.insert((entry.artifact_id.clone(), entry.law_id.clone()), entry);
    }
    Ok(())
}

/// Attaches each law's and norm's `GRADE-1` grade, graded over the whole `pool`.
fn grade_into(
    pool: Vec<Value>,
    map: &mut BTreeMap<(String, String), LawHonestyEntry>,
) -> Result<(), String> {
    let pool = serde_json::to_string(&Value::Array(pool)).map_err(|error| error.to_string())?;
    let raw = norn_checker_wasm::rule_grades_json(&pool).map_err(|error| error.to_string())?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let entries = parsed.get("grades").and_then(Value::as_array);
    for entry in entries.into_iter().flatten() {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
        let key = (text("artifactId").to_owned(), text("member").to_owned());
        if let Some(honesty) = map.get_mut(&key) {
            honesty.grade = Some(format!("{} ({})", text("grade"), text("reason")));
        }
    }
    Ok(())
}

/// Computes live `LAW-HONESTY-1` classifications and `GRADE-1` grades for explained laws
/// from the checker ABI.
pub(crate) fn load_law_honesty(
    artifacts_json: &str,
    context_json: &str,
) -> Result<BTreeMap<(String, String), LawHonestyEntry>, String> {
    let mut by_key = BTreeMap::new();
    let mut pool = Vec::new();
    if let Ok(Value::Object(ctx)) = serde_json::from_str::<Value>(context_json)
        && let Some(Value::Array(base_items)) = ctx.get("base")
        && !base_items.is_empty()
    {
        let base_json = serde_json::to_string(base_items).map_err(|error| error.to_string())?;
        classify_honesty_into(&base_json, "null", &mut by_key)?;
        pool.extend(base_items.iter().cloned());
    }
    classify_honesty_into(artifacts_json, context_json, &mut by_key)?;
    if let Ok(Value::Array(candidates)) = serde_json::from_str::<Value>(artifacts_json) {
        pool.extend(candidates);
    }
    grade_into(pool, &mut by_key)?;
    Ok(by_key)
}

/// Renders one explained law using the checker's honest live enforcement and proof status.
pub(crate) fn render_law_entry(
    lines: &mut Vec<String>,
    law: &ExplainedLaw,
    honesty: Option<&LawHonestyEntry>,
    verbose: bool,
) {
    let fallback_proof = match law.proof {
        ExplainProof::Unknown => "unknown",
    };
    let proof_status = honesty
        .and_then(|entry| (!entry.proof.is_empty()).then_some(entry.proof.as_str()))
        .unwrap_or(fallback_proof);
    let enforcement = honesty
        .and_then(|entry| (!entry.enforcement.is_empty()).then_some(entry.enforcement.as_str()))
        .unwrap_or("unknown");
    let binding = if law.enforcement.is_some() {
        "declared invariant"
    } else {
        "not established"
    };
    lines.push(format!(
        "Law {}: proof {proof_status}; enforcement {enforcement}; binding {binding}",
        law.law.id
    ));
    if let Some(grade) = honesty.and_then(|entry| entry.grade.as_deref()) {
        lines.push(format!("  grade: {grade}"));
    }
    if let Some(entry) = honesty {
        if let Some(reason) = entry.reason.as_deref().filter(|text| !text.is_empty()) {
            lines.push(format!("  enforcement reason: {reason}"));
        }
        if let Some(digest) = entry
            .evidence_digest
            .as_deref()
            .filter(|text| !text.is_empty())
        {
            if verbose {
                lines.push(format!("  evidence digest: {digest}"));
            } else {
                let prefix: String = digest.chars().take(12).collect();
                lines.push(format!("  evidence digest: {prefix}"));
            }
        }
    }
    if let Some(source) = &law.source_path {
        lines.push(format!("  authored source: {source}"));
    }
    render_law_details(lines, law, verbose);
}

fn push_capped_notice(lines: &mut Vec<String>, total: usize, shown: usize, label: &str) {
    let remaining = total.saturating_sub(shown);
    if remaining > 0 {
        lines.push(format!(
            "  ... and {remaining} more {label}; pass --verbose"
        ));
    }
}

fn render_law_details(lines: &mut Vec<String>, law: &ExplainedLaw, verbose: bool) {
    let limit = if verbose {
        usize::MAX
    } else {
        COMPACT_LAW_DETAIL_CAP
    };
    for assumption in law.assumptions.iter().take(limit) {
        lines.push(format!("  assumption: {assumption}"));
    }
    push_capped_notice(lines, law.assumptions.len(), limit, "assumptions");
    for path in law.inheritance_paths.iter().take(limit) {
        lines.push(format!(
            "  inheritance: {}",
            path.iter()
                .map(|at| at.member.id())
                .collect::<Vec<_>>()
                .join(" -> ")
        ));
    }
    push_capped_notice(
        lines,
        law.inheritance_paths.len(),
        limit,
        "inheritance paths",
    );
    for path in law.containment_paths.iter().take(limit) {
        lines.push(format!(
            "  containment: {}",
            path.iter()
                .map(|at| format!("{}@{}", at.artifact_id, at.version))
                .collect::<Vec<_>>()
                .join(" -> ")
        ));
    }
    push_capped_notice(
        lines,
        law.containment_paths.len(),
        limit,
        "containment paths",
    );
    if let Some(wording) = &law.wording {
        for slot in &wording.slots {
            lines.push(format!("  {}: {}", slot.label, slot.text));
        }
    }
    for unknown in law.why_unknown.iter().take(limit) {
        let writer_label = unknown.writer.as_ref().map_or_else(String::new, |writer| {
            if verbose {
                writer.to_json().to_string()
            } else {
                format_writer_compact(writer)
            }
        });
        lines.push(format!(
            "  unknown {writer_label} {}: {} Fix: {}",
            unknown.footprint, unknown.reason, unknown.fix
        ));
    }
    push_capped_notice(lines, law.why_unknown.len(), limit, "unknown reasons");
}

fn format_scope_compact(scope: &norn_ir::ScopeRef) -> String {
    let primary = match (&scope.org_id, &scope.environment_id) {
        (Some(org), Some(env)) => format!("{org}/{env}"),
        (Some(org), None) => org.clone(),
        (None, Some(env)) => env.clone(),
        (None, None) => String::new(),
    };
    let mut extras = Vec::new();
    if let Some(tenant) = &scope.tenant_id {
        extras.push(format!("tenant={tenant}"));
    }
    if let Some(workspace) = &scope.workspace_id {
        extras.push(format!("workspace={workspace}"));
    }
    if let Some(unit) = &scope.business_unit_id {
        extras.push(format!("businessUnit={unit}"));
    }
    if primary.is_empty() && extras.is_empty() {
        return "system".to_owned();
    }
    if primary.is_empty() {
        return extras.join(", ");
    }
    if extras.is_empty() {
        return primary;
    }
    format!("{primary} ({})", extras.join(", "))
}

fn render_compact_laws(
    lines: &mut Vec<String>,
    report: &ExplainReport,
    law_honesty: &BTreeMap<(String, String), LawHonestyEntry>,
) {
    if report.laws.len() > 1 {
        let mut enforced = 0_usize;
        let mut declared_only = 0_usize;
        let mut other = 0_usize;
        for law in &report.laws {
            let key = (law.declaration.artifact_id.clone(), law.law.id.clone());
            match law_honesty
                .get(&key)
                .map(|entry| entry.enforcement.as_str())
            {
                Some("enforced") => enforced = enforced.saturating_add(1),
                Some("declared-only") => declared_only = declared_only.saturating_add(1),
                _ => other = other.saturating_add(1),
            }
        }
        let mut summary = format!(
            "Laws: {} ({enforced} enforced, {declared_only} declared-only",
            report.laws.len()
        );
        if other > 0 {
            summary.push_str(", ");
            summary.push_str(&other.to_string());
            summary.push_str(" unknown");
        }
        summary.push(')');
        lines.push(summary);
    }
    for law in report.laws.iter().take(COMPACT_LAW_CAP) {
        let key = (law.declaration.artifact_id.clone(), law.law.id.clone());
        let honesty = law_honesty.get(&key);
        render_law_entry(lines, law, honesty, false);
    }
    let remaining = report.laws.len().saturating_sub(COMPACT_LAW_CAP);
    if remaining > 0 {
        lines.push(format!("  ... and {remaining} more laws; pass --verbose"));
    }
}

fn render_compact_writers_and_reads(lines: &mut Vec<String>, report: &ExplainReport) {
    let mut artifact_writers = 0_usize;
    let mut transition_writers = 0_usize;
    for writer in &report.writers {
        match writer {
            LawWriter::Artifact { .. } => artifact_writers = artifact_writers.saturating_add(1),
            LawWriter::Transition { .. } => {
                transition_writers = transition_writers.saturating_add(1);
            }
        }
    }
    if report.writers.is_empty() {
        lines.push("Writers: 0".to_owned());
    } else {
        lines.push(format!(
            "Writers: {} ({artifact_writers} artifact, {transition_writers} transition)",
            report.writers.len()
        ));
        for writer in report.writers.iter().take(COMPACT_WRITER_CAP) {
            lines.push(format!("  {}", format_writer_compact(writer)));
        }
        let writer_rem = report.writers.len().saturating_sub(COMPACT_WRITER_CAP);
        if writer_rem > 0 {
            lines.push(format!("  ... and {writer_rem} more; pass --verbose"));
        }
    }

    lines.push(format!(
        "Reads: {} declared slice entries",
        report.reads.len()
    ));
    for read in report.reads.iter().take(COMPACT_READ_CAP) {
        let opt_suffix = if read.optional { ", optional" } else { "" };
        lines.push(format!(
            "  {} ({}{opt_suffix})",
            read.name,
            read.object_type.as_str()
        ));
    }
    let read_rem = report.reads.len().saturating_sub(COMPACT_READ_CAP);
    if read_rem > 0 {
        lines.push(format!("  ... and {read_rem} more; pass --verbose"));
    }
}

fn render_compact_effects_and_interpretations(lines: &mut Vec<String>, report: &ExplainReport) {
    lines.push(format!("Direct effects: {}", report.direct_effects.len()));
    for effect in report.direct_effects.iter().take(COMPACT_EFFECT_CAP) {
        lines.push(format!(
            "  {} -> {}",
            effect.writer.member.id(),
            effect.target.member.id()
        ));
    }
    let effect_rem = report
        .direct_effects
        .len()
        .saturating_sub(COMPACT_EFFECT_CAP);
    if effect_rem > 0 {
        lines.push(format!("  ... and {effect_rem} more; pass --verbose"));
    }

    if !report.interpretations.is_empty() {
        lines.push(format!("Interpretations: {}", report.interpretations.len()));
        for interp in report
            .interpretations
            .iter()
            .take(COMPACT_INTERPRETATION_CAP)
        {
            lines.push(format!(
                "  {}@{}: {}@{} -> {}@{} ({} correspondences; law transport unknown)",
                interp.declaration.artifact_id,
                interp.declaration.version,
                interp.link.from_pack.pack_id,
                interp.link.from_pack.version,
                interp.link.to_pack.pack_id,
                interp.link.to_pack.version,
                interp.link.correspondences.len()
            ));
        }
        let interp_rem = report
            .interpretations
            .len()
            .saturating_sub(COMPACT_INTERPRETATION_CAP);
        if interp_rem > 0 {
            lines.push(format!("  ... and {interp_rem} more; pass --verbose"));
        }
    }
}

/// Renders the grouped, capped default `norn explain` text (no full `SHA-256` closure inventory).
pub(crate) fn render_compact(
    report: &ExplainReport,
    law_honesty: &BTreeMap<(String, String), LawHonestyEntry>,
) -> String {
    let mut lines = vec![
        format!(
            "{}@{} {}",
            report.target.artifact_id,
            report.target.version,
            report.target.member.id()
        ),
        format!("Scope: {}", format_scope_compact(&report.scope)),
        format!(
            "Closure: {} artifacts (pass --verbose for full SHA-256 inventory)",
            report.closure.artifacts.len()
        ),
    ];
    render_compact_writers_and_reads(&mut lines, report);
    render_compact_effects_and_interpretations(&mut lines, report);
    render_compact_laws(&mut lines, report, law_honesty);
    lines.join("\n")
}
