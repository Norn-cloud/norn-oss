#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    reason = "integration-test fixture helpers use concise assertions"
)]

//! Shared commit admission for object and interface invariants, governing laws,
//! and the authorized observed-data path.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use norn_expr::{EvaluationBudget, TurnFuel};
use norn_ir::provenance::{
    FactRef, InstanceProvenance, MappingVersion, SourceRecordRef, UtcTimestamp,
};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ConstraintClass as CC, DataQualityFinding as DQF,
    DataQualityFindingStatus, DataQualityLineage, DataQualityOutcome as DQO,
    DataQualityRuleRef as DQR, DataQualitySeverity as DQS, DataQualitySubject, DecisionOutput,
    InterfaceDef, InvariantId, InvariantOwner as IO, ObjectTypeDef, ObjectTypeName as OTN,
    PropertyTypeDef, RuntimeValue as RV,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::governing_laws::{self, LawEvaluationError as LEE};
use norn_kernel::snapshot_observe::{
    ObservationAuthorization, ObservationEvent as OE, ObservationRefusal as OR,
    commit_observed_snapshot, prepare_observed_snapshot,
};
use norn_kernel::{
    ActionCall, ActionRefusal, CellCommit, CellHost, CommitError as CE, CommitView, Consumed,
    DataQualityRuleClassification as DQC, DecisionRefusal as DR, DecisionTurn, FactEvent,
    FactExpectation, FactKey as FK, FactMutation, FactSlice, FactVersion as FV, FactWrite, LinkKey,
    LinkWrite, LogicalTime, ObservationId, Observed, Provenance, TypeCatalog, commit_action,
    commit_decision, load_slice,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};

use crate::support::{
    AllowAction, Cell as CommandCell, closed_schema, commit_links, commit_writes,
    commit_writes_and_links, create_commit, delete_fact, j, jv, main_turn, new_cell,
    observed_snapshot, put_commit, put_fact, rec as obj, remove_link,
};

const ITEM: &str = "invariant.Item";
const SUBTYPE: &str = "invariant.SpecialItem";
const INTERFACE: &str = "invariant.Named";
const FUEL_ITEM: &str = "invariant.FuelItem";
const NUM_ITEM: &str = "invariant.NumericStringItem";
const TEMP_ITEM: &str = "invariant.TemporalItem";
const SEASON: &str = "invariant.SeasonWindow";
const DOC: &str = "linklaw.Doc";
const SDOC: &str = "linklaw.SpecialDoc";
const LINE: &str = "linklaw.Line";
const SLINE: &str = "linklaw.SpecialLine";
const OWNER: &str = "linklaw.Owner";
const TASK: &str = "linklaw.Task";

type ObsCell = MemoryCell<OE, JsonObject, JsonObject>;
type Checked = Result<(), Box<dyn std::error::Error>>;

fn fk(ty: &str, k: &str) -> FK {
    FK::new(ty, k)
}
fn turn(id: &str) -> DecisionTurn {
    main_turn(id.to_owned(), 1_000)
}
fn cat<'a>(ts: &'a [ObjectTypeDef], ifs: &'a [InterfaceDef]) -> TypeCatalog<'a> {
    TypeCatalog::new(ts).with_interfaces(ifs)
}
fn defs() -> (Vec<ObjectTypeDef>, Vec<InterfaceDef>) {
    (
        j(
            r#"[{"name":"invariant.Item","implements":["invariant.Named"],"properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved"],"transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}],"invariants":[{"id":"positive_amount","expression":"self.amount > 0","message":"amount must be positive"},{"id":"not_approved","expression":"self.status != \"approved\"","message":"approval requires a separate review"}]},{"name":"invariant.SpecialItem","extends":"invariant.Item","invariants":[{"id":"below_limit","expression":"self.amount < 100","message":"amount must be below one hundred"}]}]"#,
        ),
        j(
            r#"[{"name":"invariant.Named","properties":[{"id":"item_id","type":{"kind":"text"}}],"invariants":[{"id":"named_item","classification":"integrity","expression":"self.item_id != \"\"","message":"item id is required"}]}]"#,
        ),
    )
}
fn q_item() -> ObjectTypeDef {
    j(
        r#"{"name":"invariant.Item","properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}}],"invariants":[{"id":"positive_amount","classification":"quality","expression":"self.amount > 0","message":"amount must be positive"}]}"#,
    )
}
fn cell() -> CommandCell {
    let (ts, ifs) = defs();
    new_cell().with_types(ts).with_interfaces(ifs)
}
fn obs_cell() -> ObsCell {
    let (ts, ifs) = defs();
    MemoryCell::new(|_| JsonObject::new())
        .with_types(ts)
        .with_interfaces(ifs)
}
fn empty_cr<E, C, T>(ks: impl IntoIterator<Item = FK>) -> CellCommit<E, C, T> {
    commit_writes(
        ks.into_iter()
            .map(|k| put_fact(k, FV::ABSENT, JsonObject::new()))
            .collect(),
    )
}
fn seed_obs(ts: Vec<ObjectTypeDef>, entries: &[(&FK, &JsonObject)]) -> ObsCell {
    let mut c: ObsCell = MemoryCell::new(|_| JsonObject::new()).with_types(ts);
    let ws = entries
        .iter()
        .map(|(k, v)| put_fact((*k).clone(), FV::ABSENT, (*v).clone()))
        .collect();
    c.commit(commit_writes(ws)).unwrap();
    c
}
fn last_f(c: &ObsCell) -> Vec<&DQF> {
    c.ledger()
        .last()
        .unwrap()
        .events
        .iter()
        .filter_map(|e| {
            if let OE::DataQualityFinding { fact } = e {
                Some(fact)
            } else {
                None
            }
        })
        .collect()
}
fn prep_o(
    c: &TypeCatalog<'_>,
    sl: &FactSlice,
    k: &FK,
    v: &JsonObject,
    id: &str,
    p: &InstanceProvenance,
) -> (
    CellCommit<OE, JsonObject, JsonObject>,
    ObservationAuthorization,
) {
    prepare_observed_snapshot(c, sl, &turn(id), observed_snapshot(k, v, &[], p))
        .unwrap()
        .into_parts()
}
fn src_prov() -> InstanceProvenance {
    InstanceProvenance {
        source_fields: Vec::new(),
        markings: Vec::new(),
        source: SourceRecordRef::new("ERPNext", "Item/ITEM-42"),
        mapping_version: MappingVersion("erpnext.item@4".into()),
        transform: Some("item.attributes".into()),
        observed_at: Some(UtcTimestamp("2026-10-04T12:00:00Z".into())),
        recorded_at: UtcTimestamp("2026-10-05T00:00:00Z".into()),
        upstream: vec![FactRef::new("erp.SourceRecord", "source-head", 42)],
    }
}
fn deliv_prov() -> Provenance {
    Provenance {
        source: "ERPNext".into(),
        source_id: "Item/ITEM-42".into(),
        observed_at: LogicalTime::from_millis(1_000),
        mapping_version: "erpnext.item@4".into(),
    }
}
fn out(facts: &Value, eff: bool) -> DecisionOutput {
    let c = if eff {
        json!([{"kind": "notify", "message": "t"}])
    } else {
        json!([])
    };
    let t = if eff {
        json!([{"afterMillis": 50, "timerId": "f"}])
    } else {
        json!([])
    };
    jv(json!({"facts": facts, "commands": c, "timers": t}))
}
fn ref_rec(c: &CommandCell, prior: usize, k: &FK, own: &IO, inv: &str, att: &str) {
    assert_eq!(c.ledger().len(), prior + 1);
    let e = c.ledger().last().unwrap();
    assert!(e.written.is_empty() && e.linked.is_empty() && e.events.len() == 1);
    assert!(
        matches!(&e.events[0], FactEvent::InvariantRefused { key, owner, id, message, outcome: DQO::NotSatisfied, attempt_id }
        if key == k && owner == own && id.as_str() == inv && !message.is_empty() && attempt_id == att)
    );
}
fn mk_act(id: &str, ty: &str, id_f: &str, props: Value, req: &[&str], tr: bool) -> ActionRoot {
    let kind = if tr {
        "fire_transition"
    } else {
        "upsert_input_object"
    };
    let mut eff = json!({"kind":kind,"objectIdField":id_f,"objectKind":ty,"entityArtifactId":format!("{ty}.entity"),"entityArtifactVersion":"1.0.0"});
    let ch: &[&str] = if tr {
        eff["lifecycle"] = json!("status");
        eff["transition"] = json!("approve");
        &["modified"]
    } else {
        &["created", "modified"]
    };
    let ws: Vec<_> = ch
        .iter()
        .map(|c| json!({"entityKind": ty, "change": c}))
        .collect();
    let dt = ty.rsplit('.').next().unwrap();
    jv(
        json!({"actionId":id,"scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"ledgerCategory":"invariant.test","inputSchema":closed_schema(props,req),"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"writes":ws,"effectProgram":eff,"commands":[{"connector":"test","operation":"submit","doctype":dt,"name":format!("input.{id_f}"),"fields":{}}]}),
    )
}
fn item_act(kind: &str) -> ActionRoot {
    let tr = kind == "fire_transition";
    let p = if tr {
        j(r#"{"item_id":{"type":"string"}}"#)
    } else {
        j(r#"{"item_id":{"type":"string"},"amount":{"type":"integer"},"status":{"type":"string"}}"#)
    };
    mk_act(
        &format!("invariant.{kind}"),
        ITEM,
        "item_id",
        p,
        &["item_id"],
        tr,
    )
}
fn acall<'a>(action: &'a ActionRoot, input: Value, ik: &str, tid: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "invariant.test.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".into(), "org_demo".into()),
            ("environmentId".into(), "test".into()),
        ]),
        actor: "agent:test".into(),
        approved_intent: None,
        input: obj(input),
        idempotency_key: ik.into(),
        object_type: Some(OTN(ITEM.into())),
        turn: turn(tid),
        trace: None,
    }
}
fn fuel_fix(sat: bool, cls: CC, bytes: usize) -> (ObjectTypeDef, JsonObject) {
    let cmp = bytes * 2 + usize::from(!sat);
    let mut t: ObjectTypeDef = j(
        r#"{"name":"invariant.FuelItem","properties":[{"id":"record_id","type":{"kind":"text"}},{"id":"payload","type":{"kind":"text"}},{"id":"auxiliary","type":{"kind":"text"}}],"invariants":[{"id":"payload_lengths","expression":"true","message":"len"}]}"#,
    );
    t.invariants[0].expression =
        norn_ir::ZenExpression(format!("len(self.payload) + len(self.auxiliary) == {cmp}"));
    t.invariants[0].classification = cls;
    (
        t,
        obj(json!({"record_id":"f","payload":"p".repeat(bytes),"auxiliary":"a".repeat(bytes)})),
    )
}
fn fkeys(pfx: &str) -> [FK; 6] {
    std::array::from_fn(|i| fk(FUEL_ITEM, &format!("{pfx}-{i}")))
}
fn fwrites(ks: &[FK], v: &JsonObject) -> Vec<FactWrite> {
    ks.iter()
        .cloned()
        .map(|k| put_fact(k, FV::ABSENT, v.clone()))
        .collect()
}
fn fuel_err<E: 'static>(
    c: &MemoryCell<E, JsonObject, JsonObject>,
    e: &CE<Infallible>,
    ks: &[FK],
    pr: usize,
) {
    assert_eq!(e.code(), "commit.invariant_budget_exceeded");
    assert!(
        matches!(e, CE::InvariantBudgetExceeded { limit, .. } if *limit == EvaluationBudget::default().units())
    );
    assert_eq!(c.ledger().len(), pr);
    assert!(
        ks.iter().all(|k| !c.load(k).unwrap().exists())
            && c.outbox().is_empty()
            && c.timers().is_empty()
    );
}
fn direct_law() -> ArtifactEnvelope {
    let mut ls: Vec<Value> = j(include_str!("../../../fixtures/law-ir/laws.json"));
    let l = &mut ls[0];
    l["artifactId"] = json!("invariant.amount.law");
    l["dependencies"][0]["artifactId"] = json!("invariant.Item.entity");
    l["payload"]["id"] = json!("amount_bounded");
    l["payload"]["subject"] = json!(ITEM);
    l["payload"]["scope"] = json!({"root":{"kind":"entity","id":ITEM},"objectTypes":[ITEM]});
    l["payload"]["response"] = json!({"kind":"predicate","expression":"self.amount > 100"});
    jv(l.clone())
}
fn inv_law() -> ArtifactEnvelope {
    let mut l = serde_json::to_value(direct_law()).unwrap();
    l["payload"]["modality"] = json!({"kind": "always"});
    l["payload"].as_object_mut().unwrap().remove("condition");
    l["payload"]["response"] =
        json!({"kind":"invariant","objectType":ITEM,"invariantId":"positive_amount"});
    jv(l)
}
fn if_law(scope: &[&str], inv: &str) -> ArtifactEnvelope {
    let mut l = serde_json::to_value(inv_law()).unwrap();
    l["artifactId"] = json!("invariant.named.law");
    l["payload"]["id"] = json!("named_item_required");
    l["payload"]["subject"] = json!(INTERFACE);
    l["payload"]["scope"] = json!({"root":{"kind":"entity","id":INTERFACE},"objectTypes":scope});
    l["payload"]["response"] = json!({"kind":"invariant","objectType":INTERFACE,"invariantId":inv});
    jv(l)
}
fn exc(id: &str, ov: &str, cond: &str) -> Value {
    json!({"id":id,"overrides":ov,"condition":cond,"rationale":id,"source":{"artifactId":"invariant.amount.law","pointer":"/payload"}})
}
fn with_exc(es: &[Value]) -> ArtifactEnvelope {
    let mut l = serde_json::to_value(direct_law()).unwrap();
    l["payload"]["exceptions"] = json!(es);
    jv(l)
}
fn link_law(id: &str, subj: &str, expr: &str) -> ArtifactEnvelope {
    let p = json!({"source":"authoring_sdk","sourcePath":"invariant_commit.rs"});
    jv(
        json!({"artifactId":format!("{id}.law"),"dependencies":[{"artifactId":format!("{subj}.entity"),"kind":"entity","required":true,"version":"0.1.0"}],"irVersion":"0.1","kind":"law","lifecycle":"draft","name":id,"namespace":"linklaw","payload":{"id":id,"lawVersion":"0.1","modality":{"kind":"never"},"owner":"linklaw.controls","provenance":p,"rationale":id,"response":{"kind":"predicate","expression":expr},"scope":{"root":{"kind":"entity","id":subj},"objectTypes":[subj]},"severity":"error","subject":subj},"provenance":p,"scope":{"environmentId":"dev","orgId":"org_demo"},"version":"0.1.0"}),
    )
}
fn doc_types() -> Vec<ObjectTypeDef> {
    j(
        r#"[{"name":"linklaw.Doc","properties":[{"id":"limit","type":{"kind":"integer"}}]},{"name":"linklaw.SpecialDoc","extends":"linklaw.Doc"},{"name":"linklaw.Line","properties":[{"id":"amount","type":{"kind":"integer"}}]},{"name":"linklaw.SpecialLine","extends":"linklaw.Line","links":[{"id":"doc","target":"linklaw.Doc","cardinality":{"to":"one","from":"many"},"inverse":"lines"}]}]"#,
    )
}
fn pnew(ty: &str, k: &str, v: Value) -> FactWrite {
    put_fact(fk(ty, k), FV::ABSENT, obj(v))
}
fn mk_lk(s: &FK, l: &str, t: &FK) -> LinkWrite {
    crate::support::add_link(
        LinkKey::new(s.clone(), l, t.clone()),
        FV::ABSENT,
        JsonObject::new(),
    )
}
fn link_adm(def: ObjectTypeDef, vals: JsonObject, exp: Option<&JsonObject>) {
    let ty_name = def.name.as_str();
    let (src, tgt, sd) = (fk(ty_name, "s"), fk(ty_name, "t"), fk(ty_name, "sd"));
    let lk = LinkKey::new(src.clone(), "related", tgt.clone());
    let mut host = new_cell().with_types(vec![def]);
    host.commit(empty_cr([src.clone(), tgt.clone()])).unwrap();
    let bef = [&src, &tgt].map(|k| host.load(k).unwrap());
    let ws = vec![put_fact(sd.clone(), FV::ABSENT, JsonObject::new())];
    let ls = vec![crate::support::add_link(lk.clone(), FV::ABSENT, vals)];
    let res = host.commit(commit_writes_and_links(ws, ls));
    if exp.is_some() {
        assert_eq!(
            (
                res.unwrap().written.len(),
                host.load(&sd).unwrap().exists(),
                host.ledger().len()
            ),
            (1, true, 2)
        );
    } else {
        assert_eq!(
            (
                res.unwrap_err().code(),
                host.load(&sd).unwrap().exists(),
                host.ledger().len()
            ),
            ("commit.effective_values", false, 1)
        );
    }
    assert_eq!(host.load_link(&lk).unwrap().values.as_ref(), exp);
    assert_eq!([&src, &tgt].map(|k| host.load(k).unwrap()), bef);
    assert_eq!(host.outbox().len(), 0);
}

