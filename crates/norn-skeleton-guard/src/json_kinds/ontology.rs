#![expect(clippy::struct_field_names, reason = "matches wire schema field names")]
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

mod obligations;
mod projection;

pub(crate) const REGISTRY: &str = "verification/ontology/registry-v0.json";
const REPORT: &str = "semantic-check-report.json";
const ROLES: [&str; 5] = [
    "canonical",
    "owl",
    "shacl",
    "projectionContract",
    "proofObligations",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registry {
    registry_version: String,
    checker_profile: String,
    authority: String,
    bundles: Vec<Bundle>,
    shared_fixtures: Vec<Pin>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    pack_id: String,
    pack_version: String,
    directory: String,
    lifecycle: Option<String>,
    admission: Option<String>,
    artifacts: BTreeMap<String, Pin>,
}

#[derive(Deserialize)]
struct Pin {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Projection {
    path: String,
    sha256: String,
    remote_imports_allowed: Option<bool>,
    promotion_authority: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Differential {
    checker: String,
    fixture: String,
    tool_lock: String,
    owl_profile: String,
    shacl_profile: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityMapping {
    term_id: String,
    owl_iri: String,
    shape_iri: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contract {
    pack_id: String,
    pack_version: String,
    projection_method: String,
    reproduction_checker: String,
    semantic_differential: Differential,
    canonical_artifact: String,
    canonical_artifact_sha256: String,
    owl_projection: Projection,
    shacl_projection: Projection,
    forbidden_uses: Vec<String>,
    identity_mappings: Vec<IdentityMapping>,
}

#[derive(Deserialize)]
struct Envelope {
    lifecycle: Option<String>,
    payload: Pack,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pack {
    pack_id: String,
    pack_version: String,
    #[serde(default)]
    sources: Vec<Source>,
    terms: Vec<Term>,
    shapes: Vec<Shape>,
    mappings: Vec<obligations::Mapping>,
}

#[derive(Deserialize)]
struct Source {
    #[serde(default)]
    files: Vec<Pin>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Term {
    term_id: String,
    parent_term_id: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shape {
    term_id: String,
    #[serde(default)]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    field_id: String,
    value_type: String,
    target_term_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    source_versions: SourceVersions,
}

#[derive(Deserialize)]
struct SourceVersions {
    derived: BTreeMap<String, Derived>,
    #[serde(flatten)]
    recorded: BTreeMap<String, Recorded>,
}

#[derive(Deserialize)]
struct Derived {
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recorded {
    sha256: Option<String>,
    content_sha256: Option<String>,
}

#[derive(Default)]
pub(crate) struct Ontology {
    pub(crate) problems: Vec<String>,
    pub(crate) covered: BTreeSet<String>,
}

impl Ontology {
    fn require(&mut self, holds: bool, problem: impl FnOnce() -> String) {
        if !holds {
            self.problems.push(problem());
        }
    }

    fn expect(&mut self, root: &Path, rel: &str, sha256: &str, pinned_by: &str) {
        if !safe(rel) {
            self.problems.push(format!(
                "{pinned_by}: pin path {rel} is not a safe repo-relative path"
            ));
            return;
        }
        match std::fs::read(root.join(rel)).map(|bytes| hex::encode(Sha256::digest(bytes))) {
            Ok(actual) if actual == sha256 => {
                self.covered.insert(rel.to_owned());
            }
            Ok(actual) => self.problems.push(format!(
                "{rel}: SHA-256 is {actual}, but {pinned_by} pins {sha256}"
            )),
            Err(err) => self.problems.push(format!(
                "{rel}: pinned by {pinned_by} but unreadable: {err}"
            )),
        }
    }
}

struct Loaded<'a> {
    bundle: &'a Bundle,
    paths: BTreeMap<&'static str, String>,
    contract: Contract,
    envelope: Envelope,
}

impl Loaded<'_> {
    fn path(&self, role: &str) -> &str {
        self.paths.get(role).map_or("", String::as_str)
    }
}

fn safe(rel: &str) -> bool {
    !rel.is_empty()
        && Path::new(rel)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn load<T: DeserializeOwned>(root: &Path, rel: &str) -> Result<T, String> {
    let text = crate::workspace_policy::read(&root.join(rel))?;
    serde_json::from_str(&text).map_err(|err| format!("{rel}: {err}"))
}

fn name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

pub(crate) fn check(root: &Path) -> Result<Ontology, String> {
    let mut out = Ontology::default();
    let registry: Registry = load(root, REGISTRY)?;
    out.require(registry.registry_version == "0.1", || {
        format!("{REGISTRY}: unsupported registryVersion")
    });
    out.require(
        registry.checker_profile == "bounded_static_plus_semantic_differential_v0",
        || format!("{REGISTRY}: unsupported checkerProfile"),
    );
    out.require(registry.authority == "semantic_validation_only", || {
        format!("{REGISTRY}: authority must remain semantic_validation_only")
    });
    out.require(!registry.bundles.is_empty(), || {
        format!("{REGISTRY}: bundles must be non-empty")
    });
    for fixture in &registry.shared_fixtures {
        out.expect(root, &fixture.path, &fixture.sha256, REGISTRY);
    }
    let mut loaded = Vec::new();
    for bundle in &registry.bundles {
        if let Some(bundle) = read(root, bundle, &mut out)? {
            loaded.push(bundle);
        }
    }
    let terms = projection::global_terms(&loaded, &mut out);
    for bundle in &loaded {
        pins(root, bundle, &mut out)?;
        projection::check(root, bundle, &terms, &mut out)?;
        obligations::check(root, bundle, &mut out)?;
        obligations::provenance(bundle, &mut out);
    }
    Ok(out)
}

fn read<'a>(
    root: &Path,
    bundle: &'a Bundle,
    out: &mut Ontology,
) -> Result<Option<Loaded<'a>>, String> {
    let dir = bundle.directory.as_str();
    let mut paths = BTreeMap::new();
    for role in ROLES {
        match bundle.artifacts.get(role) {
            Some(pin) => {
                paths.insert(role, format!("{dir}/{}", pin.path));
            }
            None => out
                .problems
                .push(format!("{REGISTRY}: bundle {dir} has no {role} artifact")),
        }
    }
    let (Some(contract), Some(canonical)) =
        (paths.get("projectionContract"), paths.get("canonical"))
    else {
        return Ok(None);
    };
    let contract = load(root, contract)?;
    let envelope = load(root, canonical)?;
    Ok(Some(Loaded {
        bundle,
        paths,
        contract,
        envelope,
    }))
}

fn pins(root: &Path, loaded: &Loaded<'_>, out: &mut Ontology) -> Result<(), String> {
    let bundle = loaded.bundle;
    let dir = bundle.directory.as_str();
    for pin in bundle.artifacts.values() {
        out.expect(root, &format!("{dir}/{}", pin.path), &pin.sha256, REGISTRY);
    }
    let contract = &loaded.contract;
    let contract_rel = loaded.path("projectionContract");
    for (path, sha256) in [
        (
            &contract.canonical_artifact,
            &contract.canonical_artifact_sha256,
        ),
        (
            &contract.owl_projection.path,
            &contract.owl_projection.sha256,
        ),
        (
            &contract.shacl_projection.path,
            &contract.shacl_projection.sha256,
        ),
    ] {
        out.expect(root, &format!("{dir}/{path}"), sha256, contract_rel);
    }
    let pack_rel = loaded.path("canonical");
    let mut source_pins = BTreeSet::new();
    for file in loaded
        .envelope
        .payload
        .sources
        .iter()
        .flat_map(|source| &source.files)
    {
        source_pins.insert(file.sha256.as_str());
        if !file.path.contains("://") {
            out.expect(root, &file.path, &file.sha256, pack_rel);
        }
    }
    let report_rel = format!("{dir}/{REPORT}");
    if root.join(&report_rel).is_file() {
        report(root, dir, &report_rel, &source_pins, out)?;
    }
    Ok(())
}

fn report(
    root: &Path,
    dir: &str,
    report_rel: &str,
    source_pins: &BTreeSet<&str>,
    out: &mut Ontology,
) -> Result<(), String> {
    let report: Report = load(root, report_rel)?;
    for (name, recorded) in &report.source_versions.recorded {
        let digest = recorded
            .sha256
            .as_ref()
            .or(recorded.content_sha256.as_ref());
        out.require(
            digest.is_some_and(|pin| source_pins.contains(pin.as_str())),
            || {
                format!(
                    "{report_rel}: source {name} records {digest:?}, which the pack's sources do not pin"
                )
            },
        );
    }
    let listing = std::fs::read_dir(root.join(dir)).map_err(|err| format!("{dir}: {err}"))?;
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|err| format!("{dir}: {err}"))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    for (name, derived) in &report.source_versions.derived {
        let needle = format!("-{name}.");
        let matches: Vec<&String> = names.iter().filter(|file| file.contains(&needle)).collect();
        let [file] = matches.as_slice() else {
            out.problems.push(format!(
                "{report_rel}: derived {name} names {} files in {dir}",
                matches.len()
            ));
            continue;
        };
        let rel = format!("{dir}/{file}");
        let size = std::fs::metadata(root.join(&rel)).map_err(|err| format!("{rel}: {err}"))?;
        out.require(size.len() == derived.bytes, || {
            format!(
                "{rel}: {} bytes, but {report_rel} records {}",
                size.len(),
                derived.bytes
            )
        });
        out.expect(root, &rel, &derived.sha256, report_rel);
    }
    Ok(())
}
