//! L1-CONSTITUTION-1: committed constitution artifacts match `registry/core/src/constitution.rs`.
//! Regenerate with `NORN_CORE_UPDATE_GOLDENS=1`.

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test-only constitution generator checks exact digests"
)]
#[path = "../../../registry/core/src/constitution.rs"]
mod generator;

use crate::hegel_support::{assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::function::Digest;
use norn_ir::{ArtifactEnvelope, PropertyTypeName, RuntimeValue};
use norn_kernel::authz::{ActorKind, Delegation, VerifiedPrincipal};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::constitution::{
    CommitAttribution, ConstitutionError, EvidenceRef, ObservationTimeRoles, PhenomenonInterval,
    PhenomenonTime, VerifiedDelegation,
};
use norn_kernel::snapshot_observe::ObservationEvent;
use norn_kernel::{
    CellCommit, CellHost, Command, CommitError, FactKey, FactMutation, FactVersion, FactWrite,
    LogicalTime,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};

const MARKINGS_JSON: &str = r#"{"irVersion":"0.1","artifactId":"constitution.markings.entity","kind":"entity","namespace":"constitution","name":"Constitution markings","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.financial","label":"Financial PII","severity":"high","category":"pii.financial","mask":{"kind":"redacted"}},{"id":"pii.personal","label":"Personal PII","severity":"high","category":"pii.personal","mask":{"kind":"redacted"}},{"id":"pii.health","label":"Health PII","severity":"high","category":"pii.health","mask":{"kind":"redacted"}},{"id":"confidential.finance","label":"Confidential finance","severity":"high","category":"confidential.finance","mask":{"kind":"redacted"}}]}}"#;
const BYPASS_DUALITY_JSON: &str = r#"{"irVersion":"0.1","artifactId":"witness.bypass_duality.law","kind":"law","namespace":"witness","name":"Bypass duality","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"lawVersion":"0.1","id":"witness.bypass_duality","owner":"witness","severity":"error","rationale":"attempt to except pinned REA duality law","provenance":{"source":"authoring_sdk","sourcePath":"witness.ts"},"subject":"core.DualityExchange","scope":{"root":{"kind":"entity","id":"core.DualityExchange"},"objectTypes":["core.DualityExchange"]},"modality":{"kind":"always"},"response":{"kind":"predicate","expression":"true"},"exceptions":[{"id":"witness.skip_duality","overrides":"core.DualityExchange.duality_transfers","condition":"true","rationale":"defeat attempt","source":{"artifactId":"witness.bypass_duality.law","pointer":"/payload/exceptions/0"}}]}}"#;
const BAD_SITE_JSON: &str = r#"{"irVersion":"0.1","artifactId":"witness.bad_site.action","kind":"action","namespace":"witness","name":"Create invalid site","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"actionId":"witness.bad_site","title":"Create invalid site","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"site_code":{"type":"string"},"display_name":{"type":"string"},"latitude":{"type":"number"},"longitude":{"type":"number"},"accuracy_m":{"type":"number"}},"required":["site_code","display_name"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"site_code":{"type":"string"}},"required":["site_code"]},"writes":[{"entityKind":"location.Site","change":"created"}],"derive":[{"field":"latitude","expression":"95","inputRequired":false},{"field":"longitude","expression":"31","inputRequired":false},{"field":"accuracy_m","expression":"5","inputRequired":false}],"effectProgram":{"kind":"upsert_input_object","objectKind":"location.Site","entityArtifactId":"location.Site.entity","entityArtifactVersion":"0.1.0","objectIdField":"site_code","writeMode":{"kind":"create_only"}}}}"#;
const MEMBERSHIP_TMPL: &str = r#"{"irVersion":"0.1","artifactId":"witness.membership.record.action","kind":"action","namespace":"witness","name":"Record membership","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},"payload":{"actionId":"witness.membership.record","title":"Record membership","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"role":{"type":"string"},"valid_from":{"type":"string"},"valid_to":{"type":"string"}},"required":["id","role"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"writes":[{"entityKind":"org.Membership","change":"created"},{"entityKind":"org.Membership","change":"modified"}],"derive":[],"effectProgram":{"kind":"upsert_input_object","objectKind":"org.Membership","entityArtifactId":"org.Membership.entity","entityArtifactVersion":"0.1.0","objectIdField":"id"}}}"#;
const OBS_PROPS_JSON: &str = r#"[{"id":"observation_id","type":{"kind":"text"}},{"id":"source_system","type":{"kind":"text"}},{"id":"source_record","type":{"kind":"text"}},{"id":"phenomenon_time","type":{"kind":"json-ext"},"constraints":{"nullable":true}},{"id":"result_time","type":{"kind":"integer"},"constraints":{"nullable":true}},{"id":"knowledge_frontier","type":{"kind":"integer"},"constraints":{"nullable":true}}]"#;
const CHANGE_PROPS_JSON: &str = r#"[{"id":"key","type":{"kind":"json-ext"}},{"id":"expected","type":{"kind":"integer"}},{"id":"mutation","type":{"kind":"json-ext"}}]"#;
const NULL_ROLES_JSON: &str = r#"{"op":"observed_recreated","key":{"objectType":"t.O","key":"1"},"provenance":{"source":{"system":"S","record":"R"},"mappingVersion":"m@1","recordedAt":"2026-10-01T00:00:00Z"},"timeRoles":null}"#;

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
fn parse(raw: &str) -> Value {
    ok(serde_json::from_str(raw))
}
fn decode(values: Vec<Value>) -> Vec<ArtifactEnvelope> {
    values
        .into_iter()
        .map(|v| ok(serde_json::from_value(v)))
        .collect()
}
fn check(offset: usize, mut base: Vec<Value>, mut candidates: Vec<Value>) -> Vec<String> {
    for defs in [&mut base, &mut candidates] {
        if let Some(by) = offset.checked_rem(defs.len()) {
            defs.rotate_left(by);
        }
    }

    let registry = BTreeSet::<PropertyTypeName>::new();
    let base = decode(base);
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant: None,
    };
    check_artifact_set(&decode(candidates), &ctx)
        .into_iter()
        .filter(norn_checker::Diagnostic::is_error)
        .map(|d| format!("{}|{}", d.code.as_str(), d.artifact_id.unwrap_or_default()))
        .collect()
}
fn generated() -> Vec<Value> {
    generator::artifacts().into_iter().map(|(_, v)| v).collect()
}

