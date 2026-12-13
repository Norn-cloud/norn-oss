use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde::de::DeserializeOwned;

type Counts = BTreeMap<String, u64>;
type Texts = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Schema {
    Skeleton,
    Names,
    Counts,
    LintPin,
    Loc,
    Markdown,
    Quality,
    TestLoc,
    ZenPin,
    NameGate,
    SdkBoundary,
    SdksBoundary,
    Verus,
    KernelManifest,
    ProofProfile,
    EvaluatorPins,
    PackageJson,
    TsConfig,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Skeleton {
    #[serde(rename = "_comment")]
    _comment: String,
    norn_edges: Vec<String>,
    third_party: Vec<String>,
    norn_ir_validators: Vec<String>,
    ring0_ui_modules: Vec<String>,
    ratchets: BTreeMap<String, Counts>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Level {
    #[serde(rename = "level")]
    value: String,
    priority: Option<i64>,
    #[serde(rename = "check-cfg")]
    check_cfg: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disallowed {
    path: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors the pinned clippy.toml flags"
)]
struct ClippyPin {
    allow_dbg_in_tests: bool,
    allow_expect_in_tests: bool,
    allow_indexing_slicing_in_tests: bool,
    allow_panic_in_tests: bool,
    allow_print_in_tests: bool,
    allow_unwrap_in_tests: bool,
    disallowed_methods: Vec<Disallowed>,
    disallowed_types: Vec<Disallowed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LintPin {
    #[serde(rename = "_comment")]
    _comment: String,
    workspace_lints: BTreeMap<String, BTreeMap<String, Level>>,
    clippy_toml: ClippyPin,
    inner_levels: BTreeMap<String, Texts>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Loc {
    #[serde(rename = "_comment")]
    _comment: String,
    files: Counts,
    #[serde(rename = "max_non_test_loc")]
    ceiling: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestLoc {
    #[serde(rename = "_comment")]
    _comment: String,
    rust: Counts,
    ts: Counts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Commented<T> {
    #[serde(rename = "_comment")]
    _comment: String,
    modules: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct License {
    spdx: String,
    file: String,
    copyright: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vendor {
    path: String,
    method: String,
    import_tree: String,
    license: License,
    crates: Texts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fork {
    repository: String,
    tag: String,
    commit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upstream {
    repository: String,
    base_tag: String,
    base_commit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeGate {
    consumers: Vec<String>,
    forbidden: Vec<String>,
    forbidden_wasm32: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZenPin {
    #[serde(rename = "$comment")]
    _comment: String,
    tag: String,
    vendor: Vendor,
    fork: Fork,
    upstream: Upstream,
    profile: BTreeMap<String, Vec<String>>,
    tree_gate: TreeGate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Word {
    hash: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Anchor {
    first: String,
    fold: bool,
    word: bool,
    length: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameGate {
    format: String,
    salt: String,
    word_lengths: Vec<u32>,
    words: Vec<Word>,
    raw_anchors: Vec<Anchor>,
    raw: Vec<Word>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SdkBoundary {
    contracts: String,
    scope: String,
    runtime: String,
    authority: String,
    dependencies: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SdksBoundary {
    contracts: String,
    hand_edit_generated: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Bound {
    Number(u64),
    Numbers(Vec<u64>),
    Text(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Attempt {
    max_steps: u64,
    timeout_seconds: u64,
    verdict: String,
    step: Option<String>,
    diagnostic: Option<String>,
    model_sha256: Option<String>,
    result_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct KernelModel {
    path: String,
    test: String,
    max_steps: Option<u64>,
    invariants: Vec<String>,
    bounds: BTreeMap<String, Bound>,
    obligation_id: String,
    check_mode: String,
    bounded_verdict: Option<String>,
    bounded_attempts: Option<Vec<Attempt>>,
    check_command: Option<String>,
    general_step_verdict: Option<String>,
    sample_command: Option<String>,
    bounded_scope: Option<String>,
    bounded_model_verdict: Option<String>,
    enumeration: Option<BTreeMap<String, Bound>>,
    backend: Option<String>,
    replay: Option<String>,
    historical_trace_source: Option<String>,
    state_constraints: Option<Vec<String>>,
    finite_scope: Option<String>,
    inductive_scope: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Prerequisite {
    pr: u64,
    status: String,
    head: String,
    historical_status: String,
    integration_baseline: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scoped {
    scope: String,
    sha256: Texts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Correspondence {
    theorem: Option<String>,
    grade: String,
    #[serde(rename = "correspondence")]
    claims: Texts,
    trust: Option<String>,
    limits: Option<String>,
    command_identity: Option<String>,
    command_replay: Option<String>,
    native_replay: String,
    sha256: Texts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Supplemental {
    model: String,
    origin: String,
    step: String,
    seed: u64,
    max_steps: u64,
    purpose: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TraceProfile {
    seeds: Vec<u64>,
    max_steps: u64,
    format: String,
    projection_replay: String,
    generator: String,
    scenario: String,
    expected_traces: u64,
    expected_transitions: u64,
    supplemental: Vec<Supplemental>,
    expected_supplemental_traces: u64,
    expected_supplemental_transitions: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Temporal {
    safety: String,
    expiry_progress: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Obligation {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct KernelManifest {
    schema_version: String,
    quint: String,
    backend: String,
    baseline: String,
    quantity_prerequisite: Prerequisite,
    models: Vec<KernelModel>,
    model_replay_correspondence: Scoped,
    commit_admission_correspondence: Correspondence,
    approval_fencing_correspondence: Correspondence,
    federation_correspondence: Scoped,
    timer_retry_correspondence: Scoped,
    exact_arithmetic_correspondence: Scoped,
    retained_lean_claims: Texts,
    trace_profile: TraceProfile,
    temporal: Temporal,
    conformance_command: String,
    residuals: Vec<String>,
    obligations: Vec<Obligation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProofProfile {
    profile: String,
    action: String,
    identity: String,
    inputs: BTreeMap<String, Vec<String>>,
    seed: u64,
    enabled_cases: u64,
    expected_states: u64,
    exclusions: Texts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EvaluatorPins {
    base_image: String,
    dockerfile: String,
    evaluator_cli_source: String,
    init_source: String,
    receipt_source: String,
}

#[derive(Deserialize)]
enum ModuleKind {
    #[serde(rename = "module")]
    Module,
}

#[derive(Deserialize)]
struct PackageJson {
    name: String,
    private: True,
    license: String,
    #[serde(rename = "type")]
    _kind: ModuleKind,
    scripts: Option<Texts>,
    dependencies: Option<Texts>,
    #[serde(rename = "devDependencies")]
    dev_dependencies: Option<Texts>,
}

#[derive(Deserialize)]
#[serde(try_from = "bool")]
struct True;

impl TryFrom<bool> for True {
    type Error = &'static str;

    fn try_from(value: bool) -> Result<Self, Self::Error> {
        value.then_some(Self).ok_or("must be true")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompilerOptions {
    strict: Option<True>,
    no_unchecked_indexed_access: Option<True>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TsConfig {
    extends: Option<String>,
    compiler_options: Option<CompilerOptions>,
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|err| err.to_string())
}

fn names(text: &str) -> Result<(), String> {
    let list: Vec<String> = parse(text)?;
    let unique: BTreeSet<&String> = list.iter().collect();
    (unique.len() == list.len())
        .then_some(())
        .ok_or_else(|| "duplicate entry".to_owned())
}

impl Schema {
    pub(crate) fn tag(self) -> String {
        format!("{self:?}")
    }

    pub(crate) fn validate(self, text: &str) -> Result<(), String> {
        match self {
            Self::Skeleton => parse::<Skeleton>(text).map(drop),
            Self::Names => names(text),
            Self::Counts => parse::<Counts>(text).map(drop),
            Self::LintPin => parse::<LintPin>(text).map(drop),
            Self::Loc => {
                parse::<Loc>(text)?;
                crate::loc_cap::parse_loc_baseline(text)
                    .map(drop)
                    .map_err(|err| err.to_string())
            }
            Self::Markdown => parse::<crate::markdown::Baseline>(text).map(drop),
            Self::Quality => parse::<BTreeMap<String, Counts>>(text).map(drop),
            Self::TestLoc => {
                parse::<TestLoc>(text)?;
                crate::test_loc::parse_test_loc_baseline(text)
                    .map(drop)
                    .map_err(|err| err.to_string())
            }
            Self::ZenPin => {
                parse::<ZenPin>(text)?;
                crate::ZenPin::parse(text)
                    .map(drop)
                    .map_err(|err| err.to_string())
            }
            Self::NameGate => parse::<NameGate>(text).map(drop),
            Self::SdkBoundary => parse::<SdkBoundary>(text).map(drop),
            Self::SdksBoundary => parse::<SdksBoundary>(text).map(drop),
            Self::Verus => parse::<Commented<Vec<String>>>(text).map(drop),
            Self::KernelManifest => parse::<KernelManifest>(text).map(drop),
            Self::ProofProfile => parse::<ProofProfile>(text).map(drop),
            Self::EvaluatorPins => parse::<EvaluatorPins>(text).map(drop),
            Self::PackageJson => parse::<PackageJson>(text).map(drop),
            Self::TsConfig => {
                let config: TsConfig = parse(text)?;
                (config.extends.is_some() || config.compiler_options.is_some())
                    .then_some(())
                    .ok_or_else(|| "needs extends or compilerOptions".to_owned())
            }
        }
    }
}
