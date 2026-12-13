#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "golden contract tests"
)]
use norn_ir::LawIR;
use serde_json::Value;

fn effective_instance() -> norn_ir::verification::EffectiveLawInstance {
    use norn_ir::definition_catalog::{Member, MemberRef};
    let at = |id: &str, member| MemberRef {
        artifact_id: id.to_owned(),
        version: "1.0.0".to_owned(),
        member,
    };
    let origin = at(
        "toy.capacity",
        Member::Type {
            type_name: "toy.Capacity".to_owned(),
        },
    );
    let subject = at(
        "toy.credit",
        Member::Type {
            type_name: "toy.Credit".to_owned(),
        },
    );
    norn_ir::verification::EffectiveLawInstance {
        law: at(
            "toy.capacity.law",
            Member::Law {
                law: "toy.preserve".to_owned(),
            },
        ),
        law_digest: "a".repeat(64),
        subject: subject.clone(),
        subject_digest: "b".repeat(64),
        attachment: norn_ir::LawRoot::Pack("toy.layer".to_owned()),
        origin: origin.clone(),
        paths: vec![vec![origin, subject.clone()]],
        instance_paths: Vec::new(),
        bindings: std::collections::BTreeMap::from([("self".to_owned(), subject)]),
    }
}

#[test]
fn law_instance_contract_keeps_identity_and_diamond_paths_separate_from_law_ir() {
    let mut instance = effective_instance();
    let mut other_path = instance.paths.first().expect("path").clone();
    other_path.insert(1, instance.law.clone());
    instance.paths.push(other_path);
    let wire = serde_json::to_value(&instance).expect("wire");
    assert_eq!(
        serde_json::from_value::<norn_ir::verification::EffectiveLawInstance>(wire.clone())
            .expect("instance"),
        instance
    );
    assert!(serde_json::from_value::<LawIR>(wire.clone()).is_err());
    assert_eq!(wire["paths"].as_array().expect("paths").len(), 2);
    crate::check_property(
        [
            "lawDigest",
            "subjectDigest",
            "origin",
            "paths",
            "instancePaths",
            "bindings",
        ],
        |field| {
            let mut invalid = wire.clone();
            invalid.as_object_mut().expect("instance").remove(field);
            assert!(
                serde_json::from_value::<norn_ir::verification::EffectiveLawInstance>(invalid)
                    .is_err()
            );
        },
    );
    let mut invalid = wire;
    invalid["proved"] = serde_json::json!(true);
    assert!(
        serde_json::from_value::<norn_ir::verification::EffectiveLawInstance>(invalid).is_err()
    );
}

fn pack_reference(id: String) -> norn_ir::PackInstanceRef {
    norn_ir::PackInstanceRef {
        instance_id: id,
        pack: norn_ir::mapping::InterpretationEndpoint {
            artifact_id: "toy.pack".to_owned(),
            version: "1.0.0".to_owned(),
            sha256: "a".repeat(64),
        },
    }
}

#[test]
fn law_contained_contract_retains_exact_instance_paths_and_refuses_missing_pins() {
    let mut instance = effective_instance();
    instance.instance_paths = vec![vec![
        pack_reference("root".to_owned()),
        pack_reference("leaf".to_owned()),
    ]];
    let wire = serde_json::to_value(&instance).expect("wire");
    assert_eq!(
        serde_json::from_value::<norn_ir::verification::EffectiveLawInstance>(wire.clone())
            .expect("instance"),
        instance
    );
    crate::check_property(["instanceId", "pack"], |field| {
        let mut invalid = wire.clone();
        invalid["instancePaths"][0][1]
            .as_object_mut()
            .expect("instance ref")
            .remove(field);
        assert!(
            serde_json::from_value::<norn_ir::verification::EffectiveLawInstance>(invalid).is_err()
        );
    });
    let mut invalid = wire;
    invalid["instancePaths"][0][1]["pack"]
        .as_object_mut()
        .expect("pin")
        .remove("sha256");
    assert!(
        serde_json::from_value::<norn_ir::verification::EffectiveLawInstance>(invalid).is_err()
    );
}

/// Every `LawIR` object (a JSON object with the law's required members) in
/// the repository's `registry/` and `fixtures/` trees, keyed by
/// `path#pointer`, in path order.
fn repository_laws() -> Vec<(String, Value)> {
    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("readable directory")
            .map(|entry| entry.expect("entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "json") {
                out.push(path);
            }
        }
    }
    fn walk(value: &Value, pointer: &str, key: &str, out: &mut Vec<(String, Value)>) {
        match value {
            Value::Object(map) => {
                if [
                    "lawVersion",
                    "id",
                    "subject",
                    "scope",
                    "modality",
                    "response",
                ]
                .iter()
                .all(|member| map.contains_key(*member))
                {
                    out.push((format!("{key}#{pointer}"), value.clone()));
                }
                for (name, child) in map {
                    let escaped = name.replace('~', "~0").replace('/', "~1");
                    walk(child, &format!("{pointer}/{escaped}"), key, out);
                }
            }
            Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    walk(child, &format!("{pointer}/{index}"), key, out);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut paths = Vec::new();
    for tree in ["registry", "fixtures"] {
        files(&root.join(tree), &mut paths);
    }
    let mut laws = Vec::new();
    for path in paths {
        let text = std::fs::read_to_string(&path).expect("readable fixture");
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let key = path
            .strip_prefix(&root)
            .expect("inside the repository")
            .to_string_lossy()
            .replace('\\', "/");
        walk(&value, "", &key, &mut laws);
    }
    laws
}

/// The optional exception tree changes no existing law: every law artifact
/// under `registry/` and `fixtures/` decodes, re-encodes to exactly the
/// canonical bytes of its source JSON, and keeps the Norn1 pin recorded in
/// `tests/golden/law-pins.json` (generated from the code before the field
/// existed). Regenerate only for a deliberate fixture change:
/// `NORN_UPDATE_LAW_PINS=1 cargo test -p norn-ir --test suites law_ir::`.
#[test]
fn every_repository_law_keeps_its_canonical_bytes_and_pin() {
    use norn_ir::canonical::{HashProfile, canonical_json_of, canonicalize_json};
    let golden_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/law-pins.json");
    let mut pins = serde_json::Map::new();
    crate::check_property(repository_laws(), |(key, raw)| {
        let law: LawIR = serde_json::from_value(raw.clone())
            .unwrap_or_else(|error| panic!("{key} decodes as LawIR: {error}"));
        let source = canonicalize_json(serde_json::to_vec(&raw).expect("raw bytes"))
            .expect("canonical source");
        let encoded = canonical_json_of(&law).expect("canonical law");
        assert_eq!(encoded, source, "{key}: canonical bytes changed");
        pins.insert(
            key,
            Value::String(format!(
                "sha256:{}",
                HashProfile::Norn1.hash_canonical_bytes(&encoded)
            )),
        );
    });
    assert!(
        pins.len() >= 10,
        "found only {} laws; the scan is broken",
        pins.len()
    );
    let actual = Value::Object(pins);
    if std::env::var_os("NORN_UPDATE_LAW_PINS").is_some() {
        let mut text = serde_json::to_string_pretty(&actual).expect("pins");
        text.push('\n');
        std::fs::write(&golden_path, text).expect("write pins");
        return;
    }
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(&golden_path).expect("golden pins are checked in"),
    )
    .expect("golden pins");
    assert_eq!(
        actual, golden,
        "a law's pin changed or a law was added or removed"
    );
}
