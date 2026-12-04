//! L1-CONSTITUTION-1 (decision 2026-11-29; #1450 item 9): the constitution
//! concepts are generated from their kernel and IR contracts
//! (`registry/core/src/constitution.rs`) and the committed artifacts are
//! exactly that output. The test lives here because this is the lowest crate
//! that sees both the kernel contracts and the checker.
//!
//! Regenerate with `NORN_CORE_UPDATE_GOLDENS=1`.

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
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

fn core_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/core/artifacts")
}

fn pack_dir(pack: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../registry/packs")
        .join(pack)
        .join("artifacts")
}

fn profile_dir(profile: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../registry/profiles")
        .join(profile)
}

fn privacy_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/privacy/artifacts")
}

#[allow(
    clippy::expect_used,
    reason = "generated-artifact fixtures panic with full context"
)]
fn decode(values: Vec<Value>) -> Vec<ArtifactEnvelope> {
    values
        .into_iter()
        .map(|value| serde_json::from_value(value).expect("artifact envelope decodes"))
        .collect()
}

fn check(base: Vec<Value>, candidates: Vec<Value>) -> Vec<String> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    check_artifact_set(
        &decode(candidates),
        &EntityArtifactSetContext {
            registry: &registry,
            base: &decode(base),
            tenant: None,
        },
    )
    .into_iter()
    .filter(norn_checker::Diagnostic::is_error)
    .map(|d| format!("{}|{}", d.code.as_str(), d.artifact_id.unwrap_or_default()))
    .collect()
}

fn generated() -> Vec<Value> {
    generator::artifacts()
        .into_iter()
        .map(|(_, value)| value)
        .collect()
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn committed_constitution_artifacts_are_exactly_the_generated_ones() {
    for (file, value) in generator::artifacts() {
        let path = core_dir().join(file);
        if std::env::var_os("NORN_CORE_UPDATE_GOLDENS").is_some() {
            let committed: Option<Value> = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok());
            if committed.as_ref() != Some(&value) {
                let text = serde_json::to_string_pretty(&value).expect("serializes");
                fs::write(&path, format!("{text}\n")).expect("regenerate");
            }
        }
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{file} is generated and committed: {error}"));
        let committed: Value = serde_json::from_str(&text).expect("committed JSON");
        assert_eq!(
            committed, value,
            "{file} drifted from its contract; regenerate with NORN_CORE_UPDATE_GOLDENS=1"
        );
    }
}

/// Every committed JSON artifact in `dir` except `exclude_file`.
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "generated-artifact fixtures panic with full context"
)]
fn dir_members(dir: &Path, exclude_file: &str) -> Vec<ArtifactEnvelope> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{} readable: {error}", dir.display()))
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && path.file_name().is_some_and(|name| name != exclude_file)
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            serde_json::from_str(&fs::read_to_string(path).expect("artifact"))
                .expect("artifact envelope")
        })
        .collect()
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "generated-artifact fixtures panic with full context"
)]
fn assert_committed_pin(dir: &Path, pin_file: &str, value: &Value) {
    let path = dir.join(pin_file);
    if std::env::var_os("NORN_CORE_UPDATE_GOLDENS").is_some() {
        let text = serde_json::to_string_pretty(value).expect("serializes");
        fs::write(&path, format!("{text}\n")).expect("regenerate");
    }
    let committed: Value = serde_json::from_str(
        &fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{pin_file} missing at {}: {error}", path.display())),
    )
    .expect("pin JSON");
    assert_eq!(
        &committed,
        value,
        "{pin_file} drifted from {}; regenerate with NORN_CORE_UPDATE_GOLDENS=1",
        dir.display()
    );
}

