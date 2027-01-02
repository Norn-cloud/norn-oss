use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ConsumptionMode, ObjectTypeName, PropertyId};
use norn_mc::{FieldDomain, McProgram, Update};

use super::{Act, CONFIG, Domain, Exact, Influence, Kind, Law, MAX_STEPS};

fn first_slice(model: &Domain) -> super::Slice {
    Influence::new(model).slice(model, 0, model.laws.first().expect("target law"))
}

fn first_action(grounded: &mut super::Grounded) -> &mut norn_mc::ActionModel {
    grounded.model.actions.first_mut().expect("grounded action")
}

fn verdict(finding: &crate::Diagnostic) -> serde_json::Value {
    finding
        .to_json()
        .pointer_mut("/witness/verdict")
        .expect("bounded verdict")
        .take()
}

fn name() -> ObjectTypeName {
    ObjectTypeName("test.Row".into())
}

fn path(field: &str) -> ReadPath {
    ReadPath {
        alias: "row".into(),
        hops: Vec::new(),
        property: PropertyId(field.into()),
    }
}

fn program(field: &str, value: Option<bool>) -> McProgram {
    let mut core = CoreProgram::direct_read("row", field, CoreType::Bool);
    if let Some(flag) = value {
        core.body.lets.first_mut().expect("read binding").op = Op::Const {
            value: Literal::Bool(flag),
        };
    }
    McProgram::admit(core, &["row"]).expect("valid row program")
}

fn action(field: &str, update: McProgram) -> Act {
    Act {
        artifact: "candidate".into(),
        id: field.into(),
        bindings: vec![ResourceBinding {
            name: "row".into(),
            object_type: name(),
            mode: BindingMode::Pin,
            object_id_field: None,
        }],
        owned_children: Vec::new(),
        moves: BTreeMap::new(),
        exact: Some(Exact {
            writes: vec![(path(field), update)],
            ..Exact::default()
        }),
        skip: None,
    }
}

fn flag_law(field: &str) -> Law {
    Law {
        artifact: "candidate".into(),
        pointer: format!("/{field}"),
        id: field.into(),
        object_type: name(),
        alias: "row".into(),
        program: program(field, None),
    }
}

fn domain(fields: &[&str], acts: Vec<Act>) -> Domain {
    let kind = Kind {
        artifact: "candidate".into(),
        consumption: ConsumptionMode::Unrestricted,
        lifecycle: None,
        fields: fields
            .iter()
            .map(|field| (path(field).property, FieldDomain::Bool))
            .collect(),
        kernel_fields: BTreeSet::new(),
        opaque_kernel: false,
    };
    Domain {
        kinds: BTreeMap::from([(name(), kind)]),
        acts,
        laws: vec![flag_law("safe")],
        skipped_laws: Vec::new(),
        kernel_affects: BTreeMap::new(),
        malformed_kernel_artifacts: Vec::new(),
    }
}

#[test]
fn linear_consumption_excludes_frozen_starts_and_successors() {
    use norn_ir::v2::core::{Let, UnOp};
    use norn_ir::v2::idx::{Idx, ValueId};

    let mut consume = action("consume", program("frozen", None));
    consume.bindings.first_mut().expect("row binding").mode = BindingMode::Consume;
    consume.exact = Some(Exact {
        refusals: vec![program("frozen", None)],
        ..Exact::default()
    });
    let mut model = domain(&["frozen"], vec![consume]);
    model.kinds.get_mut(&name()).expect("row type").consumption = ConsumptionMode::Linear;
    let mut core = CoreProgram::direct_read("row", "frozen", CoreType::Bool);
    let id = ValueId::from_raw(1);
    core.body.lets.push(Let {
        id,
        ty: CoreType::Bool,
        op: Op::Un {
            fun: UnOp::Not,
            arg: core.body.result,
        },
    });
    core.body.result = id;
    model.laws.first_mut().expect("target law").program =
        McProgram::admit(core, &["row"]).expect("valid row program");
    let candidates = BTreeSet::from(["candidate"]);
    let mut findings = Vec::new();
    let lifecycle = model.lifecycle_slice();
    model.check_slice(&lifecycle, &candidates, &mut findings);
    assert!(findings.is_empty(), "{findings:?}");
    model
        .acts
        .push(action("frozen", program("frozen", Some(true))));
    let lifecycle = model.lifecycle_slice();
    assert_eq!(lifecycle.actions.len(), 2);
    model.check_slice(&lifecycle, &candidates, &mut findings);
    assert!(findings.is_empty(), "{findings:?}");
    let target = first_slice(&model);
    model.check_slice(&target, &candidates, &mut findings);
    assert!(findings.iter().any(|d| d.code == "v2.mc.law_violation"));
    model.laws.clear();
    model.acts.truncate(1);
    findings.clear();
    let lifecycle = model.lifecycle_slice();
    model.check_slice(&lifecycle, &candidates, &mut findings);
    assert!(findings.iter().any(|d| d.code == "v2.mc.stranded_linear"));
}

#[test]
fn other_laws_constrain_starts_and_successors_without_hiding_the_target() {
    let mut model = domain(
        &["safe", "source"],
        vec![action("safe", program("source", None))],
    );
    let candidates = BTreeSet::from(["candidate"]);
    let mut findings = Vec::new();
    let unconstrained = first_slice(&model);
    model.check_slice(&unconstrained, &candidates, &mut findings);
    assert_eq!(
        findings.first().expect("diagnostic").code,
        "v2.mc.law_violation"
    );
    findings.clear();

    model.laws.push(flag_law("source"));
    let safe = first_slice(&model);
    model.check_slice(&safe, &candidates, &mut findings);
    assert!(findings.is_empty(), "{findings:?}");

    model
        .acts
        .push(action("source", program("source", Some(false))));
    let graph = Influence::new(&model);
    let safe = graph.slice(&model, 0, model.laws.first().expect("target law"));
    model.check_slice(&safe, &candidates, &mut findings);
    assert!(findings.is_empty(), "{findings:?}");
    let source = graph.slice(&model, 1, model.laws.get(1).expect("source law"));
    model.check_slice(&source, &candidates, &mut findings);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings.first().expect("diagnostic").code,
        "v2.mc.law_violation"
    );
    assert!(
        findings
            .first()
            .expect("diagnostic")
            .message
            .starts_with("source:")
    );
}

