//! Bounded lifecycle input snapshots; no backend verdict is simulated.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded source fixtures"
)]
use super::lifecycle::finite::{Batch, Bounds};
use super::lifecycle_tests::{authority, jewelry, units as core_units};
use super::*;
use crate::lifecycle_soundness::codes::{FACT_REFUSED, LAW_BLOCKED_EXIT};

fn source(entity_root: bool) -> DefinitionSource {
    definition_source(&declarations(entity_root))
}
fn declarations(entity_root: bool) -> Value {
    let mut declarations = jewelry(entity_root);
    if entity_root {
        let path = "tests/lifecycle_finite";
        for artifact in declarations.as_array_mut().expect("artifacts") {
            artifact["provenance"]["sourcePath"] = json!(path);
        }
        declarations[1]["payload"]["provenance"]["sourcePath"] = json!(path);
    }
    declarations
}
fn definition_source(declarations: &Value) -> DefinitionSource {
    exact_source(declarations, &[core_units()])
}
fn exact_source(artifacts: &Value, base: &[Value]) -> DefinitionSource {
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).expect("UTF8");
    DefinitionSource::parse(
        &text(norn_canonical::canonical_json_exact_of(artifacts).expect("artifacts")),
        &text(norn_canonical::canonical_json_exact_of(base).expect("base")),
    )
    .expect("exact source")
}
fn bounds() -> Bounds {
    Bounds {
        object_type: "demo.Melt".into(),
        property: "status".into(),
        seed: 0,
        frozen: BTreeMap::from([
            ("id".into(), vec!["\"synthetic\"".into()]),
            ("input_fine_g".into(), vec!["2".into()]),
            ("output_fine_g".into(), vec!["1".into()]),
            ("loss_fine_g".into(), vec!["0".into(), "1".into()]),
        ]),
    }
}
fn with_domain(field: &str, values: Vec<String>) -> Bounds {
    let mut profile = bounds();
    profile.frozen.insert(field.into(), values);
    profile
}
fn batch(source: &DefinitionSource, bounds: &Bounds) -> Batch {
    authority(source)
        .lifecycle_inputs(source, &BTreeSet::new(), bounds)
        .expect("fresh challenge")
}
#[test]
fn lifecycle_inputs_are_exact_complete_and_source_bound() {
    let prepared = batch(&source(true), &bounds());
    let snapshot = prepared.snapshot.expect("separate supported declaration");
    assert_eq!(snapshot.nodes.len(), 10);
    assert_eq!(snapshot.machine.states.len(), 5);
    assert_eq!(snapshot.laws.len(), 1);
    assert!(
        matches!(&snapshot.fields["input_fine_g"],norn_ir::PropertyType::Decimal{scale,unit:Some(unit),..} if scale.0==3 && unit.code=="g")
    );
    for state in &snapshot.machine.states {
        let value = norn_ir::RuntimeValue::String(state.clone());
        let rows = snapshot.nodes.iter().filter(|row| row["status"] == value);
        assert_eq!(rows.count(), 2);
    }
    let repeated = batch(&source(true), &bounds());
    assert_eq!(prepared.challenge.sha256(), repeated.challenge.sha256());
    assert_eq!(prepared.bounds_json, repeated.bounds_json);
    let profile: Value = serde_json::from_str(&prepared.bounds_json).expect("pinned profile");
    assert_eq!(
        prepared.bounds_json.as_bytes(),
        norn_canonical::canonical_json_exact_of(&profile).expect("canonical profile")
    );
}
#[test]
fn lifecycle_input_refusals_never_clip_the_domain() {
    let app = batch(&source(false), &bounds())
        .snapshot
        .expect_err("App root");
    assert!(app.contains("UnsupportedUntilB2"));
    let source = source(true);
    let refused = |profile: &Bounds| batch(&source, profile).snapshot.expect_err("no clipping");
    for (field, values, reason) in [
        ("id", None, "missing explicit"),
        ("status", Some(vec![r#""posted""#.into()]), "extra frozen"),
    ] {
        let mut profile = bounds();
        if let Some(domain) = values {
            profile.frozen.insert(field.into(), domain);
        } else {
            profile.frozen.remove(field);
        }
        assert!(refused(&profile).contains(reason), "{field}");
    }
    let off_scale = with_domain("loss_fine_g", vec!["0.0001".into()]);
    assert!(batch(&source, &off_scale).snapshot.is_err());
    let oversized = with_domain("id", vec![r#""synthetic""#.into(); 600]);
    let limit = "empty or excessive frozen context domain (4096 nodes)";
    assert_eq!(refused(&oversized), limit);
    let mut wide = with_domain("id", vec![quoted_id(4096)]);
    wide.frozen.insert("input_fine_g".into(), numbers(128));
    assert!(refused(&wide).contains("budget"));
    let mut selector = bounds();
    selector.object_type = "x".repeat(10_001);
    let authority = authority(&source);
    let result = authority.lifecycle_inputs(&source, &BTreeSet::new(), &selector);
    assert_eq!(
        result.expect_err("oversized selector"),
        ChallengeError::Limit
    );
}

fn quoted_id(len: usize) -> String {
    format!(r#""{}""#, "x".repeat(len))
}

fn numbers(count: u32) -> Vec<String> {
    (0..count).map(|i| i.to_string()).collect()
}

fn cap_source(empty_enum: bool) -> DefinitionSource {
    let mut declarations = declarations(false);
    declarations.as_array_mut().expect("artifacts").truncate(1);
    declarations[0]["provenance"]["sourcePath"] = json!("tests/lifecycle_finite_caps");
    let object = &mut declarations[0]["payload"]["objectType"];
    let status = object["properties"]
        .as_array_mut()
        .expect("properties")
        .iter_mut()
        .find(|p| p["id"] == "status")
        .expect("status");
    status["type"]["values"] = if empty_enum {
        json!([])
    } else {
        json!([{"value":"only"}])
    };
    status["default"] = json!("only");
    object["lifecycles"] =
        json!([{"property":"status","initial":["only"],"terminal":["only"],"transitions":[]}]);
    definition_source(&declarations)
}
fn cap_bounds(inputs: u32, outputs: u32) -> Bounds {
    let mut profile = bounds();
    let frozen = &mut profile.frozen;
    frozen.insert("input_fine_g".into(), numbers(inputs));
    frozen.insert("output_fine_g".into(), numbers(outputs));
    frozen.insert("loss_fine_g".into(), numbers(1));
    profile
}
#[test]
fn lifecycle_inputs_accept_exactly_4096_nodes() {
    let snapshot = batch(&cap_source(false), &cap_bounds(64, 64))
        .snapshot
        .expect("64 by 64 by one state");
    assert_eq!(snapshot.nodes.len(), 4096);
    let unique: BTreeSet<_> = snapshot
        .nodes
        .iter()
        .map(|row| norn_canonical::serialize_json_verbatim(row).expect("row"))
        .collect();
    assert_eq!(unique.len(), 4096);
}
#[test]
fn lifecycle_inputs_reject_an_empty_enum_at_admission() {
    let source = cap_source(true);
    let registry = BTreeSet::new();
    let context = crate::EntityArtifactSetContext {
        registry: &registry,
        base: &source.base,
        tenant: None,
    };
    let diagnostics = crate::check_artifact_set(&source.artifacts, &context);
    let empty = crate::property_types::codes::EMPTY_ENUM;
    assert!(diagnostics.iter().any(|d| d.code.as_str() == empty));
    let result = ApprovedContract::approve(
        &source,
        &registry,
        json!({"expr":"norn-zen/6"}),
        json!({"store":"empty"}),
        json!({"level":"bounded"}),
    );
    assert_eq!(result.expect_err("empty enum"), ChallengeError::NotAdmitted);
}

#[test]
fn lifecycle_graph_preserves_unknown_reasons_and_refuses_duplicate_rows() {
    let unsupported = explore(&source(false), &bounds())
        .graph
        .expect_err("App root");
    assert!(unsupported.contains("UnsupportedUntilB2"));
    let profile = with_domain("id", vec![r#""synthetic""#.into(); 2]);
    let duplicate = explore(&source(true), &profile)
        .graph
        .expect_err("duplicate");
    assert_eq!(duplicate, "duplicate finite scalar valuations");
}

fn explore(source: &DefinitionSource, bounds: &Bounds) -> super::lifecycle::graph::Batch {
    authority(source)
        .lifecycle_graph(source, &BTreeSet::new(), bounds)
        .expect("fresh source")
}
/// One valuation per state keeps transition costs independent of row multiplicity.
fn single_row_batch(declarations: &Value) -> super::lifecycle::graph::Batch {
    let source = definition_source(declarations);
    let mut profile = with_domain("loss_fine_g", vec!["1".into()]);
    profile.frozen.insert("id".into(), vec![quoted_id(9_000)]);
    explore(&source, &profile)
}
/// Each length comparison fits Core admission. Together they exceed one decision.
fn guard_chain(blocked: bool) -> Value {
    let rules: Value =
        serde_json::from_str(include_str!("../../../../fixtures/law-ir/name-scan.json"))
            .expect("scan rules");
    let mut guard = rules["length"]["program"].clone();
    let read = &mut guard["body"]["lets"][0];
    read["op"]["path"]["property"] = json!("id");
    let mut guards = Vec::new();
    for bytes in 524_288..524_413 {
        guard["body"]["lets"][0]["ty"]["maxBytes"] = json!(bytes);
        guards.push(guard.clone());
    }
    if blocked {
        guards.insert(0, rules["reject"]["program"].clone());
    }
    json!(guards)
}
#[test]
fn a_guard_beyond_the_native_budget_makes_the_graph_unknown() {
    let mut declarations = declarations(true);
    assert!(single_row_batch(&declarations).graph.is_ok());
    declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][0]["guards"] =
        guard_chain(false);
    let reason = single_row_batch(&declarations)
        .graph
        .expect_err("aggregate work includes admission");
    assert!(reason.contains("graph work budget exhausted"), "{reason}");
    let profile = with_domain("loss_fine_g", vec!["1".into()]);
    let inputs = batch(&definition_source(&declarations), &profile)
        .snapshot
        .expect("typed guards");
    let mut work = 4_000_000;
    let reason = super::lifecycle::graph::build_within(inputs, &profile.property, &mut work)
        .expect_err("isolated native budget");
    assert_eq!(reason, "transition measure: native guard budget exhausted");
}
#[test]
fn a_false_guard_stops_later_guards_like_native() {
    let mut declarations = declarations(true);
    declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][0]["guards"] =
        json!(["false", "1"]);
    let blocked = definition_source(&declarations);
    assert!(matches!(
        ApprovedContract::approve(&blocked, &BTreeSet::new(), json!({}), json!({}), json!({})),
        Err(ChallengeError::NotAdmitted)
    ));
    declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][0]["guards"] =
        guard_chain(true);
    let graph = single_row_batch(&declarations)
        .graph
        .expect("native refuses GuardFalse first");
    assert!(graph.edges.iter().all(|edge| edge.transition != "measure"));
}
/// LIFE-SOUND-4: with no recorded loss, conservation refuses `post` from every approved row,
/// so approval is a planted dead end whose minimal blocking core is the conservation law.
#[test]
fn a_law_blocked_exit_names_its_smallest_blocking_law_set() {
    let source = source(true);
    let graph = explore(&source, &bounds()).graph.expect("bounded graph");
    let findings = graph.soundness().expect("rows carry states");
    assert_eq!(findings.len(), 1, "{findings:?}");
    let finding = &findings[0];
    assert_eq!(finding.code, LAW_BLOCKED_EXIT);
    assert_eq!(finding.state, "approved");
    assert_eq!(finding.run, ["measure", "approve"]);
    let (transition, laws) = finding.blocked.as_ref().expect("a core");
    assert_eq!(transition, "post");
    assert_eq!(laws.len(), 1);
    assert!(laws[0].contains("fine_mass_conservation"), "{laws:?}");
    assert_eq!(
        graph.inputs.nodes[finding.row]["loss_fine_g"],
        norn_ir::RuntimeValue::from_json_text("0").expect("exact")
    );
    let profile = with_domain("loss_fine_g", vec!["1".into()]);
    let sound = explore(&source, &profile).graph.expect("bounded graph");
    assert_eq!(sound.soundness().expect("states"), Vec::new());
}

/// A fact transition a governing law refuses is reported, not silently dropped.
#[test]
fn a_law_refusing_a_fact_is_reported() {
    let mut declarations = declarations(true);
    declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][3]["mode"] =
        json!("fact");
    let source = definition_source(&declarations);
    let graph = explore(&source, &bounds()).graph.expect("bounded graph");
    let codes: Vec<_> = graph
        .soundness()
        .expect("states")
        .into_iter()
        .map(|finding| finding.code)
        .collect();
    assert_eq!(codes, [LAW_BLOCKED_EXIT, FACT_REFUSED]);
}

fn core_commitment_base() -> Vec<Value> {
    [
        include_str!("../../../../registry/privacy/artifacts/privacy.markings.entity.json"),
        include_str!("../../../../registry/core/artifacts/core.value_types.entity.json"),
        include_str!("../../../../registry/core/artifacts/std.value_types.entity.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Agent.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Resource.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.EconomicEvent.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Commitment.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Hold.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.LedgerEffect.interface.json"),
        include_str!("../../../../registry/packs/rea/artifacts/core.Claim.interface.json"),
    ]
    .into_iter()
    .map(|raw| serde_json::from_str(raw).expect("core artifact"))
    .collect()
}

fn core_commitment_source(base: &[Value], extra_invariants: &Value) -> DefinitionSource {
    let entity = |name: &str, role: &str, interface: &str, mut object: Value| {
        object["name"] = json!(format!("test.{name}"));
        object["role"] = json!(role);
        object["implements"] = json!([interface]);
        json!({
            "irVersion":"0.1", "kind":"entity", "version":"0.1.0", "lifecycle":"active",
            "artifactId":format!("test.{name}.entity"), "namespace":"test", "name":name,
            "scope":{}, "dependencies":[],
            "provenance":{"source":"system","sourcePath":"tests/core_commitment_life"},
            "payload":{"entityVersion":"2.0","objectType":object}
        })
    };
    let enumeration = |states: &[&str]| {
        let values: Vec<_> = states.iter().map(|state| json!({"value": state})).collect();
        json!({"kind":"enum","values":values})
    };
    let party = entity(
        "Party",
        "thing",
        "core.Agent",
        json!({
            "properties":[
                {"id":"display_name","type":{"kind":"ref","name":"core.display_name"}},
                {"id":"kind","type":enumeration(&["person","organization","system"])}
            ]
        }),
    );
    let terminal = ["fulfilled", "cancelled", "breached"];
    let mut states = vec!["requested", "promised"];
    states.extend(terminal);
    let status = enumeration(&states);
    let commitment = entity(
        "OrderCommitment",
        "happening",
        "core.Commitment",
        json!({
            "properties":[
                {"id":"status","type":status,"default":"requested"},
                {"id":"due_at","type":{"kind":"ref","name":"iso8601.timestamp"}},
                {"id":"quantity","type":{"kind":"ref","name":"core.quantity"}},
                {"id":"unit","type":{"kind":"ref","name":"ucum.unit_code"},"constraints":{"nullable":true}},
                {"id":"currency","type":{"kind":"ref","name":"core.code"},"constraints":{"nullable":true}}
            ],
            "links":[
                {"id":"provider","target":"test.Party","cardinality":{"to":"one","from":"many","required":true}},
                {"id":"receiver","target":"test.Party","cardinality":{"to":"one","from":"many","required":true}},
                {"id":"resource","target":"core.Resource","cardinality":{"to":"one","from":"many"}}
            ],
            "invariants":extra_invariants,
            "lifecycles":[{
                "property":"status","initial":["requested"],"terminal":terminal,"immutable":terminal,
                "endings":[
                    {"state":"fulfilled","outcome":"completed"},
                    {"state":"cancelled","outcome":"cancelled"},
                    {"state":"breached","outcome":"breached_visible"}
                ],
                "transitions":[
                    {"id":"promise","from":["requested"],"to":"promised"},
                    {"id":"fulfil","from":["promised"],"to":"fulfilled"},
                    {"id":"cancel","from":["requested","promised"],"to":"cancelled"},
                    {"id":"breach","from":["requested","promised"],"to":"breached"}
                ]
            }]
        }),
    );
    exact_source(&json!([party, commitment]), base)
}

/// PROOF-LIFECYCLE-2/3 + LIFE-SOUND-4 on a real `core.Commitment` implementer
/// with inherited integrity invariants (`positive_quantity`, `single_measure`)
/// and nullable `unit`/`currency` fields.
#[test]
fn core_commitment_with_invariants_and_nullable_measures_runs_life_sound_4() {
    let base = core_commitment_base();
    let build = |source: &DefinitionSource, unit: &str| {
        let profile = Bounds {
            object_type: "test.OrderCommitment".into(),
            property: "status".into(),
            seed: 0,
            frozen: BTreeMap::from([
                ("due_at".into(), vec![r#""2026-12-01T00:00:00Z""#.into()]),
                ("quantity".into(), vec!["5".into()]),
                ("unit".into(), vec![unit.into()]),
                ("currency".into(), vec!["null".into()]),
            ]),
        };
        explore(source, &profile).graph.expect("commitment graph")
    };
    let sound_source = core_commitment_source(&base, &json!([]));
    let graph = build(&sound_source, r#""each""#);
    assert_eq!(graph.inputs.invariants.len(), 2);
    assert_eq!(graph.initial.len(), 1);
    assert_eq!(graph.soundness().expect("states"), Vec::new());

    let bad_measure = build(&sound_source, "null");
    assert!(
        bad_measure.initial.is_empty(),
        "inherited single_measure invariant must exclude unlawful initial rows"
    );

    let blocked_source = core_commitment_source(
        &base,
        &json!([{
            "id": "no_terminal_small_qty",
            "expression": "(self.status != 'fulfilled' and self.status != 'cancelled' and self.status != 'breached') or self.quantity >= 10",
            "message": "small commitments cannot finish"
        }]),
    );
    let blocked_graph = build(&blocked_source, r#""each""#);
    let findings = blocked_graph.soundness().expect("states");
    assert!(
        findings.iter().any(|f| f.code == LAW_BLOCKED_EXIT
            && f.blocked.as_ref().is_some_and(|(_, laws)| laws
                .iter()
                .any(|id| id == "invariant:test.OrderCommitment:no_terminal_small_qty"))),
        "expected LAW_BLOCKED_EXIT naming the blocking integrity invariant, got {findings:?}"
    );
}