/// PROFILE-PIN-1: the generated profile pins cover exactly their committed artifacts.
#[test]
fn committed_core_profile_pins_every_core_artifact() {
    let core = core_dir();
    let core_members = dir_members(&core, generator::CORE_PROFILE_FILE);
    assert_committed_pin(
        &core,
        generator::CORE_PROFILE_FILE,
        &generator::core_profile(&core_members),
    );

    let rea = pack_dir("rea");
    let rea_members = dir_members(&rea, generator::REA_PROFILE_FILE);
    assert_committed_pin(
        &rea,
        generator::REA_PROFILE_FILE,
        &generator::rea_profile(&rea_members),
    );

    let place = pack_dir("place");
    let place_members = dir_members(&place, generator::PLACE_PROFILE_FILE);
    assert_committed_pin(
        &place,
        generator::PLACE_PROFILE_FILE,
        &generator::place_profile(&place_members),
    );

    let time = pack_dir("time");
    let time_members = dir_members(&time, generator::TIME_PROFILE_FILE);
    assert_committed_pin(
        &time,
        generator::TIME_PROFILE_FILE,
        &generator::time_profile(&time_members),
    );

    // Roles and Lineage pin packs that installs already use unpinned, so
    // their pins live in the opt-in profile area, not in the pack.
    assert_committed_pin(
        &profile_dir("roles"),
        generator::ROLES_PROFILE_FILE,
        &generator::roles_profile(&dir_members(&pack_dir("org"), "")),
    );
    assert_committed_pin(
        &profile_dir("lineage"),
        generator::LINEAGE_PROFILE_FILE,
        &generator::lineage_profile(&dir_members(&pack_dir("data"), "")),
    );
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "generated-artifact fixtures panic with full context"
)]
fn load_dir_values(dir: &Path) -> Vec<Value> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{} readable: {error}", dir.display()))
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| serde_json::from_str(&fs::read_to_string(path).expect("json")).expect("value"))
        .collect()
}

fn privacy_base() -> Vec<Value> {
    let mut base = load_dir_values(&privacy_dir());
    let marking = |id: &str, label: &str| {
        json!({
            "id": id,
            "label": label,
            "severity": "high",
            "category": id,
            "mask": { "kind": "redacted" }
        })
    };
    base.push(json!({
        "irVersion": "0.1",
        "artifactId": "constitution.markings.entity",
        "kind": "entity",
        "namespace": "constitution",
        "name": "Constitution markings",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "markings": [
                marking("pii.financial", "Financial PII"),
                marking("pii.personal", "Personal PII"),
                marking("pii.health", "Health PII"),
                marking("confidential.finance", "Confidential finance")
            ]
        }
    }));
    base
}

/// Domain-neutral L1 `registry/core` admits cleanly on its own (0 errors).
#[test]
fn registry_core_admits_standalone_with_zero_errors() {
    let errors = check(privacy_base(), load_dir_values(&core_dir()));
    assert_eq!(
        errors,
        Vec::<String>::new(),
        "domain-neutral registry/core must admit standalone with zero errors: {errors:#?}"
    );
}

