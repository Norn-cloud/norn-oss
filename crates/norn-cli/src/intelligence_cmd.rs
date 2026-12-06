//! `norn analyze`, `norn science`, and `norn resolve`: CLI subcommands for
//! Ring-0 intelligence compilers (`POST /v1/intelligence/{compiler}`),
//! data science / lifecycle / lineage (`POST /v1/science/{op}`),
//! and entity resolution (`POST /v1/entities:resolve`), with fork-aware
//! `--scenario` support.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;
use norn_api::intelligence_routes::IntelligenceCompiler;
use norn_api::route_table::LARGE_COMPUTE_MAX_BODY_BYTES;
use norn_api::science_routes::ScienceOp;
use serde_json::{Value, json};

use crate::cell::{Endpoint, encode, read_bounded_response, read_regular_file_bounded};

const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Args)]
pub(crate) struct CellTargetArgs {
    /// Hosted cell base URL (for example <https://norn.example> or <http://127.0.0.1:8787>).
    #[arg(long)]
    pub(crate) url: String,
    /// Organization scope (`orgId`).
    #[arg(long)]
    pub(crate) org: String,
    /// Environment scope (`environmentId`).
    #[arg(long)]
    pub(crate) env: String,
    /// Environment variable holding a host bearer token; never pass a raw token on the command line.
    #[arg(long)]
    pub(crate) token_env: Option<String>,
    /// Optional scenario fork ID to execute inside (`/v1/scenarios/{scenarioId}/...`).
    #[arg(long)]
    pub(crate) scenario: Option<String>,
}

/// Arguments for `norn analyze`.
#[derive(Debug, Args)]
pub(crate) struct AnalyzeArgs {
    #[command(flatten)]
    pub(crate) target: CellTargetArgs,
    /// Deterministic intelligence compiler name (`optimize`, `hierarchical`, `survival`, `reconcile`, `stochastic`, `digital_twin`, `ocel`, `anomaly`, `blast_radius`, `causal`, `compliance`, `variance`).
    #[arg(long)]
    pub(crate) compiler: String,
    /// Path to the JSON compiler input payload.
    #[arg(long)]
    pub(crate) input: PathBuf,
    /// Print the raw canonical JSON response.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `norn science`.
#[derive(Debug, Args)]
pub(crate) struct ScienceArgs {
    #[command(flatten)]
    pub(crate) target: CellTargetArgs,
    /// Ring-0 operation (`forecast`, `survival`, `conformal`, `drift`, `audit`, `lifecycle`, `lineage`).
    #[arg(long)]
    pub(crate) op: String,
    /// Path to the JSON operation input payload.
    #[arg(long)]
    pub(crate) input: PathBuf,
    /// Print the raw canonical JSON response.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Arguments for `norn resolve`.
#[derive(Debug, Args)]
pub(crate) struct ResolveArgs {
    #[command(flatten)]
    pub(crate) target: CellTargetArgs,
    /// Path to the JSON entity resolution request (`records`, `blockingRules`, `comparisonRules`, `config`, `vectorSearch`).
    #[arg(long)]
    pub(crate) input: PathBuf,
    /// Print the raw canonical JSON response.
    #[arg(long)]
    pub(crate) json: bool,
}

fn read_json_input(path: &Path) -> Result<Value, String> {
    let limit = u64::try_from(LARGE_COMPUTE_MAX_BODY_BYTES).unwrap_or(2 * 1024 * 1024);
    let raw = read_regular_file_bounded(path, limit, "2 MiB compute payload limit")?;
    serde_json::from_str(&raw).map_err(|error| format!("{}: invalid JSON: {error}", path.display()))
}

fn post_cell(
    target: &CellTargetArgs,
    route_suffix: &str,
    body: &str,
) -> Result<(String, bool), String> {
    let endpoint = Endpoint::parse(&target.url).map_err(|error| format!("cell {error}"))?;
    if target.token_env.is_some() && !endpoint.is_https() {
        return Err("bearer authentication requires an HTTPS endpoint".to_owned());
    }
    let base = target.url.trim_end_matches('/');
    let path = match &target.scenario {
        Some(scenario_id) => format!("/v1/scenarios/{}/{route_suffix}", encode(scenario_id)),
        None => format!("/v1/{route_suffix}"),
    };
    let full_url = format!(
        "{base}{path}?orgId={}&environmentId={}",
        encode(&target.org),
        encode(&target.env)
    );
    let agent: ureq::Agent = endpoint
        .configure(ureq::Agent::config_builder())
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into();
    let mut call = agent
        .post(&full_url)
        .header("content-type", "application/json")
        .header("accept", "application/json");
    if let Some(variable) = &target.token_env {
        let token =
            std::env::var(variable).map_err(|_err| "token environment variable is unavailable")?;
        call = call.header("authorization", format!("Bearer {token}"));
    }
    let mut response = call
        .send(body.as_bytes())
        .map_err(|error| format!("HTTP request failed: {error}"))?;
    let ok = response.status().is_success();
    let text = read_bounded_response(
        response.body_mut().as_reader(),
        MAX_RESPONSE_BYTES,
        "8 MiB compute response limit",
    )?;
    Ok((text, ok))
}

pub(crate) fn execute_analyze(args: &AnalyzeArgs) -> Result<(String, bool), String> {
    let compiler = IntelligenceCompiler::parse(&args.compiler).ok_or_else(|| {
        format!(
            "unknown compiler `{}`; expected one of optimize, hierarchical, survival, reconcile, stochastic, digital_twin, ocel, anomaly, blast_radius, causal, compliance, variance",
            args.compiler
        )
    })?;
    let input = read_json_input(&args.input)?;
    let envelope = if input.get("input").is_some() {
        input
    } else {
        json!({ "input": input })
    };
    let body = serde_json::to_string(&envelope).map_err(|error| error.to_string())?;
    post_cell(
        &args.target,
        &format!("intelligence/{}", compiler.as_str()),
        &body,
    )
}

pub(crate) fn execute_science(args: &ScienceArgs) -> Result<(String, bool), String> {
    let op = ScienceOp::parse(&args.op).ok_or_else(|| {
        format!(
            "unknown science op `{}`; expected one of forecast, survival, conformal, drift, audit, lifecycle, lineage",
            args.op
        )
    })?;
    let input = read_json_input(&args.input)?;
    let envelope = if input.get("input").is_some() {
        input
    } else {
        json!({ "input": input })
    };
    let body = serde_json::to_string(&envelope).map_err(|error| error.to_string())?;
    post_cell(&args.target, &format!("science/{}", op.as_str()), &body)
}

pub(crate) fn execute_resolve(args: &ResolveArgs) -> Result<(String, bool), String> {
    let input = read_json_input(&args.input)?;
    let body = serde_json::to_string(&input).map_err(|error| error.to_string())?;
    post_cell(&args.target, "entities:resolve", &body)
}
