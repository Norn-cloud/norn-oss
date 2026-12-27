use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::{NativeEngine, SqlEngine, params};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, EffectRow, HostStore, LinkChange, MAIN_WORLD, MarkingDeclassification,
    Model, OutboxCommand, TimerEntry,
};
use norn_ir::{
    FactChange, ObjectTypeDef, ObjectTypeName, PropertyId, RuntimeValue as Value, TransitionId,
    runtime_object,
};
use norn_kernel::{ACTION_CALL_TYPE, FactExpectation, FactKey, FactVersion};
use norn_testkit::finite;
use serde_json::{Value as Json, json};

use crate::system::{LINK_CREATION, MARKING_CURRENT, MARKING_OCCURRENCE, MARKING_SNAPSHOT, META};

use super::builders::{
    add_link, delete_row, links_batch, put_row, world_writes_batch, writes_batch,
};

const SCOPE: &str = "org_demo/dev";
const OTHER_SCOPE: &str = "org_other/dev";
const CONTACT: &str = "pii.contact";
const HEALTH: &str = "pii.health";
const CALL_MARK: &str = "audit.call";
const UNKNOWN: &str = "norn.unknown-lineage";
const BASE: &str = "wl.Base";
const SUB_A: &str = "wl.SubA";
const SUB_B: &str = "wl.SubB";
const TARGET: &str = "wl.Target";
const FLOW: &str = "wl.Flow";
const NODE: &str = "wl.Node";
const SLOT: &str = "wl.Slot";

#[derive(Clone, Copy)]
enum MutationKind {
    Write,
    Fact,
    Declassification,
}

#[derive(Clone, Copy)]
enum PriorState {
    Never,
    LiveSame,
    LiveSubtype,
    LiveSibling,
    Deleted,
}

#[derive(Clone, Copy)]
enum WriteOp {
    Put,
    FactCreate,
}

#[derive(Clone, Copy)]
enum DerivedCase {
    Valid,
    WrongType,
    WrongKey,
    MissingProp,
    DeleteTarget,
}

#[derive(Clone, Copy)]
enum VerKind {
    Zero,
    Current,
    Stale,
}

#[derive(Clone, Copy)]
enum EventRef {
    Missing,
    SameWorld,
    OtherWorld,
}

#[derive(Clone, Copy)]
enum ReadKind {
    CurrentRead,
    HistoricalRead,
    ReferenceZero,
    ReferenceLive,
    PropLive,
    PropHistorical,
}

#[derive(Clone, Copy)]
enum MarkingDamage {
    Intact,
    SnapshotsOnly,
    AllCleared,
}

#[derive(Clone, Copy)]
enum FactOpKind {
    Create,
    SetUnchanged,
    SetChanged,
    Transition,
    Delete,
}

#[derive(Clone, Copy)]
enum DeclassFault {
    DuplicateEntry,
    MissingAudit,
    ExtraAudit,
    MismatchedAudit,
    OccurrenceProp,
    BlankReason,
    BlankActor,
    EmptyMarkings,
    UnknownLineage,
    WrongVersionLive,
    WrongVersionMissing,
    UnknownProperty,
    NoCurrentSnapshot,
}

impl DeclassFault {
    const ALL: [Self; 13] = [
        Self::DuplicateEntry,
        Self::MissingAudit,
        Self::ExtraAudit,
        Self::MismatchedAudit,
        Self::OccurrenceProp,
        Self::BlankReason,
        Self::BlankActor,
        Self::EmptyMarkings,
        Self::UnknownLineage,
        Self::WrongVersionLive,
        Self::WrongVersionMissing,
        Self::UnknownProperty,
        Self::NoCurrentSnapshot,
    ];
}

#[derive(Clone, Copy)]
enum FlowState {
    Draft,
    Active,
}

#[derive(Clone, Copy)]
enum FlowAction {
    Approve,
    Cancel,
    Unknown,
}

#[derive(Clone, Copy)]
enum CardKind {
    OneToMany,
    ManyToOne,
    OneToOneSource,
    OneToOneTarget,
}

#[derive(Clone, Copy)]
enum SwapSide {
    Source,
    Target,
}

#[derive(Clone, Copy)]
enum PosRel {
    Below,
    At,
    Above,
}

fn build_model(defs: &[Json]) -> Result<Model, CellError> {
    let objs: Vec<ObjectTypeDef> = defs
        .iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()?;
    Model::from_definitions(&objs, &[])
}

fn core_model() -> Result<Model, CellError> {
    let computed_body = json!({
        "params": [],
        "body": {
            "result": 0,
            "lets": [{
                "id": 0,
                "ty": {"kind": "text", "maxBytes": 128},
                "op": {"kind": "read", "path": {"alias": "self", "property": "a"}}
            }]
        }
    });
    build_model(&[
        json!({
            "name": BASE,
            "markings": [HEALTH],
            "properties": [
                {
                    "id": "email",
                    "type": {"kind": "text"},
                    "markings": [CONTACT],
                    "constraints": {"nullable": true}
                },
                {
                    "id": "note",
                    "type": {"kind": "text"},
                    "markings": [HEALTH],
                    "constraints": {"nullable": true}
                }
            ]
        }),
        json!({"name": SUB_A, "extends": BASE, "properties": []}),
        json!({"name": SUB_B, "extends": BASE, "properties": []}),
        json!({
            "name": TARGET,
            "properties": [
                {"id": "a", "type": {"kind": "text"}, "constraints": {"nullable": true}},
                {"id": "b", "type": {"kind": "text"}, "constraints": {"nullable": true}},
                {"id": "c", "type": {"kind": "text"}, "computed": computed_body}
            ]
        }),
        json!({
            "name": ACTION_CALL_TYPE,
            "properties": [
                {"id": "label", "type": {"kind": "text"}, "constraints": {"nullable": true}}
            ]
        }),
        json!({
            "name": FLOW,
            "properties": [
                {"id": "label", "type": {"kind": "text"}, "constraints": {"nullable": true}},
                {
                    "id": "status",
                    "type": {
                        "kind": "enum",
                        "values": [{"value": "draft"}, {"value": "active"}, {"value": "closed"}]
                    },
                    "default": "draft"
                }
            ],
            "lifecycles": [{
                "property": "status",
                "initial": ["draft"],
                "terminal": ["closed"],
                "transitions": [
                    {"id": "approve", "from": ["draft"], "to": "active"},
                    {"id": "cancel", "from": ["active"], "to": "closed"}
                ]
            }]
        }),
    ])
}

