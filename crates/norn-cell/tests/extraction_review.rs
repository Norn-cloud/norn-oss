use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::{Model, SqliteCell, kernel_record_types_recording_claim_deltas};
use norn_ir::v2::owa::{OwaClaim, OwaClaimGraph};
use norn_ir::{ActionRoot, MarkingId, ObjectTypeName, PropertyId};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::action_commit::v2_exec::review::{
    Finding, ScopedEvidence, confirmed_facts, evidence_history, propose, propose_stored,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost, DecisionTurn, FactEvent, FactKey,
    FactMutation, FactVersion, FactWrite, LogicalTime, TypeCatalog, World,
};
use serde_json::{Value, from_value, json};

struct Reader(V2Policy, bool);

impl ActionAuthorizer for Reader {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.0)
    }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.1.then_some(()).ok_or(ActionDenial::Invisible)
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type ResultOf<T> = Result<T, Box<dyn Error>>;

fn fixture(ty: &str, digest: &str) -> ResultOf<(Cell, Model, Reader, ActionRoot)> {
    let mut defs = kernel_record_types_recording_claim_deltas();
    defs.push(from_value(json!({"name":ty,"properties":[
        {"id":"available","type":{"kind":"integer"}},
        {"id":"allocated","type":{"kind":"integer"}},
        {"id":"confirmed_digest","type":{"kind":"text"}}
    ]}))?);
    defs.push(from_value(
        json!({"name":"example.Scan","properties":[{"id":"graph","type":{"kind":"text"}}]}),
    )?);
    let source = if ty == "example.Payment" {
        json!({"predicate":"reference"})
    } else {
        json!("subject")
    };
    let review = json!({"subjectType":"example.Scan","graphProperty":"graph",
        "keys":{"row":source},"inputs":{"amount":"reading"},
        "confirmations":{"present":{"binding":"row","digestProperty":"confirmed_digest"}}});
    let model = Model::from_definitions(&defs, &[])?;
    let mut cell = Cell::open_in_memory(model.clone(), "example/dev", |_| JsonObject::new())?;
    let key = FactKey::new(ty, "event");
    let values: JsonObject =
        from_value(json!({"available":72000,"allocated":0,"confirmed_digest":digest}))?;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: key.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: values.clone(),
            },
        }],
        events: vec![FactEvent::Created { key, values }],
        ..CellCommit::empty()
    })?;
    let int = json!({"kind":"int","lo":0,"hi":10000000});
    let slice = json!([{"key":"triggerObject","name":"row","objectType":ty}]);
    let rule = json!({"ruleId":"allocate.value","ruleVersion":"3","params":{"amount":int},"output":int,"slice":slice,
        "program":{"params":[{"name":"amount","ty":int}],"body":{"lets":[{"id":0,"ty":int,"op":{"kind":"param","param":0}}],"result":0}}});
    let action = from_value(
        json!({"actionId":"example.allocate","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
        "inputSchema":{"type":"object","properties":{"amount":{"type":"integer"}}},"outputSchema":{"type":"object","properties":{}},
        "writes":[{"entityKind":ty,"change":"modified"}],
        "extensions":{"norn.v2/1.0.0":{"action":{"review":review,"contract":{"actionId":"example.allocate","actionVersion":"2","bindings":[{"name":"row","objectType":ty,"mode":"pin"}]},
        "inputSchema":{"amount":int},"writes":[{"binding":"row","objectType":ty,"property":"allocated","rule":rule}]}}}}),
    )?;
    let mut policy = V2Policy::default();
    policy.laws.insert(ObjectTypeName(ty.into()), vec![from_value(json!({
        "ruleId":"allocation.within_available","ruleVersion":"3","params":{},"slice":slice,"output":{"kind":"bool"},
        "program":{"params":[],"body":{"lets":[
            {"id":0,"ty":int,"op":{"kind":"read","path":{"alias":"row","property":"allocated"}}},
            {"id":1,"ty":int,"op":{"kind":"read","path":{"alias":"row","property":"available"}}},
            {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":0,"rhs":1}}
        ],"result":2}}
    }))?]);
    Ok((cell, model, Reader(policy, true), action))
}

fn call(action: &ActionRoot) -> ActionCall<'_> {
    ActionCall {
        action,
        action_artifact_id: "example.allocate.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".into(), "example".into()),
            ("environmentId".into(), "dev".into()),
        ]),
        actor: "reviewer".into(),
        approved_intent: None,
        input: JsonObject::new(),
        idempotency_key: "review".into(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: "review".into(),
            now: LogicalTime::from_millis(10000),
            world: World::Main,
            consumes: None,
        },
    }
}

fn claim(predicate: &str, value: Value) -> ResultOf<OwaClaim> {
    Ok(from_value(
        json!({"claimId":predicate,"subjectType":"example.Scan","subjectId":"event","predicate":predicate,"value":value,
        "occurredOn":"2026-01-02T10:00:00Z","recordedAt":"2026-01-02T10:05:00Z","confidenceBps":7800,
        "sourceRef":{"system":"scan","record":"page-1"},"evidenceDigest":"excerpt"}),
    )?)
}

