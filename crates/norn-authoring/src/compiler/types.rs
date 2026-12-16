#![doc = " Shared compiler diagnostics, source positions, resource limits, and canonical"]
#![doc = " `irVersion: \"0.1\"` artifact envelopes used by the v2 authoring compiler."]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tsrs_ast::{Kind, Node, SourceFile, get_source_file_of_node};
use tsrs_core::P;
use tsrs_scanner::{get_ecma_line_and_utf16_character_of_position, get_token_pos_of_node};

use super::canonical::{CanonicalError, to_canonical_json};

#[doc = " 1-based line and UTF-16 column source position. Columns count UTF-16 code"]
#[doc = " units so positions line up with editors and the TypeScript language service."]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Position {
    #[doc = " 1-based line number."]
    pub line: u32,
    #[doc = " 1-based UTF-16 code-unit column number."]
    pub column: u32,
}

#[doc = " A structured authoring diagnostic anchored at a TypeScript source span."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfileDiagnostic {
    #[doc = " Stable diagnostic code (for example `NORN-V2-SYNTAX`)."]
    pub code: String,
    #[doc = " Inclusive 1-based start position."]
    pub start: Position,
    #[doc = " Exclusive 1-based end position."]
    pub end: Position,
    #[doc = " Single-line whitespace-collapsed source excerpt (max 80 characters)."]
    pub construct: String,
    #[doc = " Human-readable message with remediation guidance."]
    pub message: String,
}

#[doc = " 1-based source location recorded on builder definitions."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    #[doc = " Relative path to the authoring file."]
    pub file: String,
    #[doc = " 1-based line number."]
    pub line: u32,
    #[doc = " Optional 1-based UTF-16 column number."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

#[doc = " Retained JSON definition document admitted beside artifacts."]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetainedDefinitionDoc {
    #[doc = " Retained definition kind (for example `\"question\"`)."]
    pub kind: String,
    #[doc = " Retained definition identifier."]
    pub id: String,
    #[doc = " Canonical JSON payload."]
    pub payload: Value,
}

#[doc = " Resource ceilings enforced during syntax compilation (`COMPILER_LIMITS`)."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompilerLimits {
    #[doc = " Maximum cumulative UTF-8 source bytes across the local import closure."]
    pub max_source_bytes: usize,
    #[doc = " Maximum AST node/token count across the local import closure."]
    pub max_nodes: usize,
    #[doc = " Maximum expansion work units per module."]
    pub max_expansion_work: usize,
    #[doc = " Maximum local source modules in the closure."]
    pub max_modules: usize,
    #[doc = " Maximum AST nesting depth."]
    pub max_depth: usize,
    #[doc = " Maximum accumulated output bytes."]
    pub max_output_bytes: usize,
    #[doc = " Cooperative wall-clock time bound in milliseconds."]
    pub max_millis: u64,
}

impl Default for CompilerLimits {
    fn default() -> Self {
        Self {
            max_source_bytes: 1_048_576,
            max_nodes: 100_000,
            max_expansion_work: 100_000,
            max_modules: 128,
            max_depth: 128,
            max_output_bytes: 8_388_608,
            max_millis: 30_000,
        }
    }
}

impl CompilerLimits {
    #[doc = " Clamps `self` so no field exceeds the default hard ceilings."]
    #[must_use]
    pub fn clamped(self) -> Self {
        let max = Self::default();
        Self {
            max_source_bytes: self.max_source_bytes.min(max.max_source_bytes),
            max_nodes: self.max_nodes.min(max.max_nodes),
            max_expansion_work: self.max_expansion_work.min(max.max_expansion_work),
            max_modules: self.max_modules.min(max.max_modules),
            max_depth: self.max_depth.min(max.max_depth),
            max_output_bytes: self.max_output_bytes.min(max.max_output_bytes),
            max_millis: self.max_millis.min(max.max_millis),
        }
    }
}

#[doc = " Internal compiler error carrying a diagnostic code, message, and source node."]
#[derive(Clone, Debug)]
pub(crate) struct CompileError {
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) node: P<Node>,
}

impl CompileError {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>, node: P<Node>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            node,
        }
    }

    pub(crate) fn into_diagnostic(self) -> ProfileDiagnostic {
        diagnostic_for_node(self.node, &self.code, &self.message)
    }
}

pub(crate) fn node_start(sf: P<SourceFile>, node: P<Node>) -> u32 {
    get_token_pos_of_node(node, sf, false)
}

pub(crate) fn node_end(node: P<Node>) -> u32 {
    node.end().source_offset().unwrap_or(0)
}

pub(crate) fn slice_text_static(sf: P<SourceFile>, start: u32, end: u32) -> &'static str {
    let start_idx = usize::try_from(start).unwrap_or(usize::MAX);
    let end_idx = usize::try_from(end).unwrap_or(usize::MAX);
    sf.get().text().get(start_idx..end_idx).unwrap_or("")
}

pub(crate) fn node_text_static(sf: P<SourceFile>, node: P<Node>) -> &'static str {
    slice_text_static(sf, node_start(sf, node), node_end(node))
}

pub(crate) fn node_text(sf: P<SourceFile>, node: P<Node>) -> String {
    node_text_static(sf, node).to_owned()
}

pub(crate) fn pos_of(sf: P<SourceFile>, offset: u32) -> Position {
    let (zero_line, zero_col) = get_ecma_line_and_utf16_character_of_position(sf.get(), offset);
    let line = u32::try_from(zero_line)
        .unwrap_or(u32::MAX)
        .saturating_add(1);
    let column = zero_col.saturating_add(1);
    Position { line, column }
}