fn link_model() -> Result<Model, CellError> {
    build_model(&[
        json!({
            "name": SLOT,
            "properties": [{"id": "name", "type": {"kind": "text"}}]
        }),
        json!({"name": SUB_A, "extends": SLOT, "properties": []}),
        json!({"name": SUB_B, "extends": SLOT, "properties": []}),
        json!({
            "name": NODE,
            "properties": [{"id": "name", "type": {"kind": "text"}}],
            "links": [
                {
                    "id": "one_to_many",
                    "target": SLOT,
                    "cardinality": {"to": "one", "from": "many"},
                    "properties": [{"id": "tag", "type": {"kind": "text"}, "default": "std"}]
                },
                {
                    "id": "many_to_one",
                    "target": SLOT,
                    "cardinality": {"to": "many", "from": "one"},
                    "properties": [{"id": "tag", "type": {"kind": "text"}, "default": "std"}]
                },
                {
                    "id": "one_to_one",
                    "target": SLOT,
                    "cardinality": {"to": "one", "from": "one"}
                }
            ]
        }),
    ])
}

fn text_map(pairs: &[(&str, &str)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|&(k, v)| (k.to_owned(), Value::from(v)))
        .collect()
}

fn seed_row(
    store: &mut HostStore<NativeEngine>,
    time: u64,
    ty: &str,
    key: &str,
    pairs: &[(&str, &str)],
) -> Result<(), CellError> {
    let b = writes_batch(SCOPE, time, vec![put_row(ty, key, text_map(pairs))]);
    let _outcome = store.commit(&b)?;
    Ok(())
}

fn exp(ty: &str, key: &str, ver: u64) -> FactExpectation {
    FactExpectation {
        key: FactKey::new(ty, key),
        expected: FactVersion(ver),
    }
}

fn prop_marks(
    store: &HostStore<NativeEngine>,
    ty: &str,
    key: &str,
    ver: Option<u64>,
    prop: &str,
) -> Result<BTreeSet<String>, CellError> {
    let map = store
        .read()
        .effective_markings(MAIN_WORLD, ty, key, ver)?
        .unwrap_or_default();
    let list = map.get(prop).cloned().unwrap_or_default();
    Ok(list.into_iter().collect())
}

fn has_mark(
    store: &HostStore<NativeEngine>,
    ty: &str,
    key: &str,
    ver: Option<u64>,
    prop: &str,
    mark: &str,
) -> Result<bool, CellError> {
    Ok(prop_marks(store, ty, key, ver, prop)?.contains(mark))
}

fn has_current_marks(
    store: &HostStore<NativeEngine>,
    ty: &str,
    key: &str,
) -> Result<bool, CellError> {
    Ok(store
        .read()
        .effective_markings(MAIN_WORLD, ty, key, None)?
        .is_some())
}

fn occ_marks(
    store: &HostStore<NativeEngine>,
    ty: &str,
    key: &str,
    ver: Option<u64>,
) -> Result<BTreeSet<String>, CellError> {
    Ok(store
        .read()
        .fact_occurrence_markings(MAIN_WORLD, ty, key, ver)?
        .unwrap_or_default())
}

fn has_occ_mark(
    store: &HostStore<NativeEngine>,
    ty: &str,
    key: &str,
    ver: Option<u64>,
    mark: &str,
) -> Result<bool, CellError> {
    Ok(occ_marks(store, ty, key, ver)?.contains(mark))
}

fn make_declass(
    ty: &str,
    key: &str,
    prop: &str,
    ver: u64,
    marks: &[&str],
) -> MarkingDeclassification {
    MarkingDeclassification {
        object_type: ty.to_owned(),
        key: key.to_owned(),
        property: prop.to_owned(),
        expected_version: ver,
        markings: marks.iter().map(|s| (*s).to_owned()).collect(),
        actor: "officer".to_owned(),
        reason: "approved".to_owned(),
    }
}

fn declass_batch(
    scope: &str,
    time: u64,
    changes: Vec<MarkingDeclassification>,
) -> Result<CommitBatch, CellError> {
    let mut b = writes_batch(scope, time, vec![]);
    b.events = changes
        .iter()
        .map(MarkingDeclassification::ledger_event)
        .collect::<Result<_, _>>()?;
    b.marking_declassifications = changes;
    Ok(b)
}

fn make_cmd(id: &str, pos: Option<u64>) -> OutboxCommand {
    OutboxCommand {
        enqueue_position: pos,
        command_id: id.to_owned(),
        generation: 0,
        idempotency_key: format!("idem-{id}"),
        deadline: None,
        command: runtime_object! {
            "payload" => runtime_object! { "kind" => "perform" }
        },
    }
}

#[test]
fn mutation_scope_binding_law() -> Result<(), CellError> {
    let model = core_model()?;
    let kinds = [
        MutationKind::Write,
        MutationKind::Fact,
        MutationKind::Declassification,
    ];
    let cases = kinds
        .into_iter()
        .flat_map(|k| [false, true].into_iter().map(move |same| (k, same)));
    finite::check_oracle(cases, |(kind, same)| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.conn.execute(
            &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
            params!["binding:scope", SCOPE],
        )?;
        seed_row(&mut store, 1, BASE, "k1", &[("email", "a")])?;
        let scope = if same { SCOPE } else { OTHER_SCOPE };
        let batch = match kind {
            MutationKind::Write => {
                let row = put_row(BASE, "k1", text_map(&[("email", "b")]));
                writes_batch(scope, 2, vec![row])
            }
            MutationKind::Fact => {
                let mut b = writes_batch(scope, 2, vec![]);
                b.facts.push(FactChange::Set {
                    object_type: ObjectTypeName(BASE.to_owned()),
                    key: "k1".to_owned(),
                    property: PropertyId("email".to_owned()),
                    value: Value::from("b"),
                });
                b
            }
            MutationKind::Declassification => {
                let c = make_declass(BASE, "k1", "email", 1, &[CONTACT]);
                declass_batch(scope, 2, vec![c])?
            }
        };
        let res = store.commit(&batch);
        if same {
            assert!(res.is_ok());
        } else {
            assert!(matches!(res, Err(CellError::BindingMismatch { .. })));
        }
        Ok(())
    })
}