#[test]
fn one_step_breaking_two_laws_reports_each_target_in_either_order() {
    let mut write = action("safe", program("safe", Some(false)));
    write
        .exact
        .as_mut()
        .expect("exact action")
        .writes
        .push((path("source"), program("source", Some(false))));
    let mut model = domain(&["safe", "source"], vec![write]);
    model.laws.push(flag_law("source"));
    let candidates = BTreeSet::from(["candidate"]);
    for _ in 0..2 {
        let graph = Influence::new(&model);
        let mut findings = Vec::new();
        for (index, law) in model.laws.iter().enumerate() {
            let slice = graph.slice(&model, index, law);
            model.check_slice(&slice, &candidates, &mut findings);
        }
        let lifecycle = model.lifecycle_slice();
        model.check_slice(&lifecycle, &candidates, &mut findings);
        assert_eq!(findings.len(), 2, "{findings:?}");
        for (finding, law) in findings.iter().zip(&model.laws) {
            assert_eq!(finding.code, "v2.mc.law_violation");
            assert!(finding.is_error());
            assert!(finding.message.starts_with(&format!("{}:", law.id)));
            assert_eq!(
                finding.span.as_ref().expect("violation span").pointer,
                law.pointer
            );
        }
        model.laws.reverse();
    }
}

#[test]
fn illegal_starts_do_not_use_the_sixteen_initial_slots() {
    let mut model = domain(
        &["safe", "a", "b", "c", "d"],
        vec![action("safe", program("safe", Some(false)))],
    );
    model.laws.extend(["a", "b", "c", "d"].map(flag_law));
    let slice = first_slice(&model);
    let grounded = model.ground(&slice).expect("groundable slice");
    let prepared = norn_mc::PreparedModel::with_universe(&grounded.model, &grounded.seeds)
        .expect("valid model");
    let (states, limit) = model.initial_states(&grounded, &prepared);
    assert_eq!(limit, None);
    assert_eq!(states.len(), 1);
    assert_eq!(
        prepared
            .initial_violation(states.first().expect("legal start"))
            .expect("valid start"),
        None
    );
    let mut findings = Vec::new();
    model.check_slice(&slice, &BTreeSet::from(["candidate"]), &mut findings);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings.first().expect("diagnostic").code,
        "v2.mc.law_violation"
    );
}

#[test]
fn initial_candidate_scan_is_bounded_even_for_sparse_valid_states() {
    let mut model = domain(
        &[
            "safe", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k",
        ],
        vec![action("safe", program("safe", Some(false)))],
    );
    model
        .laws
        .extend(["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"].map(flag_law));
    let slice = first_slice(&model);
    let mut findings = Vec::new();
    model.check_slice(&slice, &BTreeSet::from(["candidate"]), &mut findings);
    assert_eq!(findings.len(), 1);
    let verdict = verdict(findings.first().expect("incomplete search"));
    assert_eq!(verdict.get("kind").expect("kind"), "BoundedIncomplete");
    assert_eq!(verdict.get("lawId").expect("lawId"), "safe");
    assert_eq!(verdict.get("limit").expect("limit"), "initialCandidates");
    assert_eq!(
        verdict.get("maximum"),
        Some(&serde_json::json!(CONFIG.max_states))
    );
}

#[test]
fn bound_types_pull_in_their_law_reads_and_transitive_writers() {
    let other = ObjectTypeName("test.Other".into());
    let mut write = action("safe", program("safe", Some(true)));
    write.bindings.push(ResourceBinding {
        name: "other".into(),
        object_type: other.clone(),
        mode: BindingMode::Pin,
        object_id_field: None,
    });
    let mut acts = vec![write];
    for (field, input) in [
        ("valid", "source"),
        ("source", "source"),
        ("noise", "noise"),
    ] {
        let mut writer = action(field, program(input, None));
        writer
            .bindings
            .first_mut()
            .expect("row binding")
            .object_type = other.clone();
        acts.push(writer);
    }
    let mut model = domain(&["safe"], acts);
    let mut related = domain(&["valid", "source", "noise"], Vec::new());
    model.kinds.insert(
        other.clone(),
        related.kinds.remove(&name()).expect("related type"),
    );
    model.laws.push(Law {
        artifact: "candidate".into(),
        pointer: "/valid".into(),
        id: "valid".into(),
        object_type: other,
        alias: "row".into(),
        program: program("valid", None),
    });
    let slice = first_slice(&model);
    assert_eq!(slice.actions, BTreeSet::from([0, 1, 2]));
    let grounded = model.ground(&slice).expect("groundable slice");
    assert_eq!(grounded.model.laws.len(), 2);
    assert_eq!(grounded.targets.len(), 1);
}