/// C7 joint witness: a correction advances the fact version monotonically and a
/// deletion leaves a tombstone so superseded versions can never be overwritten
/// or erased.
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn c7_supersede_never_erase() {
    use norn_ir::RuntimeValue;
    use norn_kernel::cell_host::JsonObject;
    use norn_kernel::{
        CellCommit, CellHost, Command, CommitError, FactKey, FactMutation, FactVersion, FactWrite,
    };
    use norn_testkit::cell_host::MemoryCell;

    let mut cell =
        MemoryCell::<String, JsonObject, JsonObject>::new(|command: &Command<JsonObject>| {
            command.payload.clone()
        });
    let key = FactKey::new("witness.Record", "rec-1");
    let put = |expected: FactVersion, rev: &str| {
        let mut values = JsonObject::new();
        values.insert("rev".to_owned(), RuntimeValue::String(rev.to_owned()));
        FactWrite {
            key: key.clone(),
            expected,
            mutation: FactMutation::Put { values },
        }
    };
    let commit_writes = |writes: Vec<FactWrite>| {
        let mut commit = CellCommit::empty();
        commit.writes = writes;
        commit
    };

    // Admits: create v1, supersede with v2, tombstone at v3.
    let c1 = cell
        .commit(commit_writes(vec![put(FactVersion::ABSENT, "v1")]))
        .expect("v1 creates");
    let v1 = c1.written[0].version;
    let c2 = cell
        .commit(commit_writes(vec![put(v1, "v2")]))
        .expect("v2 supersedes v1");
    let v2 = c2.written[0].version;
    assert!(v2 > v1, "superseding correction must advance version");

    // Refuses: attempting to overwrite superseded version v1 fails with Conflict.
    let stale = cell.commit(commit_writes(vec![put(v1, "overwrite-v1")]));
    assert!(
        matches!(stale, Err(CommitError::Conflict { .. })),
        "overwriting a superseded version must refuse: {stale:?}"
    );

    // Tombstone delete advances version rather than erasing to ABSENT.
    let c3 = cell
        .commit(commit_writes(vec![FactWrite {
            key: key.clone(),
            expected: v2,
            mutation: FactMutation::Delete,
        }]))
        .expect("delete records tombstone");
    let v3 = c3.written[0].version;
    assert!(v3 > v2, "tombstone must advance version");

    // Refuses: recreating as if the key had been erased (ABSENT) or reusing the
    // tombstoned identity is refused.
    let erase_attempt = cell.commit(commit_writes(vec![put(FactVersion::ABSENT, "erased")]));
    assert!(
        matches!(
            erase_attempt,
            Err(CommitError::IdentityReuse | CommitError::Conflict { .. })
        ),
        "tombstoned key cannot be treated as erased: {erase_attempt:?}"
    );
    let reuse_attempt = cell.commit(commit_writes(vec![put(v3, "reused")]));
    assert!(
        matches!(reuse_attempt, Err(CommitError::IdentityReuse)),
        "tombstoned identity cannot be reused by an authored write: {reuse_attempt:?}"
    );
}

/// L2 REA profile (#1237, #1949): admits cleanly over domain-neutral core and
/// exports duality, participation, and conversion laws via `rea.profile`.
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn rea_profile_admits_over_core_and_exports_constitutional_laws() {
    let mut base = privacy_base();
    base.extend(load_dir_values(&core_dir()));
    let rea = load_dir_values(&pack_dir("rea"));
    let errors = check(base, rea.clone());
    assert_eq!(
        errors,
        Vec::<String>::new(),
        "L2 REA profile must admit cleanly over domain-neutral core: {errors:#?}"
    );

    let pin = rea
        .iter()
        .find(|v| v["artifactId"] == "rea.profile")
        .expect("rea.profile present");
    let exported: BTreeSet<&str> = pin["payload"]["extensions"]["norn.profile/1.0.0"]["laws"]
        .as_array()
        .expect("laws array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for law in [
        "core.DualityExchange.duality_transfers",
        "core.DualityExchange.participation_agents",
        "core.BalancedConversion.inputs_and_outputs",
        "core.ValuedEvent.effects_balance",
        "core.HoldableResource.open_holds_within_quantity",
    ] {
        assert!(exported.contains(law), "rea.profile must export {law}");
    }
}

fn bypass_duality_law() -> Value {
    json!({
        "irVersion": "0.1", "artifactId": "witness.bypass_duality.law", "kind": "law",
        "namespace": "witness", "name": "Bypass duality", "version": "0.1.0",
        "lifecycle": "active", "scope": {}, "dependencies": [], "provenance": { "source": "system" },
        "payload": {
            "lawVersion": "0.1", "id": "witness.bypass_duality", "owner": "witness",
            "severity": "error", "rationale": "attempt to except pinned REA duality law",
            "provenance": { "source": "authoring_sdk", "sourcePath": "witness.ts" },
            "subject": "core.DualityExchange",
            "scope": { "root": { "kind": "entity", "id": "core.DualityExchange" }, "objectTypes": ["core.DualityExchange"] },
            "modality": { "kind": "always" }, "response": { "kind": "predicate", "expression": "true" },
            "exceptions": [{
                "id": "witness.skip_duality", "overrides": "core.DualityExchange.duality_transfers",
                "condition": "true", "rationale": "defeat attempt",
                "source": { "artifactId": "witness.bypass_duality.law", "pointer": "/payload/exceptions/0" }
            }]
        }
    })
}