#[test]
fn identity_reuse_and_subtype_collision_laws() -> Result<(), CellError> {
    let model = core_model()?;
    let priors = [
        PriorState::Never,
        PriorState::LiveSame,
        PriorState::LiveSubtype,
        PriorState::LiveSibling,
        PriorState::Deleted,
    ];
    let cases = [WriteOp::Put, WriteOp::FactCreate]
        .into_iter()
        .flat_map(|op| priors.into_iter().map(move |prior| (op, prior)));
    finite::check_oracle(cases, |(op, prior)| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        let target_ty = match prior {
            PriorState::LiveSubtype => BASE,
            PriorState::Never
            | PriorState::LiveSame
            | PriorState::LiveSibling
            | PriorState::Deleted => SUB_A,
        };
        match prior {
            PriorState::Never => {}
            PriorState::LiveSame | PriorState::LiveSubtype => {
                seed_row(&mut store, 1, SUB_A, "k", &[])?;
            }
            PriorState::LiveSibling => {
                seed_row(&mut store, 1, SUB_B, "k", &[])?;
            }
            PriorState::Deleted => {
                seed_row(&mut store, 1, SUB_A, "k", &[])?;
                store.commit(&writes_batch(SCOPE, 2, vec![delete_row(SUB_A, "k")]))?;
            }
        }
        let mut batch = writes_batch(SCOPE, 3, vec![]);
        match op {
            WriteOp::Put => batch.writes.push(put_row(target_ty, "k", text_map(&[]))),
            WriteOp::FactCreate => batch.facts.push(FactChange::Create {
                object_type: ObjectTypeName(target_ty.to_owned()),
                key: "k".to_owned(),
                values: text_map(&[]),
            }),
        }
        let res = store.commit(&batch);
        match (op, prior) {
            (WriteOp::Put, PriorState::Never | PriorState::LiveSame | PriorState::Deleted)
            | (WriteOp::FactCreate, PriorState::Never) => assert!(res.is_ok()),
            (WriteOp::Put, PriorState::LiveSubtype)
            | (WriteOp::FactCreate, PriorState::LiveSame | PriorState::LiveSubtype) => {
                assert!(matches!(res, Err(CellError::ObjectExists { .. })));
            }
            (WriteOp::Put | WriteOp::FactCreate, PriorState::LiveSibling) => {
                assert!(matches!(res, Err(CellError::Sqlite(_))));
                assert!(store.read().object(MAIN_WORLD, SUB_B, "k")?.is_some());
            }
            (WriteOp::FactCreate, PriorState::Deleted) => {
                assert!(matches!(res, Err(CellError::IdentityReuse)));
            }
        }
        Ok(())
    })
}

#[test]
fn derived_property_exact_destination_and_isolation_law() -> Result<(), CellError> {
    let model = core_model()?;
    let dcases = [
        DerivedCase::Valid,
        DerivedCase::WrongType,
        DerivedCase::WrongKey,
        DerivedCase::MissingProp,
        DerivedCase::DeleteTarget,
    ];
    finite::check_oracle(dcases, |case| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, BASE, "s", &[("email", "x")])?;
        seed_row(&mut store, 2, TARGET, "t1", &[("a", "v")])?;
        seed_row(&mut store, 3, TARGET, "t2", &[("a", "v")])?;
        seed_row(&mut store, 4, FLOW, "t1", &[("label", "v")])?;
        let writes = if matches!(case, DerivedCase::DeleteTarget) {
            vec![delete_row(TARGET, "t1")]
        } else {
            vec![
                put_row(TARGET, "t1", text_map(&[("a", "v")])),
                put_row(TARGET, "t2", text_map(&[("a", "v")])),
                put_row(FLOW, "t1", text_map(&[("label", "v")])),
            ]
        };
        let mut b = writes_batch(SCOPE, 5, writes);
        b.marking_reads.push(exp(BASE, "s", 1));
        let entry = match case {
            DerivedCase::Valid | DerivedCase::DeleteTarget => {
                (FactKey::new(TARGET, "t1"), vec!["a".to_owned()])
            }
            DerivedCase::WrongType => (FactKey::new(BASE, "t1"), vec!["a".to_owned()]),
            DerivedCase::WrongKey => (FactKey::new(TARGET, "t9"), vec!["a".to_owned()]),
            DerivedCase::MissingProp => (FactKey::new(TARGET, "t1"), vec!["b".to_owned()]),
        };
        b.marking_derived_properties.push(entry);
        let res = store.commit(&b);
        if matches!(case, DerivedCase::Valid) {
            assert!(res.is_ok());
            assert!(has_mark(&store, TARGET, "t1", Some(2), "a", CONTACT)?);
            assert!(has_mark(&store, TARGET, "t1", Some(2), "c", CONTACT)?);
            assert!(!has_mark(&store, TARGET, "t2", Some(2), "a", CONTACT)?);
            assert!(!has_mark(&store, FLOW, "t1", Some(2), "label", CONTACT)?);
        } else {
            assert!(matches!(res, Err(CellError::HistoricalValueUnproven(_))));
        }
        Ok(())
    })
}

#[test]
fn value_only_lineage_destination_and_version_law() -> Result<(), CellError> {
    let model = core_model()?;
    let vcases = [false, true].into_iter().flat_map(|ty_ok| {
        [false, true].into_iter().flat_map(move |key_ok| {
            [VerKind::Zero, VerKind::Current, VerKind::Stale]
                .into_iter()
                .map(move |vk| (ty_ok, key_ok, vk))
        })
    });
    finite::check_oracle(vcases, |(ty_ok, key_ok, vk)| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, BASE, "src", &[("email", "e")])?;
        let r1 = put_row(TARGET, "t", text_map(&[("a", "1")]));
        let mut v1 = writes_batch(SCOPE, 2, vec![r1]);
        v1.marking_reads.push(exp(BASE, "src", 1));
        store.commit(&v1)?;
        seed_row(&mut store, 3, TARGET, "t", &[("a", "1")])?;
        seed_row(&mut store, 4, TARGET, "other", &[("a", "1")])?;
        seed_row(&mut store, 5, TARGET, "other", &[("a", "2")])?;
        seed_row(&mut store, 6, BASE, "t", &[("email", "1")])?;
        seed_row(&mut store, 7, BASE, "t", &[("email", "2")])?;
        seed_row(&mut store, 8, BASE, "other", &[("email", "1")])?;
        seed_row(&mut store, 9, BASE, "other", &[("email", "2")])?;
        let row = put_row(TARGET, "t", text_map(&[("a", "1"), ("b", "new")]));
        let mut b = writes_batch(SCOPE, 10, vec![row]);
        let rty = if ty_ok { TARGET } else { BASE };
        let rkey = if key_ok { "t" } else { "other" };
        let rver = match vk {
            VerKind::Zero => 0,
            VerKind::Current => 2,
            VerKind::Stale => 1,
        };
        b.marking_value_reads.push(exp(rty, rkey, rver));
        let res = store.commit(&b);
        if ty_ok && key_ok && matches!(vk, VerKind::Current) {
            assert!(res.is_ok());
            assert!(has_mark(&store, TARGET, "t", Some(3), "b", CONTACT)?);
        } else {
            assert!(matches!(res, Err(CellError::HistoricalValueUnproven(_))));
        }
        Ok(())
    })
}

#[test]
fn marking_event_world_isolation_law() -> Result<(), CellError> {
    let model = core_model()?;
    let ev_refs = [EventRef::Missing, EventRef::SameWorld, EventRef::OtherWorld];
    finite::check_oracle(ev_refs, |ev_ref| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        let main_row = put_row(BASE, "s1", text_map(&[("email", "x")]));
        let mut main_src = writes_batch(SCOPE, 1, vec![main_row]);
        main_src.events.push(runtime_object! {
            "op" => "created",
            "key" => runtime_object! { "objectType" => BASE, "key" => "s1" },
            "values" => runtime_object! { "email" => "x" }
        });
        let r_main = store.commit(&main_src)?;
        let other_row = put_row(BASE, "s2", text_map(&[("email", "y")]));
        let mut other_src = world_writes_batch("other", SCOPE, 2, vec![other_row]);
        other_src.events.push(runtime_object! {
            "op" => "created",
            "key" => runtime_object! { "objectType" => BASE, "key" => "s2" },
            "values" => runtime_object! { "email" => "y" }
        });
        let r_other = store.commit(&other_src)?;
        let dst_row = put_row(TARGET, "t", text_map(&[("a", "v")]));
        let mut dst = writes_batch(SCOPE, 3, vec![dst_row]);
        let seq = match ev_ref {
            EventRef::Missing => 999,
            EventRef::SameWorld => r_main.receipt().body.first_event_seq,
            EventRef::OtherWorld => r_other.receipt().body.first_event_seq,
        };
        dst.marking_events.push(seq);
        store.commit(&dst)?;
        let marks = prop_marks(&store, TARGET, "t", Some(1), "a")?;
        if matches!(ev_ref, EventRef::SameWorld) {
            assert!(marks.contains(CONTACT) && !marks.contains(UNKNOWN));
        } else {
            assert!(marks.contains(UNKNOWN));
        }
        Ok(())
    })
}