#[test]
fn law_and_lifecycle_faults_are_incomplete_with_a_named_reason() {
    let candidate = BTreeSet::from(["candidate"]);
    let mut model = domain(&["safe"], vec![action("safe", program("safe", Some(true)))]);
    let slice = first_slice(&model);
    let lifecycle = model.lifecycle_slice();
    for current in [&slice, &lifecycle] {
        let safety_only = current.law.is_some();
        let mut grounded = model.ground(current).expect("groundable slice");
        first_action(&mut grounded)
            .writes
            .first_mut()
            .expect("field write")
            .update = Update::Set(norn_mc::FieldValue::Int(7));
        let mut warnings = Vec::new();
        let found = model.explore(&grounded, safety_only, &mut |bound| warnings.push(bound));
        assert!(found.is_none());
        assert_eq!(warnings.len(), 1);
        let warning = warnings.first().expect("fault warning");
        assert_eq!(warning.reason, "domainFault");
        assert_eq!(warning.states_explored, 1);

        let mut invalid = CoreProgram::direct_read(
            "row",
            "safe",
            CoreType::Int(norn_ir::v2::ty::IntRange { lo: 1, hi: 1 }),
        );
        invalid.body.lets.first_mut().expect("read binding").op = Op::Const {
            value: Literal::Int(1),
        };
        first_action(&mut grounded).guard =
            Some(McProgram::admit(invalid, &["row"]).expect("integer program"));
        warnings.clear();
        assert!(
            model
                .explore(&grounded, safety_only, &mut |bound| warnings.push(bound))
                .is_none()
        );
        assert_eq!(
            warnings.first().expect("fault warning").reason,
            "evaluationFault"
        );

        first_action(&mut grounded).guard = None;
        grounded
            .model
            .types
            .get_mut(&name())
            .expect("row type")
            .consumption = ConsumptionMode::Linear;
        first_action(&mut grounded)
            .claims
            .release
            .insert("row".into());
        warnings.clear();
        assert!(
            model
                .explore(&grounded, safety_only, &mut |bound| warnings.push(bound))
                .is_none()
        );
        assert_eq!(
            warnings.first().expect("fault warning").reason,
            "claimFault"
        );
    }
    model
        .acts
        .push(action("safe", program("safe", Some(false))));
    let slice = first_slice(&model);
    let mut findings = Vec::new();
    model.check_slice(&slice, &candidate, &mut findings);
    assert_eq!(findings.len(), 1);
    assert!(
        findings
            .first()
            .expect("diagnostic")
            .message
            .contains("safe: BoundedIncomplete")
    );
    let verdict = verdict(findings.first().expect("incomplete search"));
    assert_eq!(verdict.get("lawId").expect("lawId"), "safe");
    assert_eq!(verdict.get("reason").expect("reason"), "modelPreparation");
    assert_eq!(verdict.get("maximum"), Some(&serde_json::Value::Null));
}

#[test]
fn replay_and_timer_steps_have_distinct_incomplete_reasons() {
    use super::verdict::validate_trace;
    use norn_mc::{PreparedModel, StepLabel};

    let model = domain(
        &["safe"],
        vec![action("safe", program("safe", Some(false)))],
    );
    let slice = first_slice(&model);
    let grounded = model.ground(&slice).expect("groundable slice");
    let prepared =
        PreparedModel::with_universe(&grounded.model, &grounded.seeds).expect("valid model");
    let (_, mut trace) = model
        .explore(&grounded, true, &mut |_| {})
        .expect("violation trace");
    assert_eq!(validate_trace(&prepared, &trace), Ok(()));
    trace.steps.first_mut().expect("trace step").label = StepLabel::Action {
        name: "unavailable".into(),
    };
    assert_eq!(validate_trace(&prepared, &trace), Err("traceReplay"));
    trace.steps.first_mut().expect("trace step").label = StepLabel::Tick {
        object: grounded.seeds.first().expect("seed").clone(),
    };
    assert_eq!(validate_trace(&prepared, &trace), Err("timerStep"));
}

#[test]
fn invalid_initial_values_do_not_hide_a_failed_law_search() {
    let mut model = domain(&["safe"], vec![action("safe", program("safe", Some(true)))]);
    let slice = first_slice(&model);
    let grounded = model.ground(&slice).expect("groundable slice");
    model.kinds.get_mut(&name()).expect("row type").lifecycle = Some(norn_mc::LifecycleModel {
        property: path("safe").property,
        initial: BTreeSet::from(["invalid".into()]),
        resting: BTreeSet::new(),
        terminal: BTreeSet::new(),
        transitions: Vec::new(),
    });
    let mut warnings = Vec::new();
    assert!(
        model
            .explore(&grounded, true, &mut |bound| warnings.push(bound))
            .is_none()
    );
    assert_eq!(
        warnings.first().expect("fault warning").reason,
        "checkInitial"
    );
    assert_eq!(
        warnings.first().expect("fault warning").initial_index,
        Some(0)
    );
}

#[test]
fn law_follows_writes_and_refusals_before_grounding() {
    let mut write = action("safe", program("source", None));
    write
        .exact
        .as_mut()
        .expect("exact action")
        .refusals
        .push(program("blocked", None));
    let mut acts = vec![
        write,
        action("source", program("source", Some(false))),
        action("blocked", program("safe", None)),
    ];
    for index in 0..MAX_STEPS {
        let mut unrelated = action("noise", program("noise", Some(true)));
        unrelated.id = format!("noise{index}");
        acts.push(unrelated);
    }
    let mut model = domain(&["safe", "source", "blocked", "noise"], acts);
    let slice = first_slice(&model);
    assert_eq!(slice.actions, BTreeSet::from([0, 1, 2]));
    let mut findings = Vec::new();
    let candidates = BTreeSet::from(["candidate"]);
    model.check_slice(&slice, &candidates, &mut findings);
    assert!(findings.iter().any(|d| d.code == "v2.mc.law_violation"));
    let lifecycle = model.lifecycle_slice();
    assert_eq!(lifecycle.actions.len(), model.acts.len());
    model.check_slice(&lifecycle, &candidates, &mut findings);
    let warning = findings.last().expect("budget warning");
    assert!(!warning.is_error());
    let verdict = verdict(warning);
    assert_eq!(verdict.get("kind").expect("kind"), "BoundedIncomplete");
    assert_eq!(verdict.get("limit").expect("limit"), "steps");
    assert_eq!(verdict.get("maximum"), Some(&serde_json::json!(MAX_STEPS)));
    assert_eq!(
        verdict.get("groundedSteps"),
        Some(&serde_json::json!(MAX_STEPS))
    );
    assert_eq!(verdict.get("statesExplored"), Some(&serde_json::json!(0)));
}