#[test]
fn rea_profile_enforces_duality_participation_and_conversion() {
    let mut base = privacy_base();
    base.extend(load_dir_values(&core_dir()));
    base.extend(load_dir_values(&pack_dir("rea")));
    let req_link = |id: &str, target: &str| json!({ "id": id, "target": target, "cardinality": { "to": "one", "from": "many", "required": true } });
    let entity = |name: &str, iface: &str, links: Vec<Value>| {
        json!({
            "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
            "namespace": "witness", "name": name, "version": "0.1.0", "lifecycle": "active",
            "scope": {}, "dependencies": [], "provenance": { "source": "system" },
            "payload": { "entityVersion": "2.0", "objectType": {
                "name": name, "role": "happening", "implements": [iface],
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "properties": [{ "id": "id", "type": { "kind": "text" } }],
                "links": links
            }}
        })
    };
    let exchange = entity(
        "witness.SaleExchange",
        "core.DualityExchange",
        vec![
            req_link("give_event", "core.EconomicEvent"),
            req_link("take_event", "core.EconomicEvent"),
            req_link("inside_agent", "core.Agent"),
            req_link("outside_agent", "core.Agent"),
        ],
    );
    let conversion = entity(
        "witness.MeltConversion",
        "core.BalancedConversion",
        vec![
            req_link("input_event", "core.EconomicEvent"),
            req_link("output_event", "core.EconomicEvent"),
        ],
    );
    assert_eq!(
        check(base.clone(), vec![exchange, conversion]),
        Vec::<String>::new()
    );
    let refused = check(base, vec![bypass_duality_law()]);
    assert!(
        refused
            .iter()
            .any(|l| l.starts_with(norn_checker::core_preservation::codes::CONSTITUTIONAL_DEFEAT)),
        "{refused:#?}"
    );
}

#[test]
fn place_profile_admits_over_core_and_enforces_wgs84_bounds() {
    let mut base = privacy_base();
    base.extend(load_dir_values(&core_dir()));
    let place = load_dir_values(&pack_dir("place"));
    assert_eq!(check(base.clone(), place.clone()), Vec::<String>::new());
    base.extend(place);
    let bad_site_action = json!({
        "irVersion": "0.1", "artifactId": "witness.bad_site.action", "kind": "action",
        "namespace": "witness", "name": "Create invalid site", "version": "0.1.0",
        "lifecycle": "active", "scope": {}, "dependencies": [], "provenance": { "source": "system" },
        "payload": {
            "actionId": "witness.bad_site", "title": "Create invalid site",
            "idempotent": true, "ledgered": true, "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object", "additionalProperties": false,
                "properties": {
                    "site_code": { "type": "string" }, "display_name": { "type": "string" },
                    "latitude": { "type": "number" }, "longitude": { "type": "number" }, "accuracy_m": { "type": "number" }
                },
                "required": ["site_code", "display_name"]
            },
            "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "site_code": { "type": "string" } }, "required": ["site_code"] },
            "writes": [{ "entityKind": "location.Site", "change": "created" }],
            "derive": [
                { "field": "latitude", "expression": "95", "inputRequired": false },
                { "field": "longitude", "expression": "31", "inputRequired": false },
                { "field": "accuracy_m", "expression": "5", "inputRequired": false }
            ],
            "effectProgram": { "kind": "upsert_input_object", "objectKind": "location.Site", "entityArtifactId": "location.Site.entity", "entityArtifactVersion": "0.1.0", "objectIdField": "site_code", "writeMode": { "kind": "create_only" } }
        }
    });
    assert!(refused_as_violation(&check(base, vec![bad_site_action])));
}

/// `artifact_id` from `values`, with `edit` applied and renamed into the
/// `witness` namespace so it installs beside the original.
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
fn witness_copy(values: &[Value], artifact_id: &str, edit: impl FnOnce(&mut Value)) -> Value {
    let mut copy = values
        .iter()
        .find(|value| value["artifactId"] == artifact_id)
        .expect("pack artifact")
        .clone();
    copy["artifactId"] = json!(format!("witness.{artifact_id}"));
    copy["namespace"] = json!("witness");
    copy["payload"]["actionId"] = json!(format!(
        "witness.{}",
        copy["payload"]["actionId"].as_str().unwrap_or_default()
    ));
    edit(&mut copy);
    copy
}