#[test]
fn read_reference_and_property_lineage_law() -> Result<(), CellError> {
    let model = core_model()?;
    let rkinds = [
        ReadKind::CurrentRead,
        ReadKind::HistoricalRead,
        ReadKind::ReferenceZero,
        ReadKind::ReferenceLive,
        ReadKind::PropLive,
        ReadKind::PropHistorical,
    ];
    finite::check_oracle(rkinds, |rk| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, BASE, "s", &[("email", "e"), ("note", "n")])?;
        let decl = declass_batch(
            SCOPE,
            2,
            vec![make_declass(BASE, "s", "email", 1, &[CONTACT])],
        )?;
        store.commit(&decl)?;
        if matches!(rk, ReadKind::PropHistorical) {
            seed_row(&mut store, 3, BASE, "s", &[("email", "e2"), ("note", "n")])?;
        }
        let dst_row = put_row(TARGET, "t", text_map(&[("a", "v")]));
        let mut dst = writes_batch(SCOPE, 4, vec![dst_row]);
        match rk {
            ReadKind::CurrentRead => dst.marking_reads.push(exp(BASE, "s", 1)),
            ReadKind::HistoricalRead => dst.marking_historical_reads.push(exp(BASE, "s", 1)),
            ReadKind::ReferenceZero => dst.marking_reference_reads.push(exp(BASE, "s", 0)),
            ReadKind::ReferenceLive => dst.marking_reference_reads.push(exp(BASE, "s", 1)),
            ReadKind::PropLive => {
                let props = vec![String::new(), "email".to_owned()];
                dst.marking_property_reads.push((exp(BASE, "s", 1), props));
            }
            ReadKind::PropHistorical => {
                let props = vec!["email".to_owned()];
                dst.marking_property_reads.push((exp(BASE, "s", 1), props));
            }
        }
        store.commit(&dst)?;
        let marks = prop_marks(&store, TARGET, "t", Some(1), "a")?;
        let expect_contact = matches!(rk, ReadKind::HistoricalRead | ReadKind::PropHistorical);
        let expect_health = !matches!(rk, ReadKind::ReferenceZero);
        assert_eq!(marks.contains(CONTACT), expect_contact);
        assert_eq!(marks.contains(HEALTH), expect_health);
        assert!(!marks.contains(UNKNOWN));
        Ok(())
    })
}

#[test]
fn write_split_changed_lineage_law() -> Result<(), CellError> {
    let model = core_model()?;
    let split_cases = [false, true].into_iter().flat_map(|use_split| {
        [false, true].into_iter().flat_map(move |changed| {
            [false, true].into_iter().flat_map(move |derived| {
                [false, true]
                    .into_iter()
                    .map(move |gate| (use_split, changed, derived, gate))
            })
        })
    });
    finite::check_oracle(
        split_cases,
        |(split, changed, derived, gate)| -> Result<(), CellError> {
            let mut store = HostStore::open_in_memory(model.clone())?;
            seed_row(&mut store, 1, BASE, "s", &[("email", "e")])?;
            let gate_row = put_row(ACTION_CALL_TYPE, "d", text_map(&[("label", "x")]));
            let mut gate_batch = writes_batch(SCOPE, 2, vec![gate_row]);
            gate_batch
                .marking_action_call_labels
                .insert(CALL_MARK.to_owned());
            store.commit(&gate_batch)?;
            seed_row(&mut store, 3, TARGET, "t", &[("a", "v1"), ("b", "w1")])?;
            let new_a = if changed { "v2" } else { "v1" };
            let writes = vec![
                put_row(TARGET, "t", text_map(&[("a", new_a), ("b", "w1")])),
                put_row(TARGET, "t2", text_map(&[("a", "n1"), ("b", "n2")])),
                put_row(FLOW, "t", text_map(&[("label", "f1")])),
            ];
            let mut b = writes_batch(SCOPE, 4, writes);
            if gate {
                let gate_read = (exp(ACTION_CALL_TYPE, "d", 1), vec!["label".to_owned()]);
                b.marking_property_reads.push(gate_read);
            }
            if split {
                let reads = vec![(exp(BASE, "s", 1), vec!["email".to_owned()])];
                b.marking_write_reads
                    .push((FactKey::new(TARGET, "t"), "a".to_owned(), reads));
                b.marking_write_reads
                    .push((FactKey::new(TARGET, "t2"), "b".to_owned(), vec![]));
                b.marking_write_reads
                    .push((FactKey::new(FLOW, "t"), "label".to_owned(), vec![]));
            } else {
                b.marking_reads.push(exp(BASE, "s", 1));
            }
            if derived {
                b.marking_derived_properties
                    .push((FactKey::new(TARGET, "t"), vec!["b".to_owned()]));
                b.marking_derived_properties
                    .push((FactKey::new(TARGET, "t2"), vec!["b".to_owned()]));
                b.marking_derived_properties
                    .push((FactKey::new(FLOW, "t"), vec!["label".to_owned()]));
            }
            store.commit(&b)?;
            let a_marks = prop_marks(&store, TARGET, "t", Some(2), "a")?;
            let b_marks = prop_marks(&store, TARGET, "t", Some(2), "b")?;
            let c_marks = prop_marks(&store, TARGET, "t", Some(2), "c")?;
            let o_marks = occ_marks(&store, TARGET, "t", Some(2))?;
            assert_eq!(a_marks.contains(CONTACT), changed || split);
            assert_eq!(a_marks.contains(CALL_MARK), gate && (changed || split));
            assert_eq!(c_marks.contains(CONTACT), changed || split);
            assert_eq!(b_marks.contains(CONTACT), derived);
            assert_eq!(b_marks.contains(CALL_MARK), gate && derived);
            assert_eq!(o_marks.contains(CONTACT), !split && !changed);
            assert_eq!(o_marks.contains(CALL_MARK), gate && !split && !changed);
            let t2_a = prop_marks(&store, TARGET, "t2", Some(1), "a")?;
            let t2_b = prop_marks(&store, TARGET, "t2", Some(1), "b")?;
            let t2_occ = occ_marks(&store, TARGET, "t2", Some(1))?;
            let f_lbl = prop_marks(&store, FLOW, "t", Some(1), "label")?;
            assert_eq!(t2_a.contains(CALL_MARK), gate);
            assert_eq!(t2_b.contains(CONTACT), !split || derived);
            assert_eq!(t2_b.contains(CALL_MARK), gate);
            assert_eq!(t2_occ.contains(CONTACT), !split);
            assert_eq!(t2_occ.contains(CALL_MARK), gate);
            assert_eq!(f_lbl.contains(CONTACT), !split || derived);
            assert_eq!(f_lbl.contains(CALL_MARK), gate);
            Ok(())
        },
    )
}