#[test]
fn depth_exhaustion_reports_the_search_counts() {
    let mut model = domain(
        &["counter"],
        vec![action("counter", program("counter", None))],
    );
    model
        .kinds
        .get_mut(&name())
        .expect("counter type")
        .fields
        .insert(path("counter").property, FieldDomain::Int { lo: 0, hi: 15 });
    model.laws.clear();
    let slice = model.lifecycle_slice();
    let mut grounded = model.ground(&slice).expect("groundable slice");
    assert_eq!(grounded.model.laws, []);
    first_action(&mut grounded)
        .writes
        .first_mut()
        .expect("field write")
        .update = Update::Add(1);
    let mut warnings = Vec::new();
    let _result = model.explore(&grounded, false, &mut |bound| warnings.push(bound));
    let first = warnings.first().expect("depth warning");
    assert_eq!(first.reason, "depth");
    assert_eq!(first.maximum, Some(CONFIG.max_depth));
    assert_eq!(first.max_depth_reached, 12);
    assert_eq!(first.states_explored, 13);
    assert_eq!(first.edges_explored, 12);
}

#[test]
fn dependent_writes_exhaust_the_state_budget() {
    let fields = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "shared",
    ];
    let acts = fields
        .iter()
        .take(12)
        .map(|field| {
            let mut write = action(field, program(field, Some(true)));
            write
                .exact
                .as_mut()
                .expect("exact action")
                .writes
                .push((path("shared"), program("shared", Some(true))));
            write
        })
        .collect();
    let mut model = domain(&fields, acts);
    model.laws.clear();
    let slice = model.lifecycle_slice();
    let mut findings = Vec::new();
    model.check_slice(&slice, &BTreeSet::from(["candidate"]), &mut findings);
    let bounds: Vec<_> = findings
        .iter()
        .filter_map(|d| d.witness.as_ref()?.bounded.as_ref())
        .collect();
    assert!(bounds.iter().any(|b| b.reason == "initialStates"));
    assert!(bounds.iter().any(|b| b.reason == "states"
        && b.maximum == Some(CONFIG.max_states)
        && b.states_explored == CONFIG.max_states
        && b.edges_explored > 0));
}

#[test]
fn skipped_actions_and_laws_report_explicit_bounded_incomplete_reasons() {
    use super::{SkipReason, SkippedLaw};

    let reasons = [
        SkipReason::Input,
        SkipReason::Setting,
        SkipReason::LinkedRead,
        SkipReason::UnsupportedField,
        SkipReason::UnsupportedRuleShape,
    ];
    norn_testkit::finite::check_property([false, true], |governed| {
        for skip in reasons {
            let mut skipped_act = action("bump", program("safe", Some(true)));
            skipped_act.exact = None;
            skipped_act.skip = Some(skip);
            let mut model = domain(&["safe"], vec![skipped_act]);
            if governed {
                model.skipped_laws.push(SkippedLaw {
                    artifact: "candidate".into(),
                    pointer: "/laws/0".into(),
                    id: "linked_law".into(),
                    object_type: Some(name()),
                    reason: SkipReason::LinkedRead,
                });
            } else {
                model.laws.clear();
            }
            let mut findings = Vec::new();
            model.report_skips(&BTreeSet::from(["candidate"]), &mut findings);
            if !governed {
                assert!(findings.is_empty(), "{findings:?}");
                continue;
            }
            let reported: Vec<(&str, Option<&str>)> = findings
                .iter()
                .filter_map(|d| {
                    let b = d.witness.as_ref()?.bounded.as_ref()?;
                    Some((b.reason, b.law_id.as_deref()))
                })
                .collect();
            assert!(reported.contains(&(skip.as_str(), None)), "{reported:?}");
            assert!(
                reported.contains(&("linked_read", Some("linked_law"))),
                "{reported:?}"
            );
        }
    });
}

#[test]
fn lowering_classifies_input_setting_and_linked_read_skips() {
    use super::SkipReason;
    use norn_ir::v2::closure::LawPolicy;
    use norn_ir::v2::core::{Block, Let, Param, RulePayloadV3, RuleVersionV3};
    use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};

    let wrap = |core: CoreProgram, params: BTreeMap<String, CoreType>| {
        serde_json::to_value(RulePayloadV3 {
            rule_id: "test.rule".into(),
            rule_version: RuleVersionV3::V3,
            params,
            output: CoreType::Bool,
            slice: Vec::new(),
            program: core,
            bound: None,
            on_unknown: LawPolicy::default(),
        })
        .expect("rule json")
    };
    norn_testkit::finite::check_property(
        [
            SkipReason::Input,
            SkipReason::Setting,
            SkipReason::LinkedRead,
        ],
        |expected| {
            let rule = match expected {
                SkipReason::Input => {
                    let mut input_params = IdxVec::new();
                    input_params
                        .push(Param {
                            name: "amount".into(),
                            ty: CoreType::Bool,
                        })
                        .expect("param");
                    wrap(
                        CoreProgram {
                            params: input_params,
                            tables: IdxVec::new(),
                            body: Block {
                                lets: vec![Let {
                                    id: ValueId::from_raw(0),
                                    ty: CoreType::Bool,
                                    op: Op::Param {
                                        param: ParamId::from_raw(0),
                                    },
                                }],
                                result: ValueId::from_raw(0),
                            },
                        },
                        BTreeMap::from([("amount".into(), CoreType::Bool)]),
                    )
                }
                SkipReason::Setting => wrap(
                    CoreProgram {
                        params: IdxVec::new(),
                        tables: IdxVec::new(),
                        body: Block {
                            lets: vec![Let {
                                id: ValueId::from_raw(0),
                                ty: CoreType::Bool,
                                op: Op::ReadSetting {
                                    key: "org.flag".into(),
                                    as_of: None,
                                },
                            }],
                            result: ValueId::from_raw(0),
                        },
                    },
                    BTreeMap::new(),
                ),
                SkipReason::LinkedRead
                | SkipReason::UnsupportedField
                | SkipReason::UnsupportedRuleShape => wrap(
                    CoreProgram {
                        params: IdxVec::new(),
                        tables: IdxVec::new(),
                        body: Block {
                            lets: vec![Let {
                                id: ValueId::from_raw(0),
                                ty: CoreType::Bool,
                                op: Op::Read {
                                    path: ReadPath {
                                        alias: "row".into(),
                                        hops: vec![norn_ir::LinkId("parent".into())],
                                        property: PropertyId("safe".into()),
                                    },
                                },
                            }],
                            result: ValueId::from_raw(0),
                        },
                    },
                    BTreeMap::new(),
                ),
            };
            assert_eq!(super::lower::program(&rule, &|_| Ok(())), Err(expected));
        },
    );
}