fn refused_as_violation(errors: &[String]) -> bool {
    errors
        .iter()
        .any(|line| line.starts_with(norn_checker::core_preservation::codes::PRESERVATION_VIOLATED))
}

/// The L2 Lineage profile (`registry/packs/data` pinned by
/// `registry/profiles/lineage`, PROV-O / DCAT / DQV) admits over L1 core and
/// the REA profile, and its pin protects `data.QualityFinding.non_empty_offending_path`:
/// a copy of the pack's own `open` action admits while the path comes from
/// its input, and is refused once it fixes the path to the empty string.
#[allow(
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn lineage_profile_admits_over_core_and_enforces_quality_findings() {
    let mut base = privacy_base();
    base.extend(load_dir_values(&core_dir()));
    base.extend(load_dir_values(&pack_dir("rea")));
    let mut data = load_dir_values(&pack_dir("data"));
    data.extend(load_dir_values(&profile_dir("lineage")));
    let errors = check(base.clone(), data.clone());
    assert_eq!(
        errors,
        Vec::<String>::new(),
        "L2 Lineage profile must admit over L1 core and REA: {errors:#?}"
    );
    base.extend(data.iter().cloned());

    let holds = witness_copy(&data, "data.quality_case.open.action", |_| {});
    let errors = check(base.clone(), vec![holds]);
    assert_eq!(
        errors,
        Vec::<String>::new(),
        "an input path preserves the law: {errors:#?}"
    );

    let breaks = witness_copy(&data, "data.quality_case.open.action", |action| {
        let payload = &mut action["payload"];
        if let Some(properties) = payload["inputSchema"]["properties"].as_object_mut() {
            properties.remove("offending_path");
        }
        if let Some(required) = payload["inputSchema"]["required"].as_array_mut() {
            required.retain(|field| field != "offending_path");
        }
        payload["derive"] = json!([
            { "field": "offending_path", "expression": "''", "inputRequired": false }
        ]);
    });
    let refused = check(base, vec![breaks]);
    assert!(
        refused_as_violation(&refused),
        "a writer fixing an empty offending path must be refused: {refused:#?}"
    );
}

#[allow(
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn roles_profile_admits_over_core_and_enforces_membership_dates() {
    let mut base = privacy_base();
    base.extend(load_dir_values(&core_dir()));
    base.extend(load_dir_values(&pack_dir("rea")));
    let mut org = load_dir_values(&pack_dir("org"));
    org.extend(load_dir_values(&profile_dir("roles")));
    assert_eq!(check(base.clone(), org.clone()), Vec::<String>::new());
    base.extend(org);
    let membership = |derive: Value| {
        json!({
            "irVersion": "0.1", "artifactId": "witness.membership.record.action", "kind": "action",
            "namespace": "witness", "name": "Record membership", "version": "0.1.0",
            "lifecycle": "active", "scope": {}, "dependencies": [], "provenance": { "source": "system" },
            "payload": {
                "actionId": "witness.membership.record", "title": "Record membership",
                "idempotent": true, "ledgered": true, "scopeRequired": ["orgId", "environmentId"],
                "inputSchema": {
                    "type": "object", "additionalProperties": false,
                    "properties": { "id": { "type": "string" }, "role": { "type": "string" }, "valid_from": { "type": "string" }, "valid_to": { "type": "string" } },
                    "required": ["id", "role"]
                },
                "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "id": { "type": "string" } }, "required": ["id"] },
                "writes": [{ "entityKind": "org.Membership", "change": "created" }, { "entityKind": "org.Membership", "change": "modified" }],
                "derive": derive,
                "effectProgram": { "kind": "upsert_input_object", "objectKind": "org.Membership", "entityArtifactId": "org.Membership.entity", "entityArtifactVersion": "0.1.0", "objectIdField": "id" }
            }
        })
    };
    let ordered = membership(json!([
        { "field": "valid_from", "expression": "'2026-01-01'", "inputRequired": false },
        { "field": "valid_to", "expression": "'2026-12-31'", "inputRequired": false }
    ]));
    assert_eq!(check(base.clone(), vec![ordered]), Vec::<String>::new());
    let reversed = membership(json!([
        { "field": "valid_from", "expression": "'2026-12-31'", "inputRequired": false },
        { "field": "valid_to", "expression": "'2026-01-01'", "inputRequired": false }
    ]));
    assert!(refused_as_violation(&check(base, vec![reversed])));
}

