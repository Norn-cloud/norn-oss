use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use clap::Args;
use norn_ir::canonical::{canonical_json_of, canonicalize_json, domain_hash_hex, parse_json};
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};

use crate::authoring::CommandOutput;

const MAX_APPLY_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MANIFEST_FORMAT: &str = "norn.apply/1";
const STATE_FORMAT: &str = "norn.apply.state/1";
const PLAN_FORMAT: &str = "norn.apply.plan/1";
const REFUSAL_FORMAT: &str = "norn.apply.refusal/1";
const CALL_DOMAIN: &[u8] = b"norn.apply.call.v1\0";

#[derive(Debug, Args)]
pub(crate) struct ApplyArgs {
    /// Declarative `norn.apply/1` manifest of config and master resources.
    #[arg(long)]
    pub(crate) manifest: PathBuf,
    /// Live `norn.apply.state/1` snapshot to plan against; omit it to plan against an empty cell.
    #[arg(long)]
    pub(crate) state: Option<PathBuf>,
    /// Object type tiers as JSON (`{"<objectType>": "config" | "master" | "transactional"}`); omitted types classify as transactional. Defaults to the manifest's declared tiers.
    #[arg(long, conflicts_with = "artifacts")]
    pub(crate) classes: Option<PathBuf>,
    /// Artifact set (JSON array of envelopes) whose checker-inferred cardinality tiers classify every object type; types it does not declare classify as transactional.
    #[arg(long)]
    pub(crate) artifacts: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) drift: DriftArgs,
    /// Emit the canonical JSON plan (or structured refusal JSON).
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Args)]
pub(crate) struct DriftArgs {
    /// Report live config objects the manifest does not declare as drift, and refuse the plan.
    #[arg(long)]
    pub(crate) strict_drift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ResourceTier {
    Config,
    Master,
    Transactional,
}

impl ResourceTier {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Master => "master",
            Self::Transactional => "transactional",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ManifestTier {
    Config,
    Master,
}

impl From<ManifestTier> for ResourceTier {
    fn from(tier: ManifestTier) -> Self {
        match tier {
            ManifestTier::Config => Self::Config,
            ManifestTier::Master => Self::Master,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeletePolicy {
    #[default]
    Retain,
    Archive,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct XaCManifest {
    format: String,
    resources: Vec<ManifestResource>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct RawJson(Box<RawValue>);

impl PartialEq for RawJson {
    fn eq(&self, other: &Self) -> bool {
        self.0.get() == other.0.get()
    }
}

impl Eq for RawJson {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ManifestResource {
    object_type: String,
    key: String,
    tier: ManifestTier,
    action: String,
    #[serde(default)]
    fields: BTreeMap<String, RawJson>,
    #[serde(default)]
    delete_policy: DeletePolicy,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LiveSnapshot {
    format: String,
    objects: Vec<LiveObject>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct LiveObject {
    object_type: String,
    key: String,
    #[serde(default)]
    version: Option<u64>,
    #[serde(default)]
    fields: BTreeMap<String, RawJson>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionCallInput {
    object_type: String,
    key: String,
    fields: BTreeMap<String, RawJson>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionCallSpec {
    action: String,
    idempotency_key: String,
    input: ActionCallInput,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum PlanStep {
    Create {
        delete_policy: DeletePolicy,
        call: ActionCallSpec,
    },
    Update {
        delete_policy: DeletePolicy,
        changed_fields: Vec<String>,
        call: ActionCallSpec,
    },
    Noop {
        delete_policy: DeletePolicy,
    },
    UncontrolledDrift,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlannedStep {
    object_type: String,
    key: String,
    tier: ResourceTier,
    #[serde(flatten)]
    step: PlanStep,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PlanSummary {
    create: usize,
    update: usize,
    noop: usize,
    drift: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApplyPlan {
    format: &'static str,
    dry_run: bool,
    summary: PlanSummary,
    steps: Vec<PlannedStep>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Origin {
    Manifest,
    State,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all_fields = "camelCase")]
pub(crate) enum ApplyError {
    #[serde(rename = "apply.transactional_forbidden")]
    TransactionalForbidden { object_type: String, key: String },
    #[serde(rename = "apply.duplicate_resource")]
    DuplicateResource {
        origin: Origin,
        object_type: String,
        key: String,
    },
    #[serde(rename = "apply.tier_mismatch")]
    TierMismatch {
        object_type: String,
        key: String,
        declared: ResourceTier,
        classified: ResourceTier,
    },
    #[serde(rename = "apply.invalid_resource")]
    InvalidResource {
        object_type: String,
        key: String,
        reason: &'static str,
    },
    #[serde(rename = "apply.non_canonical_field")]
    NonCanonicalField {
        object_type: String,
        key: String,
        field: String,
        reason: String,
    },
    #[serde(rename = "apply.cardinality_refused")]
    CardinalityRefused {
        object_type: String,
        key: String,
        diagnostic_code: String,
        reason: String,
    },
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TransactionalForbidden { object_type, key } => write!(
                f,
                "{object_type}/{key}: {object_type} is transactional; create it through its governing action, not a manifest"
            ),
            Self::DuplicateResource {
                origin,
                object_type,
                key,
            } => {
                let origin = match origin {
                    Origin::Manifest => "manifest",
                    Origin::State => "state snapshot",
                };
                write!(f, "{object_type}/{key}: declared twice in the {origin}")
            }
            Self::TierMismatch {
                object_type,
                key,
                declared,
                classified,
            } => write!(
                f,
                "{object_type}/{key}: declared {} but {object_type} classifies as {}",
                declared.as_str(),
                classified.as_str()
            ),
            Self::InvalidResource {
                object_type,
                key,
                reason,
            } => write!(f, "{object_type}/{key}: {reason}"),
            Self::NonCanonicalField {
                object_type,
                key,
                field,
                reason,
            } => write!(f, "{object_type}/{key}: field `{field}`: {reason}"),
            Self::CardinalityRefused {
                object_type,
                key,
                diagnostic_code,
                reason,
            } => write!(
                f,
                "{object_type}/{key}: cardinality admission refused ({diagnostic_code}): {reason}"
            ),
        }
    }
}

pub(crate) fn parse_manifest(text: &str) -> Result<XaCManifest, String> {
    parse_json(text).map_err(|error| format!("invalid manifest: {error}"))?;
    let manifest: XaCManifest =
        serde_json::from_str(text).map_err(|error| format!("invalid manifest: {error}"))?;
    if manifest.format != MANIFEST_FORMAT {
        return Err(format!(
            "invalid manifest: format must be `{MANIFEST_FORMAT}`"
        ));
    }
    Ok(manifest)
}

pub(crate) fn parse_state(text: &str) -> Result<Vec<LiveObject>, String> {
    parse_json(text).map_err(|error| format!("invalid state: {error}"))?;
    let state: LiveSnapshot =
        serde_json::from_str(text).map_err(|error| format!("invalid state: {error}"))?;
    if state.format != STATE_FORMAT {
        return Err(format!("invalid state: format must be `{STATE_FORMAT}`"));
    }
    Ok(state.objects)
}

pub(crate) fn plan_apply(
    manifest: &XaCManifest,
    live: &[LiveObject],
    classifier: &impl Fn(&str) -> ResourceTier,
    strict_drift: bool,
) -> Result<ApplyPlan, ApplyError> {
    let mut desired = BTreeMap::new();
    for resource in &manifest.resources {
        let id = (resource.object_type.as_str(), resource.key.as_str());
        if desired.insert(id, resource).is_some() {
            return Err(duplicate(Origin::Manifest, id));
        }
    }
    for resource in desired.values() {
        admit(resource, classifier)?;
    }
    let mut current = BTreeMap::new();
    for object in live {
        validate_live(object)?;
        let id = (object.object_type.as_str(), object.key.as_str());
        if current.insert(id, object).is_some() {
            return Err(duplicate(Origin::State, id));
        }
    }
    let mut steps = BTreeMap::new();
    for (id, resource) in &desired {
        steps.insert(*id, plan_resource(resource, current.get(id).copied())?);
    }
    if strict_drift {
        for (object_type, key) in current.keys() {
            let id = (*object_type, *key);
            if !desired.contains_key(&id) && classifier(object_type) == ResourceTier::Config {
                steps.insert(
                    id,
                    PlannedStep {
                        object_type: (*object_type).to_owned(),
                        key: (*key).to_owned(),
                        tier: ResourceTier::Config,
                        step: PlanStep::UncontrolledDrift,
                    },
                );
            }
        }
    }
    let steps: Vec<PlannedStep> = steps.into_values().collect();
    let count = |wanted: fn(&PlanStep) -> bool| steps.iter().filter(|s| wanted(&s.step)).count();
    let summary = PlanSummary {
        create: count(|s| matches!(s, PlanStep::Create { .. })),
        update: count(|s| matches!(s, PlanStep::Update { .. })),
        noop: count(|s| matches!(s, PlanStep::Noop { .. })),
        drift: count(|s| matches!(s, PlanStep::UncontrolledDrift)),
    };
    Ok(ApplyPlan {
        format: PLAN_FORMAT,
        dry_run: true,
        summary,
        steps,
    })
}

fn duplicate(origin: Origin, (object_type, key): (&str, &str)) -> ApplyError {
    ApplyError::DuplicateResource {
        origin,
        object_type: object_type.to_owned(),
        key: key.to_owned(),
    }
}

fn admit(
    resource: &ManifestResource,
    classifier: &impl Fn(&str) -> ResourceTier,
) -> Result<(), ApplyError> {
    let object_type = resource.object_type.clone();
    let key = resource.key.clone();
    let reason = if resource.object_type.trim().is_empty() {
        Some("objectType must be non-empty")
    } else if resource.key.trim().is_empty() {
        Some("key must be non-empty")
    } else if resource.action.trim().is_empty() {
        Some("action must be non-empty")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(ApplyError::InvalidResource {
            object_type,
            key,
            reason,
        });
    }
    let declared = ResourceTier::from(resource.tier);
    let tier = classifier(&resource.object_type);
    if tier == ResourceTier::Transactional {
        return Err(ApplyError::TransactionalForbidden { object_type, key });
    }
    if tier != declared {
        return Err(ApplyError::TierMismatch {
            object_type,
            key,
            declared,
            classified: tier,
        });
    }
    Ok(())
}

fn validate_live(object: &LiveObject) -> Result<(), ApplyError> {
    let reason = if object.object_type.trim().is_empty() {
        Some("objectType must be non-empty")
    } else if object.key.trim().is_empty() {
        Some("key must be non-empty")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(ApplyError::InvalidResource {
            object_type: object.object_type.clone(),
            key: object.key.clone(),
            reason,
        });
    }
    Ok(())
}

fn canonical_field(
    resource: &ManifestResource,
    name: &str,
    raw: &RawJson,
) -> Result<Vec<u8>, ApplyError> {
    canonicalize_json(raw.0.get()).map_err(|error| ApplyError::NonCanonicalField {
        object_type: resource.object_type.clone(),
        key: resource.key.clone(),
        field: name.to_owned(),
        reason: error.to_string(),
    })
}

fn canonical_fields<'a>(
    resource: &ManifestResource,
    fields: &'a BTreeMap<String, RawJson>,
) -> Result<BTreeMap<&'a str, Vec<u8>>, ApplyError> {
    fields
        .iter()
        .map(|(name, raw)| canonical_field(resource, name, raw).map(|bytes| (name.as_str(), bytes)))
        .collect()
}

fn plan_resource(
    resource: &ManifestResource,
    live: Option<&LiveObject>,
) -> Result<PlannedStep, ApplyError> {
    let desired = canonical_fields(resource, &resource.fields)?;
    let delete_policy = resource.delete_policy;
    let step = match live {
        None => PlanStep::Create {
            delete_policy,
            call: action_call(resource, "create", None, None)?,
        },
        Some(live) => {
            let mut managed_live = BTreeMap::new();
            let mut changed_fields = Vec::new();
            for (name, wanted_bytes) in &desired {
                match live.fields.get(*name) {
                    Some(raw) => {
                        let live_bytes = canonical_field(resource, name, raw)?;
                        managed_live.insert(*name, raw);
                        if &live_bytes != wanted_bytes {
                            changed_fields.push((*name).to_owned());
                        }
                    }
                    None => changed_fields.push((*name).to_owned()),
                }
            }
            if changed_fields.is_empty() {
                PlanStep::Noop { delete_policy }
            } else {
                PlanStep::Update {
                    delete_policy,
                    changed_fields,
                    call: action_call(resource, "update", Some(managed_live), live.version)?,
                }
            }
        }
    };
    Ok(PlannedStep {
        object_type: resource.object_type.clone(),
        key: resource.key.clone(),
        tier: resource.tier.into(),
        step,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CallCommitment<'a> {
    op: &'static str,
    from: Option<BTreeMap<&'a str, &'a RawJson>>,
    version: Option<u64>,
    action: &'a str,
    input: &'a ActionCallInput,
}

fn action_call(
    resource: &ManifestResource,
    op: &'static str,
    from: Option<BTreeMap<&str, &RawJson>>,
    version: Option<u64>,
) -> Result<ActionCallSpec, ApplyError> {
    let input = ActionCallInput {
        object_type: resource.object_type.clone(),
        key: resource.key.clone(),
        fields: resource.fields.clone(),
    };
    let commitment = CallCommitment {
        op,
        from,
        version,
        action: &resource.action,
        input: &input,
    };
    let idempotency_key = domain_hash_hex(CALL_DOMAIN, &commitment).map_err(|error| {
        ApplyError::NonCanonicalField {
            object_type: resource.object_type.clone(),
            key: resource.key.clone(),
            field: String::new(),
            reason: error.to_string(),
        }
    })?;
    Ok(ActionCallSpec {
        action: resource.action.clone(),
        idempotency_key,
        input,
    })
}

pub(crate) fn execute(args: &ApplyArgs) -> CommandOutput {
    let planned = match load_and_plan(args) {
        Ok(planned) => planned,
        Err(message) => return CommandOutput::usage_or_io_error(&message),
    };
    let rendered = match &planned {
        Ok(plan) if args.json => canonical_text(plan),
        Ok(plan) => Ok(render_text(plan)),
        Err(error) if args.json => canonical_text(&json!({
            "format": REFUSAL_FORMAT,
            "ok": false,
            "error": error,
        })),
        Err(error) => Ok(format!("norn apply: refused: {error}")),
    };
    match (rendered, planned) {
        (Err(message), _) => CommandOutput::usage_or_io_error(&message),
        (Ok(text), Ok(plan)) if plan.summary.drift == 0 => CommandOutput::ok(text),
        (Ok(text), _) => CommandOutput::refused(text),
    }
}

fn load_and_plan(args: &ApplyArgs) -> Result<Result<ApplyPlan, ApplyError>, String> {
    let mut manifest = parse_manifest(&read_input(&args.manifest, "manifest")?)?;
    let live = match &args.state {
        Some(path) => parse_state(&read_input(path, "state snapshot")?)?,
        None => Vec::new(),
    };
    let classes: Option<BTreeMap<String, ResourceTier>> = match (&args.classes, &args.artifacts) {
        (None, Some(path)) => {
            let artifacts = read_input(path, "artifact set")?;
            append_catalogs(&artifacts, &mut manifest)?;
            let report = analyze_seeds(&artifacts, &args.manifest, &manifest, &live)
                .map_err(|error| format!("{}: invalid artifact set: {error}", path.display()))?;
            if let Some(refusal) = report.seed_refusal(&manifest)? {
                return Ok(Err(refusal));
            }
            let tiers = report
                .cardinality
                .inferences
                .into_iter()
                .map(|inference| (inference.object_type, inference.class))
                .collect();
            Some(tiers)
        }
        (Some(path), _) => {
            let text = read_input(path, "tier classes")?;
            parse_json(&text)
                .map_err(|error| format!("{}: invalid tier classes: {error}", path.display()))?;
            Some(
                serde_json::from_str(&text).map_err(|error| {
                    format!("{}: invalid tier classes: {error}", path.display())
                })?,
            )
        }
        (None, None) => None,
    };
    let mut by_id: BTreeMap<(&str, &str), ResourceTier> = BTreeMap::new();
    for resource in &manifest.resources {
        by_id.insert(
            (resource.object_type.as_str(), resource.key.as_str()),
            resource.tier.into(),
        );
    }
    let mut declared: BTreeMap<&str, ResourceTier> = BTreeMap::new();
    for ((object_type, _), tier) in by_id {
        declared.entry(object_type).or_insert(tier);
    }
    let classifier = |object_type: &str| {
        classes
            .as_ref()
            .map_or_else(
                || declared.get(object_type),
                |classes| classes.get(object_type),
            )
            .copied()
            .unwrap_or(ResourceTier::Transactional)
    };
    Ok(plan_apply(
        &manifest,
        &live,
        &classifier,
        args.drift.strict_drift,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierInference {
    object_type: String,
    class: ResourceTier,
}

#[derive(Deserialize)]
struct TierReport {
    cardinality: TierInventory,
    diagnostics: Vec<SeedDiagnostic>,
    #[serde(rename = "valueRefusal")]
    value_refusal: Option<ValueRefusal>,
}

#[derive(Deserialize)]
struct ValueRefusal {
    index: usize,
    reason: String,
}

#[derive(Deserialize)]
struct TierInventory {
    inferences: Vec<TierInference>,
}

#[derive(Deserialize)]
struct SeedDiagnostic {
    code: String,
    message: String,
    span: Option<SeedSpan>,
}

#[derive(Deserialize)]
struct SeedSpan {
    pointer: String,
}

impl TierReport {
    fn seed_refusal(&self, manifest: &XaCManifest) -> Result<Option<ApplyError>, String> {
        for diagnostic in &self.diagnostics {
            if !matches!(
                diagnostic.code.as_str(),
                "cardinality.master.missing_identity_key" | "cardinality.config.unanchored_spec"
            ) {
                continue;
            }
            let resource = diagnostic
                .span
                .as_ref()
                .and_then(|span| span.pointer.strip_prefix("/resources/"))
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| manifest.resources.get(index))
                .ok_or_else(|| format!("invalid seed pointer for {}", diagnostic.code))?;
            if self
                .cardinality
                .inferences
                .binary_search_by(|entry| entry.object_type.cmp(&resource.object_type))
                .is_err()
            {
                continue;
            }
            return Ok(Some(ApplyError::CardinalityRefused {
                object_type: resource.object_type.clone(),
                key: resource.key.clone(),
                diagnostic_code: diagnostic.code.clone(),
                reason: diagnostic.message.clone(),
            }));
        }
        if let Some(refusal) = &self.value_refusal {
            let resource = manifest
                .resources
                .get(refusal.index)
                .ok_or("invalid seed index")?;
            return Ok(Some(ApplyError::CardinalityRefused {
                object_type: resource.object_type.clone(),
                key: resource.key.clone(),
                diagnostic_code: "apply.invalid_seed_values".to_owned(),
                reason: refusal.reason.clone(),
            }));
        }
        Ok(None)
    }
}

/// Bind each embedded row to its declaring entity before shared admission.
fn append_catalogs(artifacts: &str, manifest: &mut XaCManifest) -> Result<(), String> {
    parse_json(artifacts).map_err(|error| error.to_string())?;
    let envelopes: Vec<serde_json::Value> =
        serde_json::from_str(artifacts).map_err(|error| error.to_string())?;
    for envelope in envelopes {
        let Some(rows) = envelope.pointer("/payload/extensions/norn.v2~11.0.0/object/catalog")
        else {
            continue;
        };
        let owner = envelope
            .pointer("/payload/objectType/name")
            .and_then(serde_json::Value::as_str)
            .filter(|_| envelope.get("kind").and_then(serde_json::Value::as_str) == Some("entity"))
            .ok_or("catalog needs an entity owner")?;
        let rows = rows
            .as_object()
            .filter(|rows| !rows.is_empty())
            .ok_or("catalog needs keyed rows")?;
        for (key, row) in rows {
            let mut resource = row.clone();
            let fields = resource
                .as_object_mut()
                .ok_or("catalog row must be an object")?;
            if fields.contains_key("objectType")
                || fields.contains_key("key")
                || !fields.contains_key("fields")
            {
                return Err(format!("invalid catalog row {owner}/{key}"));
            }
            fields.insert("objectType".to_owned(), json!(owner));
            fields.insert("key".to_owned(), json!(key));
            manifest.resources.push(
                serde_json::from_str(&resource.to_string())
                    .map_err(|error| format!("{owner}/{key}: {error}"))?,
            );
        }
    }
    Ok(())
}

fn analyze_seeds(
    artifacts: &str,
    path: &Path,
    manifest: &XaCManifest,
    live: &[LiveObject],
) -> Result<TierReport, String> {
    let source = path.to_string_lossy();
    let seeds: Vec<_> = manifest
        .resources
        .iter()
        .enumerate()
        .map(|(index, resource)| {
            json!({
                "source": source,
                "pointer": format!("/resources/{index}"),
                "objectType": resource.object_type,
            })
        })
        .collect();
    let desired: Vec<_> = manifest
        .resources
        .iter()
        .map(|r| json!({"objectType":r.object_type,"key":r.key,"fields":r.fields}))
        .collect();
    let live: Vec<_> = live
        .iter()
        .map(|r| json!({"objectType":r.object_type,"key":r.key,"fields":r.fields}))
        .collect();
    let context = json!({ "seeds": seeds, "desired":desired, "live":live }).to_string();
    let report = norn_checker_wasm::analyze_cardinality_json(artifacts, &context)
        .map_err(|error| error.to_string())?;
    serde_json::from_str(&report).map_err(|error| error.to_string())
}

fn read_input(path: &Path, label: &str) -> Result<String, String> {
    crate::cell::read_regular_file_bounded(
        path,
        MAX_APPLY_INPUT_BYTES,
        &format!("16 MiB {label} limit"),
    )
}

fn canonical_text<T: Serialize + ?Sized>(value: &T) -> Result<String, String> {
    canonical_json_of(value)
        .map_err(|error| error.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
}

fn render_text(plan: &ApplyPlan) -> String {
    let summary = &plan.summary;
    let targets: Vec<String> = plan
        .steps
        .iter()
        .map(|step| format!("{}/{}", step.object_type, step.key))
        .collect();
    let width = targets.iter().map(String::len).max().unwrap_or_default();
    let mut lines = vec![format!(
        "norn apply: dry run: {} create, {} update, {} noop, {} drift",
        summary.create, summary.update, summary.noop, summary.drift
    )];
    for (step, target) in plan.steps.iter().zip(&targets) {
        let (sign, verb, detail) = match &step.step {
            PlanStep::Create { call, .. } => ("+", "create", format!("via {}", call.action)),
            PlanStep::Update {
                changed_fields,
                call,
                ..
            } => (
                "~",
                "update",
                format!("via {} ({})", call.action, changed_fields.join(", ")),
            ),
            PlanStep::Noop { .. } => ("=", "noop", String::new()),
            PlanStep::UncontrolledDrift => {
                ("!", "drift", "not declared in the manifest".to_owned())
            }
        };
        let tier = step.tier.as_str();
        let line = format!("{sign} {verb:<6} {target:<width$}  {tier:<6}  {detail}");
        lines.push(line.trim_end().to_owned());
    }
    lines.join("\n")
}

#[rustfmt::skip]
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, reason = "table-driven apply planner fixtures")]
mod tests {
    use super::{ApplyArgs, DriftArgs, LiveObject, PlanStep, ResourceTier, execute, parse_manifest, parse_state, plan_apply};
    use serde_json::{Value, json};
    use ResourceTier::{Config, Master, Transactional};

    const STORE: &str = "ops.Store";
    type Live<'a> = Vec<(&'a str, &'a str, Value)>;
    type Case<'a> = (&'a str, Vec<Value>, Live<'a>, &'a [(&'a str, ResourceTier)], bool, Result<Vec<&'a str>, &'a str>);

    fn res(object_type: &str, key: &str, tier: &str, fields: &Value) -> Value { json!({"objectType": object_type, "key": key, "tier": tier, "action": format!("{object_type}.upsert"), "fields": fields}) }

    fn store(key: &str, fields: &Value) -> Value { res(STORE, key, "config", fields) }

    fn manifest(resources: &[Value]) -> String { json!({"format": "norn.apply/1", "resources": resources}).to_string() }

    fn state(objects: &[(&str, &str, Value)]) -> String {
        let objects: Vec<Value> = objects.iter().map(|(t, k, f)| json!({"objectType": t, "key": k, "fields": f})).collect();
        json!({"format": "norn.apply.state/1", "objects": objects}).to_string()
    }

    fn plan(resources: &[Value], live: &[(&str, &str, Value)], classes: &[(&str, ResourceTier)], strict: bool) -> Result<Vec<String>, String> {
        let classify = |t: &str| classes.iter().find(|(name, _)| *name == t).map_or(Config, |(_, tier)| *tier);
        let plan = plan_apply(&parse_manifest(&manifest(resources))?, &parse_state(&state(live))?, &classify, strict)
            .map_err(|error| json!(error)["code"].as_str().unwrap().to_owned())?;
        Ok(plan.steps.iter().map(|step| {
            let target = format!("{}/{}", step.object_type, step.key);
            match &step.step {
                PlanStep::Create { .. } => format!("+{target}"),
                PlanStep::Update { changed_fields, .. } => format!("~{target}:{}", changed_fields.join(",")),
                PlanStep::Noop { .. } => format!("={target}"),
                PlanStep::UncontrolledDrift => format!("!{target}"),
            }
        }).collect())
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn plans_are_sorted_refuse_unsafe_resources_and_report_drift(generated in "store[a-z]{5}") {
            let a = json!({"name": generated.as_str(), "geo": {"lat": 1, "lng": 2}});
            let (role, sales) = (res("ops.Role", "x", "config", &json!({})), res("sales.Order", "o", "config", &json!({})));
            let customer = res("crm.Customer", "c", "master", &json!({}));
            let drifted: Live<'_> = vec![(STORE, "z", json!({})), ("crm.Customer", "q", json!({}))];
            let cases: Vec<Case<'_>> = vec![
                ("create", vec![store("a", &a)], vec![], &[], false, Ok(vec!["+ops.Store/a"])),
                ("noop ignores key order and undeclared fields", vec![store("a", &a)], vec![(STORE, "a", json!({"geo": {"lng": 2, "lat": 1}, "name": generated.as_str(), "x": 1}))], &[], false, Ok(vec!["=ops.Store/a"])),
                ("update lists changed and missing fields", vec![store("a", &json!({"name": "B", "city": "Giza", "geo": a["geo"]}))], vec![(STORE, "a", a.clone())], &[], false, Ok(vec!["~ops.Store/a:city,name"])),
                ("sorted by type then key", vec![store("b", &a), role, store("a", &a)], vec![], &[], false, Ok(vec!["+ops.Role/x", "+ops.Store/a", "+ops.Store/b"])),
                ("transactional refused before any step", vec![store("a", &a), sales], vec![], &[("sales.Order", Transactional)], false, Err("apply.transactional_forbidden")),
                ("duplicate manifest resource", vec![store("a", &a), store("a", &json!({}))], vec![], &[], false, Err("apply.duplicate_resource")),
                ("duplicate live object", vec![store("a", &a)], vec![(STORE, "a", a.clone()), (STORE, "a", a.clone())], &[], false, Err("apply.duplicate_resource")),
                ("declared tier contradicts classifier", vec![store("a", &a)], vec![], &[(STORE, Master)], false, Err("apply.tier_mismatch")),
                ("empty key", vec![store(" ", &a)], vec![], &[], false, Err("apply.invalid_resource")),
                ("empty live key", vec![store("a", &a)], vec![(STORE, " ", json!({}))], &[], false, Err("apply.invalid_resource")),
                ("strict drift reports config only", vec![store("a", &a), customer.clone()], drifted.clone(), &[("crm.Customer", Master)], true, Ok(vec!["+crm.Customer/c", "+ops.Store/a", "!ops.Store/z"])),
                ("no drift without strict", vec![store("a", &a), customer], drifted, &[("crm.Customer", Master)], false, Ok(vec!["+crm.Customer/c", "+ops.Store/a"])),
            ];
            for (label, resources, live, classes, strict, expected) in cases {
                let expected = expected.map(|steps| steps.into_iter().map(str::to_owned).collect()).map_err(str::to_owned);
                assert_eq!(plan(&resources, &live, classes, strict), expected, "{label}");
            }
        }
    }

    #[test]
    fn oracle_applying_a_plan_converges_and_is_order_independent() {
        let classify = |_: &str| Config;
        for resources in [
            vec![store("a", &json!({"name": "A"})), store("b", &json!({"name": "B", "open": true}))],
            vec![store("c", &json!({"tags": ["x", "y"], "geo": {"lat": 1}}))],
        ] {
            let parsed = parse_manifest(&manifest(&resources)).unwrap();
            let reversed: Vec<Value> = resources.iter().rev().cloned().collect();
            let first = plan_apply(&parsed, &[], &classify, true).unwrap();
            let again = plan_apply(&parse_manifest(&manifest(&reversed)).unwrap(), &[], &classify, true).unwrap();
            assert_eq!(super::canonical_text(&first), super::canonical_text(&again));
            let live: Vec<LiveObject> = first.steps.iter().map(|step| {
                let PlanStep::Create { call, .. } = &step.step else { panic!("expected create, got {step:?}") };
                LiveObject { object_type: call.input.object_type.clone(), key: call.input.key.clone(), version: None, fields: call.input.fields.clone() }
            }).collect();
            let settled = plan_apply(&parsed, &live, &classify, true).unwrap().summary;
            assert_eq!((settled.create, settled.update, settled.noop, settled.drift), (0, 0, resources.len(), 0));
            let PlanStep::Create { call: create_call, .. } = &first.steps[0].step else { panic!("create") };
            let mutated = parse_state(&state(&[(STORE, &live[0].key, json!({"name": "Z"}))])).unwrap();
            let PlanStep::Update { call: revert_call, .. } = &plan_apply(&parsed, &mutated, &classify, false).unwrap().steps[0].step else { panic!("update") };
            assert_ne!(create_call.idempotency_key, revert_call.idempotency_key);
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn manifests_and_snapshots_fail_closed(generated in "bad[a-z]{4,10}") {
            let message=format!("unknown variant `{generated}`");
            let with = |field: &str, value: Value| { let mut r = store("a", &json!({})); r[field] = value; manifest(&[r]) };
                let state_with = |extra: Value| json!({"format": "norn.apply.state/1", "objects": [{"objectType": STORE, "key": "a", "tier": extra}]}).to_string();
                let cases = [
                    (with("deletePolicy", json!("archive")), None),
                    (with("tier", json!("transactional")), Some("unknown variant `transactional`")),
                    (with("deletePolicy", json!(generated)), Some(message.as_str())),
                    (with("owner", json!("ops")), Some("unknown field `owner`")),
                    (json!({"format": "norn.apply/1", "resources": [], "extra": 1}).to_string(), Some("unknown field `extra`")),
                    (json!({"format": "norn.apply/2", "resources": []}).to_string(), Some("format must be `norn.apply/1`")),
                    (r#"{"format":"norn.apply/1","resources":[{"objectType":"ops.Store","key":"a","tier":"config","action":"ops.Store.upsert","fields":{"r":1,"r":2}}]}"#.to_owned(), Some("duplicate")),
                ];
                for (text, refusal) in cases { let result = parse_manifest(&text); assert!(match refusal { None => result.is_ok(), Some(needle) => result.as_ref().is_err_and(|e| e.contains(needle)) }, "{text}: {result:?}"); }
                for (text, needle) in [(state_with(json!("config")), "unknown field `tier`"), (json!({"format": "norn.apply/1", "objects": []}).to_string(), "format must be `norn.apply.state/1`")] {
                    assert!(parse_state(&text).unwrap_err().contains(needle), "{text}");
                }
        }
    }

    proptest::proptest! {
                #![proptest_config(proptest::test_runner::Config::with_cases(3))]
                #[test]
                fn the_command_renders_text_and_json_and_sets_exit_codes(generated in "store[a-z]{5}") {
                    let dir = tempfile::tempdir().unwrap(); let write = |name: &str, text: String| { let path = dir.path().join(name); std::fs::write(&path, text).unwrap(); path };
                            let manifest_path = write("manifest.json", manifest(&[store("a", &json!({"name": generated.as_str()})), store("b", &json!({"name": "B"}))]));
                            let state_path = write("state.json", state(&[(STORE, "a", json!({"name": generated.as_str()})), (STORE, "z", json!({}))]));
                            let classes_path = write("classes.json", json!({"ops.Role": "config"}).to_string());
                            let artifacts_path = write("artifacts.json", "[]".to_owned());
                            let person = |anchors: Value, identity: Value| json!([{"irVersion":"0.1","artifactId":"ops.Person.entity","kind":"entity","namespace":"ops","name":"Person","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"ops.Person","implements":anchors,"properties":[{"id":"id","type":{"kind":"text"}}],"identity":identity}}}]).to_string();
                            let keyed = json!([{"name":"primary","properties":["id"]}]);
                            let alice = json!({"id":"alice"}); let generated = json!([{"name":"number","properties":["id"],"namingSeries":{"pattern":"N-{#####}","timezone":"UTC","resetPolicy":"never","gapPolicy":"allow_gaps"}}]);
                            for (anchor,identity,fields,extra,needle) in [("party.Person",keyed.clone(),alice.clone(),false,"create"),("party.Person",keyed.clone(),json!({}),false,"missing or invalid identity"),("party.Person",keyed.clone(),json!({"id":7}),false,"field id"),("party.Person",keyed.clone(),json!({"id":"bob"}),false,"differs"),("party.Person",keyed.clone(),alice.clone(),true,"duplicate_resource"),("core.Occurrence",keyed.clone(),alice.clone(),false,"transactional_forbidden"),("party.Person",generated,json!({}),false,"create")] {
                    let mut docs:Value = serde_json::from_str(&person(json!([anchor]),identity)).unwrap(); docs[0]["payload"]["extensions"]=json!({"norn.v2/1.0.0":{"object":{"catalog":{"alice":{"tier":"master","action":"ops.upsert","fields":fields}}}}});
                    let rows=if extra {vec![res("ops.Person","alice","master",&alice)]} else {vec![]};
                    let output=execute(&ApplyArgs { manifest:write("catalog.json",manifest(&rows)),state:None, classes:None, artifacts:Some(write("catalog-set.json",docs.to_string())),drift:DriftArgs{strict_drift:false},json:true });
                    assert!(output.stdout.contains(needle),"{needle}: {output:?}"); assert_eq!(output.exit_code,u8::from(needle!="create"));
                            }
                            for (object_type, tier, artifacts, code, exit) in [
                    ("ops.Person", "master", person(json!(["party.Person"]), json!([])), "cardinality.master.missing_identity_key", 1),
                    ("ops.Person", "master", person(json!(["party.Person"]), keyed.clone()), "apply.plan/1", 0),
                    ("ops.Person.entity", "master", person(json!(["party.Person"]), keyed), "apply.transactional_forbidden", 1),
                    ("ops.Person.entity", "master", person(json!(["party.Person"]), json!([])), "apply.transactional_forbidden", 1),
                    ("ops.Person", "config", person(json!([]), json!([])), "cardinality.config.unanchored_spec", 1),
                            ] {
                    let seed = write("seed.json", manifest(&[res(object_type, "alice", tier, &json!({"id":"alice"}))]));
                    let output = execute(&ApplyArgs { manifest: seed, state: None, classes: None, artifacts: Some(write("person.json", artifacts)), drift: DriftArgs { strict_drift: false }, json: true });
                    assert_eq!(output.exit_code, exit, "{output:?}"); assert!(output.stdout.contains(code), "{output:?}");
                            }
                            let args = |state: bool, classes: bool, strict_drift: bool, json: bool| ApplyArgs { manifest: manifest_path.clone(), state: state.then(|| state_path.clone()), classes: classes.then(|| classes_path.clone()), artifacts: None, drift: DriftArgs { strict_drift }, json };
                            let cases = [
                    (args(true, false, false, false), 0, vec!["1 create, 0 update, 1 noop, 0 drift", "+ create ops.Store/b  config  via ops.Store.upsert", "= noop   ops.Store/a  config"]),
                    (args(true, false, true, false), 1, vec!["! drift  ops.Store/z  config  not declared in the manifest"]),
                    (args(false, false, false, true), 0, vec![r#""format":"norn.apply.plan/1""#, r#""op":"create""#, r#""idempotencyKey":""#]),
                    (args(true, true, false, true), 1, vec![r#""code":"apply.transactional_forbidden""#, r#""format":"norn.apply.refusal/1""#]),
                    (args(true, true, false, false), 1, vec!["norn apply: refused: ops.Store/a: ops.Store is transactional"]),
                    (ApplyArgs { artifacts: Some(artifacts_path), ..args(true, false, false, true) }, 1, vec![r#""code":"apply.transactional_forbidden""#]),
                    (ApplyArgs { manifest: dir.path().join("absent.json"), ..args(false, false, false, false) }, 2, vec![]),
                            ];
                            for (args, exit_code, needles) in cases {
                    let output = execute(&args); assert_eq!(output.exit_code, exit_code, "{output:?}");
                    assert!(needles.iter().all(|needle| output.stdout.contains(needle)), "{needles:?}: {}", output.stdout);
                            }
                }
            }
}
