#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test-only constitution generator checks exact digests"
)]
#[path = "../../../registry/core/src/constitution.rs"]
mod generator;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::canonical::canonical_json_pretty_of;
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::Value;

const MARKINGS_JSON: &str = r#"{"irVersion":"0.1","artifactId":"constitution.markings.entity","kind":"entity","namespace":"constitution","name":"Constitution markings","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.financial","label":"Financial PII","severity":"high","category":"pii.financial","mask":{"kind":"redacted"}},{"id":"pii.personal","label":"Personal PII","severity":"high","category":"pii.personal","mask":{"kind":"redacted"}},{"id":"pii.health","label":"Health PII","severity":"high","category":"pii.health","mask":{"kind":"redacted"}},{"id":"confidential.finance","label":"Confidential finance","severity":"high","category":"confidential.finance","mask":{"kind":"redacted"}}]}}"#;
const BYPASS_DUALITY_JSON: &str = r#"{"irVersion":"0.1","artifactId":"witness.bypass_duality.law","kind":"law","namespace":"witness","name":"Bypass duality","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"lawVersion":"0.1","id":"witness.bypass_duality","owner":"witness","severity":"error","rationale":"attempt to except pinned REA duality law","provenance":{"source":"authoring_sdk","sourcePath":"witness.ts"},"subject":"core.DualityExchange","scope":{"root":{"kind":"entity","id":"core.DualityExchange"},"objectTypes":["core.DualityExchange"]},"modality":{"kind":"always"},"response":{"kind":"predicate"},"exceptions":[{"id":"witness.skip_duality","overrides":"core.DualityExchange.duality_transfers","rationale":"defeat attempt","source":{"artifactId":"witness.bypass_duality.law","pointer":"/payload/exceptions/0"}}]}}"#;

fn root_rel(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}
fn core_dir() -> PathBuf {
    root_rel("../../registry/core/artifacts")
}
fn pack_dir(pack: &str) -> PathBuf {
    root_rel("../../registry/packs")
        .join(pack)
        .join("artifacts")
}
fn profile_dir(profile: &str) -> PathBuf {
    root_rel("../../registry/profiles").join(profile)
}
fn privacy_dir() -> PathBuf {
    root_rel("../../registry/privacy/artifacts")
}
#[track_caller]
fn ok<T, E: std::fmt::Debug>(res: Result<T, E>) -> T {
    res.unwrap_or_else(|e| unreachable!("{e:?}"))
}

#[test]
fn committed_constitution_artifacts_are_exactly_the_generated_ones() {
    let oracle = generator::artifacts();
    norn_testkit::finite::check_property(oracle, |(file, value)| {
        let path = core_dir().join(file);
        let rendered = ok(canonical_json_pretty_of(&value));
        if std::env::var_os("NORN_CORE_UPDATE_GOLDENS").is_some() {
            ok(fs::write(&path, &rendered));
        }
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} committed: {e}"));
        assert_eq!(text, rendered, "{file} drifted");
    });
}

fn dir_json_paths(dir: &Path, exclude_file: &str) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = ok(fs::read_dir(dir))
        .map(|entry| ok(entry).path())
        .filter(|p| {
            p.extension().is_some_and(|e| e == "json")
                && p.file_name().is_some_and(|n| n != exclude_file)
        })
        .collect();
    paths.sort();
    paths
}
fn dir_members(dir: &Path, exclude_file: &str) -> Vec<ArtifactEnvelope> {
    dir_json_paths(dir, exclude_file)
        .iter()
        .map(|p| ok(serde_json::from_str(&ok(fs::read_to_string(p)))))
        .collect()
}
fn assert_pin_oracle(dir: &Path, pin_file: &str, value: &Value) {
    let path = dir.join(pin_file);
    let rendered = ok(canonical_json_pretty_of(value));
    if std::env::var_os("NORN_CORE_UPDATE_GOLDENS").is_some() {
        ok(fs::write(&path, &rendered));
    }
    assert_eq!(
        ok(fs::read_to_string(&path)),
        rendered,
        "{pin_file} drifted from {}",
        dir.display()
    );
}

type PinSpec = (
    PathBuf,
    &'static str,
    PathBuf,
    &'static str,
    fn(&[ArtifactEnvelope]) -> Value,
);

#[test]
fn committed_core_profile_pins_every_core_artifact() {
    use generator as g;
    let same = |dir: PathBuf, file: &'static str, build: fn(&[ArtifactEnvelope]) -> Value| {
        (dir.clone(), file, dir, file, build)
    };
    for (pack, file, spec) in g::FOUNDATIONS {
        let dir = pack_dir(pack);
        assert_pin_oracle(
            &dir,
            file,
            &g::foundation_profile(&spec, &dir_members(&dir, file)),
        );
    }
    let pins: [PinSpec; 6] = [
        same(core_dir(), g::CORE_PROFILE_FILE, g::core_profile),
        same(pack_dir("rea"), g::REA_PROFILE_FILE, g::rea_profile),
        same(pack_dir("place"), g::PLACE_PROFILE_FILE, g::place_profile),
        same(pack_dir("time"), g::TIME_PROFILE_FILE, g::time_profile),
        (
            profile_dir("roles"),
            g::ROLES_PROFILE_FILE,
            pack_dir("org"),
            "",
            g::roles_profile,
        ),
        (
            profile_dir("lineage"),
            g::LINEAGE_PROFILE_FILE,
            pack_dir("data"),
            "",
            g::lineage_profile,
        ),
    ];
    norn_testkit::finite::check_property(pins, |(pin_dir, pin_file, src_dir, exclude, build)| {
        assert_pin_oracle(&pin_dir, pin_file, &build(&dir_members(&src_dir, exclude)));
    });
}

#[test]
fn core_constitution_admits_and_refuses_pinned_law_exceptions() {
    let mut base: Vec<ArtifactEnvelope> = dir_members(&privacy_dir(), "");
    base.push(ok(serde_json::from_str(MARKINGS_JSON)));
    base.extend(dir_members(&core_dir(), ""));
    base.extend(dir_members(&pack_dir("rea"), ""));
    let registry = BTreeSet::<PropertyTypeName>::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant: None,
    };
    let clean: Vec<_> = check_artifact_set(&[], &ctx)
        .into_iter()
        .filter(norn_checker::Diagnostic::is_error)
        .collect();
    assert!(clean.is_empty(), "{clean:?}");
    let bypass: ArtifactEnvelope = ok(serde_json::from_str(BYPASS_DUALITY_JSON));
    assert!(
        check_artifact_set(&[bypass], &ctx)
            .iter()
            .any(norn_checker::Diagnostic::is_error),
        "pinned duality exception must be refused"
    );
}
