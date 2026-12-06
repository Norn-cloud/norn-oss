//! `norn intake`: Ring-1 multimodal `WhatsApp` group intake CLI backed by
//! `norn-intake-gateway` (`gateway`, `models`, `pipeline`, `scope`, `whatsapp`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use norn_intake_gateway::gateway::{
    AiGatewayClient, DEFAULT_GATEWAY_BASE_URL, EMBEDDING_DIM, EMBEDDING_GEMMA_2_MODEL, GatewayAuth,
    GatewayConfig, HttpGatewayTransport,
};
use norn_intake_gateway::models::{ClairicModel, ClefModel, IntakeItemKind};
use norn_intake_gateway::pipeline::{IntakePipelineConfig, ingest_whatsapp_zip};
use norn_intake_gateway::scope::{CallerPrincipal, GroupScope, MemberId, ScopeDecision, ScopeKey};
use norn_intake_gateway::whatsapp::{
    DateOrder, MAX_EXPORT_ZIP_BYTES, parse_chat_export, parse_zip_export,
};
use serde_json::json;

/// Date ordering convention for `WhatsApp` chat export timestamps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum CliDateOrder {
    /// Day-first (`DD/MM/YYYY`), default for international exports.
    #[default]
    DayFirst,
    /// Month-first (`MM/DD/YYYY`).
    MonthFirst,
}

impl CliDateOrder {
    const fn to_gateway(self) -> DateOrder {
        match self {
            Self::DayFirst => DateOrder::DayFirst,
            Self::MonthFirst => DateOrder::MonthFirst,
        }
    }
}

/// Arguments for `norn intake`.
#[derive(Debug, Args)]
pub(crate) struct IntakeArgs {
    #[command(subcommand)]
    pub(crate) command: IntakeCommand,
}

