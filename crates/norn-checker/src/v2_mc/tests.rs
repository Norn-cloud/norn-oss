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
        laws: vec![Law {
            artifact: "candidate".into(),
            pointer: "/law".into(),
            id: "safe".into(),
            object_type: name(),
            alias: "row".into(),
            program: program("safe", None),
        }],
    }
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
    let slice = model.lifecycle_slice();
    let mut grounded = model.ground(&slice).unwrap();
    assert!(grounded.model.laws.is_empty());
    grounded.model.actions[0].writes[0].update = Update::Add(1);
    let mut warnings = Vec::new();
    let _result = model.explore(&grounded, false, &mut |bound| warnings.push(bound));
    let first = &warnings[0];
    assert_eq!(first.limit, "depth");
    assert_eq!(first.maximum, CONFIG.max_depth);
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
    let slice = model.lifecycle_slice();
    let mut findings = Vec::new();
    model.check_slice(&slice, &BTreeSet::from(["candidate"]), &mut findings);
    let bounds: Vec<_> = findings
        .iter()
        .filter_map(|d| d.witness.as_ref()?.bounded.as_ref())
        .collect();
    assert!(bounds.iter().any(|b| b.limit == "initialStates"));
    assert!(bounds.iter().any(|b| b.limit == "states"
        && b.maximum == CONFIG.max_states
        && b.states_explored == CONFIG.max_states
        && b.edges_explored > 0));
}
