use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{Model, StoreOptions, kernel_record_types_recording_claim_deltas};
use norn_ir::{ActionRoot, MarkingId};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost,
    DecisionTurn, FactKey, FactVersion, LinkKey, LinkReadTarget, LogicalTime, TypeCatalog, World,
    commit_action,
};
use norn_testkit::cell_host::{LAW_CHILD, LAW_OWNER, LAW_THING, law_alias, law_key, law_values};
use serde_json::json;

use super::{JsonHost, dec, fw_put, law_model, lk, sim_dir};

const SOURCE: &str = "law.Document";

struct Access {
    policy: V2Policy,
    denied: Option<FactKey>,
}

impl ActionAuthorizer for Access {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.policy)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.denied.as_ref() == Some(req.target) {
            return Err(ActionDenial::Invisible);
        }
        Ok(())
    }

    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn set_owner() -> ActionRoot {
    let text = json!({"kind":"text","maxBytes":16});
    let rule = json!({
        "ruleId":"law.setOwner.id", "ruleVersion":"3",
        "params":{"ownerId":text}, "output":text, "slice":[],
        "program":{"params":[{"name":"ownerId","ty":text}],"body":{
            "lets":[{"id":0,"ty":text,"op":{"kind":"param","param":0}}],"result":0
        }}
    });
    dec(json!({
        "actionId":"law.setOwner", "scopeRequired":["orgId","environmentId"],
        "idempotent":true, "ledgered":true,
        "inputSchema":{"type":"object","properties":{"ownerId":{"type":"string"}}},
        "outputSchema":{"type":"object","properties":{}},
        "writes":[{"entityKind":SOURCE,"change":"modified"}],
        "extensions":{"norn.v2/1.0.0":{"action":{
            "contract":{"actionId":"law.setOwner","actionVersion":"2","bindings":[
                {"mode":"pin","name":"row","objectType":SOURCE}
            ]},
            "inputSchema":{"ownerId":text},
            "linkWrites":[{"alias":"row","link":LAW_OWNER,"rule":rule}]
        }}}
    }))
}

fn call<'a>(action: &'a ActionRoot, id: u8, key: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "law.setOwner.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "law".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "user:owner".to_owned(),
        approved_intent: None,
        input: dec(json!({"ids":{"row":"k0"},"input":{"ownerId":law_key(id).key}})),
        idempotency_key: key.to_owned(),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: format!("turn-{key}"),
            now: LogicalTime::from_millis(10000),
            world: World::Main,
            consumes: None,
        },
    }
}

fn assert_target_denials(
    cell: &mut JsonHost,
    catalog: &TypeCatalog<'_>,
    request: &ActionCall<'_>,
    policy: &V2Policy,
) {
    let before = cell.owner().image().expect("before denial");
    for key in [law_alias(2), law_key(2)] {
        let mut access = Access {
            policy: policy.clone(),
            denied: Some(key.clone()),
        };
        let denied = commit_action(cell, catalog, request, &access);
        assert!(
            matches!(denied, Err(ActionRefusal::TargetNotFound)),
            "{key:?}: {denied:?}"
        );
        assert_eq!(cell.owner().image().expect("after denial"), before);
        access.denied = None;
        access.policy.markings.push(dec(json!({
            "id":"law.secret","label":"Secret","severity":"high","category":"law",
            "mask":{"kind":"redacted"}
        })));
        access.policy.objects.insert(
            key.object_type.clone(),
            vec![MarkingId("law.secret".into())],
        );
        let uncleared = commit_action(cell, catalog, request, &access);
        assert!(
            matches!(uncleared, Err(ActionRefusal::TargetNotFound)),
            "{key:?}: {uncleared:?}"
        );
        assert_eq!(
            cell.owner().image().expect("after clearance refusal"),
            before
        );
    }
}