impl IntakeArgs {
    pub(crate) const fn wants_json(&self) -> bool {
        match &self.command {
            IntakeCommand::Parse(args) => args.json,
            IntakeCommand::Ingest(args) => args.json,
            IntakeCommand::Models { json } => *json,
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum IntakeCommand {
    /// Parse a `WhatsApp` `_chat.txt` transcript or `.zip` bundle with exact SHA-256 evidence digests.
    Parse(ParseIntakeArgs),
    /// Ingest a `WhatsApp` `.zip` export through Cloudflare AI Gateway into a Cedar-enforced scoped vault.
    Ingest(IngestIntakeArgs),
    /// Print the typed `Clef`, `Clairic`, and `EmbeddingGemma 2` model catalog and closed intake kinds.
    Models {
        /// Print machine-readable JSON model catalog.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args)]
pub(crate) struct ParseIntakeArgs {
    /// Path to a `WhatsApp` `_chat.txt` transcript or `.zip` export archive.
    pub(crate) path: PathBuf,
    /// Canonical group identifier used to anchor provenance handles.
    #[arg(long)]
    pub(crate) group_id: String,
    /// Date ordering convention used in the export.
    #[arg(long, value_enum, default_value_t = CliDateOrder::DayFirst)]
    pub(crate) date_order: CliDateOrder,
    /// Print the full parsed JSON document.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Args)]
pub(crate) struct IngestGatewayArgs {
    /// Cloudflare account identifier for AI Gateway.
    #[arg(long)]
    pub(crate) account_id: String,
    /// Cloudflare AI Gateway slug.
    #[arg(long)]
    pub(crate) gateway_id: String,
    /// Environment variable holding the Workers AI bearer token.
    #[arg(long)]
    pub(crate) provider_token_env: Option<String>,
    /// Environment variable holding the Cloudflare AI Gateway bearer token.
    #[arg(long)]
    pub(crate) gateway_token_env: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct IngestIntakeArgs {
    /// Path to the `WhatsApp` `.zip` export archive.
    pub(crate) zip: PathBuf,
    /// Organization scope (`orgId`).
    #[arg(long)]
    pub(crate) org: String,
    /// Environment scope (`environmentId`).
    #[arg(long)]
    pub(crate) env: String,
    /// Canonical group identifier.
    #[arg(long)]
    pub(crate) group_id: String,
    /// Comma-separated verified group member identifiers (`scope <= group_members`).
    #[arg(long, value_delimiter = ',')]
    pub(crate) members: Vec<String>,
    /// Date ordering convention used in the export.
    #[arg(long, value_enum, default_value_t = CliDateOrder::DayFirst)]
    pub(crate) date_order: CliDateOrder,
    #[command(flatten)]
    pub(crate) gateway: IngestGatewayArgs,
    /// Print the machine-readable JSON vault summary.
    #[arg(long)]
    pub(crate) json: bool,
}

fn read_bytes_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let used = u64::try_from(bytes.len()).map_err(|error| error.to_string())?;
    if used > limit {
        return Err(format!(
            "{}: exceeds {limit} byte intake limit",
            path.display()
        ));
    }
    Ok(bytes)
}

fn execute_parse(args: &ParseIntakeArgs) -> Result<(String, bool), String> {
    let bytes = read_bytes_bounded(&args.path, MAX_EXPORT_ZIP_BYTES)?;
    let is_zip = args
        .path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    let parsed = if is_zip {
        parse_zip_export(&bytes, &args.group_id, args.date_order.to_gateway())
    } else {
        let text = std::str::from_utf8(&bytes)
            .map_err(|error| format!("{}: invalid UTF-8: {error}", args.path.display()))?;
        let empty_media: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        parse_chat_export(
            &args.group_id,
            text,
            &empty_media,
            args.date_order.to_gateway(),
        )
    }
    .map_err(|error| error.to_string())?;
    let summary = json!({
        "groupId": parsed.group_id,
        "transcriptSha256": parsed.transcript_sha256,
        "messages": parsed.messages.len(),
        "systemMessages": parsed.system_messages.len(),
        "observedSenders": parsed.observed_senders,
        "missingAttachments": parsed.missing_attachments,
    });
    if args.json {
        return Ok((
            serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?,
            true,
        ));
    }
    Ok((
        format!(
            "parsed group {}: {} messages, {} senders, {} system events (sha256 {})",
            parsed.group_id,
            parsed.messages.len(),
            parsed.observed_senders.len(),
            parsed.system_messages.len(),
            parsed.transcript_sha256
        ),
        true,
    ))
}

fn execute_ingest(args: &IngestIntakeArgs) -> Result<(String, bool), String> {
    let bytes = read_bytes_bounded(&args.zip, MAX_EXPORT_ZIP_BYTES)?;
    let mut members = BTreeSet::new();
    for raw in &args.members {
        members.insert(MemberId::new(raw).map_err(|error| error.to_string())?);
    }
    let scope = GroupScope::new(
        &args.group_id,
        ScopeKey {
            org: args.org.clone(),
            business_unit: None,
            tenant: None,
            workspace: None,
            environment: Some(args.env.clone()),
        },
        members,
    )
    .map_err(|error| error.to_string())?;
    let enforcer = scope
        .compile_enforcer()
        .map_err(|error| error.to_string())?;
    let caller = scope
        .members
        .iter()
        .next()
        .map(|member| CallerPrincipal::group_member(member.clone(), &scope))
        .ok_or_else(|| "group scope requires at least one verified member".to_owned())?;
    if !matches!(enforcer.authorize_read(&caller), ScopeDecision::Allow) {
        return Err("compiled Cedar group scope rejected verified member read".to_owned());
    }
    let mut config = GatewayConfig::new(&args.gateway.account_id, &args.gateway.gateway_id)
        .map_err(|error| error.to_string())?;
    config.auth = match (
        args.gateway.provider_token_env.as_deref(),
        args.gateway.gateway_token_env.as_deref(),
    ) {
        (Some(provider_var), Some(gateway_var)) => GatewayAuth::AuthenticatedGateway {
            api_token: std::env::var(provider_var)
                .map_err(|_err| format!("missing env var {provider_var}"))?,
            gateway_token: std::env::var(gateway_var)
                .map_err(|_err| format!("missing env var {gateway_var}"))?,
        },
        (Some(provider_var), None) => GatewayAuth::ProviderBearer {
            api_token: std::env::var(provider_var)
                .map_err(|_err| format!("missing env var {provider_var}"))?,
        },
        (None, Some(_gateway_var)) => {
            return Err("--gateway-token-env requires --provider-token-env".to_owned());
        }
        (None, None) => GatewayAuth::None,
    };
    let transport =
        HttpGatewayTransport::new(config.timeout_ms).map_err(|error| error.to_string())?;
    let client = AiGatewayClient::new(config, transport).map_err(|error| error.to_string())?;
    let vault = ingest_whatsapp_zip(
        &client,
        &scope,
        &bytes,
        args.date_order.to_gateway(),
        &IntakePipelineConfig::default(),
    )
    .map_err(|error| error.to_string())?;
    let messages = vault.messages_for(&caller).len();
    let observations = vault.observations_for(&caller).len();
    let inbox_review = vault.inbox_reviews_for(&caller).len();
    let linked_pricing = vault.linked_pricing_for(&caller).len();
    let thread_pairs = vault.thread_pairs_for(&caller).len();
    let report = json!({
        "groupScopeUrn": vault.group_scope().scope_urn,
        "markingId": vault.group_scope().marking_id.0,
        "messages": messages,
        "observations": observations,
        "inboxReviewItems": inbox_review,
        "linkedPricing": linked_pricing,
        "threadPairs": thread_pairs,
    });
    if args.json {
        return Ok((
            serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?,
            true,
        ));
    }
    Ok((
        format!(
            "ingested {}: {} messages, {} observations, {} inbox review items",
            vault.group_scope().scope_urn,
            messages,
            observations,
            inbox_review
        ),
        true,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputMode {
    Text,
    Json,
}

fn execute_models(mode: OutputMode) -> Result<(String, bool), String> {
    let kinds = [
        IntakeItemKind::ScaleWeight,
        IntakeItemKind::PaperInvoice,
        IntakeItemKind::BankTransfer,
        IntakeItemKind::EmployeeSchedule,
        IntakeItemKind::AttendanceSheet,
        IntakeItemKind::ProductPhoto,
        IntakeItemKind::PriceQuote,
        IntakeItemKind::DiscountApproval,
        IntakeItemKind::ManagementDiscussion,
        IntakeItemKind::CasualOther,
    ];
    let catalog = json!({
        "defaultGatewayBaseUrl": DEFAULT_GATEWAY_BASE_URL,
        "clefModels": [ClefModel::Clef.model_id(), ClefModel::ClefFlash.model_id()],
        "clairicModels": [ClairicModel::Clairic.model_id(), ClairicModel::ClairicFlash.model_id()],
        "embeddingModel": EMBEDDING_GEMMA_2_MODEL,
        "embeddingDim": EMBEDDING_DIM,
        "intakeItemKinds": kinds.iter().map(|kind| kind.as_str()).collect::<Vec<_>>(),
    });
    match mode {
        OutputMode::Json => Ok((
            serde_json::to_string_pretty(&catalog).map_err(|error| error.to_string())?,
            true,
        )),
        OutputMode::Text => Ok((
            format!(
                "intake models: {}, {}, {} ({EMBEDDING_DIM}d); {} closed item kinds",
                ClefModel::Clef.model_id(),
                ClairicModel::Clairic.model_id(),
                EMBEDDING_GEMMA_2_MODEL,
                kinds.len()
            ),
            true,
        )),
    }
}

pub(crate) fn execute(args: &IntakeArgs) -> Result<(String, bool), String> {
    match &args.command {
        IntakeCommand::Parse(parse_args) => execute_parse(parse_args),
        IntakeCommand::Ingest(ingest_args) => execute_ingest(ingest_args),
        IntakeCommand::Models { json } => execute_models(if *json {
            OutputMode::Json
        } else {
            OutputMode::Text
        }),
    }
}