#[test]
fn domains_raw_temporal_defaults_and_numeric_refs() {
    let pin = DQR::Law {
        artifact_id: "d.law".into(),
        law_id: "p".into(),
        version: "sha256:v1".into(),
    };
    assert_eq!(
        TypeCatalog::new(&[])
            .classify_data_quality_rule(&pin)
            .unwrap(),
        DQC::Unverified
    );

    let check_dec = |sc: u32, m: i64, nest: bool, def: bool| {
        for pl in [sc, sc + 1] {
            let p = usize::try_from(pl).unwrap();
            let d = format!("{m:0>w$}", w = p + 1);
            let (w, f) = d.split_at(d.len() - p);
            let txt = if p == 0 {
                w.to_owned()
            } else {
                format!("{w}.{f}")
            };
            let wrap = |v| if nest { json!({"amount": v}) } else { v };
            let num = wrap(j(&txt));
            let dom = if nest {
                json!({"kind":"record","members":[{"id":"amount","type":{"kind":"decimal","scale":sc}}]})
            } else {
                json!({"kind":"decimal","scale":sc})
            };
            let mut prop = json!({"id": "reading", "type": dom});
            if def {
                prop["default"] = wrap(json!(txt));
            }
            let d: ObjectTypeDef = jv(
                json!({"name":"demo.LinkDomain","links":[{"id":"related","target":"demo.LinkDomain","cardinality":{"to":"many","from":"many"},"properties":[prop]}]}),
            );
            let exp = (pl == sc).then(|| obj(json!({"reading": num})));
            link_adm(
                d,
                if def {
                    JsonObject::new()
                } else {
                    obj(json!({"reading": num}))
                },
                exp.as_ref(),
            );
        }
    };
    for n in [false, true] {
        for d in [false, true] {
            check_dec(3, 12341, n, d);
        }
    }
    hegel::Hegel::new(|tc| {
        check_dec(
            tc.draw(gs::integers::<u32>().max_value(8)),
            tc.draw(gs::integers::<i64>().min_value(1).max_value(9999)) * 10 + 1,
            tc.draw(gs::booleans()),
            tc.draw(gs::booleans()),
        );
    })
    .run();

    for (dt, dok) in [("2025-02-29", false), ("2024-02-29", true)] {
        for (ts, tok) in [
            ("2025-02-29T12:30:00+02:30", false),
            ("2024-02-29T12:30:00+02:30", true),
        ] {
            let d: ObjectTypeDef = jv(
                json!({"name":TEMP_ITEM,"links":[{"id":"related","target":TEMP_ITEM,"cardinality":{"to":"many","from":"many"},"properties":[{"id":"day","type":{"kind":"date"},"default":dt},{"id":"at","type":{"kind":"timestamp","timezone":"offset"},"default":ts}]}]}),
            );
            let exp =
                (dok && tok).then(|| j(r#"{"at":"2024-02-29T10:00:00Z","day":"2024-02-29"}"#));
            link_adm(d, JsonObject::new(), exp.as_ref());
        }
    }

    let mut oc = obs_cell();
    let k = fk(ITEM, "ri");
    let prov = src_prov();
    let fnd = DQF::v2(
        DQR::Invariant {
            owner: IO::Object(OTN(ITEM.into())),
            invariant_id: InvariantId("positive_amount".into()),
            version: "sha256:t".into(),
        },
        vec![DataQualitySubject::new(OTN(ITEM.into()), "ri")],
        DQS::Error,
        "pos",
        DQO::NotSatisfied,
        vec![DataQualityLineage::new(prov.clone(), vec!["rt".into()])],
        prov.recorded_at.clone(),
        prov.recorded_at,
        DataQualityFindingStatus::Open,
    )
    .unwrap();
    let err = oc
        .commit(CellCommit {
            writes: vec![put_fact(
                k.clone(),
                FV::ABSENT,
                j(r#"{"item_id":"ri","amount":0,"status":"draft"}"#),
            )],
            events: vec![OE::DataQualityFinding { fact: fnd }],
            ..CellCommit::empty()
        })
        .unwrap_err();
    let (ts, ifs) = defs();
    let own = IO::Object(OTN(ITEM.into()));
    let ver = cat(&ts, &ifs)
        .invariant_owner_version(&own)
        .unwrap()
        .unwrap();
    let pin = DQR::Invariant {
        owner: own,
        invariant_id: InvariantId("positive_amount".into()),
        version: ver,
    };
    assert_eq!(
        (
            err.code(),
            norn_kernel::Refusable::refusal(&err).reason.unwrap().pin
        ),
        ("commit.invariant_violation", Some(pin))
    );
    assert!(
        oc.load(&k).unwrap().values.is_none() && oc.ledger().is_empty() && oc.outbox().is_empty()
    );

    let tdef: ObjectTypeDef = j(
        r#"{"name":"invariant.TemporalItem","properties":[{"id":"service_date","type":{"kind":"date"}},{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"}}]}"#,
    );
    let tcat = TypeCatalog::new(std::slice::from_ref(&tdef));
    let row = fk(TEMP_ITEM, "row");
    let good: JsonObject =
        j(r#"{"service_date":"2024-02-29","occurred_at":"2024-02-29T10:00:00Z"}"#);
    let mut fjson = Vec::new();
    for (fld, bad, id) in [
        ("service_date", "2025-02-29", "$property.service_date"),
        (
            "occurred_at",
            "2025-02-29T10:00:00+00:00",
            "$property.occurred_at",
        ),
    ] {
        let mut vals: JsonObject =
            j(r#"{"service_date":"2024-02-29","occurred_at":"2024-02-29T12:30:00+02:30"}"#);
        vals.insert(fld.into(), RV::from(bad));
        let mut nat = new_cell().with_types(vec![tdef.clone()]);
        assert!(
            matches!(nat.commit(create_commit(row.clone(), vals.clone())).unwrap_err(), CE::InvariantViolation { id: ref fid, outcome, .. } if fid.as_str() == id && *outcome == DQO::NotSatisfied)
        );
        nat.commit(create_commit(
            row.clone(),
            j(r#"{"service_date":"2024-02-29","occurred_at":"2024-02-29T12:30:00+02:30"}"#),
        ))
        .unwrap();
        let bef = nat.load(&row).unwrap();
        assert_eq!(bef.values.as_ref(), Some(&good));
        let sl = load_slice(&nat, [row.clone()]).unwrap();
        let d_out = out(
            &json!([{"op":"set","objectType":TEMP_ITEM,"key":row.key,"property":fld,"value":bad}]),
            false,
        );
        assert!(
            matches!(commit_decision(&mut nat, &tcat, &sl, &turn("p"), &d_out).unwrap_err(), DR::InvariantViolation { id: ref fid, outcome, .. } if fid.as_str() == id && *outcome == DQO::NotSatisfied)
        );
        let mut obs: ObsCell =
            MemoryCell::new(|_| JsonObject::new()).with_types(vec![tdef.clone()]);
        let osl = load_slice(&obs, [row.clone()]).unwrap();
        commit_observed_snapshot(
            &mut obs,
            &tcat,
            &osl,
            &turn("observation"),
            observed_snapshot(&row, &vals, &[], &src_prov()),
        )
        .unwrap();
        let mut exp = good.clone();
        exp.insert(fld.into(), RV::from(bad));
        assert_eq!(obs.load(&row).unwrap().values, Some(exp));
        let [f] = last_f(&obs)[..] else { panic!("one") };
        fjson.push(
            json!({"schema": f.schema_version, "rule": f.rule_ref, "outcome": f.outcome})
                .to_string(),
        );
    }
    expect![[r#"
        {"schema":2,"rule":{"kind":"builtin","id":"norn.temporal.property_validity","version":"1"},"outcome":{"kind":"invalid_temporal_observation","property":"service_date","value":"2025-02-29","reason":"must be a valid calendar date in YYYY-MM-DD form"}}
        {"schema":2,"rule":{"kind":"builtin","id":"norn.temporal.property_validity","version":"1"},"outcome":{"kind":"invalid_temporal_observation","property":"occurred_at","value":"2025-02-29T10:00:00+00:00","reason":"must be an RFC 3339 date-time with an admitted explicit offset"}}"#]].assert_eq(&fjson.join("\n"));

    let sdef: ObjectTypeDef = j(
        r#"{"name":"invariant.SeasonWindow","properties":[{"id":"season_start","type":{"kind":"date"}},{"id":"season_end","type":{"kind":"date"}}],"invariants":[{"id":"season_window","expression":"date(self.season_end) >= date(self.season_start)","message":"s"}]}"#,
    );
    let mut sc = new_cell().with_types(vec![sdef]);
    for (n, s, e) in [
        ("l", "2024-02-29", "2024-03-01"),
        ("e", "2024-02-29", "2024-02-29"),
    ] {
        sc.commit(create_commit(
            fk(SEASON, n),
            obj(json!({"season_start": s, "season_end": e})),
        ))
        .unwrap();
    }
    assert!(
        matches!(sc.commit(create_commit(fk(SEASON, "r"), j(r#"{"season_start":"2024-03-01","season_end":"2024-02-29"}"#))).unwrap_err(), CE::InvariantViolation { id, .. } if id.as_str() == "season_window")
    );

    let ndef: ObjectTypeDef = j(
        r#"{"name":"invariant.Item","properties":[{"id":"amount","type":{"kind":"integer"},"constraints":{"nullable":true},"default":"-1"}],"invariants":[{"id":"nonnegative_amount","expression":"(self.amount ?? 0) >= 0","message":"n"}]}"#,
    );
    let nk = fk(ITEM, "neg");
    assert_eq!(
        new_cell()
            .with_types(vec![ndef.clone()])
            .commit(create_commit(nk.clone(), JsonObject::new()))
            .unwrap_err()
            .code(),
        "commit.invariant_violation"
    );
    let mut noc: ObsCell = MemoryCell::new(|_| JsonObject::new());
    noc.commit(create_commit(nk.clone(), JsonObject::new()))
        .unwrap();
    noc = noc.with_types(vec![ndef.clone()]);
    let nsl = load_slice(&noc, [nk.clone()]).unwrap();
    commit_observed_snapshot(
        &mut noc,
        &TypeCatalog::new([&ndef]),
        &nsl,
        &turn("nd"),
        observed_snapshot(&nk, &JsonObject::new(), &[], &src_prov()),
    )
    .unwrap();
    assert_eq!(
        (noc.load(&nk).unwrap().values, last_f(&noc)[0].severity),
        (Some(j(r#"{"amount":-1}"#)), DQS::Error)
    );
    assert_eq!(
        new_cell()
            .with_types(ts)
            .commit(create_commit(
                fk(ITEM, "mi"),
                j(r#"{"item_id":"x","amount":1,"status":"draft"}"#)
            ))
            .unwrap_err()
            .code(),
        "commit.invariant_model"
    );

    let check_num = |amt: u32, cts: u32, rf: bool| {
        let pts: Vec<PropertyTypeDef> = j(
            r#"[{"name":"shared.count","type":{"kind":"integer"}},{"name":"shared.rate","type":{"kind":"decimal","scale":2}}]"#,
        );
        let rate = format!("{}.{:02}", cts / 100, cts % 100);
        let [at, rt] = if rf {
            [
                json!({"kind":"ref","name":"shared.count"}),
                json!({"kind":"ref","name":"shared.rate"}),
            ]
        } else {
            [
                json!({"kind":"integer"}),
                json!({"kind":"decimal","scale":2}),
            ]
        };
        let def: ObjectTypeDef = jv(
            json!({"name":"test.NumericDefaults","properties":[{"id":"amount","type":at,"default":amt.to_string()},{"id":"rate","type":rt,"default":rate}],"invariants":[{"id":"ea","expression":format!("self.amount == {amt}"),"message":"a"},{"id":"er","expression":format!("self.rate == {rate}"),"message":"r"}]}),
        );
        let k = fk(def.name.as_str(), "row");
        let c = TypeCatalog::new([&def]).with_property_types(&pts);
        let exp = JsonObject::from([
            ("amount".into(), RV::from(i64::from(amt))),
            (
                "rate".into(),
                RV::Number(norn_ir::Decimal::parse(&rate).unwrap()),
            ),
        ]);
        assert_eq!(
            norn_checker::check_property_type_defs(&pts, &BTreeSet::new()).len(),
            0
        );
        assert_eq!(
            c.effective_object_values(&k.object_type, &JsonObject::new())
                .unwrap(),
            exp
        );
        assert_eq!(
            norn_kernel::evaluate_invariants(
                &c,
                &k,
                &JsonObject::new(),
                &mut TurnFuel::new(norn_kernel::invariant_evaluation_budget())
            )
            .unwrap()
            .len(),
            0
        );
        let mut cl = new_cell().with_types(vec![def]).with_property_types(pts);
        cl.commit(create_commit(k.clone(), JsonObject::new()))
            .unwrap();
        assert_eq!(cl.load(&k).unwrap().values, Some(exp));
    };
    hegel::Hegel::new(|tc| {
        check_num(
            tc.draw(gs::integers::<u32>().max_value(10_000)),
            tc.draw(gs::integers::<u32>().max_value(1_000_099)),
            tc.draw(gs::booleans()),
        );
    })
    .run();
    let cyc: Vec<PropertyTypeDef> = j(
        r#"[{"name":"shared.first","type":{"kind":"ref","name":"shared.second"}},{"name":"shared.second","type":{"kind":"ref","name":"shared.first"}}]"#,
    );
    for (n, pts) in [
        ("shared.missing", &[][..]),
        ("shared.first", cyc.as_slice()),
    ] {
        let d: ObjectTypeDef = jv(
            json!({"name":"test.Broken","properties":[{"id":"amount","type":{"kind":"ref","name":n},"default":"1"}]}),
        );
        assert!(
            TypeCatalog::new([&d])
                .with_property_types(pts)
                .effective_object_values(&d.name, &JsonObject::new())
                .is_err()
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum InvW {
    Act(i64),
    Dec(i64),
    Fold(i64),
    App(bool),
    Unn,
}

fn check_inv_hist(ws: &[(bool, InvW)]) {
    use InvW::{Act, App, Dec, Fold, Unn};
    let (ts, ifs) = defs();
    let c = cat(&ts, &ifs);
    let mut cl = cell();
    let (up, ap) = (item_act("upsert_input_object"), item_act("fire_transition"));
    let ks = [fk(ITEM, "base"), fk(SUBTYPE, "special")];
    let (mut amts, mut ren, mut vers, mut cmds, mut tmrs) =
        ([None, None], [false, false], [FV::ABSENT; 2], 0, 0);
    for (i, &(sub, w)) in ws.iter().enumerate() {
        let slot = usize::from(sub);
        let (tgt, cur, att) = (&ks[slot], amts[slot], format!("w-{i}"));
        let (ty, id) = (tgt.object_type.as_str(), &tgt.key);
        let cmd = matches!(w, Act(_) | App(true));
        let next = match w {
            Act(v) | Dec(v) | Fold(v) => v,
            App(_) | Unn => cur.unwrap_or(5),
        };
        let issue = match w {
            App(_) => Some((IO::Object(OTN(ITEM.into())), "not_approved")),
            Unn => Some((
                IO::Interface(norn_ir::InterfaceName(INTERFACE.into())),
                "named_item",
            )),
            Act(_) | Dec(_) | Fold(_) if next <= 0 => {
                Some((IO::Object(OTN(ITEM.into())), "positive_amount"))
            }
            Act(_) | Dec(_) | Fold(_) if sub && next >= 100 => {
                Some((IO::Object(OTN(SUBTYPE.into())), "below_limit"))
            }
            Act(_) | Dec(_) | Fold(_) => None,
        };
        let bef = cl.ledger().len();
        let mut arec = None;
        let (res, aid) = if cmd {
            let (a, inp) = if matches!(w, App(_)) {
                (&ap, json!({"item_id": id}))
            } else {
                (&up, json!({"item_id": id, "amount": next}))
            };
            let mut req = acall(a, inp, &att, &att);
            req.object_type = Some(OTN(ty.into()));
            let aid = format!("{}/{att}", a.action_id);
            arec = Some(fk(norn_kernel::ACTION_CALL_TYPE, &aid));
            let r = match commit_action(&mut cl, &c, &req, &AllowAction) {
                Ok(norn_kernel::ActionOutcome::Committed { receipt, .. }) => Ok(receipt),
                Err(ActionRefusal::Decision(e)) => Err(e),
                other => panic!("{other:?}"),
            };
            (r, aid)
        } else {
            let s = |p: &str, v: Value| json!({"op":"set","objectType":ty,"key":id,"property":p,"value":v});
            let fs = match w {
                App(_) => {
                    json!([{"op":"transition","objectType":ty,"key":id,"lifecycle":"status","transition":"approve"}])
                }
                Unn => {
                    json!([{"op":"create","objectType":ty,"key":id,"values":{"item_id":"","amount":next}}])
                }
                Fold(_) => json!([
                    s("amount", json!(0)),
                    s("item_id", json!("renamed")),
                    s("amount", json!(next))
                ]),
                Dec(_) if cur.is_some() => json!([s("amount", json!(next))]),
                Dec(_) => {
                    json!([{"op":"create","objectType":ty,"key":id,"values":{"item_id":id,"amount":next}}])
                }
                Act(_) => unreachable!(),
            };
            let sl = load_slice(&cl, cur.map(|_| tgt.clone())).unwrap();
            let mut prop = out(&fs, true);
            prop.timers[0].insert("timerId".into(), RV::from(att.as_str()));
            (commit_decision(&mut cl, &c, &sl, &turn(&att), &prop), att)
        };
        if let Some((ref own, inv)) = issue {
            let e = res.unwrap_err();
            assert_eq!(e.code(), "decision.invariant_violation");
            assert!(
                matches!(e, DR::InvariantViolation { key, owner, id: fid, outcome, .. } if key.as_ref() == tgt && &owner == own && fid.as_str() == inv && *outcome == DQO::NotSatisfied)
            );
            ref_rec(&cl, bef, tgt, own, inv, &aid);
        } else {
            assert_eq!(
                (res.unwrap().written.len(), cl.ledger().len()),
                (1 + usize::from(cmd), bef + 1)
            );
            amts[slot] = Some(next);
            if matches!(w, Fold(_) | Act(_)) {
                ren[slot] = matches!(w, Fold(_));
            }
            vers[slot] = vers[slot].checked_next().unwrap();
            cmds += 1;
            tmrs += usize::from(!cmd);
        }
        if let Some(r) = arec {
            assert_eq!(cl.load(&r).unwrap().exists(), issue.is_none());
        }
        assert_eq!((cl.outbox().len(), cl.timers().len()), (cmds, tmrs));
        for (idx, k) in ks.iter().enumerate() {
            let st = cl.load(k).unwrap();
            let want = amts[idx].map(|a| obj(json!({"item_id": if ren[idx] { "renamed" } else { k.key.as_str() }, "amount": a, "status": "draft"})));
            assert_eq!((st.version, st.values), (vers[idx], want));
        }
    }
}

#[test]
fn history_observed_fuel_and_property_pins() {
    use InvW::{Act, App, Dec, Fold, Unn};
    check_inv_hist(&[
        (false, Dec(0)),
        (false, Act(0)),
        (true, Unn),
        (true, Dec(100)),
        (false, Dec(12)),
        (false, App(false)),
        (false, App(true)),
        (false, Fold(5)),
    ]);
    hegel::Hegel::new(|tc| {
        let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
        let mut ws = vec![(false, Dec(7)), (true, Dec(8))];
        for _ in 0..n {
            let a = tc.draw(gs::integers::<i64>().min_value(-10_000).max_value(10_000));
            ws.push((
                tc.draw(gs::booleans()),
                tc.draw(gs::sampled_from(vec![
                    Act(a),
                    Dec(a),
                    Fold(a),
                    App(true),
                    App(false),
                ])),
            ));
        }
        check_inv_hist(&ws);
    })
    .run();

    let nts: Vec<ObjectTypeDef> = j(
        r#"[{"name":"invariant.NumericStringBase","properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"rate","type":{"kind":"decimal","scale":2}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"transitions":[{"id":"submit","from":["draft"],"to":"submitted"}]}]},{"name":"invariant.NumericStringItem","extends":"invariant.NumericStringBase","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"}]}}],"invariants":[{"id":"amount_not_negative_one","expression":"self.amount != -1","message":"a"},{"id":"rate_not_negative_one_point_two_five","expression":"self.rate != -1.25","message":"r"}]}]"#,
    );
    let ncat = TypeCatalog::new(&nts);
    let mut num_cell = new_cell().with_types(nts.clone());
    let act = mk_act(
        "invariant.upsert_numeric_string",
        NUM_ITEM,
        "item_id",
        j(r#"{"item_id":{"type":"string"},"amount":{"type":"string"},"rate":{"type":"string"}}"#),
        &["item_id", "amount", "rate"],
        false,
    );
    let nc = |inp, id| ActionCall {
        action_artifact_id: "n",
        object_type: Some(OTN(NUM_ITEM.into())),
        ..acall(&act, inp, id, id)
    };
    for (id, inp, inv) in [
        (
            "ni",
            json!({"item_id":"ni","amount":"-1","rate":"1.25"}),
            "amount_not_negative_one",
        ),
        (
            "nd",
            json!({"item_id":"nd","amount":"4","rate":"-1.25"}),
            "rate_not_negative_one_point_two_five",
        ),
    ] {
        let (k, b) = (fk(NUM_ITEM, id), num_cell.ledger().len());
        assert_eq!(
            commit_action(&mut num_cell, &ncat, &nc(inp, id), &AllowAction)
                .unwrap_err()
                .code(),
            "decision.invariant_violation"
        );
        ref_rec(
            &num_cell,
            b,
            &k,
            &IO::Object(OTN(NUM_ITEM.into())),
            inv,
            &format!("invariant.upsert_numeric_string/{id}"),
        );
    }
    commit_action(
        &mut num_cell,
        &ncat,
        &nc(json!({"item_id":"pos","amount":"7","rate":"12.50"}), "pos"),
        &AllowAction,
    )
    .unwrap();
    assert_eq!(
        num_cell.load(&fk(NUM_ITEM, "pos")).unwrap().values,
        Some(JsonObject::from([
            ("item_id".into(), RV::String("pos".into())),
            (
                "amount".into(),
                RV::Number(norn_ir::Decimal::parse("7").unwrap())
            ),
            (
                "rate".into(),
                RV::Number(norn_ir::Decimal::parse("12.50").unwrap())
            ),
            ("status".into(), RV::String("draft".into())),
        ]))
    );

    let qt = q_item();
    let qcat = TypeCatalog::new(std::slice::from_ref(&qt));
    let k = fk(ITEM, "q");
    let vals = |a| obj(json!({"item_id": "q", "amount": a}));
    let mut obs = seed_obs(vec![qt.clone()], &[(&k, &vals(0))]);
    let mut prev: Option<DQF> = None;
    for (id, when, a) in [
        ("1", "2026-10-05T00:00:00Z", 0),
        ("2", "2026-10-05T00:01:00Z", 0),
        ("3", "2026-10-05T00:01:00Z", -1),
    ] {
        let mut p = src_prov();
        p.recorded_at = UtcTimestamp(when.into());
        let (t, bef, sl, cur) = (
            turn(id),
            obs.load(&k).unwrap(),
            load_slice(&obs, [k.clone()]).unwrap(),
            vals(a),
        );
        let snap = observed_snapshot(&k, &cur, &[], &p);
        let pr = prepare_observed_snapshot(&qcat, &sl, &t, snap).unwrap();
        if a == 0 {
            let (mut cm, au) = pr.into_parts();
            cm.reads.clear();
            assert_eq!(
                obs.commit_observed(cm, au).unwrap_err().code(),
                "commit.observation_authorization"
            );
        }
        commit_observed_snapshot(&mut obs, &qcat, &sl, &t, snap).unwrap();
        let f = last_f(&obs)[0];
        if let Some(old) = &prev {
            assert_eq!(
                (f.id == old.id, f.dedupe_key == old.dedupe_key),
                (a == 0, a == 0)
            );
        }
        assert_eq!(
            obs.load(&k).unwrap().version,
            if a == 0 {
                bef.version
            } else {
                bef.version.checked_next().unwrap()
            }
        );
        prev = Some(f.clone());
    }

    let (ak, av) = (fk(ITEM, "agg"), j(r#"{"item_id":"agg","amount":0}"#));
    let mut aobs = seed_obs(vec![qt.clone()], &[(&ak, &av)]);
    let asl = load_slice(&aobs, [ak.clone()]).unwrap();
    let (mut sa, mut sb) = (src_prov(), src_prov());
    sa.mapping_version = MappingVersion("a@1".into());
    sb.mapping_version = MappingVersion("b@1".into());
    let (cm, mut au) = prep_o(&qcat, &asl, &ak, &av, "a", &sa);
    for (id, s) in [("a", &sa), ("b", &sb)] {
        au.merge(prep_o(&qcat, &asl, &ak, &av, id, s).1);
    }
    au.retain_read_findings(&cm.reads, &cm.writes, &asl);
    aobs.commit_observed(cm, au).unwrap();
    assert_eq!(last_f(&aobs).len(), 2);

    for fw in [false, true] {
        let (rk, v, inv) = (
            fk(ITEM, "r"),
            j(r#"{"item_id":"r","amount":1}"#),
            j(r#"{"item_id":"r","amount":0}"#),
        );
        let mut rc = seed_obs(vec![qt.clone()], &[(&rk, &v)]);
        let init = load_slice(&rc, [rk.clone()]).unwrap();
        let (mut wk, mut au, mut fcm) = (
            init.clone(),
            ObservationAuthorization::empty(),
            CellCommit::empty(),
        );
        for (nxt, id, m) in [
            (&inv, "1", "m1"),
            (if fw { &v } else { &inv }, "2", "m2"),
            (if fw { &inv } else { &v }, "3", "m3"),
        ] {
            let mut p = src_prov();
            if fw {
                p.mapping_version = MappingVersion(m.into());
            }
            let (pr, sl) = prep_o(&qcat, &wk, &rk, nxt, id, &p);
            fcm = pr;
            au.merge(sl);
            wk.get_mut(&rk).unwrap().values = Some(nxt.clone());
        }
        let cm = if fw {
            fcm
        } else {
            CellCommit {
                reads: vec![FactExpectation {
                    key: rk.clone(),
                    expected: init[&rk].version,
                }],
                ..CellCommit::empty()
            }
        };
        au.retain_writes(&cm.writes);
        au.retain_read_findings(&cm.reads, &cm.writes, &wk);
        rc.commit_observed(cm, au).unwrap();
        assert_eq!(last_f(&rc).len(), usize::from(fw));
    }

    for (cid, mc, code) in [
        ("cat", true, "commit.observation_authorization"),
        ("cas", false, "commit.conflict"),
    ] {
        let (ck, cv) = (fk(ITEM, cid), obj(json!({"item_id": cid, "amount": 0})));
        let mut cc = seed_obs(if mc { vec![] } else { vec![qt.clone()] }, &[(&ck, &cv)]);
        let csl = load_slice(&cc, [ck.clone()]).unwrap();
        let (cm, au) = prep_o(&qcat, &csl, &ck, &cv, cid, &src_prov());
        if mc {
            let mut it = qt.clone();
            it.invariants[0].classification = CC::Integrity;
            cc = cc.with_types(vec![it]);
        } else {
            let ver = cc.load(&ck).unwrap().version;
            cc.commit(put_commit(
                ck,
                ver,
                obj(json!({"item_id": cid, "amount": -1})),
            ))
            .unwrap();
        }
        assert_eq!(cc.commit_observed(cm, au).unwrap_err().code(), code);
    }

    let (ts, ifs) = defs();
    let dcat = cat(&ts, &ifs);
    let mut doc = obs_cell();
    let del = Observed {
        id: ObservationId("o42".into()),
        provenance: deliv_prov(),
        input: JsonObject::new(),
    };
    assert!(doc.inject(del.clone()));
    let mut dt = turn("to");
    dt.consumes = Some(del.consumed());
    let (ok, ov, sp) = (
        fk(ITEM, "oi"),
        j(r#"{"item_id":"","amount":9}"#),
        src_prov(),
    );
    let osl = load_slice(&doc, [ok.clone()]).unwrap();
    let snap = observed_snapshot(&ok, &ov, &[], &sp);
    assert_eq!(
        prepare_observed_snapshot(&dcat, &osl, &dt, snap).unwrap(),
        prepare_observed_snapshot(&dcat, &osl, &dt, snap).unwrap()
    );
    commit_observed_snapshot(&mut doc, &dcat, &osl, &dt, snap).unwrap();
    let of_r = last_f(&doc)[0].rule_ref.clone();
    assert_eq!(
        dcat.classify_data_quality_rule(&of_r).unwrap(),
        DQC::Integrity
    );
    let mut cifs = ifs.clone();
    cifs[0].invariants[0].classification = CC::Quality;
    assert_eq!(
        cat(&ts, &cifs).classify_data_quality_rule(&of_r).unwrap(),
        DQC::Unverified
    );
    let DQR::Invariant { version, .. } = &of_r else {
        panic!("pin")
    };
    for (o, i) in [
        (IO::Object(OTN(INTERFACE.into())), "named_item"),
        (
            IO::Interface(norn_ir::InterfaceName(INTERFACE.into())),
            "other",
        ),
    ] {
        assert_eq!(
            dcat.classify_data_quality_rule(&DQR::Invariant {
                owner: o,
                invariant_id: InvariantId(i.into()),
                version: version.clone()
            })
            .unwrap(),
            DQC::Unverified
        );
    }
    for (v, e) in [("1", DQC::Builtin), ("2", DQC::Unverified)] {
        assert_eq!(
            dcat.classify_data_quality_rule(&DQR::Builtin {
                id: "norn.temporal.property_validity".into(),
                version: v.into()
            })
            .unwrap(),
            e
        );
    }

    for mk in ["key", "version", "values", "extra", "prov"] {
        let mut tc = obs_cell();
        let tk = fk(ITEM, mk);
        let tsl = load_slice(&tc, [tk.clone()]).unwrap();
        let (mut cm, au) = prep_o(
            &dcat,
            &tsl,
            &tk,
            &j(r#"{"item_id":"","amount":2}"#),
            "t",
            &src_prov(),
        );
        match mk {
            "key" => cm.writes[0].key.key.push('x'),
            "version" => cm.writes[0].expected = FV(1),
            "values" => {
                if let FactMutation::Put { values } = &mut cm.writes[0].mutation {
                    values.insert("item_id".into(), RV::String("ok".into()));
                }
            }
            "extra" => cm.writes.push(put_fact(
                fk(ITEM, "ex"),
                FV::ABSENT,
                j(r#"{"item_id":"ex","amount":0,"status":"draft"}"#),
            )),
            _ => {
                if let OE::ObservedFact { provenance, .. } = &mut cm.events[0] {
                    provenance.recorded_at = UtcTimestamp("2026-10-05T00:00:01Z".into());
                }
            }
        }
        let r = tc.commit_observed(cm, au);
        if mk == "prov" {
            r.unwrap();
            assert_eq!(last_f(&tc)[0].provenance[0].provenance, src_prov());
        } else {
            assert_eq!(
                r.unwrap_err().code(),
                if mk == "extra" {
                    "commit.invariant_violation"
                } else {
                    "commit.observation_authorization"
                }
            );
        }
    }

    let bytes = usize::try_from(EvaluationBudget::default().units() / 10).unwrap();
    let (idef, ivals) = fuel_fix(true, CC::Integrity, bytes);
    let mut rc = new_cell().with_types(vec![idef]);
    let rks = fkeys("raw");
    rc.commit(create_commit(fk(FUEL_ITEM, "s"), ivals.clone()))
        .unwrap();
    let err = rc
        .commit(CellCommit {
            writes: fwrites(&rks, &ivals),
            events: vec![FactEvent::Created {
                key: rks[0].clone(),
                values: ivals,
            }],
            ..CellCommit::empty()
        })
        .unwrap_err();
    fuel_err(&rc, &err, &rks, 1);

    let (qdef, qvals) = fuel_fix(false, CC::Quality, bytes);
    let qcat = TypeCatalog::new(std::slice::from_ref(&qdef));
    let mut qc = new_cell().with_types(vec![qdef.clone()]);
    qc.commit(commit_writes(fwrites(&fkeys("r"), &qvals)))
        .unwrap();
    let fs: Vec<_> = fkeys("d")
        .iter()
        .map(|k| json!({"op":"create","objectType":FUEL_ITEM,"key":k.key,"values":qvals}))
        .collect();
    let qsl = load_slice(&qc, []).unwrap();
    commit_decision(&mut qc, &qcat, &qsl, &turn("qd"), &out(&json!(fs), false)).unwrap();
    let fact = mk_act(
        "invariant.uf",
        FUEL_ITEM,
        "record_id",
        j(
            r#"{"record_id":{"type":"string"},"payload":{"type":"string"},"auxiliary":{"type":"string"}}"#,
        ),
        &["record_id"],
        false,
    );
    let mut inp = serde_json::to_value(&qvals).unwrap();
    inp["record_id"] = json!("qa");
    commit_action(
        &mut qc,
        &qcat,
        &ActionCall {
            action_artifact_id: "f",
            object_type: Some(OTN(FUEL_ITEM.into())),
            ..acall(&fact, inp, "qa", "qa")
        },
        &AllowAction,
    )
    .unwrap();

    let mut oc: ObsCell = MemoryCell::new(|_| JsonObject::new()).with_types(vec![qdef.clone()]);
    let oks = fkeys("o");
    let (mut agg, mut auth) = (CellCommit::empty(), ObservationAuthorization::empty());
    for k in &oks {
        let (p, a) = prep_o(
            &qcat,
            &load_slice(&oc, [k.clone()]).unwrap(),
            k,
            &qvals,
            "of",
            &src_prov(),
        );
        agg.writes.extend(p.writes);
        agg.events.extend(p.events);
        auth.merge(a);
    }
    let oe = oc.commit_observed(agg, auth).unwrap_err();
    fuel_err(&oc, &oe, &oks, 0);

    for dist in [false, true] {
        let ks: Vec<_> = if dist {
            (0..6).map(|i| fk(FUEL_ITEM, &format!("d-{i}"))).collect()
        } else {
            vec![fk(FUEL_ITEM, "sh")]
        };
        let mut c = seed_obs(
            vec![qdef.clone()],
            &ks.iter().map(|k| (k, &qvals)).collect::<Vec<_>>(),
        );
        let sl = load_slice(&c, ks.clone()).unwrap();
        let (mut cm, mut au) = (None, ObservationAuthorization::empty());
        for i in 0..6 {
            let mut p = src_prov();
            p.mapping_version = MappingVersion(format!("m_{i}@1"));
            let (pc, pa) = prep_o(
                &qcat,
                &sl,
                if dist { &ks[i] } else { &ks[0] },
                &qvals,
                &format!("g-{i}"),
                &p,
            );
            if cm.is_none() {
                cm = Some(pc);
            }
            au.merge(pa);
        }
        let cm = cm.unwrap();
        au.retain_read_findings(&cm.reads, &cm.writes, &sl);
        if dist {
            assert_eq!(
                c.commit_observed(cm, au).unwrap_err().code(),
                "commit.invariant_budget_exceeded"
            );
        } else {
            c.commit_observed(cm, au).unwrap();
            assert_eq!(last_f(&c).len(), 6);
        }
    }

    let cap = norn_kernel::EnvelopeLimits::V1.max_events;
    let mut props = vec![
        json!({"id":"item_id","type":{"kind":"text"}}),
        json!({"id":"amount","type":{"kind":"integer"}}),
    ];
    let (mut bef, mut aft) = (
        json!({"item_id":"s","amount":1}),
        json!({"item_id":"","amount":0}),
    );
    for i in 0..(usize::try_from(cap).unwrap() - 4) {
        let id = format!("e_{i}");
        props.push(json!({"id":id,"type":{"kind":"text"}}));
        bef[&id] = json!("b");
        aft[&id] = json!("a");
    }
    let edef: ObjectTypeDef = jv(
        json!({"name":ITEM,"properties":props,"invariants":[{"id":"p","expression":"self.amount > 0","message":"p"},{"id":"r","expression":"self.item_id != \"\"","message":"r"}]}),
    );
    let mut ec = new_cell().with_types(vec![edef.clone()]);
    let ek = fk(ITEM, "eb");
    ec.commit(create_commit(ek.clone(), obj(bef))).unwrap();
    let err = prepare_observed_snapshot(
        &TypeCatalog::new([&edef]),
        &load_slice(&ec, [ek.clone()]).unwrap(),
        &turn("eb"),
        observed_snapshot(&ek, &obj(aft), &[], &src_prov()),
    )
    .unwrap_err();
    assert!(
        matches!(err, OR::EventLimit { limit, actual } if limit == cap && actual == usize::try_from(cap).unwrap() + 2)
    );

    let (mut ts2, mut ifs2) = defs();
    ifs2.extend(j::<Vec<InterfaceDef>>(r#"[{"name":"invariant.Left","extends":["invariant.Named"]},{"name":"invariant.Right","extends":["invariant.Named"]},{"name":"invariant.Diamond","extends":["invariant.Left","invariant.Right"]}]"#));
    ts2[0].implements = vec![norn_ir::InterfaceName("invariant.Diamond".into())];
    let mut dc = cell();
    let dsl = load_slice(&dc, []).unwrap();
    assert!(
        matches!(commit_decision(&mut dc, &cat(&ts2, &ifs2), &dsl, &turn("d"), &out(&json!([{"op":"create","objectType":ITEM,"key":"e","values":{"item_id":"","amount":5}}]), false)).unwrap_err(), DR::InvariantViolation { owner: IO::Interface(ref o), ref id, .. } if o.as_str() == INTERFACE && id.as_str() == "named_item")
    );

    let mut lc = cell().with_types(j(r#"[{"name":"invariant.Source","links":[{"id":"owner","target":"invariant.Parent","cardinality":{"to":"one","from":"many"}}]},{"name":"invariant.Target","implements":["invariant.Child"]}]"#)).with_interfaces(j(r#"[{"name":"invariant.Parent"},{"name":"invariant.Child","extends":["invariant.Parent"]}]"#));
    let (sk, tk) = (fk("invariant.Source", "s"), fk("invariant.Target", "t"));
    lc.commit(empty_cr([sk.clone(), tk.clone()])).unwrap();
    lc.commit(commit_links(vec![mk_lk(&sk, "owner", &tk)]))
        .unwrap();
    assert!(
        lc.load_link(&LinkKey::new(sk, "owner", tk))
            .unwrap()
            .values
            .is_some()
    );

    let pfix = |sc: u64, min: &str| -> (ObjectTypeDef, InterfaceDef, Vec<PropertyTypeDef>) {
        (
            j(
                r#"{"name":"test.Quantity","implements":["test.Bounded"],"properties":[{"id":"amount","type":{"kind":"ref","name":"test.amount"}},{"id":"reading","type":{"kind":"record","members":[{"id":"amount","type":{"kind":"ref","name":"test.amount"}}]}}]}"#,
            ),
            j(
                r#"{"name":"test.Bounded","properties":[{"id":"amount","type":{"kind":"ref","name":"test.amount"},"constraints":{"max":"10"}}]}"#,
            ),
            vec![jv(
                json!({"name":"test.amount","type":{"kind":"decimal","scale":sc},"constraints":{"min":min}}),
            )],
        )
    };
    let (td, iface, mut pts) = pfix(3, "0");
    let mut ex = pts[0].clone();
    ex.name = norn_ir::PropertyTypeName("test.other".into());
    pts.push(ex);
    let exts: Vec<norn_ir::ObjectTypeExtension> = j(
        r#"[{"namespace":"a","target":"test.Quantity","properties":[{"id":"a__x","type":{"kind":"decimal","scale":3}}]},{"namespace":"b","target":"test.Quantity","properties":[{"id":"b__y","type":{"kind":"decimal","scale":3}}]}]"#,
    );
    let bp = TypeCatalog::new([&td])
        .with_interfaces([&iface])
        .with_property_types(&pts)
        .with_extensions(&exts)
        .property_domain_rule_ref(&td.name, &norn_ir::PropertyId("reading".into()))
        .unwrap();
    pts.reverse();
    let mut e2 = exts;
    e2.reverse();
    assert_eq!(
        bp,
        TypeCatalog::new([&td])
            .with_interfaces([&iface])
            .with_property_types(&pts)
            .with_extensions(&e2)
            .property_domain_rule_ref(&td.name, &norn_ir::PropertyId("reading".into()))
            .unwrap()
    );
    hegel::Hegel::new(|tc| {
        let s1 = tc.draw(gs::integers::<u64>().max_value(8));
        let s2 = (s1 + tc.draw(gs::integers::<u64>().min_value(1).max_value(8))) % 9;
        let (td1, iface1, pts1) = pfix(s1, "0");
        let cat1 = TypeCatalog::new([&td1])
            .with_interfaces([&iface1])
            .with_property_types(&pts1);
        let rref = cat1
            .property_domain_rule_ref(&td1.name, &norn_ir::PropertyId("reading".into()))
            .unwrap()
            .unwrap();
        assert_eq!(
            cat1.classify_data_quality_rule(&rref).unwrap(),
            DQC::Builtin
        );
        assert_eq!(
            TypeCatalog::new([&td1])
                .with_interfaces([&iface1])
                .with_property_types(&pfix(s2, "0").2)
                .classify_data_quality_rule(&rref)
                .unwrap(),
            DQC::Unverified
        );
        assert_eq!(
            TypeCatalog::new([&td1])
                .with_interfaces([&iface1])
                .with_property_types(&pfix(s1, "1").2)
                .classify_data_quality_rule(&rref)
                .unwrap(),
            DQC::Unverified
        );
        let mut ci = iface1.clone();
        ci.properties[0].constraints.max = Some(norn_ir::DecimalLiteral("9".into()));
        assert_eq!(
            TypeCatalog::new([&td1])
                .with_interfaces([&ci])
                .with_property_types(&pts1)
                .classify_data_quality_rule(&rref)
                .unwrap(),
            DQC::Unverified
        );
        assert_eq!(
            cat1.classify_data_quality_rule(&DQR::Builtin {
                id: norn_kernel::decision_commit::PROPERTY_DOMAIN_RULE_ID.into(),
                version: "forged".into()
            })
            .unwrap(),
            DQC::Unverified
        );
    })
    .run();
    let sdef: ObjectTypeDef = j(
        r#"{"name":"test.Simple","properties":[{"id":"amount","type":{"kind":"decimal","scale":3}}]}"#,
    );
    let sr = TypeCatalog::new([&sdef])
        .property_domain_rule_ref(&sdef.name, &norn_ir::PropertyId("amount".into()))
        .unwrap()
        .unwrap();
    assert_eq!(
        TypeCatalog::new([&sdef])
            .with_property_types(&[])
            .classify_data_quality_rule(&sr)
            .unwrap(),
        DQC::Builtin
    );
    let (d, i, p) = pfix(3, "0");
    let pc = TypeCatalog::new([&d])
        .with_interfaces([&i])
        .with_property_types(&p);
    let mut poc: ObsCell = MemoryCell::new(|_| JsonObject::new())
        .with_types(vec![d.clone()])
        .with_interfaces(vec![i.clone()])
        .with_property_types(p.clone());
    let (pk, pv): (FK, JsonObject) = (
        fk("test.Quantity", "obs"),
        j(r#"{"amount":1.2345,"reading":{"amount":1.2345}}"#),
    );
    assert!(matches!(
        poc.commit(create_commit(pk.clone(), pv.clone())),
        Err(CE::InvariantViolation { .. })
    ));
    let psl = load_slice(&poc, [pk.clone()]).unwrap();
    commit_observed_snapshot(
        &mut poc,
        &pc,
        &psl,
        &turn("pd"),
        observed_snapshot(&pk, &pv, &[], &src_prov()),
    )
    .unwrap();
    assert!(
        last_f(&poc).len() == 2
            && last_f(&poc)
                .iter()
                .all(|f| pc.classify_data_quality_rule(&f.rule_ref).unwrap() == DQC::Builtin)
    );

    let udef: ObjectTypeDef = j(
        r#"{"name":"test.UnsupportedRecord","properties":[{"id":"reading","type":{"kind":"record","members":[{"id":"elapsed","type":{"kind":"duration"}}]}}]}"#,
    );
    let (uk, uv) = (
        fk("test.UnsupportedRecord", "u"),
        j(r#"{"reading":{"elapsed":"PT1S"}}"#),
    );
    assert!(matches!(
        norn_kernel::evaluate_invariants(
            &TypeCatalog::new([&udef]),
            &uk,
            &uv,
            &mut TurnFuel::default()
        ),
        Err(norn_kernel::InvariantEvaluationError::InvalidEffectiveValues(_))
    ));
    assert!(
        matches!(new_cell().with_types(vec![udef]).commit(create_commit(uk, uv)), Err(CE::EffectiveValues { reason, .. }) if reason.contains("unsupported") && reason.contains("duration"))
    );

    for (src, rf) in [
        ("self.amount * 0.1 > 0", false),
        ("self.amount / 3 > 0", true),
        ("self.amount * 0.000000000000000001 > 0", true),
    ] {
        let mut def: ObjectTypeDef = j(
            r#"{"name":"invariant.Item","properties":[{"id":"amount","type":{"kind":"decimal","scale":3}}],"invariants":[{"id":"ex","expression":"true","message":"e"}]}"#,
        );
        def.invariants[0].expression = norn_ir::ZenExpression(src.into());
        let mut fuel = TurnFuel::new(10_000);
        let fails = norn_kernel::evaluate_invariants(
            &TypeCatalog::new([&def]),
            &fk(ITEM, "e"),
            &j(r#"{"amount":"1.005"}"#),
            &mut fuel,
        )
        .unwrap();
        assert_eq!((!fails.is_empty(), fuel.remaining() < 10_000), (rf, true));
    }
    let shift_def: ObjectTypeDef = j(
        r#"{"name":"invariant.Item","properties":[{"id":"count","type":{"kind":"integer"}},{"id":"hours","type":{"kind":"decimal","scale":2}},{"id":"start_date","type":{"kind":"date"}},{"id":"end_date","type":{"kind":"date"}}],"invariants":[{"id":"valid_shift_window","expression":"((self.count >= 0) and ((self.hours >= 0.00) and (self.hours <= 24.00))) and (date(self.start_date) < date(self.end_date))","message":"s"}]}"#,
    );
    let shc = TypeCatalog::new([&shift_def]);
    for (h, s, e, ok) in [
        ("8.50", "2026-01-01", "2026-01-05", true),
        ("8.50", "2026-01-05", "2026-01-01", false),
        ("25.00", "2026-01-01", "2026-01-05", false),
        ("24.00", "2026-01-01", "2026-01-05", true),
        ("8.50", "2026-01-01", "2026-01-01", false),
    ] {
        assert_eq!(
            norn_kernel::evaluate_invariants(
                &shc,
                &fk(ITEM, "s"),
                &obj(json!({"count":1,"hours":h,"start_date":s,"end_date":e})),
                &mut TurnFuel::new(10_000)
            )
            .unwrap()
            .is_empty(),
            ok
        );
    }
    let bddef: ObjectTypeDef = j(
        r#"{"name":"invariant.Item","properties":[{"id":"hours","type":{"kind":"decimal","scale":2}},{"id":"start_date","type":{"kind":"date"}},{"id":"end_date","type":{"kind":"date"}}],"invariants":[{"id":"d","expression":"(self.hours / 2 >= 0) and (date(self.start_date) < date(self.end_date))","message":"d"}]}"#,
    );
    assert!(matches!(
        norn_kernel::evaluate_invariants(
            &TypeCatalog::new([&bddef]),
            &fk(ITEM, "d"),
            &j(r#"{"hours":"8.50","start_date":"2026-01-01","end_date":"2026-01-05"}"#),
            &mut TurnFuel::new(10_000)
        )
        .unwrap()[0]
            .outcome,
        DQO::EvaluationFailed { .. }
    ));
}

struct EmptyView;
impl CommitView for EmptyView {
    type Error = Infallible;
    fn version(&self, _: &FK) -> Result<FV, Infallible> {
        Ok(FV::ABSENT)
    }
    fn concrete(&self, _: &FK) -> Result<Option<OTN>, Infallible> {
        Ok(None)
    }
    fn link_version(&self, _: &LinkKey) -> Result<FV, Infallible> {
        Ok(FV::ABSENT)
    }
    fn links_of(&self, _: &FK) -> Result<Vec<LinkKey>, Infallible> {
        Ok(Vec::new())
    }
    fn object_values(&self, _: &FK) -> Result<Option<JsonObject>, Infallible> {
        Ok(None)
    }
    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(false)
    }
}
struct StoredDoc(u64);
impl CommitView for StoredDoc {
    type Error = Infallible;
    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(true)
    }
    fn version(&self, k: &FK) -> Result<FV, Infallible> {
        Ok(if matches!(k.key.as_str(), "d" | "l") {
            FV(1)
        } else {
            FV::ABSENT
        })
    }
    fn concrete(&self, k: &FK) -> Result<Option<OTN>, Infallible> {
        Ok(match k.key.as_str() {
            "d" => Some(OTN(SDOC.into())),
            "l" => Some(OTN(SLINE.into())),
            _ => None,
        })
    }
    fn link_version(&self, _: &LinkKey) -> Result<FV, Infallible> {
        Ok(FV(self.0))
    }
    fn links_of(&self, k: &FK) -> Result<Vec<LinkKey>, Infallible> {
        Ok(if matches!(k.key.as_str(), "d" | "l") {
            vec![LinkKey::new(fk(LINE, "l"), "doc", fk(DOC, "d"))]
        } else {
            Vec::new()
        })
    }
    fn object_values(&self, k: &FK) -> Result<Option<JsonObject>, Infallible> {
        Ok(match k.key.as_str() {
            "d" => Some(j(r#"{"limit":3}"#)),
            "l" => Some(j(r#"{"amount":1}"#)),
            _ => None,
        })
    }
}

#[test]
fn governing_laws_exceptions_and_link_laws() -> Checked {
    let (qt, ilaw) = (q_item(), [inv_law()]);
    for (integ, amt) in [(false, 1), (true, 0), (true, 1)] {
        let mut d = qt.clone();
        if integ {
            d.invariants[0].classification = CC::Integrity;
        }
        let c = TypeCatalog::new([&d]).with_governing_laws(&ilaw);
        let (tgt, oth, vals) = (
            fk(ITEM, "t"),
            fk(ITEM, "o"),
            obj(json!({"item_id":"t","amount":amt})),
        );
        let fails = governing_laws::evaluate(&c, &tgt, &vals, &mut TurnFuel::default())?;
        let mut nat = cell()
            .with_types(vec![d.clone()])
            .with_governing_laws(ilaw.to_vec());
        let res = nat.commit(commit_writes(vec![
            put_fact(oth.clone(), FV::ABSENT, j(r#"{"item_id":"o","amount":1}"#)),
            put_fact(tgt.clone(), FV::ABSENT, vals),
        ]));
        if amt > 0 {
            assert!(fails.is_empty() && res?.written.len() == 2);
        } else {
            assert_eq!(
                (
                    fails.len(),
                    c.classify_data_quality_rule(&fails[0].rule_ref)?
                ),
                (1, DQC::Integrity)
            );
            assert!(
                matches!(res, Err(CE::Law { reason: LEE::Violated(r), .. }) if r.rule_ref == fails[0].rule_ref)
            );
            assert!(
                !nat.load(&tgt)?.exists() && !nat.load(&oth)?.exists() && nat.ledger().is_empty()
            );
        }
    }

    for (fld, val, code) in [
        (
            "/payload/response/objectType",
            json!("invariant.Other"),
            "core.laws.unresolved_scope",
        ),
        (
            "/payload/response/invariantId",
            json!("missing"),
            "core.laws.unresolved_scope",
        ),
        (
            "/payload/modality",
            json!({"kind":"never"}),
            "core.laws.unsupported_semantics",
        ),
        (
            "/payload/condition",
            json!("false"),
            "core.laws.unsupported_semantics",
        ),
        (
            "/payload/response",
            json!({"kind":"action","artifactId":"a"}),
            "core.laws.unsupported_semantics",
        ),
        (
            "/payload/response",
            json!({"kind":"transition","objectType":ITEM,"property":"status","transitionId":"approve"}),
            "core.laws.unsupported_semantics",
        ),
    ] {
        let mut l = serde_json::to_value(inv_law())?;
        if matches!(fld, "/payload/response" | "/payload/condition") {
            l["payload"]["condition"] = json!("false");
        }
        *l.pointer_mut(fld).unwrap() = val;
        let ls: [ArtifactEnvelope; 1] = [jv(l)];
        let (k, v) = (fk(ITEM, "v"), j(r#"{"item_id":"v","amount":1}"#));
        assert_eq!(
            governing_laws::evaluate(
                &TypeCatalog::new([&qt]).with_governing_laws(&ls),
                &k,
                &v,
                &mut TurnFuel::default()
            )
            .unwrap_err()
            .code(),
            code
        );
        assert_eq!(
            cell()
                .with_types(vec![qt.clone()])
                .with_governing_laws(ls.to_vec())
                .commit(create_commit(k, v))
                .unwrap_err()
                .code(),
            code
        );
    }

    let (mut ts, mut ifs) = defs();
    ts[0].invariants.clear();
    ifs[0].invariants[0].classification = CC::Quality;
    let mut il = serde_json::to_value(inv_law())?;
    il["payload"]["response"]["invariantId"] = json!("named_item");
    assert!(matches!(
        cell()
            .with_types(ts)
            .with_interfaces(ifs)
            .with_governing_laws(vec![jv(il)])
            .commit(create_commit(
                fk(ITEM, "im"),
                j(r#"{"item_id":"","amount":1}"#)
            )),
        Err(CE::Law {
            reason: LEE::Violated(_),
            ..
        })
    ));
    assert_eq!(
        governing_laws::evaluate(
            &TypeCatalog::new([&qt]).with_governing_laws(&ilaw),
            &fk(ITEM, "nf"),
            &j(r#"{"item_id":"v","amount":1}"#),
            &mut TurnFuel::new(0)
        ),
        Err(LEE::BudgetExceeded)
    );

    for act in [false, true] {
        let (ts, ifs) = defs();
        let c = cat(&ts, &ifs).with_governing_laws(&ilaw);
        let mut nat = cell().with_governing_laws(ilaw.to_vec());
        let del = Observed {
            id: ObservationId("il".into()),
            provenance: deliv_prov(),
            input: JsonObject::new(),
        };
        assert!(nat.inject(del.clone()));
        let (cons, k) = (del.consumed(), fk(ITEM, "ilj"));
        let (err, exp_att) = if act {
            let a = item_act("upsert_input_object");
            let mut cl = acall(
                &a,
                json!({"item_id":k.key,"amount":0,"status":"draft"}),
                "att",
                "att",
            );
            cl.turn.consumes = Some(cons.clone());
            let Err(ActionRefusal::Decision(e)) = commit_action(&mut nat, &c, &cl, &AllowAction)
            else {
                panic!()
            };
            (e, format!("{}/att", a.action_id))
        } else {
            let mut t = turn("att");
            t.consumes = Some(cons.clone());
            let sl = load_slice(&nat, [])?;
            (commit_decision(&mut nat, &c, &sl, &t, &out(&json!([{"op":"create","objectType":ITEM,"key":k.key,"values":{"item_id":k.key,"amount":0,"status":"draft"}}]), true)).unwrap_err(), "att".into())
        };
        assert!(
            matches!(err, DR::Law { reason: LEE::Violated(ref f), .. } if matches!(&f.rule_ref, DQR::Law { law_id, .. } if law_id == "amount_bounded"))
        );
        ref_rec(
            &nat,
            0,
            &k,
            &IO::Object(OTN(ITEM.into())),
            "positive_amount",
            &exp_att,
        );
        assert_eq!(nat.ledger().last().unwrap().consumed, Some(cons));
        assert!(nat.observe()?.is_none());
    }

    let mut qts = [qt.clone()];
    let pin = governing_laws::evaluate(
        &TypeCatalog::new(&qts).with_governing_laws(&ilaw),
        &fk(ITEM, "p"),
        &j(r#"{"item_id":"p","amount":0}"#),
        &mut TurnFuel::default(),
    )?
    .pop()
    .unwrap()
    .rule_ref;
    qts[0].invariants.clear();
    assert_eq!(
        TypeCatalog::new(&qts)
            .with_governing_laws(&ilaw)
            .classify_data_quality_rule(&pin)?,
        DQC::Unverified
    );
    qts[0] = qt.clone();
    qts[0].implements = vec![norn_ir::InterfaceName(INTERFACE.into())];
    let dup: InterfaceDef = j(
        r#"{"name":"invariant.Named","invariants":[{"id":"positive_amount","classification":"quality","expression":"true","message":"d"}]}"#,
    );
    assert_eq!(
        TypeCatalog::new(&qts)
            .with_interfaces([&dup])
            .with_governing_laws(&ilaw)
            .classify_data_quality_rule(&pin)?,
        DQC::Unverified
    );

    let (mut ts, mut ifs) = defs();
    ifs.push(j(
        r#"{"name":"invariant.Labelled","extends":["invariant.Named"]}"#,
    ));
    ts[0]
        .implements
        .push(norn_ir::InterfaceName("invariant.Labelled".into()));
    let ifl = [if_law(&[INTERFACE], "named_item")];
    let ret = cat(&ts, &ifs).with_governing_laws(&ifl);
    let nv = |id| obj(json!({"item_id":id,"amount":1,"status":"draft"}));
    for ty in [ITEM, SUBTYPE] {
        assert_eq!(ret.governing_laws(&OTN(ty.into()))?.len(), 1);
        let f = governing_laws::evaluate(&ret, &fk(ty, "u"), &nv(""), &mut TurnFuel::default())?
            .pop()
            .unwrap();
        assert_eq!(ret.classify_data_quality_rule(&f.rule_ref)?, DQC::Integrity);
        assert_eq!(
            governing_laws::evaluate(&ret, &fk(ty, "u"), &nv("ok"), &mut TurnFuel::default())?
                .len(),
            0
        );
    }
    let mut nat = cell()
        .with_types(ts.clone())
        .with_interfaces(ifs.clone())
        .with_governing_laws(ifl.to_vec());
    nat.commit(create_commit(fk(ITEM, "ok"), nv("ok")))?;
    assert!(matches!(
        nat.commit(create_commit(fk(SUBTYPE, ""), nv(""))),
        Err(CE::Law {
            reason: LEE::Violated(_),
            ..
        })
    ));

    let (ts2, mut ifs2) = defs();
    ifs2[0]
        .extends
        .push(norn_ir::InterfaceName("missing.Anc".into()));
    let mut ml = serde_json::to_value(if_law(&[INTERFACE], "named_item"))?;
    ml["payload"]["subject"] = json!("missing.Anc");
    ml["payload"]["scope"] =
        json!({"root":{"kind":"entity","id":"missing.Anc"},"objectTypes":["missing.Anc"]});
    ml["payload"]["response"]["objectType"] = json!("missing.Anc");
    let mls: [ArtifactEnvelope; 1] = [jv(ml)];
    assert!(
        matches!(cat(&ts2, &ifs2).with_governing_laws(&mls).governing_laws(&OTN(ITEM.into())), Err(LEE::Invalid(n)) if n == "missing.Anc")
    );
    let (ts3, ifs3) = defs();
    assert!(matches!(
        cat(&ts3, &ifs3)
            .with_governing_laws(&[if_law(&[INTERFACE, ITEM], "named_item")])
            .governing_laws(&OTN(ITEM.into())),
        Err(LEE::UnsupportedUntilB2(_))
    ));
    let mut conc = serde_json::to_value(if_law(&[INTERFACE], "named_item"))?;
    conc["payload"]["response"]["objectType"] = json!(ITEM);
    for l in [
        if_law(&[INTERFACE], "positive_amount"),
        if_law(&[INTERFACE], "missing"),
        jv(conc),
    ] {
        assert!(matches!(
            governing_laws::evaluate(
                &cat(&ts3, &ifs3).with_governing_laws(&[l]),
                &fk(ITEM, "m"),
                &nv(""),
                &mut TurnFuel::default()
            ),
            Err(LEE::Invalid(_))
        ));
    }

    let dl = [direct_law()];
    let dcat = cat(&ts3, &ifs3).with_governing_laws(&dl);
    for kt in [
        "norn.ActionCall",
        "norn.OwnedRows",
        "norn.ObservedTombstone",
        "norn.ObservedSource",
        norn_kernel::naming_series::NAMING_SERIES_COUNTER_TYPE,
        "norn.PendingLinks",
    ] {
        assert_eq!(dcat.governing_laws(&OTN(kt.into()))?.len(), 0);
    }
    assert!(dcat.governing_laws(&OTN("unknown.App".into())).is_err());

    hegel::Hegel::new(|tc| {
        let amt = tc.draw(gs::integers::<i64>().min_value(-100).max_value(200));
        let k = fk(ITEM, "g");
        let (mut sb, mut lb) = (TurnFuel::default(), TurnFuel::default());
        let ic = TypeCatalog::new([&qt]).with_governing_laws(&ilaw);
        let sh = norn_kernel::evaluate_invariants(
            &ic,
            &k,
            &obj(json!({"item_id":"g","amount":amt})),
            &mut sb,
        )
        .unwrap();
        let gv =
            governing_laws::evaluate(&ic, &k, &obj(json!({"item_id":"g","amount":amt})), &mut lb)
                .unwrap();
        assert_eq!((gv.is_empty(), lb, sh.len()), (amt > 0, sb, gv.len()));
        let id = if tc.draw(gs::booleans()) { "ok" } else { "" };
        let ik = fk(
            if tc.draw(gs::booleans()) {
                SUBTYPE
            } else {
                ITEM
            },
            "g",
        );
        assert_eq!(
            governing_laws::evaluate(&ret, &ik, &nv(id), &mut TurnFuel::default())
                .unwrap()
                .is_empty(),
            !id.is_empty()
        );
        if amt > 0 {
            let v = obj(json!({"item_id":"b","amount":amt,"status":"draft"}));
            let mut n = cell().with_governing_laws(dl.to_vec());
            let r = n.commit(create_commit(k, v));
            assert_eq!(r.is_ok(), amt <= 100);
            if let Err(e) = r {
                assert_eq!(
                    (e.code(), n.ledger().is_empty()),
                    ("core.laws.violated", true)
                );
            }
        }
    })
    .run();

    let mut oc = obs_cell().with_governing_laws(dl.to_vec());
    let (ok, ov) = (fk(ITEM, "dl"), j(r#"{"item_id":"dl","amount":101}"#));
    let osl = load_slice(&oc, [ok.clone()])?;
    commit_observed_snapshot(
        &mut oc,
        &dcat,
        &osl,
        &turn("dl"),
        observed_snapshot(&ok, &ov, &[], &src_prov()),
    )?;
    assert!(
        matches!(&last_f(&oc)[0].rule_ref, DQR::Law { law_id, .. } if law_id == "amount_bounded")
    );
    let (mut cm1, a1) = prep_o(&dcat, &osl, &ok, &ov, "d1", &src_prov());
    a1.append_findings(&mut cm1);
    let (mut cm2, a2) = prep_o(&dcat, &osl, &ok, &ov, "d2", &src_prov());
    a2.append_findings(&mut cm2);
    let ext = |c: CellCommit<OE, JsonObject, JsonObject>| {
        c.events
            .into_iter()
            .find_map(|e| {
                if let OE::DataQualityFinding { fact } = e {
                    Some(fact)
                } else {
                    None
                }
            })
            .unwrap()
    };
    let (f1, f2) = (ext(cm1), ext(cm2));
    assert_eq!((&f1.id, &f1.dedupe_key), (&f2.id, &f2.dedupe_key));
    assert!(norn_kernel::snapshot_observe::verify_finding_values(
        &dcat,
        &ok,
        &dcat.effective_object_values(&ok.object_type, &ov)?,
        &f1,
        &mut governing_laws::NoLinkTargets
    )?);
    let mut tl = serde_json::to_value(direct_law())?;
    tl["payload"]["condition"] = json!("false");
    tl["payload"]["modality"] = json!({"kind":"eventually"});
    let tls: [ArtifactEnvelope; 1] = [jv(tl)];
    assert!(
        matches!(prepare_observed_snapshot(&cat(&ts3, &ifs3).with_governing_laws(&tls), &osl, &turn("ev"), observed_snapshot(&ok, &j(r#"{"item_id":"u","amount":5}"#), &[], &src_prov())), Err(OR::Law(e)) if e.code() == "core.laws.unsupported_semantics")
    );

    let excs = [
        exc("vip", "amount_bounded", "self.item_id == 'vip'"),
        exc("too_big", "vip", "self.amount > 1000"),
        exc("board_cap", "too_big", "self.amount == 2000"),
        exc("exact_150", "amount_bounded", "self.amount == 150"),
    ];
    let check_e = |ord: [usize; 4], it: &str, amt: i64| {
        let ls = [with_exc(&ord.map(|i| excs[i].clone()))];
        let c = TypeCatalog::new([&qt]).with_governing_laws(&ls);
        let mut cl = new_cell()
            .with_types(vec![qt.clone()])
            .with_governing_laws(ls.to_vec());
        let r = cl.commit(create_commit(
            fk(ITEM, "r"),
            obj(json!({"item_id":it,"amount":amt})),
        ));
        let ok = amt <= 100 || amt == 150 || (it == "vip" && (amt <= 1000 || amt == 2000));
        if ok {
            assert_eq!(r.unwrap().written.len(), 1);
        } else {
            let CE::Law {
                reason: LEE::Violated(f),
                ..
            } = r.unwrap_err()
            else {
                panic!()
            };
            assert_eq!(
                c.classify_data_quality_rule(&f.rule_ref).unwrap(),
                DQC::Integrity
            );
        }
    };
    for ord in [[0, 1, 2, 3], [3, 2, 1, 0]] {
        for it in ["regular", "vip"] {
            for a in [50, 100, 101, 150, 500, 1000, 1001, 2000, 2001] {
                check_e(ord, it, a);
            }
        }
    }
    hegel::Hegel::new(|tc| {
        check_e(
            tc.draw(gs::sampled_from(vec![
                [0, 1, 2, 3],
                [1, 3, 2, 0],
                [3, 2, 1, 0],
            ])),
            tc.draw(gs::sampled_from(vec!["regular", "vip"])),
            tc.draw(gs::integers::<i64>().min_value(1).max_value(3000)),
        );
    })
    .run();

    let mut alw = serde_json::to_value(with_exc(&excs[..1]))?;
    alw["payload"]["modality"] = json!({"kind":"always"});
    alw["payload"]["condition"] = json!("self.amount >= 0");
    alw["payload"]["response"]["expression"] = json!("self.amount <= 100");
    let mut ac = new_cell()
        .with_types(vec![qt.clone()])
        .with_governing_laws(vec![jv(alw)]);
    for (id, it, a, ok) in [
        ("i", "regular", -5, true),
        ("l", "vip", 500, true),
        ("v", "regular", 500, false),
    ] {
        assert_eq!(
            ac.commit(create_commit(
                fk(ITEM, id),
                obj(json!({"item_id":it,"amount":a}))
            ))
            .is_ok(),
            ok
        );
    }

    let mut cyc = serde_json::to_value(with_exc(&[exc("a", "b", "true"), exc("b", "a", "true")]))?;
    cyc["payload"]["condition"] = json!("false");
    let bytes =
        norn_ir::canonical::canonical_json_of(&jv::<norn_ir::LawIR>(cyc["payload"].clone()))?;
    let cyc: ArtifactEnvelope = jv(cyc);
    let mut ie = serde_json::to_value(inv_law())?;
    ie["payload"]["exceptions"] = json!([exc("s", "amount_bounded", "true")]);
    let ie: ArtifactEnvelope = jv(ie);
    let rule_key = fk(ITEM, "r");
    for (art, code) in [
        (&cyc, "core.laws.unresolved_scope"),
        (&ie, "core.laws.unsupported_semantics"),
    ] {
        let ls = std::slice::from_ref(art);
        assert_eq!(
            new_cell()
                .with_types(vec![qt.clone()])
                .with_governing_laws(ls.to_vec())
                .commit(create_commit(
                    rule_key.clone(),
                    j(r#"{"item_id":"r","amount":5}"#)
                ))
                .unwrap_err()
                .code(),
            code
        );
        assert_eq!(
            governing_laws::law_rule(
                &TypeCatalog::new([&qt]).with_governing_laws(ls),
                &rule_key.object_type,
                art
            )
            .unwrap_err()
            .code(),
            code
        );
    }
    let cpin = DQR::Law {
        artifact_id: cyc.artifact_id.clone(),
        law_id: "amount_bounded".into(),
        version: format!(
            "sha256:{}",
            norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes)
        ),
    };
    assert_eq!(
        TypeCatalog::new([&qt])
            .with_governing_laws(std::slice::from_ref(&cyc))
            .classify_data_quality_rule(&cpin)?,
        DQC::Unverified
    );
    for (es, nb) in [
        (vec![exc("b", "amount_bounded", "self.amount")], true),
        (vec![exc("b", "amount_bounded", "upper(5) == '5'")], false),
        (
            vec![
                exc("b", "amount_bounded", "self.item_id == 'vip'"),
                exc("c", "b", "upper(5) == '5'"),
            ],
            false,
        ),
    ] {
        let CE::Law {
            reason: LEE::Violated(f),
            ..
        } = new_cell()
            .with_types(vec![qt.clone()])
            .with_governing_laws(vec![with_exc(&es)])
            .commit(create_commit(
                rule_key.clone(),
                j(r#"{"item_id":"r","amount":5}"#),
            ))
            .unwrap_err()
        else {
            panic!()
        };
        assert!(matches!(
            (nb, f.outcome),
            (true, DQO::NonBoolean { .. }) | (false, DQO::EvaluationFailed { .. })
        ));
    }
    let vlaw = with_exc(&[exc("b", "amount_bounded", "self.item_id == 'vip'")]);
    let vc = TypeCatalog::new([&qt]).with_governing_laws(std::slice::from_ref(&vlaw));
    assert_eq!(
        (
            governing_laws::law_rule(&vc, &rule_key.object_type, &vlaw)?
                .0
                .exceptions
                .len(),
            governing_laws::evaluate(
                &vc,
                &rule_key,
                &j(r#"{"item_id":"vip","amount":500}"#),
                &mut TurnFuel::new(0)
            )
        ),
        (1, Err(LEE::BudgetExceeded))
    );

    let aexcs = [
        exc("vip", "amount_bounded", "self.item_id == 'vip'"),
        exc("huge_cap", "vip", "self.amount > 1000"),
        exc("board_override", "amount_bounded", "self.amount >= 400"),
    ];
    for (wb, it, a, exp) in [
        (true, "vip", 500, &["board_override", "vip"][..]),
        (true, "vip", 2000, &["board_override", "huge_cap"][..]),
        (false, "vip", 2000, &[][..]),
        (true, "std", 200, &[][..]),
    ] {
        let l = with_exc(&aexcs[..2 + usize::from(wb)]);
        let c = TypeCatalog::new([&qt]).with_governing_laws(std::slice::from_ref(&l));
        let (ak, av) = (fk(ITEM, it), obj(json!({"item_id":it,"amount":a})));
        let rep = governing_laws::evaluate_with_audit(&c, &ak, &av, &mut TurnFuel::default())?;
        assert_eq!(
            (rep.failures.len(), rep.applied_exceptions.len()),
            (usize::from(exp.is_empty()), usize::from(!exp.is_empty()))
        );
        if let [app] = rep.applied_exceptions.as_slice() {
            assert_eq!(app.applied_exception_ids, exp);
            let aud = norn_kernel::check_commit_with_audit(
                &create_commit::<FactEvent, JsonObject, JsonObject>(ak.clone(), av),
                &norn_kernel::CommitModel::new(&c),
                &EmptyView,
            )?;
            assert_eq!(&aud.applied_exceptions[0].subject, &ak);
            assert_eq!(
                aud.applied_exceptions[0].applied_exceptions[0].applied_exception_ids,
                exp
            );
        }
    }

    let dts = doc_types();
    let mut ll = serde_json::to_value(link_law("line_cap", SLINE, "self.amount > 100"))?;
    ll["payload"]["condition"] = json!("self.doc != null");
    ll["payload"]["exceptions"] = json!([{"id":"high_doc","overrides":"line_cap","condition":"self.doc.limit >= 1000","rationale":"r","source":{"artifactId":"line_cap.law","pointer":"/payload"}}]);
    let lart: ArtifactEnvelope = jv(ll);
    assert_eq!(
        governing_laws::law_rule(
            &TypeCatalog::new(&dts).with_governing_laws(std::slice::from_ref(&lart)),
            &OTN(SLINE.into()),
            &lart
        )
        .unwrap_err()
        .code(),
        "core.laws.unsupported_semantics"
    );
    let mut lcell = new_cell()
        .with_types(dts.clone())
        .with_governing_laws(vec![lart]);
    let (doc, line) = (fk(DOC, "d"), fk(SLINE, "l"));
    lcell.commit(commit_writes(vec![pnew(SLINE, "u", json!({"amount":500}))]))?;
    lcell.commit(commit_writes_and_links(
        vec![
            pnew(DOC, "d", json!({"limit":1000})),
            pnew(SLINE, "l", json!({"amount":500})),
        ],
        vec![mk_lk(&line, "doc", &doc)],
    ))?;
    let Err(CE::Law {
        reason: LEE::Violated(fail),
        ..
    }) = lcell.commit(put_commit(doc, FV(1), j(r#"{"limit":50}"#)))
    else {
        panic!()
    };
    let pin = fail.links.get("doc").unwrap();
    assert_eq!(
        (pin.object_type.as_str(), pin.key.as_str(), pin.version),
        (DOC, "d", 2)
    );

    let olaw = with_exc(&[exc("vip", "amount_bounded", "self.item_id == 'vip'")]);
    let ocat = TypeCatalog::new([&qt]).with_governing_laws(std::slice::from_ref(&olaw));
    let mut ocell: ObsCell = MemoryCell::new(|_| JsonObject::new())
        .with_types(vec![qt.clone()])
        .with_governing_laws(vec![olaw.clone()]);
    for (id, it, cnt) in [("ov", "vip", 0), ("or", "regular", 1)] {
        let ok = fk(ITEM, id);
        let (cm, au) = prep_o(
            &ocat,
            &load_slice(&ocell, [ok.clone()])?,
            &ok,
            &obj(json!({"item_id":it,"amount":500})),
            id,
            &src_prov(),
        );
        ocell.commit_observed(cm, au)?;
        assert_eq!(last_f(&ocell).len(), cnt);
    }

    let inv_l = link_law("lines_within_limit", DOC, "len(self.lines) > self.limit");
    for (dt, pre) in [(DOC, false), (DOC, true), (SDOC, true)] {
        for (lim, ok) in [(0, false), (1, true)] {
            let mut c = new_cell()
                .with_types(doc_types())
                .with_governing_laws(vec![inv_l.clone()]);
            let (d, l) = (fk(dt, "d"), fk(SLINE, "l"));
            let mut ws = vec![pnew(SLINE, "l", json!({"amount":1}))];
            if pre {
                c.commit(commit_writes(vec![pnew(dt, "d", json!({"limit":lim}))]))?;
            } else {
                ws.insert(0, pnew(dt, "d", json!({"limit":lim})));
            }
            let r = c.commit(commit_writes_and_links(ws, vec![mk_lk(&l, "doc", &d)]));
            assert_eq!(
                (
                    r.as_ref().err().map(CE::code),
                    c.load(&d)?.exists(),
                    c.load(&l)?.exists()
                ),
                ((!ok).then_some("core.laws.violated"), pre || ok, ok)
            );
        }
    }

    let ots: Vec<ObjectTypeDef> = j(
        r#"[{"name":"linklaw.Owner","properties":[{"id":"capacity","type":{"kind":"integer"}},{"id":"minimum","type":{"kind":"integer"}}]},{"name":"linklaw.Task","properties":[{"id":"size","type":{"kind":"integer"}}],"links":[{"id":"owner","target":"linklaw.Owner","cardinality":{"to":"one","from":"many"},"inverse":"tasks"}]}]"#,
    );
    let ols = vec![
        link_law("tfo", TASK, "self.size > self.owner.capacity"),
        link_law("okt", OWNER, "len(self.tasks) < self.minimum"),
    ];
    for (min, ok) in [(0, true), (1, false)] {
        let mut c = new_cell()
            .with_types(ots.clone())
            .with_governing_laws(ols.clone());
        let (o, t) = (fk(OWNER, "o"), fk(TASK, "t"));
        c.commit(commit_writes_and_links(
            vec![
                pnew(OWNER, "o", json!({"capacity":10,"minimum":min})),
                pnew(TASK, "t", json!({"size":1})),
            ],
            vec![mk_lk(&t, "owner", &o)],
        ))?;
        let lk = LinkKey::new(t.clone(), "owner", o);
        let r = c.commit(commit_writes_and_links(
            vec![delete_fact(t.clone(), c.load(&t)?.version)],
            vec![remove_link(lk.clone(), c.load_link(&lk)?.version)],
        ));
        assert_eq!(
            (r.as_ref().err().map(CE::code), c.load(&t)?.exists()),
            ((!ok).then_some("core.laws.violated"), !ok)
        );
    }
    let mut gc = new_cell().with_types(ots).with_governing_laws(ols);
    let (own, ghost) = (fk(OWNER, "o"), fk(TASK, "ghost"));
    gc.commit(commit_writes(vec![pnew(
        OWNER,
        "o",
        json!({"capacity":10,"minimum":0}),
    )]))?;
    gc.commit(commit_links(vec![remove_link(
        LinkKey::new(ghost.clone(), "owner", own.clone()),
        FV::ABSENT,
    )]))?;
    assert!(!gc.load(&ghost)?.exists() && gc.load(&own)?.exists());

    let alias_ts = |al: bool| -> Vec<ObjectTypeDef> {
        let mut s = json!({"name":SDOC,"properties":[{"id":"limit","type":{"kind":"integer"}}]});
        if al {
            s["extends"] = json!(DOC);
        }
        jv(
            json!([{"name":DOC}, s, {"name":LINE,"properties":[{"id":"amount","type":{"kind":"integer"}}]}, {"name":SLINE,"extends":LINE,"links":[{"id":"doc","target":SDOC,"cardinality":{"to":"one","from":"many"},"inverse":"lines"}]}]),
        )
    };
    let pin = FactExpectation {
        key: fk(DOC, "d"),
        expected: FV(1),
    };
    let (sdoc, sline, obs_v) = (fk(SDOC, "d"), fk(SLINE, "l"), j(r#"{"amount":5}"#));
    for sh in [true, false] {
        let (pt, ht, ls) = if sh {
            (
                doc_types(),
                doc_types(),
                vec![link_law(
                    "l",
                    DOC,
                    "sum(map(self.lines, #.amount)) > self.limit",
                )],
            )
        } else {
            (
                alias_ts(true),
                alias_ts(false),
                vec![link_law(
                    "s",
                    SDOC,
                    "sum(map(self.lines, #.amount)) > self.limit",
                )],
            )
        };
        let c = TypeCatalog::new(&pt).with_governing_laws(&ls);
        let mut oc: ObsCell = MemoryCell::new(|_| JsonObject::new())
            .with_types(ht)
            .with_governing_laws(ls.clone());
        let mut ws = vec![
            pnew(SDOC, "d", json!({"limit":3})),
            pnew(SLINE, "l", json!({"amount":1})),
        ];
        if !sh {
            ws.insert(0, pnew(DOC, "d", json!({})));
        }
        oc.commit(commit_writes_and_links(
            ws,
            vec![mk_lk(&sline, "doc", &sdoc)],
        ))?;
        let (mut cm, mut au) = prep_o(
            &c,
            &load_slice(&oc, [sline.clone()])?,
            &sline,
            &obs_v,
            "ol",
            &src_prov(),
        );
        cm.reads.push(pin.clone());
        au.refresh_link_findings(&c, &mut cm, &StoredDoc(1))?;
        let r = oc.commit_observed(cm, au);
        if sh {
            assert!(r.is_ok() && !last_f(&oc).is_empty());
        } else {
            assert_eq!(r.unwrap_err().code(), "commit.observation_authorization");
        }
    }

    let ov_laws = [link_law("dkl", DOC, "len(self.lines) == 0")];
    let (mut w1, mut w2) = (
        pnew(SDOC, "d", json!({"limit":1})),
        pnew(SLINE, "l", json!({"amount":1})),
    );
    w1.expected = FV(1);
    w2.expected = FV(1);
    let ov_cm = CellCommit::<(), (), ()> {
        writes: vec![w1.clone(), w2.clone()],
        links: vec![remove_link(
            LinkKey::new(w2.key, "doc", w1.key),
            FV(u64::MAX),
        )],
        ..CellCommit::empty()
    };
    assert_eq!(
        norn_kernel::check_commit(
            &ov_cm,
            &norn_kernel::CommitModel::new(&TypeCatalog::new(&dts).with_governing_laws(&ov_laws)),
            &StoredDoc(u64::MAX)
        ),
        Err(CE::Overflow)
    );

    let fts: Vec<ObjectTypeDef> = j(
        r#"[{"name":"linklaw.Line","properties":[{"id":"amount","type":{"kind":"integer"}}]},{"name":"linklaw.SpecialLine","extends":"linklaw.Line"},{"name":"linklaw.Doc","links":[{"id":"line","target":"linklaw.Line","cardinality":{"to":"one","from":"many"}}]}]"#,
    );
    let mut fc = new_cell()
        .with_types(fts)
        .with_governing_laws(vec![link_law("pl", DOC, "self.line.amount < 0")]);
    let Err(CE::Law {
        reason: LEE::Violated(ff),
        ..
    }) = fc.commit(commit_writes_and_links(
        vec![
            pnew(DOC, "d", json!({})),
            pnew(SLINE, "l", json!({"amount":-1})),
        ],
        vec![mk_lk(&fk(DOC, "d"), "line", &fk(LINE, "l"))],
    ))
    else {
        panic!()
    };
    let fp = ff.links.get("line").unwrap();
    assert_eq!(
        (fp.object_type.as_str(), fp.key.as_str(), fp.version),
        (SLINE, "l", 1)
    );

    let (ts, ifs) = defs();
    let strict = vec![direct_law()];
    let (pk, pv) = (
        fk(ITEM, "pl"),
        j(r#"{"item_id":"pl","amount":101,"status":"draft"}"#),
    );
    let viol = |c: &TypeCatalog<'_>| {
        governing_laws::evaluate(c, &pk, &pv, &mut TurnFuel::default())
            .unwrap()
            .len()
    };
    let first = cat(&ts, &ifs).with_governing_laws(&strict);
    let work = first.definition_work();
    let again = cat(&ts, &ifs)
        .with_definition_work(std::sync::Arc::clone(&work))
        .with_governing_laws(&strict);
    let mut rel_v = serde_json::to_value(direct_law())?;
    rel_v["payload"]["response"] = json!({"kind":"predicate","expression":"self.amount > 1000"});
    let relaxed: Vec<ArtifactEnvelope> = vec![jv(rel_v)];
    assert_eq!(
        (
            viol(&first),
            viol(&first.clone()),
            viol(&again),
            viol(&cat(&ts, &ifs).with_definition_work(std::sync::Arc::clone(&work))),
            viol(
                &cat(&ts, &ifs)
                    .with_definition_work(work)
                    .with_governing_laws(&relaxed)
            ),
            viol(&first.clone().with_governing_laws(&relaxed))
        ),
        (1, 1, 1, 0, 0, 0)
    );

    let plain = |id: &str| link_law(id, DOC, "self.limit > 10");
    for (ls, over) in [
        (vec![plain("first"), inv_l.clone(), plain("last")], "first"),
        (vec![inv_l, plain("last")], "last"),
    ] {
        for (lim, broken) in [(0, Some("lines_within_limit")), (1, None), (11, Some(over))] {
            let mut c = new_cell()
                .with_types(doc_types())
                .with_governing_laws(ls.clone());
            let r = c.commit(commit_writes_and_links(
                vec![
                    pnew(DOC, "d", json!({"limit":lim})),
                    pnew(SLINE, "l", json!({"amount":1})),
                ],
                vec![mk_lk(&fk(SLINE, "l"), "doc", &fk(DOC, "d"))],
            ));
            let got = if let Err(CE::Law {
                reason: LEE::Violated(f),
                ..
            }) = &r
                && let DQR::Law { law_id, .. } = &f.rule_ref
            {
                Some(law_id.as_str())
            } else {
                None
            };
            assert_eq!((got, r.is_ok()), (broken, broken.is_none()));
        }
    }
    Ok(())
}