fn assert_missing_target_evidence(
    path: &Path,
    cell: &mut JsonHost,
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    access: &Access,
) {
    let has_evidence = |version| {
        cell.owner()
            .read()
            .effective_markings(norn_cell::MAIN_WORLD, LAW_CHILD, "k2", version)
            .expect("child evidence")
            .is_some()
    };
    assert!(has_evidence(Some(1)) && has_evidence(None));
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("open for fault");
    engine.execute(
        "DELETE FROM _norn_marking_snapshot WHERE world=?1 AND object_type=?2 AND id=?3 AND version=1 AND is_current=0",
        &[norn_cell::MAIN_WORLD.into(), LAW_CHILD.into(), "k2".into()],
    ).expect("drop only the historical child evidence");
    assert!(!has_evidence(Some(1)) && has_evidence(None));
    let before = cell.owner().read().head_commit_seq().expect("head");
    let result = commit_action(cell, catalog, &call(action, 2, "missing"), access);
    assert!(
        matches!(
            &result,
            Err(ActionRefusal::V2Domain { refusal, .. }) if refusal.code == "ifc.v2.unknown_marking"
        ),
        "{result:?}"
    );
    assert_eq!(
        cell.owner()
            .read()
            .head_commit_seq()
            .expect("unchanged head"),
        before
    );
}

fn owner_model() -> Model {
    let mut defs = kernel_record_types_recording_claim_deltas();
    defs.extend(law_model().object_types().cloned());
    defs.push(dec(json!({
        "name":SOURCE,"properties":[{"id":"v","type":{"kind":"integer"}}],
        "links":[{"id":LAW_OWNER,"target":LAW_THING,"cardinality":{"to":"one","from":"many"}}]
    })));
    Model::from_definitions(&defs, &[]).expect("model")
}

#[test]
fn setting_a_subtype_owner_by_id_preserves_one_logical_edge() {
    let model = owner_model();
    let source = FactKey::new(SOURCE, "k0");
    let catalog = TypeCatalog::new(model.object_types());
    let action = set_owner();
    let reset = call(&action, 2, "reset");
    let declared = LinkKey::new(source.clone(), LAW_OWNER, law_alias(2));
    let mut policy = V2Policy::default();
    policy.links.insert(
        (source.object_type.clone(), LAW_OWNER.into()),
        law_alias(2).object_type,
    );
    for stored in [law_alias(2), law_key(2)] {
        let dir = sim_dir();
        let path = dir.path().join("owner.sqlite");
        let open = || {
            let mut cell = JsonHost::open(
                &path,
                model.clone(),
                StoreOptions::default(),
                "law/dev",
                |_| JsonObject::new(),
            )
            .expect("open");
            cell.advance_to(reset.turn.now);
            cell
        };
        let mut cell = open();
        cell.commit(CellCommit {
            writes: vec![
                fw_put(source.clone(), FactVersion::ABSENT, law_values(0)),
                fw_put(law_key(1), FactVersion::ABSENT, law_values(1)),
                fw_put(law_key(2), FactVersion::ABSENT, law_values(2)),
            ],
            links: vec![lk(
                LinkKey::new(source.clone(), LAW_OWNER, stored),
                0,
                true,
                json!({}),
            )],
            ..CellCommit::empty()
        })
        .expect("seed subtype owner");
        assert_target_denials(&mut cell, &catalog, &reset, &policy);
        let access = Access {
            policy: policy.clone(),
            denied: None,
        };
        let ActionOutcome::Committed {
            receipt, record, ..
        } = commit_action(&mut cell, &catalog, &reset, &access).expect("set existing target by ID")
        else {
            panic!("first accepted call must commit")
        };
        assert!(
            matches!(receipt.linked.as_slice(), [write] if write.key == declared && write.version == FactVersion(2))
        );
        drop(cell);
        let mut cell = open();
        assert_eq!(
            commit_action(&mut cell, &catalog, &reset, &access).expect("retry"),
            ActionOutcome::Replayed { record }
        );
        assert_eq!(
            cell.read_link_targets(&source, LAW_OWNER, 1, 4096)
                .expect("owner after replay"),
            Some(vec![LinkReadTarget {
                key: declared.clone(),
                version: FactVersion(2)
            }])
        );
        let other = LinkKey::new(source.clone(), LAW_OWNER, law_key(1));
        let ActionOutcome::Committed { receipt, .. } =
            commit_action(&mut cell, &catalog, &call(&action, 1, "move"), &access)
                .expect("change owner")
        else {
            panic!("change must commit")
        };
        assert_eq!(receipt.linked.len(), 2);
        assert!(!cell.load_link(&declared).expect("previous owner").exists());
        assert_eq!(
            cell.read_link_targets(&source, LAW_OWNER, 1, 4096)
                .expect("new owner"),
            Some(vec![LinkReadTarget {
                key: other,
                version: FactVersion(1)
            }])
        );
        assert_missing_target_evidence(&path, &mut cell, &catalog, &action, &access);
    }
}