fn mc_env(
    kind: &norn_ir::ArtifactKind,
    id: &str,
    name: &str,
    payload: &serde_json::Value,
) -> (norn_ir::ArtifactEnvelope, serde_json::Value) {
    let json_payload: norn_ir::JsonValue =
        serde_json::from_value(payload.clone()).unwrap_or(norn_ir::JsonValue::Null);
    let artifact_payload = norn_ir::ArtifactPayload::from_kind_json(kind, json_payload)
        .unwrap_or_else(|_| norn_ir::ArtifactPayload::from_kind_object(kind, BTreeMap::new()));
    let envelope = norn_ir::ArtifactEnvelope {
        ir_version: norn_ir::SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: id.to_owned(),
        namespace: "acme".to_owned(),
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: norn_ir::ArtifactLifecycle::Draft,
        scope: norn_ir::ScopeRef::default(),
        dependencies: Vec::new(),
        provenance: norn_ir::ArtifactProvenance {
            source: norn_ir::ProvenanceSource::AuthoringSdk,
            source_path: Some("mc_fixture.ts".to_owned()),
            actor_id: None,
            created_at: None,
        },
        payload: artifact_payload,
    };
    (envelope, payload.clone())
}

fn mc_int_cap_law(rule_id: &str, object_type: &str, prop: &str, max_val: i64) -> serde_json::Value {
    serde_json::json!({
        "ruleId": rule_id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [{ "name": "row", "objectType": object_type, "key": "triggerObject" }],
        "program": {
            "params": [],
            "body": {
                "result": 2,
                "lets": [
                    {
                        "id": 0,
                        "ty": { "kind": "int", "lo": 0, "hi": 10 },
                        "op": { "kind": "read", "path": { "alias": "row", "hops": [], "property": prop } }
                    },
                    {
                        "id": 1,
                        "ty": { "kind": "int", "lo": max_val, "hi": max_val },
                        "op": { "kind": "const", "value": { "kind": "int", "value": max_val } }
                    },
                    {
                        "id": 2,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "bin", "fun": "le", "lhs": 0, "rhs": 1 }
                    }
                ]
            }
        }
    })
}

fn mc_bool_false_law(rule_id: &str, object_type: &str, prop: &str) -> serde_json::Value {
    serde_json::json!({
        "ruleId": rule_id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [{ "name": "row", "objectType": object_type, "key": "triggerObject" }],
        "program": {
            "params": [],
            "body": {
                "result": 1,
                "lets": [
                    {
                        "id": 0,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "read", "path": { "alias": "row", "hops": [], "property": prop } }
                    },
                    {
                        "id": 1,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "un", "fun": "not", "arg": 0 }
                    }
                ]
            }
        }
    })
}

fn mc_bool_const_rule(rule_id: &str, value: bool) -> serde_json::Value {
    serde_json::json!({
        "ruleId": rule_id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [],
        "program": {
            "params": [],
            "body": {
                "result": 0,
                "lets": [{
                    "id": 0,
                    "ty": { "kind": "bool" },
                    "op": { "kind": "const", "value": { "kind": "bool", "value": value } }
                }]
            }
        }
    })
}

fn mc_bucket_entity(
    from: &str,
    laws: &[serde_json::Value],
) -> (norn_ir::ArtifactEnvelope, serde_json::Value) {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let payload = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.Bucket", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Bucket",
                    "properties": {
                        "active_count": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                },
                "derivedAggregates": [{
                    "parent": "acme.Bucket",
                    "property": "active_count",
                    "from": from,
                    "via": "bucket",
                    "op": { "kind": "count" }
                }],
                "laws": laws
            }
        }
    });
    mc_env(
        &norn_ir::ArtifactKind::Entity,
        "acme.Bucket.entity",
        "Bucket",
        &payload,
    )
}

fn mc_bool_entity(
    name: &str,
    extends: Option<&str>,
    prop: &str,
    laws: &[serde_json::Value],
) -> (norn_ir::ArtifactEnvelope, serde_json::Value) {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let mut obj_type = serde_json::json!({ "name": name, "properties": [] });
    let mut v2_obj = serde_json::json!({
        "name": name,
        "properties": { (prop): { "type": { "kind": "bool" } } }
    });
    if let Some(parent) = extends {
        if let Some(map) = obj_type.as_object_mut() {
            map.insert("extends".to_owned(), serde_json::json!(parent));
        }
        if let Some(map) = v2_obj.as_object_mut() {
            map.insert("extends".to_owned(), serde_json::json!(parent));
        }
    }
    let payload = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": obj_type,
        "extensions": {
            (ext_key): {
                "object": v2_obj,
                "laws": laws
            }
        }
    });
    let short = name.rsplit('.').next().unwrap_or(name);
    mc_env(
        &norn_ir::ArtifactKind::Entity,
        &format!("{name}.entity"),
        short,
        &payload,
    )
}

