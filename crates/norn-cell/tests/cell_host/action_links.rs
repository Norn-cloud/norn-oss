use std::collections::BTreeMap;

use norn_cell::{Model, StoreOptions, kernel_record_types_recording_claim_deltas};
use norn_ir::ActionRoot;
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, CellHost,
    DecisionTurn, FactVersion, LinkKey, LinkReadTarget, LogicalTime, TypeCatalog, World,
    commit_action,
};
use norn_testkit::cell_host::{LAW_OWNER, LAW_THING, law_alias, law_key, law_values};
use serde_json::json;

use super::{JsonHost, dec, fw_put, law_model, lk, sim_dir};

struct Access {
    policy: V2Policy,
    allow_target: bool,
}

impl ActionAuthorizer for Access {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(&self.policy)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if !self.allow_target && req.target == &law_alias(2) {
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
        "writes":[{"entityKind":LAW_THING,"change":"modified"}],
        "extensions":{"norn.v2/1.0.0":{"action":{
            "contract":{"actionId":"law.setOwner","actionVersion":"2","bindings":[
                {"mode":"pin","name":"row","objectType":LAW_THING}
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

#[test]
fn setting_a_subtype_owner_by_id_preserves_one_logical_edge() {
    let mut defs = kernel_record_types_recording_claim_deltas();
    defs.extend(law_model().object_types().cloned());
    let model = Model::from_definitions(&defs, &[]).expect("model");
    let catalog = TypeCatalog::new(model.object_types());
    let action = set_owner();
    let reset = call(&action, 2, "reset");
    let declared = LinkKey::new(law_key(0), LAW_OWNER, law_alias(2));
    let mut policy = V2Policy::default();
    policy.links.insert(
        (law_key(0).object_type, LAW_OWNER.into()),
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
            writes: (0..=2)
                .map(|id| fw_put(law_key(id), FactVersion::ABSENT, law_values(id)))
                .collect(),
            links: vec![lk(
                LinkKey::new(law_key(0), LAW_OWNER, stored),
                0,
                true,
                json!({}),
            )],
            ..CellCommit::empty()
        })
        .expect("seed subtype owner");
        let mut access = Access {
            policy: policy.clone(),
            allow_target: false,
        };
        let before = cell.owner().image().expect("before denial");
        assert!(matches!(
            commit_action(&mut cell, &catalog, &reset, &access),
            Err(ActionRefusal::TargetNotFound)
        ));
        assert_eq!(cell.owner().image().expect("after denial"), before);
        access.allow_target = true;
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
            cell.read_link_targets(&law_key(0), LAW_OWNER, 1, 4096)
                .expect("owner after replay"),
            Some(vec![LinkReadTarget {
                key: declared.clone(),
                version: FactVersion(2)
            }])
        );
        let other = LinkKey::new(law_key(0), LAW_OWNER, law_key(1));
        let ActionOutcome::Committed { receipt, .. } =
            commit_action(&mut cell, &catalog, &call(&action, 1, "move"), &access)
                .expect("change owner")
        else {
            panic!("change must commit")
        };
        assert_eq!(receipt.linked.len(), 2);
        assert!(!cell.load_link(&declared).expect("previous owner").exists());
        assert_eq!(
            cell.read_link_targets(&law_key(0), LAW_OWNER, 1, 4096)
                .expect("new owner"),
            Some(vec![LinkReadTarget {
                key: other,
                version: FactVersion(1)
            }])
        );
    }
}