#[test]
fn action_call_marking_labels_law() -> Result<(), CellError> {
    let model = core_model()?;
    let call_cases = [false, true].into_iter().flat_map(|is_call| {
        [false, true]
            .into_iter()
            .map(move |has_lbl| (is_call, has_lbl))
    });
    finite::check_oracle(call_cases, |(is_call, has_lbl)| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        let ty = if is_call { ACTION_CALL_TYPE } else { TARGET };
        let prop = if is_call { "label" } else { "a" };
        let r1 = put_row(ty, "k", text_map(&[(prop, "v1")]));
        let r2 = put_row(ty, "k", text_map(&[(prop, "v2")]));
        let mut b1 = writes_batch(SCOPE, 1, vec![r1]);
        let mut b2 = writes_batch(SCOPE, 2, vec![r2]);
        if has_lbl {
            b1.marking_action_call_labels.insert(CALL_MARK.to_owned());
            b2.marking_action_call_labels.insert(CALL_MARK.to_owned());
        }
        store.commit(&b1)?;
        store.commit(&b2)?;
        let expect = is_call && has_lbl;
        let m1 = has_mark(&store, ty, "k", Some(1), prop, CALL_MARK)?;
        let m2 = has_mark(&store, ty, "k", Some(2), prop, CALL_MARK)?;
        let o1 = has_occ_mark(&store, ty, "k", Some(1), CALL_MARK)?;
        let o2 = has_occ_mark(&store, ty, "k", Some(2), CALL_MARK)?;
        assert_eq!(m1, expect);
        assert_eq!(m2, expect);
        assert_eq!(o1, expect);
        assert_eq!(o2, expect);
        Ok(())
    })
}

#[test]
fn fact_change_lineage_law() -> Result<(), CellError> {
    let model = core_model()?;
    let ops = [
        FactOpKind::Create,
        FactOpKind::SetUnchanged,
        FactOpKind::SetChanged,
        FactOpKind::Transition,
        FactOpKind::Delete,
    ];
    finite::check_oracle(ops, |op| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, BASE, "s", &[("email", "e")])?;
        if !matches!(op, FactOpKind::Create) {
            seed_row(&mut store, 2, FLOW, "f", &[("label", "same")])?;
        }
        let mut b = writes_batch(SCOPE, 3, vec![]);
        b.marking_reads.push(exp(BASE, "s", 1));
        let fact = match op {
            FactOpKind::Create => FactChange::Create {
                object_type: ObjectTypeName(FLOW.to_owned()),
                key: "f".to_owned(),
                values: BTreeMap::from([
                    ("label".to_owned(), Value::Null),
                    ("status".to_owned(), Value::from("draft")),
                ]),
            },
            FactOpKind::SetUnchanged => FactChange::Set {
                object_type: ObjectTypeName(FLOW.to_owned()),
                key: "f".to_owned(),
                property: PropertyId("label".to_owned()),
                value: Value::from("same"),
            },
            FactOpKind::SetChanged => FactChange::Set {
                object_type: ObjectTypeName(FLOW.to_owned()),
                key: "f".to_owned(),
                property: PropertyId("label".to_owned()),
                value: Value::from("changed"),
            },
            FactOpKind::Transition => FactChange::Transition {
                object_type: ObjectTypeName(FLOW.to_owned()),
                key: "f".to_owned(),
                lifecycle: PropertyId("status".to_owned()),
                transition: TransitionId("approve".to_owned()),
            },
            FactOpKind::Delete => FactChange::Delete {
                object_type: ObjectTypeName(FLOW.to_owned()),
                key: "f".to_owned(),
            },
        };
        b.facts.push(fact);
        store.commit(&b)?;
        match op {
            FactOpKind::Create => {
                assert!(has_mark(&store, FLOW, "f", Some(1), "status", CONTACT)?);
                assert!(has_occ_mark(&store, FLOW, "f", Some(1), CONTACT)?);
            }
            FactOpKind::SetUnchanged => {
                assert!(!has_mark(&store, FLOW, "f", Some(2), "label", CONTACT)?);
                assert!(has_occ_mark(&store, FLOW, "f", Some(2), CONTACT)?);
            }
            FactOpKind::SetChanged => {
                assert!(has_mark(&store, FLOW, "f", Some(2), "label", CONTACT)?);
                assert!(!has_occ_mark(&store, FLOW, "f", Some(2), CONTACT)?);
            }
            FactOpKind::Transition => {
                assert!(has_mark(&store, FLOW, "f", Some(2), "status", CONTACT)?);
                assert!(!has_occ_mark(&store, FLOW, "f", Some(2), CONTACT)?);
            }
            FactOpKind::Delete => {
                assert!(!has_current_marks(&store, FLOW, "f")?);
                assert!(has_mark(&store, FLOW, "f", Some(2), "label", CONTACT)?);
            }
        }
        Ok(())
    })
}

#[test]
fn delete_clears_current_marking_rows_law() -> Result<(), CellError> {
    let model = core_model()?;
    finite::check_oracle([BASE, SUB_A], |ty| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, ty, "d", &[("email", "e")])?;
        store.commit(&writes_batch(SCOPE, 2, vec![delete_row(ty, "d")]))?;
        assert!(!has_current_marks(&store, ty, "d")?);
        assert!(has_mark(&store, ty, "d", Some(2), "email", CONTACT)?);
        let cur_rows: i64 = store.conn.query_row(
            &format!("SELECT COUNT(*) FROM \"{MARKING_CURRENT}\""),
            params![],
            |r| r.get(0),
        )?;
        let cur_snaps: i64 = store.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM \"{MARKING_SNAPSHOT}\" WHERE \"id\"='d' AND \"is_current\"=1"
            ),
            params![],
            |r| r.get(0),
        )?;
        assert_eq!(cur_rows, 0);
        assert_eq!(cur_snaps, 0);
        Ok(())
    })
}

