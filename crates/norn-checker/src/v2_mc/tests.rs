use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ConsumptionMode, ObjectTypeName, PropertyId};
use norn_mc::{FieldDomain, McProgram, Update};

use super::{Act, CONFIG, Domain, Exact, Influence, Kind, Law, MAX_STEPS};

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
        core.body.lets[0].op = Op::Const {
            value: Literal::Bool(flag),
        };
    }
    McProgram::admit(core, &["row"]).unwrap()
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
        moves: BTreeMap::new(),
        exact: Some(Exact {
            writes: vec![(path(field), update)],
            ..Exact::default()
        }),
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
    };
    Domain {
        kinds: BTreeMap::from([(name(), kind)]),
        acts,
        laws: vec![flag_law("safe")],
    }
}

#[test]
fn linear_consumption_excludes_frozen_starts_and_successors() {
    use norn_ir::v2::core::{Let, UnOp};
    use norn_ir::v2::idx::{Idx, ValueId};

    let mut consume = action("consume", program("frozen", None));
    consume.bindings[0].mode = BindingMode::Consume;
    consume.exact = Some(Exact {
        refusals: vec![program("frozen", None)],
        ..Exact::default()
    });
    let mut model = domain(&["frozen"], vec![consume]);
    model.kinds.get_mut(&name()).unwrap().consumption = ConsumptionMode::Linear;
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
    model.laws[0].program = McProgram::admit(core, &["row"]).unwrap();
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
    let target = Influence::new(&model).slice(&model, 0, &model.laws[0]);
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
    let unconstrained = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    model.check_slice(&unconstrained, &candidates, &mut findings);
    assert_eq!(findings[0].code, "v2.mc.law_violation");
    findings.clear();

    model.laws.push(flag_law("source"));
    let safe = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    model.check_slice(&safe, &candidates, &mut findings);
    assert!(findings.is_empty(), "{findings:?}");

    model
        .acts
        .push(action("source", program("source", Some(false))));
    let graph = Influence::new(&model);
    let safe = graph.slice(&model, 0, &model.laws[0]);
    model.check_slice(&safe, &candidates, &mut findings);
    assert!(findings.is_empty(), "{findings:?}");
    let source = graph.slice(&model, 1, &model.laws[1]);
    model.check_slice(&source, &candidates, &mut findings);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].code, "v2.mc.law_violation");
    assert!(findings[0].message.starts_with("source:"));
}

#[test]
fn one_step_breaking_two_laws_reports_each_target_in_either_order() {
    let mut write = action("safe", program("safe", Some(false)));
    write
        .exact
        .as_mut()
        .unwrap()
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
            assert_eq!(finding.span.as_ref().unwrap().pointer, law.pointer);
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
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    let grounded = model.ground(&slice).unwrap();
    let prepared = norn_mc::PreparedModel::with_universe(&grounded.model, &grounded.seeds).unwrap();
    let (states, limit) = model.initial_states(&grounded, &prepared);
    assert_eq!(limit, None);
    assert_eq!(states.len(), 1);
    assert_eq!(prepared.initial_violation(&states[0]).unwrap(), None);
    let mut findings = Vec::new();
    model.check_slice(&slice, &BTreeSet::from(["candidate"]), &mut findings);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].code, "v2.mc.law_violation");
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
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    let mut findings = Vec::new();
    model.check_slice(&slice, &BTreeSet::from(["candidate"]), &mut findings);
    assert_eq!(findings.len(), 1);
    let verdict = &findings[0].to_json()["witness"]["verdict"];
    assert_eq!(verdict["kind"], "BoundedIncomplete");
    assert_eq!(verdict["lawId"], "safe");
    assert_eq!(verdict["limit"], "initialCandidates");
    assert_eq!(verdict["maximum"], CONFIG.max_states);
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
        writer.bindings[0].object_type = other.clone();
        acts.push(writer);
    }
    let mut model = domain(&["safe"], acts);
    let mut related = domain(&["valid", "source", "noise"], Vec::new());
    model
        .kinds
        .insert(other.clone(), related.kinds.remove(&name()).unwrap());
    model.laws.push(Law {
        artifact: "candidate".into(),
        pointer: "/valid".into(),
        id: "valid".into(),
        object_type: other,
        alias: "row".into(),
        program: program("valid", None),
    });
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    assert_eq!(slice.actions, BTreeSet::from([0, 1, 2]));
    let grounded = model.ground(&slice).unwrap();
    assert_eq!(grounded.model.laws.len(), 2);
    assert_eq!(grounded.targets.len(), 1);
}