#[test]
fn committed_constitution_artifacts_are_exactly_the_generated_ones() {
    let oracle = generator::artifacts();
    norn_testkit::finite::check_property(oracle, |(file, value)| {
        let path = core_dir().join(file);
        if std::env::var_os("NORN_CORE_UPDATE_GOLDENS").is_some() {
            let cur: Option<Value> = fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            if cur.as_ref() != Some(&value) {
                let text = serde_json::to_string_pretty(&value).expect("serializes");
                fs::write(&path, format!("{text}\n")).expect("regenerate");
            }
        }
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} committed: {e}"));
        let committed: Value = serde_json::from_str(&text).expect("committed JSON");
        assert_eq!(
            committed, value,
            "{file} drifted; regenerate with NORN_CORE_UPDATE_GOLDENS=1"
        );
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
    if std::env::var_os("NORN_CORE_UPDATE_GOLDENS").is_some() {
        ok(fs::write(
            &path,
            format!("{}\n", ok(serde_json::to_string_pretty(value))),
        ));
    }
    let committed: Value = ok(serde_json::from_str(&ok(fs::read_to_string(&path))));
    assert_eq!(
        &committed,
        value,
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

fn load_dir_values(dir: &Path) -> Vec<Value> {
    dir_json_paths(dir, "")
        .iter()
        .map(|p| ok(serde_json::from_str(&ok(fs::read_to_string(p)))))
        .collect()
}
fn privacy_base() -> Vec<Value> {
    let mut base = load_dir_values(&privacy_dir());
    base.push(parse(MARKINGS_JSON));
    base
}
fn core_base() -> Vec<Value> {
    let mut base = privacy_base();
    base.extend(load_dir_values(&core_dir()));
    base
}
fn rea_base() -> Vec<Value> {
    let mut base = core_base();
    base.extend(load_dir_values(&pack_dir("rea")));
    base
}

#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "test fixture")]
fn witness_copy(values: &[Value], artifact_id: &str, edit: impl FnOnce(&mut Value)) -> Value {
    let mut copy = values
        .iter()
        .find(|value| value["artifactId"] == artifact_id)
        .expect("pack artifact")
        .clone();
    copy["artifactId"] = json!(format!("witness.{artifact_id}"));
    copy["namespace"] = json!("witness");
    let act_id = copy["payload"]["actionId"].as_str().unwrap_or_default();
    copy["payload"]["actionId"] = json!(format!("witness.{act_id}"));
    edit(&mut copy);
    copy
}
fn refused_as_violation(errors: &[String]) -> bool {
    let code = norn_checker::core_preservation::codes::PRESERVATION_VIOLATED;
    errors.iter().any(|line| line.starts_with(code))
}

fn implementing(name: &str, interfaces: &[&str], properties: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
        "namespace": "witness", "name": name, "version": "0.1.0", "lifecycle": "active",
        "scope": {}, "dependencies": [],
        "provenance": {"source": "system", "sourcePath": "crates/norn-cell/tests/constitution.rs"},
        "payload": {"entityVersion": "2.0", "objectType": {
            "name": name, "role": "happening", "implements": interfaces,
            "identity": [{"name": "primary", "properties": ["observation_id"]}],
            "properties": properties
        }}
    })
}

#[test]
fn c7_supersede_never_erase() {
    assert_hegel(5, |tc| {
        let record = draw(&tc, "rec-[a-z]{1,20}");
        let mut cell =
            MemoryCell::<String, JsonObject, JsonObject>::new(|c: &Command<JsonObject>| {
                c.payload.clone()
            });
        let key = FactKey::new("witness.Record", record.as_str());
        let put = |expected: FactVersion, rev: &str| {
            let values =
                JsonObject::from([("rev".to_owned(), RuntimeValue::String(rev.to_owned()))]);
            CellCommit {
                writes: vec![FactWrite {
                    key: key.clone(),
                    expected,
                    mutation: FactMutation::Put { values },
                }],
                ..CellCommit::empty()
            }
        };
        let v1 = cell
            .commit(put(FactVersion::ABSENT, "v1"))
            .expect("v1")
            .written[0]
            .version;
        let v2 = cell.commit(put(v1, "v2")).expect("v2").written[0].version;
        assert!(v2 > v1, "superseding correction must advance version");
        assert!(matches!(
            cell.commit(put(v1, "overwrite-v1")),
            Err(CommitError::Conflict { .. })
        ));
        let del = CellCommit {
            writes: vec![FactWrite {
                key: key.clone(),
                expected: v2,
                mutation: FactMutation::Delete,
            }],
            ..CellCommit::empty()
        };
        let v3 = cell.commit(del).expect("delete tombstone").written[0].version;
        assert!(v3 > v2, "tombstone must advance version");
        assert!(matches!(
            cell.commit(put(FactVersion::ABSENT, "erased")),
            Err(CommitError::IdentityReuse | CommitError::Conflict { .. })
        ));
        assert!(matches!(
            cell.commit(put(v3, "reused")),
            Err(CommitError::IdentityReuse)
        ));
    });
}

#[test]
fn c2_time_roles_stay_separate_and_allow_forecasts() {
    assert_hegel(5, |tc| {
        let end = draw(&tc, 11u64..100);
        let at = LogicalTime::from_millis;
        let forecast =
            ObservationTimeRoles::new(PhenomenonTime::Instant(at(900)), at(100), at(200));
        let span = PhenomenonInterval::new(at(10), at(end)).expect("proper interval");
        let rt: ObservationTimeRoles =
            serde_json::from_str(&serde_json::to_string(&forecast).expect("enc")).expect("dec");
        assert_eq!(rt, forecast);
        assert_eq!((span.start(), span.end()), (at(10), at(end)));
        assert_eq!(
            PhenomenonInterval::new(at(end), at(10)),
            Err(ConstitutionError::ImproperInterval {
                start: at(end),
                end: at(10)
            })
        );
        assert!(serde_json::from_str::<PhenomenonInterval>(r#"{"start":9,"end":8}"#).is_err());
        assert!(serde_json::from_str::<ObservationEvent>(NULL_ROLES_JSON).is_err());
    });
}

#[test]
fn c3_commit_attribution_requires_verified_delegation() {
    assert_hegel(5, |tc| {
        let actor = draw(&tc, "agent:[a-z]{1,16}");
        let principal = VerifiedPrincipal::new(
            actor.as_str(),
            ActorKind::Agent,
            Some("s-1".into()),
            Vec::new(),
            BTreeMap::new(),
        );
        let direct = VerifiedDelegation::try_from(&Delegation::Direct).expect("direct");
        let attr = CommitAttribution::verified(&principal, direct, Some("alice")).expect("admits");
        assert_eq!(
            (attr.principal(), attr.actor_kind(), attr.delegation()),
            (actor.as_str(), ActorKind::Agent, VerifiedDelegation::Direct)
        );
        assert_eq!(
            VerifiedDelegation::try_from(&Delegation::Biscuit("tok".into())),
            Err(ConstitutionError::UnverifiedDelegation)
        );
        assert_eq!(
            CommitAttribution::verified(&principal, direct, Some(" alice")),
            Err(ConstitutionError::InvalidAccountableDelegator)
        );
    });
}

#[test]
fn c4_evidence_bound_to_issuer_version_digest_and_frontier() {
    assert_hegel(5, |tc| {
        let issuer = draw(&tc, "[a-z]{1,16}");
        let good = Digest::from_hex(&"ab".repeat(32));
        let (t1, t10) = (LogicalTime::from_millis(1), LogicalTime::from_millis(10));
        let ev = EvidenceRef::new(issuer.as_str(), "v1", good.clone(), t10).expect("ok");
        assert_eq!((ev.issuer(), ev.source_version()), (issuer.as_str(), "v1"));
        assert_eq!(
            EvidenceRef::new("", "v1", good.clone(), t1),
            Err(ConstitutionError::EmptyIssuer)
        );
        assert_eq!(
            EvidenceRef::new(issuer.as_str(), "", good, t1),
            Err(ConstitutionError::EmptySourceVersion)
        );
        assert!(matches!(
            EvidenceRef::new(issuer.as_str(), "v1", Digest("bad".into()), t1),
            Err(ConstitutionError::MalformedDigest(_))
        ));
    });
}

#[test]
fn registry_core_admits_standalone_with_zero_errors() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let errors = check(offset, privacy_base(), load_dir_values(&core_dir()));
        assert_eq!(
            errors,
            Vec::<String>::new(),
            "registry/core errors: {errors:#?}"
        );
    });
}