#[test]
fn allocation_uses_only_the_bound_balance() -> ResultOf<()> {
    let ty = "example.Payment";
    let (mut cell, model, mut auth, action) = fixture(ty, "")?;
    let template = call(&action);
    let catalog = TypeCatalog::new(model.object_types());
    let key = FactKey::new(ty, "event");
    let before = cell.load(&key)?;
    let mut graph = OwaClaimGraph::default();
    let mut run = |graph: &OwaClaimGraph, auth: &Reader, id: &str, markings: &[MarkingId]| {
        propose(
            &mut cell,
            &catalog,
            &template,
            auth,
            &ScopedEvidence {
                scope: &template.scope,
                subject_id: id,
                graph,
                markings,
            },
        )
    };
    assert!(matches!(
        run(&graph, &auth, "event", &[]),
        Err(Finding::Missing(_))
    ));
    graph.claims.push(claim("reference", json!("event"))?);
    graph.claims.push(claim("reading", json!(7200000))?);
    graph.claims.push(claim("available", json!(7200000))?);
    let proposal = run(&graph, &auth, "event", &[]).map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        proposal.finding,
        Some(Finding::Contradiction {
            code: "allocation.within_available".into()
        })
    );
    assert!(matches!(
        run(&graph, &auth, "event", &[MarkingId("unknown".into())]),
        Err(Finding::Unavailable)
    ));
    auth.1 = false;
    assert!(matches!(
        run(&graph, &auth, "event", &[]),
        Err(Finding::Unavailable)
    ));
    auth.1 = true;
    for row in &mut graph.claims {
        row.subject_id = "missing".into();
        if row.predicate == "reference" {
            row.value = norn_ir::RuntimeValue::String("missing".into());
        }
    }
    assert!(matches!(
        run(&graph, &auth, "missing", &[]),
        Err(Finding::Unavailable)
    ));
    assert_eq!(cell.load(&key)?, before);
    auth.1 = true;
    let graph = OwaClaimGraph {
        claims: vec![
            claim("reference", json!("event"))?,
            claim("reading", json!(7200000))?,
        ],
        edges: vec![],
    };
    let source = FactKey::new("example.Scan", "event");
    let values: JsonObject = from_value(json!({"graph":serde_json::to_string(&graph)?}))?;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: source.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: values.clone(),
            },
        }],
        events: vec![FactEvent::Created {
            key: source,
            values,
        }],
        ..CellCommit::empty()
    })?;
    let mut pin = norn_ir::provenance::FactRef::new("example.Scan", "event", 1);
    let stored = propose_stored(&mut cell, &catalog, &template, &auth, &pin)
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(stored.finding, proposal.finding);
    pin.version = 2;
    assert!(matches!(
        propose_stored(&mut cell, &catalog, &template, &auth, &pin),
        Err(Finding::StaleEvidence)
    ));
    assert_eq!(cell.load(&key)?, before);
    Ok(())
}

#[test]
fn attendance_counts_a_confirmed_event_once() -> ResultOf<()> {
    let ty = "example.Attendance";
    let present = claim("present", json!(true))?;
    let (mut cell, model, auth, action) = fixture(ty, &present.canonical_digest()?)?;
    let template = call(&action);
    let catalog = TypeCatalog::new(model.object_types());
    let mut graph = OwaClaimGraph {
        claims: vec![
            claim("reading", json!(1))?,
            present.clone(),
            present.clone(),
        ],
        edges: vec![],
    };
    let mut run = |graph: &OwaClaimGraph| {
        propose(
            &mut cell,
            &catalog,
            &template,
            &auth,
            &ScopedEvidence {
                scope: &template.scope,
                subject_id: "event",
                graph,
                markings: &[],
            },
        )
    };
    let proposal = run(&graph).map_err(|e| format!("{e:?}"))?;
    assert_eq!(proposal.finding, None);
    let field = PropertyId("present".into());
    assert_eq!(proposal.history_for(&field).count(), 1);
    assert_eq!(
        confirmed_facts([&proposal, &proposal], &field),
        Ok(vec![&present])
    );
    let mut invalid = graph.clone();
    invalid.claims[0].value = from_value(json!(7200000))?;
    let rejected = run(&invalid).map_err(|e| format!("{e:?}"))?;
    assert!(matches!(
        rejected.finding,
        Some(Finding::Contradiction { .. })
    ));
    assert_eq!(rejected.confirmed_fact(&field), None);
    for row in &mut graph.claims {
        row.confidence_bps = 10000;
    }
    let changed = run(&graph).map_err(|e| format!("{e:?}"))?;
    assert_eq!(changed.confirmed_fact(&field), None);
    assert_eq!(
        confirmed_facts([&proposal, &changed], &field),
        Err(Finding::Ambiguous(field.clone()))
    );
    let mut correction = present.clone();
    correction.claim_id = "correction".into();
    correction.value = norn_ir::RuntimeValue::Bool(false);
    correction.recorded_at.0 = "2026-01-03T10:00:00Z".into();
    graph.claims.push(correction);
    graph.edges.push(from_value(
        json!({"fromClaimId":"correction","toClaimId":"present","kind":"supersedes"}),
    )?);
    let revised = run(&graph).map_err(|e| format!("{e:?}"))?;
    assert_eq!(revised.history_for(&field).count(), 2);
    assert_eq!(revised.confirmed_fact(&field), None);
    let scope = BTreeMap::from([("orgId".into(), "other".into())]);
    let other_scope = ScopedEvidence {
        scope: &scope,
        subject_id: "event",
        graph: &graph,
        markings: &[],
    };
    assert_eq!(
        evidence_history(
            &template,
            &auth,
            &other_scope,
            &ObjectTypeName("example.Scan".into())
        ),
        Err(Finding::Unavailable)
    );
    let mut other = claim("reading", json!(2))?;
    other.claim_id = "other".into();
    graph.claims.push(other);
    assert!(matches!(run(&graph), Err(Finding::Ambiguous(_))));
    graph.edges.push(from_value(
        json!({"fromClaimId":"other","toClaimId":"reading","kind":"contradicts"}),
    )?);
    assert!(matches!(run(&graph), Err(Finding::ContradictoryEvidence)));
    assert_eq!(
        cell.load(&FactKey::new(ty, "event"))?.version,
        FactVersion(1)
    );
    Ok(())
}
