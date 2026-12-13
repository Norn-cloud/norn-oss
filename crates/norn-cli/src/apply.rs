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

#[cfg(test)]
mod tests {
    use super::{
        ApplyArgs, DriftArgs, LiveObject, PlanStep, ResourceTier, execute, parse_manifest,
        parse_state, plan_apply,
    };
    use crate::authoring::CommandOutput;
    use ResourceTier::{Config, Master, Transactional};
    use norn_testkit::hegel::generators as gs;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    const STORE: &str = "ops.Store";
    fn res(object_type: &str, key: &str, tier: &str, fields: &Value) -> Value {
        json!({"objectType": object_type, "key": key, "tier": tier, "action": format!("{object_type}.upsert"), "fields": fields})
    }

    fn store(key: &str, fields: &Value) -> Value {
        res(STORE, key, "config", fields)
    }

    fn manifest(resources: &[Value]) -> String {
        json!({"format": "norn.apply/1", "resources": resources}).to_string()
    }

    fn state(objects: &[(&str, &str, Value)]) -> String {
        let objects: Vec<Value> = objects
            .iter()
            .map(|(t, k, f)| json!({"objectType": t, "key": k, "fields": f}))
            .collect();
        json!({"format": "norn.apply.state/1", "objects": objects}).to_string()
    }

    fn keys(tc: &norn_testkit::hegel::TestCase, max: usize) -> std::collections::BTreeSet<String> {
        tc.draw(
            gs::btree_sets(gs::from_regex("[a-z]{1,4}"))
                .min_size(1)
                .max_size(max),
        )
    }

    fn plan(
        resources: &[Value],
        live: &[(&str, &str, Value)],
        classes: &[(&str, ResourceTier)],
        strict: bool,
    ) -> Result<Vec<String>, String> {
        let classify = |t: &str| {
            classes
                .iter()
                .find(|(name, _)| *name == t)
                .map_or(Config, |(_, tier)| *tier)
        };
        let plan = plan_apply(
            &parse_manifest(&manifest(resources))?,
            &parse_state(&state(live))?,
            &classify,
            strict,
        )
        .map_err(|error| json!(error)["code"].as_str().unwrap().to_owned())?;
        Ok(plan
            .steps
            .iter()
            .map(|step| {
                let target = format!("{}/{}", step.object_type, step.key);
                match &step.step {
                    PlanStep::Create { .. } => format!("+{target}"),
                    PlanStep::Update { changed_fields, .. } => {
                        format!("~{target}:{}", changed_fields.join(","))
                    }
                    PlanStep::Noop { .. } => format!("={target}"),
                    PlanStep::UncontrolledDrift => format!("!{target}"),
                }
            })
            .collect())
    }

