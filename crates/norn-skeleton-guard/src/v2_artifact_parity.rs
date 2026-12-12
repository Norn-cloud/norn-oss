//! `V2-ARTIFACT-PARITY`: prevents silent V1->V2 feature drops (such as
//! `ArtifactKind::Labels` / `LEXICON-1`).
//!
//! Dynamically parses `pub enum ArtifactKind` in `crates/norn-ir/src/artifact_governance.rs`
//! and enforces that every variant is either:
//! 1. Listed in [`PARITY_MATRIX`] AND verified to have:
//!    - a V2 authoring builder export in `tools/norn-ts/src/v2/builders.ts`,
//!    - a V2 compiler `Builder` variant in `crates/norn-authoring/src/compiler/v2/syntax.rs`,
//!    - a V2 envelope lowering reference in `crates/norn-authoring/src/compiler/v2/envelope.rs`,
//!    - live cell HTTP read/serve wiring in `crates/norn-api/src/route_table.rs` and
//!      `crates/norn-cell-do/src/server.rs` (plus `crates/norn-cli/src/local/dev_server.rs`
//!      when a dedicated dev route is required); OR
//! 2. Listed in [`EXEMPT_KINDS`] with an explicit audit reason.

use std::collections::BTreeSet;
use std::path::Path;

use crate::workspace_policy::read;
use crate::{Violation, violation};

/// Stable guard rule name.
pub(crate) const GUARD: &str = "v2-artifact-parity";

const ARTIFACT_KIND_FILE: &str = "crates/norn-ir/src/artifact_governance.rs";
const V2_TS_BUILDERS_FILE: &str = "tools/norn-ts/src/v2/builders.ts";
const V2_SYNTAX_FILE: &str = "crates/norn-authoring/src/compiler/v2/syntax.rs";
const V2_ENVELOPE_FILE: &str = "crates/norn-authoring/src/compiler/v2/envelope.rs";
const ROUTE_TABLE_FILE: &str = "crates/norn-api/src/route_table.rs";
const CELL_SERVER_FILE: &str = "crates/norn-cell-do/src/server.rs";
const DEV_SERVER_FILE: &str = "crates/norn-cli/src/local/dev_server.rs";

struct ParitySpec {
    variant: &'static str,
    ts_export_token: &'static str,
    compiler_builder: &'static str,
    envelope_token: &'static str,
    http_route: &'static str,
    dev_server_token: Option<&'static str>,
    dispatch_token: Option<&'static str>,
}

const PARITY_MATRIX: &[ParitySpec] = &[
    ParitySpec {
        variant: "Entity",
        ts_export_token: "object: Define.object",
        compiler_builder: "Object",
        envelope_token: "\"entity\"",
        http_route: "\"/v1/objects/{type}\"",
        dev_server_token: Some("\"/v1/objects/\""),
        dispatch_token: None,
    },
    ParitySpec {
        variant: "Action",
        ts_export_token: "action: Define.action",
        compiler_builder: "Action",
        envelope_token: "\"action\"",
        http_route: "\"/v1/actions\"",
        dev_server_token: Some("\"/v1/actions\""),
        dispatch_token: None,
    },
    ParitySpec {
        variant: "Rule",
        ts_export_token: "rule:",
        compiler_builder: "Rule",
        envelope_token: "\"rule\"",
        http_route: "\"/v1/definitions\"",
        dev_server_token: Some("\"/v1/definitions\""),
        dispatch_token: None,
    },
    ParitySpec {
        variant: "Law",
        ts_export_token: "law,",
        compiler_builder: "Law",
        envelope_token: "\"law\"",
        http_route: "\"/v1/definitions\"",
        dev_server_token: Some("\"/v1/definitions\""),
        dispatch_token: None,
    },
    ParitySpec {
        variant: "Setting",
        ts_export_token: "setting: Define.setting",
        compiler_builder: "Setting",
        envelope_token: "\"setting\"",
        http_route: "\"/v1/definitions\"",
        dev_server_token: Some("\"/v1/definitions\""),
        dispatch_token: None,
    },
    ParitySpec {
        variant: "Policy",
        ts_export_token: "access: Define.access",
        compiler_builder: "Access",
        envelope_token: "\"policy\"",
        http_route: "\"/v1/access\"",
        dev_server_token: None,
        dispatch_token: None,
    },
    ParitySpec {
        variant: "Labels",
        ts_export_token: "lexicon,",
        compiler_builder: "Lexicon",
        envelope_token: "\"labels\"",
        http_route: "\"/v1/labels\"",
        dev_server_token: Some("LABELS_PATH"),
        dispatch_token: Some(
            "else if matches!(route_of, Some(Route::View | Route::Labels)) {\n        v2::read(host, actor, route_of, request)",
        ),
    },
];