#[test]
fn constitution_concepts_admit_on_their_own() {
    let errors = check(Vec::new(), generated());
    assert_eq!(errors, Vec::<String>::new());
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn all_seven_constitution_concepts_are_bound_with_zero_pending() {
    assert_eq!(generator::PENDING.len(), 0);
    for concept in &generator::PENDING {
        assert!(!concept.needs.is_empty() && !concept.laws.is_empty());
    }
    let artifacts = generated();
    let ids: BTreeSet<&str> = artifacts
        .iter()
        .map(|v| v["artifactId"].as_str().expect("id"))
        .collect();
    for required in [
        "core.Occurrence.interface",
        "core.Change.interface",
        "core.Observation.interface",
        "core.Principal.interface",
        "core.Evidence.interface",
        "core.Measure.interface",
        "core.Entitlement.entity",
    ] {
        assert!(ids.contains(required), "missing {required}");
    }
    let props_of = |aid: &str| -> Vec<&str> {
        artifacts
            .iter()
            .find(|v| v["artifactId"] == aid)
            .expect("artifact")["payload"]["interface"]["properties"]
            .as_array()
            .expect("properties")
            .iter()
            .map(|p| p["id"].as_str().expect("id"))
            .collect()
    };
    let obs = props_of("core.Observation.interface");
    for role in ["phenomenon_time", "result_time", "knowledge_frontier"] {
        assert!(obs.contains(&role), "core.Observation missing {role}");
    }
    assert!(props_of("core.Occurrence.interface").contains(&"attribution"));
    assert!(props_of("core.Principal.interface").contains(&"delegation"));
    assert!(props_of("core.Evidence.interface").contains(&"accepted_at"));
}

fn implementing(name: &str, interfaces: &[&str], properties: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
        "namespace": "witness", "name": name, "version": "0.1.0", "lifecycle": "active",
        "scope": {}, "dependencies": [],
        "provenance": { "source": "system", "sourcePath": "crates/norn-cell/tests/constitution.rs" },
        "payload": { "entityVersion": "2.0", "objectType": {
            "name": name, "role": "happening", "implements": interfaces,
            "identity": [{ "name": "primary", "properties": ["observation_id"] }],
            "properties": properties
        }}
    })
}

/// C1 joint witness: Observation admits; Observation + Change is refused.
#[allow(
    clippy::expect_used,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn c1_observation_is_never_a_change() {
    let text = json!({ "kind": "text" });
    let nullable = json!({ "nullable": true });
    let observation_props = json!([
        { "id": "observation_id", "type": text },
        { "id": "source_system", "type": text },
        { "id": "source_record", "type": text },
        { "id": "phenomenon_time", "type": { "kind": "json-ext" }, "constraints": nullable },
        { "id": "result_time", "type": { "kind": "integer" }, "constraints": nullable },
        { "id": "knowledge_frontier", "type": { "kind": "integer" }, "constraints": nullable },
    ]);
    assert_eq!(
        check(
            generated(),
            vec![implementing(
                "witness.Reading",
                &["core.Observation"],
                &observation_props
            )]
        ),
        Vec::<String>::new()
    );
    let mut both = observation_props;
    both.as_array_mut().expect("properties").extend([
        json!({ "id": "key", "type": { "kind": "json-ext" } }),
        json!({ "id": "expected", "type": { "kind": "integer" } }),
        json!({ "id": "mutation", "type": { "kind": "json-ext" } }),
    ]);
    let refused = check(
        generated(),
        vec![implementing(
            "witness.Reading",
            &["core.Observation", "core.Change"],
            &both,
        )],
    );
    assert!(
        refused
            .iter()
            .any(|l| l.starts_with(norn_checker::interfaces::codes::DISJOINT_VIOLATION)),
        "{refused:#?}"
    );
}