fn mc_write_action(
    action_id: &str,
    bindings: &serde_json::Value,
    target_binding: &str,
    prop: &str,
    value: bool,
    extra: Option<(&str, serde_json::Value)>,
) -> (norn_ir::ArtifactEnvelope, serde_json::Value) {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let mut action = serde_json::json!({
        "contract": {
            "actionId": action_id,
            "actionVersion": "2",
            "bindings": bindings
        },
        "writes": [{
            "binding": target_binding,
            "property": prop,
            "rule": mc_bool_const_rule("w_prop", value)
        }]
    });
    if let Some((k, v)) = extra
        && let Some(map) = action.as_object_mut()
    {
        map.insert(k.to_owned(), v);
    }
    let payload = serde_json::json!({
        "actionId": action_id,
        "extensions": { (ext_key): { "action": action } }
    });
    let short = action_id.rsplit('.').next().unwrap_or(action_id);
    mc_env(
        &norn_ir::ArtifactKind::Action,
        &format!("{action_id}.action"),
        short,
        &payload,
    )
}

fn mc_reversal_case() -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let acct_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.Account", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Account",
                    "properties": {
                        "rev_entry": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                },
                "laws": [mc_int_cap_law("acme.Account.rev_cap", "acme.Account", "rev_entry", 3)]
            }
        }
    });
    let entry_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.Entry", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Entry",
                    "properties": {
                        "reversed": { "type": { "kind": "bool" } },
                        "is_reversal": { "type": { "kind": "bool" } },
                        "flag": { "type": { "kind": "bool" } }
                    }
                },
                "reversal": {
                    "event": "acme.Entry",
                    "link": "reverses",
                    "reversedProperty": "reversed",
                    "isReversalProperty": "is_reversal",
                    "order": "latest_first",
                    "chain": {
                        "parent": "acme.Account",
                        "parentLink": "account",
                        "previousLink": "prev_entry",
                        "latestLink": "latest_entry",
                        "revisionProperty": "rev_entry"
                    }
                },
                "laws": [mc_bool_false_law("acme.Entry.not_reversed", "acme.Entry", "reversed")]
            }
        }
    });
    vec![
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Account.entity",
            "Account",
            &acct_p,
        ),
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Entry.entity",
            "Entry",
            &entry_p,
        ),
        mc_write_action(
            "acme.undo",
            &serde_json::json!([
                { "name": "acct", "mode": "pin", "objectType": "acme.Account" },
                { "name": "orig", "mode": "pin", "objectType": "acme.Entry" },
                { "name": "rev", "mode": "produce", "objectType": "acme.Entry" }
            ]),
            "rev",
            "flag",
            true,
            Some((
                "reverses",
                serde_json::json!({ "target": "orig", "produced": "rev" }),
            )),
        ),
    ]
}

fn mc_inheritance_case() -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let sub_bucket_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.SubBucket", "extends": "acme.Bucket", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.SubBucket",
                    "extends": "acme.Bucket",
                    "properties": {
                        "active_count": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                },
                "laws": [mc_int_cap_law("acme.SubBucket.cap", "acme.SubBucket", "active_count", 2)]
            }
        }
    });
    vec![
        mc_bucket_entity("acme.TrackedLine", &[]),
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.SubBucket.entity",
            "SubBucket",
            &sub_bucket_p,
        ),
        mc_bool_entity("acme.BaseLine", None, "active", &[]),
        mc_bool_entity("acme.TrackedLine", Some("acme.BaseLine"), "active", &[]),
        mc_write_action(
            "acme.edit_base_line",
            &serde_json::json!([{ "name": "l", "mode": "pin", "objectType": "acme.BaseLine" }]),
            "l",
            "active",
            false,
            None,
        ),
    ]
}

#[test]
fn v2_mc_reports_bounded_incomplete_for_derived_aggregates_and_reversals() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4], |case| {
        let items = match case {
            0 => vec![
                mc_bucket_entity(
                    "acme.Line",
                    &[mc_int_cap_law(
                        "acme.Bucket.cap",
                        "acme.Bucket",
                        "active_count",
                        2,
                    )],
                ),
                mc_bool_entity("acme.Line", None, "active", &[]),
                mc_write_action(
                    "acme.post",
                    &serde_json::json!([
                        { "name": "b", "mode": "pin", "objectType": "acme.Bucket" },
                        { "name": "l", "mode": "produce", "objectType": "acme.Line" }
                    ]),
                    "l",
                    "active",
                    true,
                    None,
                ),
            ],
            1 => vec![
                mc_bucket_entity(
                    "acme.Line",
                    &[mc_int_cap_law(
                        "acme.Bucket.cap",
                        "acme.Bucket",
                        "active_count",
                        2,
                    )],
                ),
                mc_bool_entity("acme.Line", None, "active", &[]),
                mc_write_action(
                    "acme.touch_line",
                    &serde_json::json!([{ "name": "l", "mode": "pin", "objectType": "acme.Line" }]),
                    "l",
                    "active",
                    true,
                    None,
                ),
            ],
            2 => mc_reversal_case(),
            3 => mc_inheritance_case(),
            _ => vec![
                mc_bucket_entity("acme.Line", &[]),
                mc_bool_entity("acme.Line", None, "active", &[]),
                mc_bool_entity(
                    "acme.PlainRow",
                    None,
                    "safe",
                    &[mc_bool_false_law(
                        "acme.Plain.not_safe",
                        "acme.PlainRow",
                        "safe",
                    )],
                ),
                mc_write_action(
                    "acme.break_plain",
                    &serde_json::json!([{ "name": "r", "mode": "pin", "objectType": "acme.PlainRow" }]),
                    "r",
                    "safe",
                    true,
                    None,
                ),
            ],
        };
        let pool: Vec<(&norn_ir::ArtifactEnvelope, serde_json::Value)> =
            items.iter().map(|(e, v)| (e, v.clone())).collect();
        let candidates: BTreeSet<&str> =
            items.iter().map(|(e, _)| e.artifact_id.as_str()).collect();
        let findings = super::check(&pool, &candidates);
        let bounded: Vec<(&str, Option<&str>)> = findings
            .iter()
            .filter_map(|d| {
                let b = d.witness.as_ref()?.bounded.as_ref()?;
                Some((b.reason, b.law_id.as_deref()))
            })
            .collect();
        match case {
            0 | 1 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.Bucket.cap"))),
                    "case {case} must report BoundedIncomplete for derived aggregate law: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "case {case} must report BoundedIncomplete for action touching aggregate: {findings:?}"
                );
            }
            2 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.Entry.not_reversed"))),
                    "reversal event law must report BoundedIncomplete: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.Account.rev_cap"))),
                    "reversal chain revision law must report BoundedIncomplete: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "reversal action must report BoundedIncomplete: {findings:?}"
                );
            }
            3 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.SubBucket.cap"))),
                    "subtype derived aggregate law must report BoundedIncomplete: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "ancestor binding action must report BoundedIncomplete: {findings:?}"
                );
            }
            _ => {
                assert!(
                    findings.iter().any(|d| d.code == "v2.mc.law_violation"),
                    "unrelated PlainRow law violation must still be detected: {findings:?}"
                );
            }
        }
    });
}