    #[test]
    fn plans_match_a_reference_model_and_refuse_unsafe_inputs() {
        crate::test_support::assert_hegel(64, |tc| {
            let keys = keys(&tc, 5);
            let orphans = tc.draw(gs::btree_sets(gs::from_regex("[A-Z]{1,3}")).max_size(2));
            let strict = tc.draw(gs::booleans());
            let first = keys.iter().next().ok_or("keys")?.as_str();
            let (mut resources, mut live, mut model) = (Vec::new(), Vec::new(), BTreeMap::new());
            for key in &keys {
                let name = tc.draw(gs::from_regex("[a-zA-Z0-9 ]{0,6}"));
                resources.push(store(
                    key,
                    &json!({"name": name, "geo": {"lat": 1, "lng": 2}}),
                ));
                let target = format!("{STORE}/{key}");
                let step = match tc.draw(gs::integers::<u8>().max_value(2)) {
                    0 => format!("+{target}"),
                    1 => {
                        let fields = json!({"geo": {"lng": 2, "lat": 1}, "name": name, "x": 1});
                        live.push((STORE, key.as_str(), fields));
                        format!("={target}")
                    }
                    _ => {
                        live.push((STORE, key.as_str(), json!({"name": format!("{name}!")})));
                        format!("~{target}:geo,name")
                    }
                };
                model.insert(key.as_str(), step);
            }
            for key in &orphans {
                live.push((STORE, key.as_str(), json!({})));
                if strict {
                    model.insert(key.as_str(), format!("!{STORE}/{key}"));
                }
            }
            let mut classes = Vec::new();
            let fault = tc.draw(gs::integers::<usize>().max_value(6));
            match fault {
                1 => resources.push(store(first, &json!({}))),
                2 => classes.push((STORE, Transactional)),
                3 => classes.push((STORE, Master)),
                4 => resources.push(store(" ", &json!({}))),
                5 => live.extend([(STORE, first, json!({})), (STORE, first, json!({}))]),
                6 => live.push((STORE, " ", json!({}))),
                _ => {}
            }
            let (dup, invalid) = ("duplicate_resource", "invalid_resource");
            let refusals = [
                "",
                dup,
                "transactional_forbidden",
                "tier_mismatch",
                invalid,
                dup,
                invalid,
            ];
            let expected = match refusals[fault] {
                "" => Ok(model.into_values().collect()),
                code => Err(format!("apply.{code}")),
            };
            assert_eq!(plan(&resources, &live, &classes, strict), expected);
            let field = tc.draw(gs::from_regex("x[a-z]{1,6}"));
            let mut extra = resources.clone();
            extra[0][field.as_str()] = json!(1);
            let refusals = [
                (manifest(&extra), format!("unknown field `{field}`")),
                (
                    json!({"format": "norn.apply/2", "resources": resources}).to_string(),
                    "format must be".to_owned(),
                ),
                (
                    manifest(&resources).replacen(r#""fields":{"#, r#""fields":{"r":1,"r":2,"#, 1),
                    "duplicate".to_owned(),
                ),
            ];
            for (text, needle) in refusals {
                assert!(
                    parse_manifest(&text).is_err_and(|e| e.contains(&needle)),
                    "{needle}: {text}"
                );
            }
            let objects = json!({"format": "norn.apply.state/1", "objects": [{"objectType": STORE, "key": field, "tier": "config"}]});
            assert!(
                parse_state(&objects.to_string())
                    .is_err_and(|e| e.contains("unknown field `tier`"))
            );
            Ok(())
        });
    }

    #[test]
    fn oracle_applying_a_plan_converges_and_is_order_independent() {
        crate::test_support::assert_hegel(16, |tc| {
            let classify = |_: &str| Config;
            let keys = keys(&tc, 4);
            let resources: Vec<Value> = keys.iter().map(|key| store(key, &json!({"name": tc.draw(gs::text().max_size(8)), "open": tc.draw(gs::booleans()), "geo": {"lat": 1}}))).collect();
            let plan = |manifest: &super::XaCManifest, live: &[LiveObject], strict: bool| {
                plan_apply(manifest, live, &classify, strict).map_err(|e| json!(e).to_string())
            };
            let parsed = parse_manifest(&manifest(&resources))?;
            let reversed: Vec<Value> = resources.iter().rev().cloned().collect();
            let first = plan(&parsed, &[], true)?;
            let again = plan(&parse_manifest(&manifest(&reversed))?, &[], true)?;
            assert_eq!(super::canonical_text(&first), super::canonical_text(&again));
            let live: Vec<LiveObject> = first
                .steps
                .iter()
                .map(|step| {
                    let PlanStep::Create { call, .. } = &step.step else {
                        panic!("expected create, got {step:?}")
                    };
                    LiveObject {
                        object_type: call.input.object_type.clone(),
                        key: call.input.key.clone(),
                        version: None,
                        fields: call.input.fields.clone(),
                    }
                })
                .collect();
            let settled = plan(&parsed, &live, true)?.summary;
            assert_eq!(
                (settled.create, settled.update, settled.noop, settled.drift),
                (0, 0, resources.len(), 0)
            );
            let PlanStep::Create {
                call: create_call, ..
            } = &first.steps[0].step
            else {
                panic!("create")
            };
            let mutated = parse_state(&state(&[(STORE, &live[0].key, json!({"name": 0}))]))?;
            let PlanStep::Update {
                call: revert_call, ..
            } = &plan(&parsed, &mutated, false)?.steps[0].step
            else {
                panic!("update")
            };
            assert_ne!(create_call.idempotency_key, revert_call.idempotency_key);
            Ok(())
        });
    }

    fn person(anchors: &str, identity: &Value) -> Value {
        json!([{"irVersion":"0.1","artifactId":"ops.Person.entity","kind":"entity","namespace":"ops","name":"Person","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"ops.Person","implements":serde_json::from_str::<Value>(anchors).unwrap_or_default(),"properties":[{"id":"id","type":{"kind":"text"}}],"identity":identity}}}])
    }

    fn run(dir: &std::path::Path, rows: &[Value], artifacts: Option<Value>) -> CommandOutput {
        let write = |name: &str, text: String| {
            let path = dir.join(name);
            std::fs::write(&path, text).map(|()| path)
        };
        let (Ok(manifest), artifacts) = (
            write("manifest.json", manifest(rows)),
            artifacts
                .map(|docs| write("artifacts.json", docs.to_string()))
                .transpose(),
        ) else {
            return CommandOutput::usage_or_io_error("write");
        };
        execute(&ApplyArgs {
            manifest,
            state: None,
            classes: None,
            artifacts: artifacts.unwrap_or_default(),
            drift: DriftArgs {
                strict_drift: false,
            },
            json: true,
        })
    }

    #[test]
    fn the_command_renders_the_planned_outcome_and_sets_exit_codes() {
        crate::test_support::assert_hegel(32, |tc| {
            let keys = keys(&tc, 3);
            let [orphan, strict, as_json, refuse] = [(); 4].map(|()| tc.draw(gs::booleans()));
            let resources: Vec<Value> =
                keys.iter().map(|k| store(k, &json!({"name": k}))).collect();
            let mut live: Vec<(&str, &str, Value)> = keys
                .iter()
                .skip(1)
                .map(|k| (STORE, k.as_str(), json!({"name": k})))
                .collect();
            if orphan {
                live.push((STORE, "Z", json!({})));
            }
            let dir = tempfile::tempdir()?;
            let write = |name: &str, text: String| {
                let path = dir.path().join(name);
                std::fs::write(&path, text).map(|()| path)
            };
            let classes =
                refuse.then(|| write("classes.json", json!({"ops.Role": "config"}).to_string()));
            let mut args = ApplyArgs {
                manifest: write("manifest.json", manifest(&resources))?,
                state: Some(write("state.json", state(&live))?),
                classes: classes.transpose()?,
                artifacts: None,
                drift: DriftArgs {
                    strict_drift: strict,
                },
                json: as_json,
            };
            let output = execute(&args);
            let tiers = [(STORE, Transactional)];
            let tiers = if refuse { &tiers[..] } else { &[] };
            let expected = plan(&resources, &live, tiers, strict);
            let steps: Vec<&String> = expected.iter().flatten().collect();
            let count = |sign: char| steps.iter().filter(|s| s.starts_with(sign)).count();
            let [c, u, n, d] = ['+', '~', '=', '!'].map(count);
            let code = u8::from(expected.is_err() || d > 0);
            assert_eq!(output.exit_code, code, "{output:?}");
            let needle = match (&expected, as_json) {
                (Ok(_), true) => {
                    format!(r#""summary":{{"create":{c},"drift":{d},"noop":{n},"update":{u}}}"#)
                }
                (Ok(_), false) => {
                    format!("norn apply: dry run: {c} create, {u} update, {n} noop, {d} drift")
                }
                (Err(code), true) => format!(r#""code":"{code}""#),
                (Err(_), false) => "norn apply: refused: ".to_owned(),
            };
            assert!(output.stdout.contains(&needle), "{needle}: {output:?}");
            args.manifest = dir.path().join(format!("absent-{}.json", keys.len()));
            assert_eq!(execute(&args).exit_code, 2);
            Ok(())
        });
    }

    #[test]
    fn artifact_catalogs_and_seeds_pass_cardinality_admission() {
        crate::test_support::assert_hegel(12, |tc| {
            let id = tc.draw(gs::from_regex("[a-z]{3,8}").fullmatch(true));
            let bad_num = tc.draw(gs::integers::<u16>());
            let dir = tempfile::tempdir()?;
            let keyed = json!([{"name":"primary","properties":["id"]}]);
            let series = json!([{"name":"number","properties":["id"],"namingSeries":{"pattern":"N-{#####}","timezone":"UTC","resetPolicy":"never","gapPolicy":"allow_gaps"}}]);
            let catalog = |anchors: &str, identity: &Value, fields: Value, extra: &[Value]| {
                let mut docs = person(anchors, identity);
                docs[0]["payload"]["extensions"] = json!({"norn.v2/1.0.0":{"object":{"catalog":{id.as_str():{"tier":"master","action":"ops.upsert","fields":fields}}}}});
                run(dir.path(), extra, Some(docs))
            };
            let row =
                |object_type: &str, tier: &str| res(object_type, &id, tier, &json!({"id": id}));
            let seed = |anchors: &str, identity: &Value, t: &str, tier: &str| {
                run(dir.path(), &[row(t, tier)], Some(person(anchors, identity)))
            };
            let (party, occurrence) = (r#"["party.Person"]"#, r#"["core.Occurrence"]"#);
            let dup = [row("ops.Person", "master")];
            let case = tc.draw(gs::integers::<u8>().max_value(10));
            let (out, needle) = match case {
                0 => (catalog(party, &keyed, json!({"id": id}), &[]), "create"),
                1 => (
                    catalog(party, &keyed, json!({}), &[]),
                    "missing or invalid identity",
                ),
                2 => (
                    catalog(party, &keyed, json!({"id": bad_num}), &[]),
                    "field id",
                ),
                3 => (
                    catalog(party, &keyed, json!({"id": format!("{id}x")}), &[]),
                    "differs",
                ),
                4 => (
                    catalog(party, &keyed, json!({"id": id}), &dup),
                    "duplicate_resource",
                ),
                5 => (
                    catalog(occurrence, &keyed, json!({"id": id}), &[]),
                    "transactional_forbidden",
                ),
                6 => (catalog(party, &series, json!({}), &[]), "create"),
                7 => (
                    seed(party, &json!([]), "ops.Person", "master"),
                    "cardinality.master.missing_identity_key",
                ),
                8 => (seed(party, &keyed, "ops.Person", "master"), "apply.plan/1"),
                9 => (
                    seed(party, &keyed, "ops.Person.entity", "master"),
                    "apply.transactional_forbidden",
                ),
                _ => (
                    seed("[]", &json!([]), "ops.Person", "config"),
                    "cardinality.config.unanchored_spec",
                ),
            };
            let refused = u8::from(!matches!(needle, "create" | "apply.plan/1"));
            assert!(
                out.stdout.contains(needle)
                    && out.stdout.contains(id.as_str())
                    && out.exit_code == refused,
                "{needle}: {out:?}"
            );
            Ok(())
        });
    }
}