/// C2 joint witness: separate phenomenon/result/knowledge-frontier times admit
/// (including future forecast targets); improper intervals and null timeRoles refuse.
#[allow(
    clippy::expect_used,
    reason = "constitution witness asserts exact contract behavior"
)]
#[test]
fn c2_time_roles_stay_separate_and_allow_forecasts() {
    use norn_kernel::LogicalTime;
    use norn_kernel::constitution::{
        ConstitutionError, ObservationTimeRoles, PhenomenonInterval, PhenomenonTime,
    };
    use norn_kernel::snapshot_observe::ObservationEvent;
    let at = LogicalTime::from_millis;
    let forecast = ObservationTimeRoles::new(PhenomenonTime::Instant(at(900)), at(100), at(200));
    let span = PhenomenonInterval::new(at(10), at(20)).expect("proper interval");
    assert_eq!(
        serde_json::from_str::<ObservationTimeRoles>(
            &serde_json::to_string(&forecast).expect("encode")
        )
        .expect("decode"),
        forecast
    );
    assert_eq!((span.start(), span.end()), (at(10), at(20)));
    assert_eq!(
        PhenomenonInterval::new(at(20), at(10)),
        Err(ConstitutionError::ImproperInterval {
            start: at(20),
            end: at(10)
        })
    );
    assert!(serde_json::from_str::<PhenomenonInterval>(r#"{"start":9,"end":8}"#).is_err());
    let null_roles = r#"{"op":"observed_recreated","key":{"objectType":"t.O","key":"1"},"provenance":{"source":{"system":"S","record":"R"},"mappingVersion":"m@1","recordedAt":"2026-10-01T00:00:00Z"},"timeRoles":null}"#;
    assert!(serde_json::from_str::<ObservationEvent>(null_roles).is_err());
}

/// C3 joint witness: verified direct attribution admits; unverified Biscuit
/// delegation and malformed accountable delegator refuse.
#[allow(
    clippy::expect_used,
    reason = "constitution witness asserts exact contract behavior"
)]
#[test]
fn c3_commit_attribution_requires_verified_delegation() {
    use norn_kernel::authz::{ActorKind, Delegation, VerifiedPrincipal};
    use norn_kernel::constitution::{CommitAttribution, ConstitutionError, VerifiedDelegation};
    let principal = VerifiedPrincipal::new(
        "agent:planner",
        ActorKind::Agent,
        Some("s-1".into()),
        Vec::new(),
        std::collections::BTreeMap::new(),
    );
    let direct = VerifiedDelegation::try_from(&Delegation::Direct).expect("direct");
    let attr = CommitAttribution::verified(&principal, direct, Some("alice")).expect("admits");
    assert_eq!(
        (attr.principal(), attr.actor_kind(), attr.delegation()),
        (
            "agent:planner",
            ActorKind::Agent,
            VerifiedDelegation::Direct
        )
    );
    assert_eq!(
        VerifiedDelegation::try_from(&Delegation::Biscuit("tok".into())),
        Err(ConstitutionError::UnverifiedDelegation)
    );
    assert_eq!(
        CommitAttribution::verified(&principal, direct, Some(" alice")),
        Err(ConstitutionError::InvalidAccountableDelegator)
    );
}

/// C4 joint witness: foreign evidence bound to issuer, source version, digest
/// and acceptance frontier admits; missing issuer/version or bad digest refuse.
#[allow(
    clippy::expect_used,
    reason = "constitution witness asserts exact contract behavior"
)]
#[test]
fn c4_evidence_bound_to_issuer_version_digest_and_frontier() {
    use norn_ir::function::Digest;
    use norn_kernel::LogicalTime;
    use norn_kernel::constitution::{ConstitutionError, EvidenceRef};
    let good = Digest::from_hex(&"ab".repeat(32));
    let ev =
        EvidenceRef::new("bank", "v1", good.clone(), LogicalTime::from_millis(10)).expect("admits");
    assert_eq!((ev.issuer(), ev.source_version()), ("bank", "v1"));
    assert_eq!(
        EvidenceRef::new("", "v1", good.clone(), LogicalTime::from_millis(1)),
        Err(ConstitutionError::EmptyIssuer)
    );
    assert_eq!(
        EvidenceRef::new("bank", "", good, LogicalTime::from_millis(1)),
        Err(ConstitutionError::EmptySourceVersion)
    );
    assert!(matches!(
        EvidenceRef::new(
            "bank",
            "v1",
            Digest("bad".into()),
            LogicalTime::from_millis(1)
        ),
        Err(ConstitutionError::MalformedDigest(_))
    ));
}

