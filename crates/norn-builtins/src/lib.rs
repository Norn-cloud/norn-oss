pub mod action;
pub mod decision;
pub mod geo;
pub mod question;

use std::sync::OnceLock;

use norn_ir::function::{
    Capability, DependencyClosure, DeterminismProfile, Digest, EffectfulPolicy, FUNCTION_ABI_V1,
    FunctionManifest, Implementation, ImplementationFormat, Platform, ResourceBounds,
    RetentionClass, RuntimeIdentity, SchemaRef,
};
use serde::Deserialize;

pub const CRATE: &str = env!("CARGO_PKG_NAME");
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PIN: &str = include_str!("../../../registry/builtins/norn-builtins.json");
pub const BUILT_SOURCE_TREE: &str = env!("NORN_BUILTINS_SOURCE_TREE");

/// Optional artifact identity pin shared by action and question step pins.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArtifactPin {
    pub artifact_id: Option<String>,
    pub version: Option<String>,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    PinMismatch,
    Canonical,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::PinMismatch => "builtin.pin_mismatch",
            Self::Canonical => "builtin.canonical",
        })
    }
}

impl std::error::Error for RegistryError {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pin {
    #[serde(rename = "crate")]
    krate: String,
    version: String,
    source_tree: Digest,
}

pub fn source_tree_pin() -> Result<Digest, RegistryError> {
    let pin: Pin = serde_json::from_str(PIN).map_err(|_shape| RegistryError::PinMismatch)?;
    if pin.krate != CRATE
        || pin.version != CRATE_VERSION
        || !pin.source_tree.is_well_formed()
        || pin.source_tree.0 != BUILT_SOURCE_TREE
    {
        return Err(RegistryError::PinMismatch);
    }
    Ok(pin.source_tree)
}

fn schema(id: &str, document: &str) -> Result<SchemaRef, RegistryError> {
    Ok(SchemaRef {
        id: id.to_owned(),
        version: 1,
        digest: Digest::of_json_document(document)
            .map_err(|_canonical| RegistryError::Canonical)?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    manifest: FunctionManifest,
    digest: Digest,
}

impl Registered {
    fn new(manifest: FunctionManifest) -> Result<Self, RegistryError> {
        let digest = manifest
            .content_digest()
            .map_err(|_canonical| RegistryError::Canonical)?;
        Ok(Self { manifest, digest })
    }

    #[must_use]
    pub const fn manifest(&self) -> &FunctionManifest {
        &self.manifest
    }

    #[must_use]
    pub const fn digest(&self) -> &Digest {
        &self.digest
    }
}

pub fn registered_decision() -> Result<Registered, RegistryError> {
    static CACHED: OnceLock<Result<Registered, RegistryError>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            Registered::new(host_manifest(&HostFunction {
                id: decision::FUNCTION_ID,
                version: decision::VERSION,
                schemas: [
                    ("norn.decision.input", decision::INPUT_SCHEMA),
                    ("norn.decision.output", decision::OUTPUT_SCHEMA),
                    ("norn.decision.error", decision::ERROR_SCHEMA),
                ],
                max_input_bytes: decision::MAX_REQUEST_BYTES,
            })?)
        })
        .clone()
}

pub fn registered_action() -> Result<Registered, RegistryError> {
    static CACHED: OnceLock<Result<Registered, RegistryError>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            Registered::new(host_manifest(&HostFunction {
                id: action::FUNCTION_ID,
                version: action::VERSION,
                schemas: [
                    ("norn.action.input", action::INPUT_SCHEMA),
                    ("norn.action.output", action::OUTPUT_SCHEMA),
                    ("norn.action.error", action::ERROR_SCHEMA),
                ],
                max_input_bytes: action::MAX_INPUT_BYTES,
            })?)
        })
        .clone()
}

pub fn registered_question() -> Result<Registered, RegistryError> {
    static CACHED: OnceLock<Result<Registered, RegistryError>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            Registered::new(host_manifest(&HostFunction {
                id: question::FUNCTION_ID,
                version: question::VERSION,
                schemas: [
                    ("norn.question.input", question::INPUT_SCHEMA),
                    ("norn.question.output", question::OUTPUT_SCHEMA),
                    ("norn.question.error", question::ERROR_SCHEMA),
                ],
                max_input_bytes: question::MAX_INPUT_BYTES,
            })?)
        })
        .clone()
}

struct HostFunction {
    id: &'static str,
    version: u32,
    schemas: [(&'static str, &'static str); 3],
    max_input_bytes: u64,
}

fn host_manifest(function: &HostFunction) -> Result<FunctionManifest, RegistryError> {
    let [input, output, error] = function.schemas;
    let tree = source_tree_pin()?;
    let closure = DependencyClosure {
        digest: Digest(String::new()),
        entries: Vec::new(),
    };
    let closure = DependencyClosure {
        digest: closure
            .computed_digest()
            .map_err(|_canonical| RegistryError::Canonical)?,
        ..closure
    };
    Ok(FunctionManifest {
        abi: FUNCTION_ABI_V1.to_owned(),
        function_id: function.id.to_owned(),
        version: function.version,
        input_schema: schema(input.0, input.1)?,
        output_schema: schema(output.0, output.1)?,
        error_schema: schema(error.0, error.1)?,
        implementation: Implementation {
            format: ImplementationFormat::Host,
            digest: tree.clone(),
            entry_point: format!("{}@{}", function.id, function.version),
            locator: Some(format!("{CRATE}/{CRATE_VERSION}@{}", tree.0)),
        },
        dependency_closure: Some(closure),
        runtime: RuntimeIdentity {
            id: CRATE.to_owned(),
            version: CRATE_VERSION.to_owned(),
            digest: tree,
        },
        platform: Platform {
            os: "any".to_owned(),
            arch: "any".to_owned(),
        },
        capabilities: Vec::<Capability>::new(),
        determinism: DeterminismProfile::Effectful(EffectfulPolicy {
            max_attempts: 1,
            provider_idempotency: true,
        }),
        bounds: ResourceBounds {
            max_cpu_millis: None,
            max_wall_millis: None,
            max_memory_bytes: None,
            max_input_bytes: Some(function.max_input_bytes),
            max_decoded_bytes: None,
            max_output_bytes: Some(norn_ir::function::MAX_RECEIPT_SUMMARY_BYTES),
        },
        cache: norn_ir::function::CachePolicy::None,
        retention: RetentionClass::Ledger,
        steps: Vec::new(),
    })
}

#[must_use]
pub fn parks(payload: &norn_ir::RuntimeValue) -> bool {
    let text = |name: &str| payload.get(name).and_then(norn_ir::RuntimeValue::as_str);
    text("kind") == Some("perform")
        && matches!(
            text("function"),
            Some(decision::FUNCTION_ID | action::FUNCTION_ID | question::FUNCTION_ID)
        )
        && text("functionVersion") == Some("1")
}

pub fn resolve(function_id: &str, version: u32) -> Result<Option<Registered>, RegistryError> {
    if function_id == decision::FUNCTION_ID && version == decision::VERSION {
        registered_decision().map(Some)
    } else if function_id == action::FUNCTION_ID && version == action::VERSION {
        registered_action().map(Some)
    } else if function_id == question::FUNCTION_ID && version == question::VERSION {
        registered_question().map(Some)
    } else {
        Ok(None)
    }
}