#[test]
fn law_and_lifecycle_faults_are_incomplete_with_a_named_reason() {
    let candidate = BTreeSet::from(["candidate"]);
    let mut model = domain(&["safe"], vec![action("safe", program("safe", Some(true)))]);
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    let lifecycle = model.lifecycle_slice();
    for current in [&slice, &lifecycle] {
        let safety_only = current.law.is_some();
        let mut grounded = model.ground(current).unwrap();
        grounded.model.actions[0].writes[0].update = Update::Set(norn_mc::FieldValue::Int(7));
        let mut warnings = Vec::new();
        let found = model.explore(&grounded, safety_only, &mut |bound| warnings.push(bound));
        assert!(found.is_none());
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].reason, "domainFault");
        assert_eq!(warnings[0].states_explored, 1);

        let mut invalid = CoreProgram::direct_read(
            "row",
            "safe",
            CoreType::Int(norn_ir::v2::ty::IntRange { lo: 1, hi: 1 }),
        );
        invalid.body.lets[0].op = Op::Const {
            value: Literal::Int(1),
        };
        grounded.model.actions[0].guard = Some(McProgram::admit(invalid, &["row"]).unwrap());
        warnings.clear();
        assert!(
            model
                .explore(&grounded, safety_only, &mut |bound| warnings.push(bound))
                .is_none()
        );
        assert_eq!(warnings[0].reason, "evaluationFault");

        grounded.model.actions[0].guard = None;
        grounded.model.types.get_mut(&name()).unwrap().consumption = ConsumptionMode::Linear;
        grounded.model.actions[0]
            .claims
            .release
            .insert("row".into());
        warnings.clear();
        assert!(
            model
                .explore(&grounded, safety_only, &mut |bound| warnings.push(bound))
                .is_none()
        );
        assert_eq!(warnings[0].reason, "claimFault");
    }
    model
        .acts
        .push(action("safe", program("safe", Some(false))));
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    let mut findings = Vec::new();
    model.check_slice(&slice, &candidate, &mut findings);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].message.contains("safe: BoundedIncomplete"));
    let verdict = &findings[0].to_json()["witness"]["verdict"];
    assert_eq!(verdict["lawId"], "safe");
    assert_eq!(verdict["reason"], "modelPreparation");
    assert!(verdict["maximum"].is_null());
}

#[test]
fn replay_and_timer_steps_have_distinct_incomplete_reasons() {
    use super::verdict::validate_trace;
    use norn_mc::{PreparedModel, StepLabel};

    let model = domain(
        &["safe"],
        vec![action("safe", program("safe", Some(false)))],
    );
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    let grounded = model.ground(&slice).unwrap();
    let prepared = PreparedModel::with_universe(&grounded.model, &grounded.seeds).unwrap();
    let (_, mut trace) = model.explore(&grounded, true, &mut |_| {}).unwrap();
    assert_eq!(validate_trace(&prepared, &trace), Ok(()));
    trace.steps[0].label = StepLabel::Action {
        name: "unavailable".into(),
    };
    assert_eq!(validate_trace(&prepared, &trace), Err("traceReplay"));
    trace.steps[0].label = StepLabel::Tick {
        object: grounded.seeds[0].clone(),
    };
    assert_eq!(validate_trace(&prepared, &trace), Err("timerStep"));
}

#[test]
fn invalid_initial_values_do_not_hide_a_failed_law_search() {
    let mut model = domain(&["safe"], vec![action("safe", program("safe", Some(true)))]);
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    let grounded = model.ground(&slice).unwrap();
    model.kinds.get_mut(&name()).unwrap().lifecycle = Some(norn_mc::LifecycleModel {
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
    assert_eq!(warnings[0].reason, "checkInitial");
    assert_eq!(warnings[0].initial_index, Some(0));
}

#[test]
fn law_follows_writes_and_refusals_before_grounding() {
    let mut write = action("safe", program("source", None));
    write
        .exact
        .as_mut()
        .unwrap()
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
    let slice = Influence::new(&model).slice(&model, 0, &model.laws[0]);
    assert_eq!(slice.actions, BTreeSet::from([0, 1, 2]));
    let mut findings = Vec::new();
    let candidates = BTreeSet::from(["candidate"]);
    model.check_slice(&slice, &candidates, &mut findings);
    assert!(findings.iter().any(|d| d.code == "v2.mc.law_violation"));
    let lifecycle = model.lifecycle_slice();
    assert_eq!(lifecycle.actions.len(), model.acts.len());
    model.check_slice(&lifecycle, &candidates, &mut findings);
    let warning = findings.last().unwrap();
    assert!(!warning.is_error());
    let verdict = &warning.to_json()["witness"]["verdict"];
    assert_eq!(verdict["kind"], "BoundedIncomplete");
    assert_eq!(verdict["limit"], "steps");
    assert_eq!(verdict["maximum"], MAX_STEPS);
    assert_eq!(verdict["groundedSteps"], MAX_STEPS);
    assert_eq!(verdict["statesExplored"], 0);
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
        .unwrap()
        .fields
        .insert(path("counter").property, FieldDomain::Int { lo: 0, hi: 15 });
    model.laws.clear();
    let slice = model.lifecycle_slice();
    let mut grounded = model.ground(&slice).unwrap();
    assert!(grounded.model.laws.is_empty());
    grounded.model.actions[0].writes[0].update = Update::Add(1);
    let mut warnings = Vec::new();
    let _result = model.explore(&grounded, false, &mut |bound| warnings.push(bound));
    let first = &warnings[0];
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
                .unwrap()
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