#[allow(
    clippy::expect_used,
    reason = "generated-artifact fixtures panic with full context"
)]
fn frozen_corpus() -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../norn-checker/tests/corpus/ontology-v2.json");
    serde_json::from_str(&fs::read_to_string(path).expect("frozen corpus")).expect("corpus JSON")
}

#[allow(
    clippy::panic,
    clippy::indexing_slicing,
    reason = "generated-artifact fixtures panic with full context"
)]
fn corpus_errors<'a>(corpus: &'a Value, row: &str) -> Vec<&'a str> {
    corpus["verdicts"][row]
        .as_array()
        .unwrap_or_else(|| panic!("{row} is not a frozen corpus row"))
        .iter()
        .filter_map(Value::as_str)
        .filter(|line| line.starts_with("error|"))
        .collect()
}

/// A named-test witness `crate::module::test` must exist where it says (either
/// under `tests/<module>.rs` or `src/<module>.rs`).
#[allow(
    clippy::panic,
    reason = "generated-artifact fixtures panic with full context"
)]
fn assert_named_test(witness: &str) {
    let mut parts = witness.split("::");
    let (Some(krate), Some(module), Some(test), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        panic!("{witness} is not crate::module::test");
    };
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(krate);
    let test_path = crate_dir.join("tests").join(format!("{module}.rs"));
    let src_path = crate_dir.join("src").join(format!("{module}.rs"));
    let path = if test_path.exists() {
        test_path
    } else {
        src_path
    };
    let source = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{witness}: {} unreadable: {error}", path.display()));
    assert!(
        source.contains(&format!("fn {test}(")),
        "{witness} names no test"
    );
}

/// Every enforced constitution law has a joint witness that admits and refuses
/// for its stated reason; a pending law claims nothing and names what it needs.
#[allow(
    clippy::expect_used,
    reason = "generated-artifact fixtures panic with full context"
)]
#[test]
fn every_enforced_constitution_law_has_a_joint_witness() {
    let corpus = frozen_corpus();
    let ids: Vec<&str> = generator::LAWS.iter().map(|law| law.id).collect();
    assert_eq!(ids, ["C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8"]);
    for law in &generator::LAWS {
        match &law.status {
            generator::LawStatus::Enforced {
                by,
                admits,
                refuses,
            } => {
                assert!(!by.is_empty(), "{}: enforced by nothing", law.id);
                if admits.contains("::") {
                    assert_named_test(admits);
                } else {
                    let errors = corpus_errors(&corpus, admits);
                    assert!(
                        errors.is_empty(),
                        "{}: {admits} must admit: {errors:#?}",
                        law.id
                    );
                }
                assert!(!refuses.is_empty(), "{}: no refusing witness", law.id);
                for row in *refuses {
                    if row.contains("::") {
                        assert_named_test(row);
                        continue;
                    }
                    let errors = corpus_errors(&corpus, row);
                    assert!(
                        errors
                            .iter()
                            .any(|line| by.iter().any(|code| line.contains(&format!("|{code}|")))),
                        "{}: {row} must be refused by one of {by:?}: {errors:#?}",
                        law.id
                    );
                }
            }
            generator::LawStatus::Pending { needs } => {
                assert!(!needs.is_empty(), "{}: pending without a reason", law.id);
            }
        }
    }
    for concept in &generator::PENDING {
        for law in concept.laws {
            let status = &generator::LAWS
                .iter()
                .find(|candidate| candidate.id == *law)
                .expect("pending concept names a law")
                .status;
            assert!(
                matches!(status, generator::LawStatus::Pending { .. }),
                "{law} depends on pending {} and cannot be enforced",
                concept.name
            );
        }
    }
}