pub(crate) fn format_construct(raw: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len().min(96));
    let mut in_ws = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    if collapsed.chars().count() > 80 {
        let mut truncated: String = collapsed.chars().take(77).collect();
        truncated.push_str("...");
        truncated
    } else {
        collapsed
    }
}

#[doc = " Builds a [`ProfileDiagnostic`] anchored at `node`."]
#[must_use]
pub(crate) fn diagnostic_for_node(node: P<Node>, code: &str, message: &str) -> ProfileDiagnostic {
    let Some(sf) = get_source_file_of_node(node) else {
        return ProfileDiagnostic {
            code: code.to_owned(),
            start: Position { line: 1, column: 1 },
            end: Position { line: 1, column: 1 },
            construct: String::new(),
            message: message.to_owned(),
        };
    };
    let start_off = node_start(sf, node);
    let end_off = node_end(node);
    ProfileDiagnostic {
        code: code.to_owned(),
        start: pos_of(sf, start_off),
        end: pos_of(sf, end_off),
        construct: format_construct(&node_text(sf, node)),
        message: message.to_owned(),
    }
}

#[doc = " Computes a POSIX relative path from `base` to `target` (matching Node `path.relative`)."]
#[must_use]
pub(crate) fn relative_virtual_path(base: &str, target: &str) -> String {
    let base_parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    let target_parts: Vec<&str> = target.split('/').filter(|s| !s.is_empty()).collect();
    let common = base_parts
        .iter()
        .zip(target_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<&str> = vec![".."; base_parts.len().saturating_sub(common)];
    if let Some(rest) = target_parts.get(common..) {
        out.extend(rest.iter().copied());
    }
    out.join("/")
}

#[doc = " Computes a [`SourceLocation`] for `node` relative to `root`."]
#[must_use]
pub(crate) fn source_location_of(node: P<Node>, root: &str) -> SourceLocation {
    let Some(sf) = get_source_file_of_node(node) else {
        return SourceLocation {
            file: String::new(),
            line: 1,
            column: Some(1),
        };
    };
    let pos = pos_of(sf, node_start(sf, node));
    SourceLocation {
        file: relative_virtual_path(root, sf.file_name()),
        line: pos.line,
        column: Some(pos.column),
    }
}

#[doc = " Install-time envelope options."]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeOptions {
    #[doc = " Envelope scope dimensions (`orgId`, `environmentId`, etc.)."]
    pub scope: BTreeMap<String, String>,
    #[doc = " Repo-relative path of the authoring module."]
    pub source_path: String,
    #[doc = " Optional repo-relative registry package path; when set, emits a registry envelope."]
    pub registry_package_path: Option<String>,
}

#[doc = " Metadata required to emit an `irVersion: \"0.1\"` artifact envelope."]
#[derive(Clone, Debug)]
pub(crate) struct EnvelopeMeta {
    pub(crate) kind: String,
    pub(crate) artifact_id: String,
    pub(crate) namespace: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) dependencies: Vec<Value>,
}

#[doc = " Builds a canonical `irVersion: \"0.1\"` artifact envelope."]
pub(crate) fn build_envelope(
    meta: EnvelopeMeta,
    payload: Value,
    options: &EnvelopeOptions,
) -> Result<Value, CanonicalError> {
    let registry = options.registry_package_path.is_some();
    let registry_root = options
        .registry_package_path
        .as_deref()
        .map(|p| p.replace('\\', "/").trim_end_matches('/').to_owned());
    let mut scope_map = Map::new();
    if !registry {
        for (k, v) in &options.scope {
            scope_map.insert(k.clone(), Value::String(v.clone()));
        }
    }
    let mut prov = Map::new();
    prov.insert(
        "source".to_owned(),
        Value::String(if registry { "system" } else { "authoring_sdk" }.to_owned()),
    );
    let source_path = match registry_root {
        Some(root) => format!("{root}/artifacts/{}.json", meta.artifact_id),
        None => options.source_path.clone(),
    };
    prov.insert("sourcePath".to_owned(), Value::String(source_path));

    let mut env = Map::new();
    env.insert("irVersion".to_owned(), Value::String("0.1".to_owned()));
    env.insert("artifactId".to_owned(), Value::String(meta.artifact_id));
    env.insert("kind".to_owned(), Value::String(meta.kind));
    env.insert("namespace".to_owned(), Value::String(meta.namespace));
    env.insert("name".to_owned(), Value::String(meta.name));
    env.insert("version".to_owned(), Value::String(meta.version));
    env.insert(
        "lifecycle".to_owned(),
        Value::String(if registry { "active" } else { "draft" }.to_owned()),
    );
    env.insert("scope".to_owned(), Value::Object(scope_map));
    env.insert("dependencies".to_owned(), Value::Array(meta.dependencies));
    env.insert("provenance".to_owned(), Value::Object(prov));
    env.insert("payload".to_owned(), payload);
    to_canonical_json(&Value::Object(env))
}

#[doc = " Checks whether a `Node` is a `StringLiteral` or `NoSubstitutionTemplateLiteral`."]
#[must_use]
pub(crate) fn is_string_literal_like(node: P<Node>) -> bool {
    let kind = node.kind();
    kind == Kind::StringLiteral || kind == Kind::NoSubstitutionTemplateLiteral
}