#[test]
fn rea_profile_admits_over_core_and_exports_constitutional_laws() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let rea = load_dir_values(&pack_dir("rea"));
        let errors = check(offset, core_base(), rea.clone());
        assert_eq!(
            errors,
            Vec::<String>::new(),
            "L2 REA profile errors: {errors:#?}"
        );
        let pin = rea
            .iter()
            .find(|v| v["artifactId"] == "rea.profile")
            .expect("rea.profile");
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
    });
}

#[test]
fn rea_profile_enforces_duality_participation_and_conversion() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let base = rea_base();
        let req_link = |id: &str, target: &str| {
            let card = json!({"to": "one", "from": "many", "required": true});
            json!({"id": id, "target": target, "cardinality": card})
        };
        let entity = |name: &str, iface: &str, links: Vec<Value>| {
            json!({
                "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
                "namespace": "witness", "name": name, "version": "0.1.0", "lifecycle": "active",
                "scope": {}, "dependencies": [], "provenance": {"source": "system"},
                "payload": {"entityVersion": "2.0", "objectType": {
                    "name": name, "role": "happening", "implements": [iface],
                    "identity": [{"name": "primary", "properties": ["id"]}],
                    "properties": [{"id": "id", "type": {"kind": "text"}}], "links": links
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
            check(offset, base.clone(), vec![exchange, conversion]),
            Vec::<String>::new()
        );
        let refused = check(offset, base, vec![parse(BYPASS_DUALITY_JSON)]);
        let defeat = norn_checker::core_preservation::codes::CONSTITUTIONAL_DEFEAT;
        assert!(
            refused.iter().any(|l| l.starts_with(defeat)),
            "{refused:#?}"
        );
    });
}

#[test]
fn place_profile_admits_over_core_and_enforces_wgs84_bounds() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let mut base = core_base();
        let place = load_dir_values(&pack_dir("place"));
        assert_eq!(
            check(offset, base.clone(), place.clone()),
            Vec::<String>::new()
        );
        base.extend(place);
        assert!(refused_as_violation(&check(
            offset,
            base,
            vec![parse(BAD_SITE_JSON)]
        )));
    });
}