fn mc_malformed_named_case() -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let bucket_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.Bucket", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Bucket",
                    "properties": {
                        "active_count": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                },
                "derivedAggregates": { "broken": true },
                "laws": [mc_int_cap_law("acme.Bucket.cap", "acme.Bucket", "active_count", 2)]
            }
        }
    });
    vec![
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Bucket.entity",
            "Bucket",
            &bucket_p,
        ),
        mc_bool_entity("acme.Line", None, "active", &[]),
        mc_write_action(
            "acme.touch_line",
            &serde_json::json!([{ "name": "l", "mode": "pin", "objectType": "acme.Line" }]),
            "l",
            "active",
            true,
            None,
        ),
    ]
}

fn mc_malformed_nameless_case() -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let broken_p = serde_json::json!({
        "entityVersion": "2.0",
        "extensions": {
            (ext_key): {
                "reversal": ["not", "an", "object"]
            }
        }
    });
    vec![
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Broken.entity",
            "Broken",
            &broken_p,
        ),
        mc_bool_entity(
            "acme.PlainRow",
            None,
            "safe",
            &[mc_bool_false_law("acme.Plain.cap", "acme.PlainRow", "safe")],
        ),
        mc_write_action(
            "acme.touch_plain",
            &serde_json::json!([{ "name": "r", "mode": "pin", "objectType": "acme.PlainRow" }]),
            "r",
            "safe",
            false,
            None,
        ),
    ]
}

fn mc_owned_rows_unlisted_child_case() -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    vec![
        mc_bucket_entity(
            "acme.Line",
            &[mc_int_cap_law(
                "acme.Bucket.cap",
                "acme.Bucket",
                "active_count",
                2,
            )],
        ),
        mc_bool_entity("acme.Line", None, "active", &[]),
        mc_bool_entity("acme.Holder", None, "flag", &[]),
        mc_write_action(
            "acme.replace_rows",
            &serde_json::json!([{ "name": "h", "mode": "pin", "objectType": "acme.Holder" }]),
            "h",
            "flag",
            true,
            Some((
                "ownedRows",
                serde_json::json!([{
                    "binding": "h",
                    "collection": "lines",
                    "childType": "acme.Line",
                    "input": "rows"
                }]),
            )),
        ),
    ]
}

fn mc_interface_law_case() -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let root_iface_p = serde_json::json!({
        "entityVersion": "2.0",
        "interface": { "name": "acme.IRoot", "extends": [] }
    });
    let iface_p = serde_json::json!({
        "entityVersion": "2.0",
        "interface": { "name": "acme.IBucket", "extends": ["acme.IRoot"] },
        "extensions": {
            (ext_key): {
                "laws": [mc_int_cap_law("acme.IBucket.cap", "acme.IBucket", "active_count", 2)]
            }
        }
    });
    let bucket_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": "acme.Bucket",
            "implements": ["acme.IBucket"],
            "properties": []
        },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Bucket",
                    "implements": ["acme.IBucket"],
                    "properties": {
                        "active_count": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                },
                "derivedAggregates": [{
                    "parent": "acme.Bucket",
                    "property": "active_count",
                    "from": "acme.Line",
                    "via": "bucket",
                    "op": { "kind": "count" }
                }]
            }
        }
    });
    vec![
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.IRoot.entity",
            "IRoot",
            &root_iface_p,
        ),
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.IBucket.entity",
            "IBucket",
            &iface_p,
        ),
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Bucket.entity",
            "Bucket",
            &bucket_p,
        ),
        mc_bool_entity("acme.Line", None, "active", &[]),
        mc_write_action(
            "acme.touch_line",
            &serde_json::json!([{ "name": "l", "mode": "pin", "objectType": "acme.Line" }]),
            "l",
            "active",
            true,
            None,
        ),
    ]
}

fn mc_transitive_entry_entity() -> (norn_ir::ArtifactEnvelope, serde_json::Value) {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let entry_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.Entry", "extends": "acme.BaseEntry", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Entry",
                    "extends": "acme.BaseEntry",
                    "properties": {
                        "reversed": { "type": { "kind": "bool" } },
                        "is_reversal": { "type": { "kind": "bool" } },
                        "flag": { "type": { "kind": "bool" } }
                    }
                },
                "reversal": {
                    "event": "acme.Entry",
                    "link": "reverses",
                    "reversedProperty": "reversed",
                    "isReversalProperty": "is_reversal",
                    "order": "latest_first",
                    "chain": {
                        "parent": "acme.Account",
                        "parentLink": "account",
                        "previousLink": "prev_entry",
                        "latestLink": "latest_entry",
                        "revisionProperty": "rev_entry"
                    }
                }
            }
        }
    });
    mc_env(
        &norn_ir::ArtifactKind::Entity,
        "acme.Entry.entity",
        "Entry",
        &entry_p,
    )
}