fn apply_declass_fault(
    store: &HostStore<NativeEngine>,
    fault: DeclassFault,
) -> Result<CommitBatch, CellError> {
    let mut change = make_declass(BASE, "k", "email", 1, &[CONTACT]);
    match fault {
        DeclassFault::OccurrenceProp => MARKING_OCCURRENCE.clone_into(&mut change.property),
        DeclassFault::BlankReason => "   ".clone_into(&mut change.reason),
        DeclassFault::BlankActor => "  ".clone_into(&mut change.actor),
        DeclassFault::EmptyMarkings => change.markings.clear(),
        DeclassFault::UnknownLineage => change.markings = vec![UNKNOWN.to_owned()],
        DeclassFault::WrongVersionLive => change.expected_version = 2,
        DeclassFault::UnknownProperty => "missing_prop".clone_into(&mut change.property),
        DeclassFault::NoCurrentSnapshot => {
            store
                .conn
                .execute(&format!("DELETE FROM \"{MARKING_CURRENT}\""), params![])?;
            store.conn.execute(
                &format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"is_current\"=1"),
                params![],
            )?;
        }
        DeclassFault::DuplicateEntry
        | DeclassFault::MissingAudit
        | DeclassFault::ExtraAudit
        | DeclassFault::MismatchedAudit
        | DeclassFault::WrongVersionMissing => {}
    }
    let changes = if matches!(fault, DeclassFault::DuplicateEntry) {
        vec![change.clone(), change]
    } else {
        vec![change]
    };
    let mut batch = declass_batch(SCOPE, 2, changes)?;
    match fault {
        DeclassFault::MissingAudit => batch.events.clear(),
        DeclassFault::ExtraAudit => {
            if let Some(ev) = batch.events.first().cloned() {
                batch.events.push(ev);
            }
        }
        DeclassFault::MismatchedAudit => {
            let mut alt = make_declass(BASE, "k", "email", 1, &[CONTACT]);
            "other".clone_into(&mut alt.reason);
            batch.events = vec![alt.ledger_event()?];
        }
        DeclassFault::DuplicateEntry
        | DeclassFault::OccurrenceProp
        | DeclassFault::BlankReason
        | DeclassFault::BlankActor
        | DeclassFault::EmptyMarkings
        | DeclassFault::UnknownLineage
        | DeclassFault::WrongVersionLive
        | DeclassFault::WrongVersionMissing
        | DeclassFault::UnknownProperty
        | DeclassFault::NoCurrentSnapshot => {}
    }
    Ok(batch)
}

#[test]
fn marking_snapshot_fallback_and_retention_law() -> Result<(), CellError> {
    let model = core_model()?;
    let cases = [
        MarkingDamage::Intact,
        MarkingDamage::SnapshotsOnly,
        MarkingDamage::AllCleared,
    ];
    finite::check_oracle(cases, |damage| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, BASE, "b", &[("email", "1")])?;
        let r1 = put_row(TARGET, "t", text_map(&[("a", "1")]));
        let mut t1 = writes_batch(SCOPE, 2, vec![r1]);
        t1.marking_reads.push(exp(BASE, "b", 1));
        store.commit(&t1)?;
        match damage {
            MarkingDamage::Intact => {}
            MarkingDamage::SnapshotsOnly => {
                store.conn.execute(
                    &format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"id\" IN ('b','t')"),
                    params![],
                )?;
            }
            MarkingDamage::AllCleared => {
                store.conn.execute(
                    &format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"id\" IN ('b','t')"),
                    params![],
                )?;
                store
                    .conn
                    .execute(&format!("DELETE FROM \"{MARKING_CURRENT}\""), params![])?;
            }
        }
        seed_row(&mut store, 3, BASE, "b", &[("email", "2")])?;
        seed_row(&mut store, 4, TARGET, "t", &[("a", "2")])?;
        let b_marks = prop_marks(&store, BASE, "b", Some(2), "email")?;
        let b_occ = occ_marks(&store, BASE, "b", Some(2))?;
        let t_marks = prop_marks(&store, TARGET, "t", Some(2), "a")?;
        let lost_snap = !matches!(damage, MarkingDamage::Intact);
        let keep_t = !matches!(damage, MarkingDamage::AllCleared);
        assert_eq!(b_marks.contains(UNKNOWN), lost_snap);
        assert!(b_marks.contains(CONTACT));
        assert_eq!(b_occ.contains(UNKNOWN), lost_snap);
        assert!(b_occ.contains(HEALTH));
        assert_eq!(t_marks.contains(UNKNOWN), lost_snap);
        if keep_t {
            assert!(t_marks.contains(CONTACT));
        }
        Ok(())
    })
}

#[test]
fn marking_declassification_perturbation_law() -> Result<(), CellError> {
    let model = core_model()?;
    let mut clean = HostStore::open_in_memory(model.clone())?;
    seed_row(&mut clean, 1, BASE, "ok", &[("email", "e")])?;
    clean.commit(&declass_batch(
        SCOPE,
        2,
        vec![make_declass(BASE, "ok", "email", 1, &[CONTACT])],
    )?)?;
    assert!(!has_mark(&clean, BASE, "ok", None, "email", CONTACT)?);
    assert!(has_mark(&clean, BASE, "ok", Some(1), "email", CONTACT)?);

    finite::check_oracle(DeclassFault::ALL, |fault| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        if !matches!(fault, DeclassFault::WrongVersionMissing) {
            seed_row(&mut store, 1, BASE, "k", &[("email", "e")])?;
        }
        let batch = apply_declass_fault(&store, fault)?;
        let res = store.commit(&batch);
        match fault {
            DeclassFault::WrongVersionLive => assert!(matches!(
                res,
                Err(CellError::MarkingVersionConflict {
                    actual: Some(1),
                    ..
                })
            )),
            DeclassFault::WrongVersionMissing => assert!(matches!(
                res,
                Err(CellError::MarkingVersionConflict { actual: None, .. })
            )),
            DeclassFault::UnknownProperty | DeclassFault::NoCurrentSnapshot => {
                let want = "the current property marking snapshot is unavailable";
                assert!(matches!(
                    res,
                    Err(CellError::MarkingDeclassificationInvalid(msg)) if msg == want
                ));
            }
            DeclassFault::DuplicateEntry
            | DeclassFault::MissingAudit
            | DeclassFault::ExtraAudit
            | DeclassFault::MismatchedAudit
            | DeclassFault::OccurrenceProp
            | DeclassFault::BlankReason
            | DeclassFault::BlankActor
            | DeclassFault::EmptyMarkings
            | DeclassFault::UnknownLineage => {
                let Err(CellError::MarkingDeclassificationInvalid(_)) = res else {
                    return Err(CellError::Encoding("expected invalid declass".to_owned()));
                };
            }
        }
        Ok(())
    })
}