#[test]
fn lineage_profile_admits_over_core_and_enforces_quality_findings() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let mut base = rea_base();
        let mut data = load_dir_values(&pack_dir("data"));
        data.extend(load_dir_values(&profile_dir("lineage")));
        let errors = check(offset, base.clone(), data.clone());
        assert_eq!(
            errors,
            Vec::<String>::new(),
            "L2 Lineage errors: {errors:#?}"
        );
        base.extend(data.iter().cloned());
        let holds = witness_copy(&data, "data.quality_case.open.action", |_| {});
        assert_eq!(
            check(offset, base.clone(), vec![holds]),
            Vec::<String>::new()
        );
        let breaks = witness_copy(&data, "data.quality_case.open.action", |action| {
            let payload = &mut action["payload"];
            if let Some(props) = payload["inputSchema"]["properties"].as_object_mut() {
                props.remove("offending_path");
            }
            if let Some(req) = payload["inputSchema"]["required"].as_array_mut() {
                req.retain(|field| field != "offending_path");
            }
            payload["derive"] =
                parse(r#"[{"field":"offending_path","expression":"''","inputRequired":false}]"#);
        });
        let refused = check(offset, base, vec![breaks]);
        assert!(refused_as_violation(&refused), "{refused:#?}");
    });
}

#[test]
fn roles_profile_admits_over_core_and_enforces_membership_dates() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let mut base = rea_base();
        let mut org = load_dir_values(&pack_dir("org"));
        org.extend(load_dir_values(&profile_dir("roles")));
        assert_eq!(
            check(offset, base.clone(), org.clone()),
            Vec::<String>::new()
        );
        base.extend(org);
        let membership = |from: &str, to: &str| {
            let mut doc = parse(MEMBERSHIP_TMPL);
            doc["payload"]["derive"] = json!([
                {"field": "valid_from", "expression": from, "inputRequired": false},
                {"field": "valid_to", "expression": to, "inputRequired": false}
            ]);
            doc
        };
        let ordered = membership("'2026-01-01'", "'2026-12-31'");
        assert_eq!(
            check(offset, base.clone(), vec![ordered]),
            Vec::<String>::new()
        );
        let reversed = membership("'2026-12-31'", "'2026-01-01'");
        assert!(refused_as_violation(&check(offset, base, vec![reversed])));
    });
}

#[test]
fn constitution_concepts_admit_on_their_own() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        assert_eq!(check(offset, Vec::new(), generated()), Vec::<String>::new());
    });
}

#[test]
fn c1_observation_is_never_a_change() {
    assert_hegel(5, |tc| {
        let offset = draw(&tc, 0usize..1000);
        let props = parse(OBS_PROPS_JSON);
        let ok_ent = implementing("witness.Reading", &["core.Observation"], &props);
        assert_eq!(
            check(offset, generated(), vec![ok_ent]),
            Vec::<String>::new()
        );
        let mut both = props;
        let extra = parse(CHANGE_PROPS_JSON).as_array().expect("extra").clone();
        both.as_array_mut().expect("properties").extend(extra);
        let bad = implementing(
            "witness.Reading",
            &["core.Observation", "core.Change"],
            &both,
        );
        let refused = check(offset, generated(), vec![bad]);
        let code = norn_checker::interfaces::codes::DISJOINT_VIOLATION;
        assert!(refused.iter().any(|l| l.starts_with(code)), "{refused:#?}");
    });
}