/// Explicitly documented `ArtifactKind` variants that are intentionally V1-only,
/// internal/discovery evidence, or Ring-1 non-domain manifests.
const EXEMPT_KINDS: &[(&str, &str)] = &[
    (
        "Relation",
        "V2 declares links inline on Norn.object via T.link(...); standalone Relation is V1-only",
    ),
    (
        "Connector",
        "External connector runtime manifest authored in connector packs, outside pure V2 domain syntax",
    ),
    (
        "Widget",
        "Ring-1 UI/Widget UX contract validated by norn-ui-checker and served via Studio/builtin pages",
    ),
    (
        "Customization",
        "Tenant patch/overlay IR applied at cell admission time, not a standalone V2 domain builder",
    ),
    (
        "BusinessPack",
        "Distribution/packaging manifest (norn.json / pack lock), not an in-module V2 domain builder",
    ),
    (
        "Derived",
        "V1 ViewIR v0; V2 uses Norn.view (ViewIrV2 embedded on entity extension, served via /v1/views/{viewId})",
    ),
    (
        "SourceSchema",
        "Brownfield discovery evidence emitted by `norn source introspect`",
    ),
    (
        "Mapping",
        "Brownfield source-to-ontology mapping IR; V2 domains ingest via governed actions",
    ),
    (
        "DefinedConcept",
        "V1 classification concept IR; V2 uses anchored Norn.object + Norn.view",
    ),
    (
        "Model",
        "Predictive ModelIR with opaque external runtime bindings",
    ),
];

fn parse_enum_variants(source: &str, enum_name: &str) -> Result<BTreeSet<String>, String> {
    let file = syn::parse_file(source).map_err(|err| format!("parse {enum_name}: {err}"))?;
    for item in file.items {
        if let syn::Item::Enum(enm) = item
            && enm.ident == enum_name
        {
            return Ok(enm
                .variants
                .into_iter()
                .map(|v| v.ident.to_string())
                .collect());
        }
    }
    Err(format!("enum `{enum_name}` not found"))
}

/// Check V2 authoring, compiler lowering, and cell read/serve parity for every `ArtifactKind`.
///
/// # Errors
/// Returns an error if a required workspace source file cannot be read or parsed.
pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let ir_src = read(&root.join(ARTIFACT_KIND_FILE))?;
    let ts_src = read(&root.join(V2_TS_BUILDERS_FILE))?;
    let syntax_src = read(&root.join(V2_SYNTAX_FILE))?;
    let envelope_src = read(&root.join(V2_ENVELOPE_FILE))?;
    let route_table_src = read(&root.join(ROUTE_TABLE_FILE))?;
    let cell_server_src = read(&root.join(CELL_SERVER_FILE))?;
    let dev_server_src = read(&root.join(DEV_SERVER_FILE))?;

    let artifact_kinds = parse_enum_variants(&ir_src, "ArtifactKind")?;
    let v2_builders = parse_enum_variants(&syntax_src, "Builder")?;

    Ok(check_parity(
        &artifact_kinds,
        &v2_builders,
        &ts_src,
        &envelope_src,
        &route_table_src,
        &cell_server_src,
        &dev_server_src,
    ))
}

fn check_kind_inventory(artifact_kinds: &BTreeSet<String>) -> Vec<Violation> {
    let mut findings = Vec::new();
    let parity_set: BTreeSet<&str> = PARITY_MATRIX.iter().map(|spec| spec.variant).collect();
    let exempt_set: BTreeSet<&str> = EXEMPT_KINDS.iter().map(|(name, _)| *name).collect();

    for kind in artifact_kinds {
        let name = kind.as_str();
        if !parity_set.contains(name) && !exempt_set.contains(name) {
            findings.push(violation(
                GUARD,
                format!(
                    "{ARTIFACT_KIND_FILE}: ArtifactKind::{name} is missing from V2 parity matrix and has no documented exemption"
                ),
            ));
        }
    }
    for (name, reason) in EXEMPT_KINDS {
        if !artifact_kinds.contains(*name) {
            findings.push(violation(
                GUARD,
                format!("{ARTIFACT_KIND_FILE}: stale exempt ArtifactKind::{name} no longer exists"),
            ));
        }
        if reason.trim().is_empty() {
            findings.push(violation(
                GUARD,
                format!(
                    "{ARTIFACT_KIND_FILE}: exempt ArtifactKind::{name} must state an audit reason"
                ),
            ));
        }
    }

    findings
}