#[test]
fn lifecycle_transition_law() -> Result<(), CellError> {
    let model = core_model()?;
    let states = [FlowState::Draft, FlowState::Active];
    let actions = [FlowAction::Approve, FlowAction::Cancel, FlowAction::Unknown];
    let cases = states
        .into_iter()
        .flat_map(|st| actions.into_iter().map(move |act| (st, act)));
    finite::check_oracle(cases, |(st, act)| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, FLOW, "f", &[])?;
        if matches!(st, FlowState::Active) {
            let mut adv = writes_batch(SCOPE, 2, vec![]);
            adv.facts.push(FactChange::Transition {
                object_type: ObjectTypeName(FLOW.to_owned()),
                key: "f".to_owned(),
                lifecycle: PropertyId("status".to_owned()),
                transition: TransitionId("approve".to_owned()),
            });
            store.commit(&adv)?;
        }
        let mut b = writes_batch(SCOPE, 3, vec![]);
        let tid = match act {
            FlowAction::Approve => "approve",
            FlowAction::Cancel => "cancel",
            FlowAction::Unknown => "bogus",
        };
        b.facts.push(FactChange::Transition {
            object_type: ObjectTypeName(FLOW.to_owned()),
            key: "f".to_owned(),
            lifecycle: PropertyId("status".to_owned()),
            transition: TransitionId(tid.to_owned()),
        });
        let res = store.commit(&b);
        match (st, act) {
            (FlowState::Draft, FlowAction::Approve) => {
                assert!(res.is_ok());
                let obj = store
                    .read()
                    .object(MAIN_WORLD, FLOW, "f")?
                    .ok_or_else(|| CellError::Encoding("missing flow".to_owned()))?;
                assert_eq!(obj.values.get("status"), Some(&Value::from("active")));
            }
            (FlowState::Active, FlowAction::Cancel) => {
                assert!(res.is_ok());
                let obj = store
                    .read()
                    .object(MAIN_WORLD, FLOW, "f")?
                    .ok_or_else(|| CellError::Encoding("missing flow".to_owned()))?;
                assert_eq!(obj.values.get("status"), Some(&Value::from("closed")));
            }
            (FlowState::Draft, FlowAction::Cancel) | (FlowState::Active, FlowAction::Approve) => {
                assert!(matches!(res, Err(CellError::TransitionNotAllowed { .. })));
            }
            (FlowState::Draft | FlowState::Active, FlowAction::Unknown) => {
                assert!(matches!(res, Err(CellError::UnknownTransition { .. })));
            }
        }
        Ok(())
    })
}

#[test]
fn overflow_column_set_preservation_law() -> Result<(), CellError> {
    let props: Vec<Json> = (0_usize..98_usize)
        .map(|i| {
            json!({
                "id": format!("p{i}"),
                "type": {"kind": "text"},
                "constraints": {"nullable": true}
            })
        })
        .collect();
    let wide = build_model(&[json!({"name": "wl.Wide", "properties": props})])?;
    let table_name = wide
        .tables("wl.Wide")?
        .first()
        .ok_or_else(|| CellError::Encoding("missing wide table".to_owned()))?
        .table
        .clone();
    let mut store = HostStore::open_in_memory(wide)?;
    let init = [("p0", "in"), ("p96", "keep"), ("p97", "old")];
    seed_row(&mut store, 1, "wl.Wide", "w", &init)?;
    let mut upd = writes_batch(SCOPE, 2, vec![]);
    upd.facts.push(FactChange::Set {
        object_type: ObjectTypeName("wl.Wide".to_owned()),
        key: "w".to_owned(),
        property: PropertyId("p97".to_owned()),
        value: Value::from("new"),
    });
    store.commit(&upd)?;
    let obj = store
        .read()
        .object(MAIN_WORLD, "wl.Wide", "w")?
        .ok_or_else(|| CellError::Encoding("missing wide".to_owned()))?;
    assert_eq!(obj.values.get("p96"), Some(&Value::from("keep")));
    assert_eq!(obj.values.get("p97"), Some(&Value::from("new")));
    let raw_overflow: String = store.conn.query_row(
        &format!("SELECT \"_overflow\" FROM \"{table_name}\" WHERE \"_id\"='w'"),
        params![],
        |r| r.get(0),
    )?;
    let parsed: BTreeMap<String, Json> = serde_json::from_str(&raw_overflow)?;
    assert!(!parsed.contains_key("p0"));
    assert_eq!(parsed.get("p96"), Some(&json!("keep")));
    assert_eq!(parsed.get("p97"), Some(&json!("new")));
    Ok(())
}

#[test]
fn link_cardinality_endpoint_law() -> Result<(), CellError> {
    let model = link_model()?;
    let cards = [
        CardKind::OneToMany,
        CardKind::ManyToOne,
        CardKind::OneToOneSource,
        CardKind::OneToOneTarget,
    ];
    finite::check_oracle(cards, |card| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, NODE, "n1", &[("name", "1")])?;
        seed_row(&mut store, 2, NODE, "n2", &[("name", "2")])?;
        seed_row(&mut store, 3, SLOT, "s1", &[("name", "a")])?;
        seed_row(&mut store, 4, SLOT, "s2", &[("name", "b")])?;
        let link = match card {
            CardKind::OneToMany => "one_to_many",
            CardKind::ManyToOne => "many_to_one",
            CardKind::OneToOneSource | CardKind::OneToOneTarget => "one_to_one",
        };
        let first = links_batch(SCOPE, 5, vec![add_link(NODE, link, "n1", "s1")]);
        store.commit(&first)?;
        let (src, tgt, expect_src) = match card {
            CardKind::OneToMany | CardKind::OneToOneSource => ("n1", "s2", true),
            CardKind::ManyToOne | CardKind::OneToOneTarget => ("n2", "s1", false),
        };
        let conflict = links_batch(SCOPE, 6, vec![add_link(NODE, link, src, tgt)]);
        let res = store.commit(&conflict);
        let want = if expect_src {
            FactKey::new(NODE, src)
        } else {
            FactKey::new(SLOT, tgt)
        };
        let Err(CellError::LinkTaken { endpoint, .. }) = res else {
            return Err(CellError::Encoding("expected link taken".to_owned()));
        };
        assert_eq!(*endpoint, want);
        Ok(())
    })
}