fn mc_transitive_chain_case(
    via_interface_and_base: bool,
) -> Vec<(norn_ir::ArtifactEnvelope, serde_json::Value)> {
    let ext_key = crate::v2_ext::EXTENSION_KEY;
    let group_law_ty = if via_interface_and_base {
        "acme.IGroup"
    } else {
        "acme.Group"
    };
    let group_law_id = if via_interface_and_base {
        "acme.IGroup.cap"
    } else {
        "acme.Group.cap"
    };
    let igroup_p = serde_json::json!({
        "entityVersion": "2.0",
        "interface": { "name": "acme.IGroup", "extends": [] },
        "extensions": {
            (ext_key): {
                "laws": if via_interface_and_base {
                    vec![mc_int_cap_law(group_law_id, group_law_ty, "total_rev", 5)]
                } else {
                    Vec::new()
                }
            }
        }
    });
    let group_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": "acme.Group",
            "implements": ["acme.IGroup"],
            "properties": []
        },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Group",
                    "implements": ["acme.IGroup"],
                    "properties": {
                        "total_rev": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                },
                "derivedAggregates": [{
                    "parent": "acme.Group",
                    "property": "total_rev",
                    "from": "acme.Account",
                    "via": "group",
                    "op": { "kind": "sum", "field": "rev_entry" }
                }],
                "laws": if via_interface_and_base {
                    Vec::new()
                } else {
                    vec![mc_int_cap_law(group_law_id, group_law_ty, "total_rev", 5)]
                }
            }
        }
    });
    let acct_p = serde_json::json!({
        "entityVersion": "2.0",
        "objectType": { "name": "acme.Account", "properties": [] },
        "extensions": {
            (ext_key): {
                "object": {
                    "name": "acme.Account",
                    "properties": {
                        "rev_entry": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                    }
                }
            }
        }
    });
    let action_ty = if via_interface_and_base {
        "acme.BaseEntry"
    } else {
        "acme.Entry"
    };
    vec![
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.IGroup.entity",
            "IGroup",
            &igroup_p,
        ),
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Group.entity",
            "Group",
            &group_p,
        ),
        mc_env(
            &norn_ir::ArtifactKind::Entity,
            "acme.Account.entity",
            "Account",
            &acct_p,
        ),
        mc_bool_entity("acme.BaseEntry", None, "flag", &[]),
        mc_transitive_entry_entity(),
        mc_write_action(
            "acme.touch_entry",
            &serde_json::json!([{ "name": "e", "mode": "pin", "objectType": action_ty }]),
            "e",
            "flag",
            true,
            None,
        ),
    ]
}

#[test]
fn v2_mc_closes_malformed_owned_interface_and_transitive_gaps() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5], |case| {
        let items = match case {
            0 => mc_malformed_named_case(),
            1 => mc_malformed_nameless_case(),
            2 => mc_owned_rows_unlisted_child_case(),
            3 => mc_interface_law_case(),
            4 => mc_transitive_chain_case(false),
            _ => mc_transitive_chain_case(true),
        };
        let pool: Vec<(&norn_ir::ArtifactEnvelope, serde_json::Value)> =
            items.iter().map(|(e, v)| (e, v.clone())).collect();
        let candidates: BTreeSet<&str> = if case == 1 {
            BTreeSet::from(["acme.Broken.entity"])
        } else {
            items.iter().map(|(e, _)| e.artifact_id.as_str()).collect()
        };
        let findings = super::check(&pool, &candidates);
        let bounded: Vec<(&str, Option<&str>)> = findings
            .iter()
            .filter_map(|d| {
                let b = d.witness.as_ref()?.bounded.as_ref()?;
                Some((b.reason, b.law_id.as_deref()))
            })
            .collect();
        match case {
            0 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.Bucket.cap"))),
                    "malformed aggregate must report BoundedIncomplete for Bucket law: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "malformed aggregate must report BoundedIncomplete for Line action: {findings:?}"
                );
            }
            1 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None))
                        && findings
                            .iter()
                            .any(|d| d.artifact_id.as_deref() == Some("acme.Broken.entity")),
                    "nameless malformed reversal artifact must never return empty safe verdict: {findings:?}"
                );
            }
            2 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.Bucket.cap"))),
                    "ownedRows unlisted child must report BoundedIncomplete for Bucket law: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "ownedRows unlisted child must report BoundedIncomplete for action: {findings:?}"
                );
            }
            3 => {
                assert!(
                    bounded
                        .iter()
                        .any(|(_, id)| *id == Some("acme.IBucket.cap")),
                    "interface law must report BoundedIncomplete: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "action affecting interface law must report BoundedIncomplete: {findings:?}"
                );
            }
            4 => {
                assert!(
                    bounded.contains(&("unsupported_rule_shape", Some("acme.Group.cap"))),
                    "transitive Group law must report BoundedIncomplete: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "Entry action transitively affecting Group must report BoundedIncomplete: {findings:?}"
                );
            }
            _ => {
                assert!(
                    bounded.iter().any(|(_, id)| *id == Some("acme.IGroup.cap")),
                    "transitive interface law IGroup must report BoundedIncomplete: {findings:?}"
                );
                assert!(
                    bounded.contains(&("unsupported_rule_shape", None)),
                    "BaseEntry action transitively affecting IGroup must report BoundedIncomplete: {findings:?}"
                );
            }
        }
    });
}