fn check_parity(
    artifact_kinds: &BTreeSet<String>,
    v2_builders: &BTreeSet<String>,
    ts_src: &str,
    envelope_src: &str,
    route_table_src: &str,
    cell_server_src: &str,
    dev_server_src: &str,
) -> Vec<Violation> {
    let mut findings = check_kind_inventory(artifact_kinds);
    for spec in PARITY_MATRIX {
        if !artifact_kinds.contains(spec.variant) {
            findings.push(violation(
                GUARD,
                format!(
                    "{ARTIFACT_KIND_FILE}: stale parity entry ArtifactKind::{} no longer exists",
                    spec.variant
                ),
            ));
            continue;
        }
        if !ts_src.contains(spec.ts_export_token) {
            findings.push(violation(
                GUARD,
                format!(
                    "{V2_TS_BUILDERS_FILE}: ArtifactKind::{} is missing V2 authoring export `{}`",
                    spec.variant, spec.ts_export_token
                ),
            ));
        }
        if !v2_builders.contains(spec.compiler_builder) {
            findings.push(violation(
                GUARD,
                format!(
                    "{V2_SYNTAX_FILE}: ArtifactKind::{} is missing V2 compiler `Builder::{}`",
                    spec.variant, spec.compiler_builder
                ),
            ));
        }
        if !envelope_src.contains(spec.envelope_token) {
            findings.push(violation(
                GUARD,
                format!(
                    "{V2_ENVELOPE_FILE}: ArtifactKind::{} is missing V2 envelope lowering `{}`",
                    spec.variant, spec.envelope_token
                ),
            ));
        }
        if !route_table_src.contains(spec.http_route) {
            findings.push(violation(
                GUARD,
                format!(
                    "{ROUTE_TABLE_FILE}: ArtifactKind::{} is missing HTTP route table entry {}",
                    spec.variant, spec.http_route
                ),
            ));
        }
        if !cell_server_src.contains(spec.http_route) {
            findings.push(violation(
                GUARD,
                format!(
                    "{CELL_SERVER_FILE}: ArtifactKind::{} is missing cell server route {}",
                    spec.variant, spec.http_route
                ),
            ));
        }
        if let Some(dispatch) = spec.dispatch_token
            && !cell_server_src.contains(dispatch)
        {
            findings.push(violation(
                GUARD,
                format!(
                    "{CELL_SERVER_FILE}: ArtifactKind::{} is missing cell dispatch `{dispatch}` to v2::read",
                    spec.variant
                ),
            ));
        }
        if let Some(dev_token) = spec.dev_server_token
            && !dev_server_src.contains(dev_token)
        {
            findings.push(violation(
                GUARD,
                format!(
                    "{DEV_SERVER_FILE}: ArtifactKind::{} is missing norn dev route token `{dev_token}`",
                    spec.variant
                ),
            ));
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::{BTreeSet, EXEMPT_KINDS, PARITY_MATRIX, check_parity};

    #[test]
    fn parity_refuses_an_unlisted_kind_and_a_missing_lexicon_export() {
        let wired = PARITY_MATRIX.iter().flat_map(|spec| {
            let dev = spec.dev_server_token.unwrap_or_default();
            [
                spec.ts_export_token,
                spec.envelope_token,
                spec.http_route,
                dev,
                spec.dispatch_token.unwrap_or_default(),
            ]
        });
        let wired = wired.collect::<Vec<_>>().join(" ");
        let exempt = EXEMPT_KINDS.iter().map(|(kind, _)| *kind);
        let kinds = PARITY_MATRIX.iter().map(|spec| spec.variant).chain(exempt);
        let kinds: BTreeSet<String> = kinds.chain(["NewKind"]).map(str::to_owned).collect();
        let builders = PARITY_MATRIX
            .iter()
            .map(|spec| spec.compiler_builder.to_owned());
        let builders = builders.collect();
        let no_dispatch = wired.replace("Some(Route::View | Route::Labels)", "Some(Route::View)");
        let no_handler = wired.replace(
            "v2::read(host, actor, route_of, request)",
            "refuse_request()",
        );
        for (src, cell, refusals) in [
            (wired.clone(), wired.clone(), 1),
            (wired.replace("lexicon,", ""), wired.clone(), 2),
            (wired.clone(), no_dispatch, 2),
            (wired.clone(), no_handler, 2),
        ] {
            let found = check_parity(&kinds, &builders, &src, &src, &src, &cell, &src);
            assert_eq!(found.len(), refusals, "{found:?}");
        }
        let without_model: BTreeSet<String> = kinds
            .iter()
            .filter(|kind| *kind != "Model")
            .cloned()
            .collect();
        let stale = check_parity(
            &without_model,
            &builders,
            &wired,
            &wired,
            &wired,
            &wired,
            &wired,
        );
        assert!(
            stale.iter().any(|finding| finding.message.starts_with(
                "crates/norn-ir/src/artifact_governance.rs: stale exempt ArtifactKind::Model"
            )),
            "{stale:?}"
        );
    }
}