#[test]
fn link_remove_add_ordering_and_property_law() -> Result<(), CellError> {
    let model = link_model()?;
    let swap_cases = [SwapSide::Source, SwapSide::Target]
        .into_iter()
        .flat_map(|side| {
            [false, true].into_iter().flat_map(move |add_first| {
                [false, true]
                    .into_iter()
                    .map(move |explicit| (side, add_first, explicit))
            })
        });
    finite::check_oracle(
        swap_cases,
        |(side, add_first, explicit)| -> Result<(), CellError> {
            let mut store = HostStore::open_in_memory(model.clone())?;
            seed_row(&mut store, 1, NODE, "n1", &[("name", "1")])?;
            seed_row(&mut store, 2, NODE, "n2", &[("name", "2")])?;
            seed_row(&mut store, 3, SUB_A, "s1", &[("name", "a")])?;
            seed_row(&mut store, 4, SUB_B, "s2", &[("name", "b")])?;
            let link = match side {
                SwapSide::Source => "one_to_many",
                SwapSide::Target => "many_to_one",
            };
            let seed = links_batch(SCOPE, 5, vec![add_link(NODE, link, "n1", "s1")]);
            store.commit(&seed)?;
            let rem = LinkChange::Remove {
                object_type: NODE.to_owned(),
                link: link.to_owned(),
                source: "n1".to_owned(),
                target: "s1".to_owned(),
                target_type: None,
            };
            let (add_src, add_tgt) = match side {
                SwapSide::Source => ("n1", "s2"),
                SwapSide::Target => ("n2", "s1"),
            };
            let values = if explicit {
                text_map(&[("tag", "custom")])
            } else {
                BTreeMap::new()
            };
            let add = LinkChange::Add {
                object_type: NODE.to_owned(),
                link: link.to_owned(),
                source: add_src.to_owned(),
                target: add_tgt.to_owned(),
                values,
                target_type: None,
            };
            let ops = if add_first {
                vec![add, rem]
            } else {
                vec![rem, add]
            };
            let out = store.commit(&links_batch(SCOPE, 6, ops))?;
            assert_eq!(out.receipt().body.linked.len(), 2);
            let reader = store.read();
            let live = reader.links(MAIN_WORLD, NODE, link, add_src)?;
            assert_eq!(live.first().map(|l| l.target.as_str()), Some(add_tgt));
            let want_tag = if explicit { "custom" } else { "std" };
            assert_eq!(
                live.first().and_then(|l| l.values.get("tag")),
                Some(&Value::from(want_tag))
            );
            let bad_prop = LinkChange::Add {
                object_type: NODE.to_owned(),
                link: "one_to_many".to_owned(),
                source: "n1".to_owned(),
                target: "s2".to_owned(),
                values: text_map(&[("bogus", "x")]),
                target_type: Some(SUB_B.to_owned()),
            };
            let bad = links_batch(SCOPE, 7, vec![bad_prop]);
            assert!(matches!(
                store.commit(&bad),
                Err(CellError::UnknownProperty { .. })
            ));
            Ok(())
        },
    )
}

#[test]
fn link_replacement_creation_metadata_law() -> Result<(), CellError> {
    let model = link_model()?;
    finite::check_oracle([false, true], |replace_live| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        seed_row(&mut store, 1, NODE, "n1", &[("name", "1")])?;
        seed_row(&mut store, 2, SUB_A, "s1", &[("name", "a")])?;
        let first = store.commit(&links_batch(
            SCOPE,
            3,
            vec![add_link(NODE, "one_to_many", "n1", "s1")],
        ))?;
        let seq_a = first.receipt().body.commit_seq;
        let c1 = i64::try_from(seq_a).unwrap_or(0);
        if !replace_live {
            let rem = LinkChange::Remove {
                object_type: NODE.to_owned(),
                link: "one_to_many".to_owned(),
                source: "n1".to_owned(),
                target: "s1".to_owned(),
                target_type: None,
            };
            store.commit(&links_batch(SCOPE, 4, vec![rem]))?;
        }
        let second = store.commit(&links_batch(
            SCOPE,
            5,
            vec![add_link(NODE, "one_to_many", "n1", "s1")],
        ))?;
        let seq_b = second.receipt().body.commit_seq;
        let c2 = i64::try_from(seq_b).unwrap_or(0);
        let created: Option<i64> = store.conn.query_optional(
            &format!(
                "SELECT \"created_commit\" FROM \"{LINK_CREATION}\" WHERE \"source\"='n1' AND \"target\"='s1'"
            ),
            params![],
            |r| r.get(0),
        )?;
        let expected = if replace_live { c1 } else { c2 };
        assert_eq!(created, Some(expected));
        Ok(())
    })
}

#[test]
fn ledger_enqueue_position_and_timer_schedule_laws() -> Result<(), CellError> {
    let model = core_model()?;
    finite::check_oracle(0_u64..=3_u64, |count| -> Result<(), CellError> {
        let mut store = HostStore::open_in_memory(model.clone())?;
        let mut b = writes_batch(SCOPE, 1, vec![]);
        for idx in 0..count {
            b.events
                .push(runtime_object! { "type" => "custom", "idx" => idx });
        }
        let out = store.commit(&b)?;
        let body = &out.receipt().body;
        assert_eq!(body.event_count, count);
        let page = store.read().ledger_page(0, 10)?;
        assert_eq!(u64::try_from(page.len()).unwrap_or(0), count);
        if count > 0 {
            assert_eq!(body.first_event_seq, 1);
            assert_eq!(
                page.last().map(|e| e.hash.as_str()),
                Some(body.ledger_head.as_str())
            );
        }
        Ok(())
    })?;

    let rels = [PosRel::Below, PosRel::At, PosRel::Above];
    finite::check_oracle(rels, |rel| -> Result<(), CellError> {
        let mut src = HostStore::open_in_memory(model.clone())?;
        let mut b1 = writes_batch(SCOPE, 1, vec![]);
        b1.effects.push(EffectRow::Enqueue {
            command: make_cmd("c1", None),
        });
        src.commit(&b1)?;
        let mut b2 = writes_batch(SCOPE, 2, vec![]);
        b2.effects.push(EffectRow::Enqueue {
            command: make_cmd("c2", None),
        });
        src.commit(&b2)?;
        let pos = match rel {
            PosRel::Below => 1,
            PosRel::At => 2,
            PosRel::Above => 3,
        };
        let mut cur_bad = writes_batch(SCOPE, 3, vec![]);
        cur_bad.effects.push(EffectRow::Enqueue {
            command: make_cmd("c3", Some(pos)),
        });
        let Err(CellError::ComputeRefused(code)) = src.commit(&cur_bad) else {
            return Err(CellError::Encoding("expected reserved refusal".to_owned()));
        };
        assert_eq!(code, "outbox.enqueue_position_reserved");

        let rec1 = src
            .export_record(1)?
            .ok_or_else(|| CellError::Encoding("missing rec1".to_owned()))?;
        let mut rec2 = src
            .export_record(2)?
            .ok_or_else(|| CellError::Encoding("missing rec2".to_owned()))?;
        if let Some(EffectRow::Enqueue { command }) = rec2.batch.effects.first_mut() {
            command.enqueue_position = Some(pos);
        }
        let mut dst = HostStore::open_in_memory(model.clone())?;
        dst.commit_retained_batch(&rec1)?;
        let res = dst.commit_retained_batch(&rec2);
        if matches!(rel, PosRel::Below) {
            let Err(CellError::ComputeRefused(code)) = res else {
                return Err(CellError::Encoding("expected reused refusal".to_owned()));
            };
            assert_eq!(code, "mitosis.outbox_position_reused");
        } else {
            assert!(res.is_ok());
            assert_eq!(
                dst.read().pending_command("c2")?.map(|c| c.position),
                Some(pos)
            );
        }
        Ok(())
    })?;

    let mut store = HostStore::open_in_memory(model)?;
    finite::check_oracle([100_u64, 250_u64], |due| -> Result<(), CellError> {
        let mut b = writes_batch(SCOPE, due, vec![]);
        b.effects.push(EffectRow::Schedule {
            timer: TimerEntry {
                timer_id: "t1".to_owned(),
                due,
                timer: runtime_object! { "kind" => "tick" },
            },
        });
        store.commit(&b)?;
        let pending = store.read().pending_timer("t1")?;
        assert_eq!(pending.map(|t| t.timer.due), Some(due));
        Ok(())
    })
}
