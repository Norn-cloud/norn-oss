use ed25519_dalek::SigningKey;
use norn_cell_wasm::{
    self as wasm, ActionMsg, Ctx, Definitions, Grant, LocalCell, Policies, Principal,
};
use norn_ir::RuntimeValue;
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactMutation, FactState,
    FactVersion, FactWrite, LinkKey, LinkState, Observed, Performed,
};
use serde_json::{Value, from_str, json};
use std::collections::{BTreeMap, BTreeSet};
#[path = "support/treasury.rs"]
mod treasury;
use treasury::{SCOPE, fixture, msg, seeded};
type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
#[test]
fn decision_actions_load_but_cannot_run_locally() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let actions = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?;
    let payload = &mut actions
        .iter_mut()
        .find(|def| def["binding"] == "beginCount")
        .ok_or("action")?["payload"];
    payload["decisionBasis"] = json!("companyMandate");
    payload["systemParams"] =
        json!({(norn_ir::v2::decision::DECISION_CAPABILITY): {"kind":"bool"}});
    let defs = Definitions::from_json(&bundle.to_string())?;
    assert!(defs.actions.contains_key("treasury.reconcile_count"));
    assert_eq!(
        defs.actions
            .get("treasury.begin_count")
            .ok_or("begin")?
            .def
            .unsupported_wasm_clause(),
        Some("decisionBasis")
    );
    Ok(())
}

#[test]
fn preflight_never_reuses_an_unreadable_or_deleted_replay_slot() -> Res {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = fixture(&signer);
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let cell = seeded()?;
    let consumed = cell.consumed_claims(&keys)?;
    let input = msg("reconcile_count", "t1");
    let grant = Grant {
        now_ms: 10,
        ttl_ms: 10,
        nonce: "replay".into(),
        key: &signer,
    };
    let token = policies.issue(&defs, &sup, &input, grant)?;
    let base = wasm::Snapshot::capture(&cell, sup, &keys, consumed, 10)?;
    let vacant = LocalCell::load(&definitions, &serde_json::to_string(&base)?)?;
    assert!(vacant.preflight(&input, Some(&token), 10).can_run);
    let mut twice = input.clone();
    for name in ["\u{e9}", "e\u{301}"] {
        twice.ids.insert(name.to_owned(), "s1".to_owned());
    }
    let refused = vacant.preflight(&twice, Some(&token), 10).refusal;
    assert_eq!(
        refused.ok_or("one name twice")?.code,
        "commit.v2.delta_unbound"
    );
    let mut occupied = base;
    let slot = treasury::saved(&mut occupied, &input)?;
    let row = occupied.rows.get(slot).ok_or("slot")?.clone();
    let values = row.values.clone().ok_or("record")?;
    let unmarked = row.markings.clone();
    let mut cases = vec![
        (
            1,
            Some(values.clone()),
            unmarked.clone(),
            "commit.v2.replayed",
        ),
        (
            1,
            Some(values.clone()),
            BTreeMap::new(),
            "commit.v2.replayed",
        ),
        (1, None, unmarked.clone(), "commit.v2.replay_mismatch"),
        (
            0,
            Some(values.clone()),
            unmarked.clone(),
            "commit.v2.replay_mismatch",
        ),
        (
            1,
            Some(BTreeMap::new()),
            BTreeMap::new(),
            "commit.v2.replay_mismatch",
        ),
    ];
    let optional = [
        "effectiveInput",
        "parameterPins",
        "actionArtifactId",
        "actionVersion",
        "ruleBinding",
        "effectKind",
        "trace",
        "principalInputs",
    ];
    for field in values.keys().map(String::as_str).chain(optional) {
        let mut kept = values.clone();
        kept.remove(field);
        let mut marked = unmarked.clone();
        marked.insert(
            field.to_owned(),
            BTreeSet::from(["treasury.blind_count".to_owned()]),
        );
        cases.push((1, Some(kept), marked, "v2.wasm.unpredictable"));
    }
    for (version, stored, markings, code) in cases {
        let mut snapshot = occupied.clone();
        *snapshot.rows.get_mut(slot).ok_or("slot")? = wasm::Row {
            version,
            values: stored,
            markings,
            ..row.clone()
        };
        let mut local = LocalCell::load(&definitions, &serde_json::to_string(&snapshot)?)?;
        let denied = local.preflight(&input, None, 10);
        assert_eq!(
            denied.refusal.ok_or("missing token")?.code,
            "authz.token_missing"
        );
        let answer = local.preflight(&input, Some(&token), 10);
        assert!(!answer.can_run && answer.optimistic_preview.is_none());
        assert_eq!(answer.refusal.as_ref().ok_or("occupied slot")?.code, code);
        for _ in 0..2 {
            let decided = local.decide(&input, Some(&token), 10);
            assert!(!decided.committable);
            assert_eq!(decided.preflight, answer);
        }
    }
    Ok(())
}

#[test]
fn a_call_saved_with_earlier_claims_is_recognised() -> Res {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = fixture(&signer);
    let mut bundle: Value = from_str(&definitions)?;
    let types = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?;
    for name in ["CashShift", "CashDrawer", "CashCount"] {
        let kind = types
            .iter_mut()
            .find(|def| def["binding"] == name)
            .ok_or(name)?;
        let parent = |prefix: &str| {
            let mut parent = kind.clone();
            parent["binding"] = json!(format!("{prefix}{name}"));
            parent["payload"]["name"] = json!(format!("treasury.{prefix}{name}"));
            parent["payload"]["invariants"] = json!([]);
            parent
        };
        let (root, mut middle) = (parent("Any"), parent("Some"));
        middle["payload"]["extends"] = json!(format!("treasury.Any{name}"));
        kind["payload"]["extends"] = json!(format!("treasury.Some{name}"));
        types.extend([root, middle]);
    }
    let definitions = bundle.to_string();
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let input = msg("reconcile_count", "t1");
    let grant = Grant {
        now_ms: 10,
        ttl_ms: 10,
        nonce: "replay".into(),
        key: &signer,
    };
    let token = policies.issue(&defs, &sup, &input, grant)?;
    let base = wasm::Snapshot::capture(&seeded()?, sup, &keys, BTreeSet::new(), 10)?;
    let vacant = LocalCell::load(&definitions, &serde_json::to_string(&base)?)?;
    let free = vacant.preflight(&input, Some(&token), 10);
    assert!(free.can_run, "{:?}", free.refusal);
    let (known, other) = ("commit.v2.replayed", "commit.v2.replay_mismatch");
    let kept = [
        (["Any", "Any", "Any"], "d1", false, known),
        (["", "", ""], "d1", false, known),
        (["Some", "Some", "Some"], "d1", false, other),
        (["Any", "", ""], "d1", false, other),
        (["", "Any", ""], "d1", false, other),
        (["", "", "Any"], "d1", false, other),
        (["", "", ""], "d1", true, other),
        (["", "", ""], "d2", false, other),
        (["Any", "Any", "Any"], "d2", false, other),
    ];
    norn_testkit::finite::check_oracle(kept, |(roots, id, consumed, code)| -> Res {
        let mut snapshot = base.clone();
        treasury::saved_with(&mut snapshot, &input, (roots, id, consumed))?;
        let local = LocalCell::load(&definitions, &serde_json::to_string(&snapshot)?)?;
        let told = local.preflight(&input, Some(&token), 10).refusal;
        assert_eq!(
            told.ok_or("refusal")?.code,
            code,
            "{roots:?} {id} {consumed}"
        );
        Ok(())
    })
}

struct NoClaims(wasm::SnapshotHost);

impl CellHost for NoClaims {
    type Event = ();
    type Command = ();
    type Input = ();
    type Error = wasm::ReadOnly;

    fn load(&self, key: &FactKey) -> Result<FactState, wasm::ReadOnly> {
        if key.key.starts_with("$claim/") {
            return Err(wasm::ReadOnly);
        }
        self.0.load(key)
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, wasm::ReadOnly> {
        self.0.fact_property_markings(key, version, properties)
    }

    fn supports_v2_commit(&self) -> bool {
        self.0.supports_v2_commit()
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, wasm::ReadOnly> {
        self.0.load_link(key)
    }

    fn commit(
        &mut self,
        commit: CellCommit<(), (), ()>,
    ) -> Result<CommitReceipt, CommitError<wasm::ReadOnly>> {
        self.0.commit(commit)
    }

    fn perform(&mut self) -> Result<Option<Performed<()>>, wasm::ReadOnly> {
        self.0.perform()
    }

    fn observe(&mut self) -> Result<Option<Observed<()>>, wasm::ReadOnly> {
        self.0.observe()
    }

    fn clock(&mut self) -> Result<Option<DueTimer<()>>, wasm::ReadOnly> {
        self.0.clock()
    }

    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), wasm::ReadOnly> {
        self.0.publish(receipt)
    }
}

#[test]
fn a_claim_that_cannot_be_read_stops_the_preview() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let snapshot = wasm::Snapshot::capture(&seeded()?, sup.clone(), &keys, BTreeSet::new(), 10)?;
    let (whole, broken) = (snapshot.host(), NoClaims(snapshot.host()));
    let hosts: [(
        &dyn CellHost<Event = (), Command = (), Input = (), Error = wasm::ReadOnly>,
        _,
    ); 2] = [(&whole, None), (&broken, Some("host.error"))];
    norn_testkit::finite::check_property(hosts, |(host, code)| {
        let ctx = Ctx {
            defs: &defs,
            host,
            principal: &sup,
            consumed: &snapshot.consumed,
            now_ms: 10,
            authz: &policies,
            withheld: &|_| false,
        };
        let decided = wasm::decide(&ctx, &msg("reconcile_count", "t1"));
        let refusal = decided.preflight.refusal.map(|refusal| refusal.code);
        assert_eq!(refusal.as_deref(), code);
        assert_eq!(decided.committable, code.is_none());
    });
    Ok(())
}

#[test]
fn a_field_without_markings_makes_a_captured_call_unpredictable() -> Res {
    let mut cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let mut saved = wasm::Snapshot::capture(&cell, sup.clone(), &[], BTreeSet::new(), 10)?;
    treasury::saved(&mut saved, &msg("reconcile_count", "t1"))?;
    let row = saved.rows.pop().ok_or("record")?;
    let key = FactKey::new(norn_kernel::ACTION_CALL_TYPE, row.key);
    let values = row.values.ok_or("values")?;
    let fields: Vec<Option<String>> = std::iter::once(None)
        .chain(values.keys().cloned().map(Some))
        .collect();
    let mut commit = CellCommit::empty();
    commit.writes.push(FactWrite {
        key: key.clone(),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put { values },
    });
    cell.commit(commit)?;
    let absent = wasm::Snapshot::capture(&cell, sup.clone(), &[], BTreeSet::new(), 10)?;
    norn_testkit::finite::check_oracle(fields, |unmarked| -> Res {
        let capture = |readable: bool| {
            wasm::Snapshot::capture_with(
                &cell,
                sup.clone(),
                std::slice::from_ref(&key),
                BTreeSet::new(),
                10,
                |_, _, properties| {
                    let named = properties.iter().copied().chain(["", "neverSaved"]);
                    let secret = || BTreeSet::from(["treasury.other".to_owned()]);
                    Ok(Some(
                        named
                            .filter(|name| Some(*name) != unmarked.as_deref())
                            .map(|name| {
                                let hidden = name.is_empty() && !readable;
                                (
                                    name.to_owned(),
                                    if hidden { secret() } else { BTreeSet::new() },
                                )
                            })
                            .collect(),
                    ))
                },
            )
        };
        let captured = capture(true)?;
        assert_eq!(captured.unpredictable, unmarked.is_some(), "{unmarked:?}");
        assert!(!serde_json::to_string(&captured)?.contains("neverSaved"));
        assert_eq!(capture(false)?, absent, "{unmarked:?}");
        Ok(())
    })
}

fn reconcile(change: impl FnOnce(&mut Value)) -> Res<(LocalCell, wasm::CapabilityToken)> {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = fixture(&signer);
    let mut bundle: Value = from_str(&definitions)?;
    let contract = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def.get("binding") == Some(&json!("reconcileCount")))
        .and_then(|def| def.pointer_mut("/payload/contract"))
        .ok_or("contract")?;
    change(contract);
    let definitions = bundle.to_string();
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let grant = Grant {
        now_ms: 10,
        ttl_ms: 10,
        nonce: "once".into(),
        key: &signer,
    };
    let token = policies.issue(&defs, &sup, &msg("reconcile_count", "t1"), grant)?;
    let snapshot = wasm::Snapshot::capture(&seeded()?, sup, &keys, BTreeSet::new(), 10)?;
    let local = LocalCell::load(&definitions, &serde_json::to_string(&snapshot)?)?;
    Ok((local, token))
}

#[test]
fn a_preflight_only_decision_yields_no_commit_and_keeps_the_token() -> Res {
    let input = msg("reconcile_count", "t1");
    for preflight_only in [true, false] {
        let (mut local, token) = reconcile(|contract| {
            contract["preflightOnly"] = json!(preflight_only);
        })?;
        for spent in [false, true] {
            let decided = local.decide(&input, Some(&token), 10);
            assert_eq!(decided.preflight.can_run, preflight_only || !spent);
            assert_eq!(decided.committable, !preflight_only && !spent);
        }
    }
    Ok(())
}

#[test]
fn the_signed_row_is_the_consumed_row_in_any_binding_order() -> Res {
    let (mut local, token) = reconcile(|contract| {
        if let Some(bindings) = contract["bindings"].as_array_mut() {
            bindings.reverse();
        }
    })?;
    assert_eq!(token.claims.object.as_ref().ok_or("object")?.key, "s1");
    let decided = local.decide(&msg("reconcile_count", "t1"), Some(&token), 10);
    assert!(decided.committable, "{:?}", decided.preflight.refusal);
    Ok(())
}

#[test]
fn a_scoped_action_is_refused_locally_by_name() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut defs = Definitions::from_json(&definitions)?;
    let own = |op: &str| json!({"resource": {"name": "drawer", "op": op, "value": {"principalAttribute": "drawer"}}});
    let fixed = json!({"resource": {"name": "drawer", "op": "eq", "value": "d1"}});
    let shift = "treasury.CashShift";
    for (action, resource_type, condition, scoped) in [
        ("treasury.reconcile_count", shift, Some(own("eq")), true),
        ("treasury.reconcile_count", shift, Some(fixed.clone()), true),
        ("treasury.reconcile_count", shift, Some(own("ne")), false),
        ("norn.read", shift, Some(own("in")), true),
        ("norn.read", shift, Some(fixed), true),
        ("norn.read", shift, None, false),
        ("norn.read", "finance.Session", Some(own("in")), true),
        ("norn.read", "finance.Undeclared", Some(own("in")), true),
    ] {
        let mut all_of = vec![json!({"role": {"anyOf": ["supervisor"]}})];
        all_of.extend(condition);
        let access = serde_json::from_value(json!([{
            "accessVersion": "0.1", "policyId": "treasury.cash_office", "rules": [{
                "ruleId": "own", "actions": [action], "resourceType": resource_type,
                "scope": {"dimensions": ["org"]}, "allOf": all_of
            }]
        }]))
        .map(|access: Vec<norn_ir::access::AccessIr>| {
            Policies::for_definitions(&defs, &access)
        })??;
        defs.authz.scoped = access.scoped(&defs);
        assert_eq!(
            defs.authz.scoped.contains("treasury.reconcile_count"),
            scoped,
            "{action} {resource_type}"
        );
        let cell = seeded()?;
        let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
        let ctx = Ctx {
            defs: &defs,
            host: &cell,
            principal: &sup,
            consumed: &BTreeSet::new(),
            now_ms: 10,
            authz: &access,
            withheld: &|_| false,
        };
        let decided = wasm::decide(&ctx, &msg("reconcile_count", "t1"));
        let named = format!("{:?}", decided.preflight.refusal).contains("scopedAccess");
        assert_eq!(named, scoped);
    }
    Ok(())
}

#[test]
fn saved_counts_defer_only_the_bound_action_to_the_server() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let payload = &mut bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def["binding"] == "beginCount")
        .ok_or("action")?["payload"];
    payload["decisionBasis"] = json!("beginCount");
    payload["countBinding"] = json!({
        "subject":"shift","actorField":"counted_by","authority":"auth",
        "issuerField":"issued_by","principalField":"principal","activeField":"status",
        "scopeField":"site","authorityScopeField":"site"
    });
    let defs = Definitions::from_json(&bundle.to_string())?;
    assert_eq!(
        defs.actions
            .get("treasury.begin_count")
            .ok_or("begin")?
            .def
            .unsupported_wasm_clause(),
        Some("countBinding")
    );
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let count = wasm::decide(&ctx, &msg("begin_count", "one"));
    assert!(!count.committable && count.preflight.optimistic_preview.is_none());
    assert_eq!(
        count.preflight.refusal.ok_or("local refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    let other = wasm::decide(&ctx, &msg("reconcile_count", "two"));
    assert!(other.preflight.can_run && other.committable);
    Ok(())
}

#[test]
fn named_writes_need_the_server_catalog_before_preview_or_commit() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let count = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def["binding"] == "CashCount")
        .ok_or("count")?;
    count["payload"]["properties"]["counted"]["named"] = json!("treasury.total");
    let defs = Definitions::from_json(&bundle.to_string())?;
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let request = msg("reconcile_count", "t1");
    let local = wasm::decide(&ctx, &request);
    assert!(
        !local.preflight.can_run
            && local.preflight.optimistic_preview.is_none()
            && !local.committable
    );
    assert_eq!(
        local.preflight.refusal.ok_or("local refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    let plain = serde_json::from_value(json!({"name":"treasury.CashCount","properties":[
        {"id":"counted","type":{"kind":"decimal","scale":2}}
    ]}))?;
    let unrelated = norn_kernel::TypeCatalog::new([&plain]);
    let mismatched = wasm::decide_with_catalog(&ctx, &request, Some(&unrelated));
    assert!(!mismatched.preflight.can_run && !mismatched.committable);
    let object = serde_json::from_value(json!({"name":"treasury.CashCount","properties":[
        {"id":"counted","type":{"kind":"ref","name":"treasury.total"}}
    ]}))?;
    for (max, ok) in [("990.00", true), ("989.99", false)] {
        let types = [serde_json::from_value(json!({"name":"treasury.total",
            "type":{"kind":"decimal","scale":2},"constraints":{"max":max}}))?];
        let catalog = norn_kernel::TypeCatalog::new([&object]).with_property_types(&types);
        let result = wasm::decide_with_catalog(&ctx, &request, Some(&catalog));
        assert_eq!(
            result.preflight.can_run, ok,
            "{max}: {:?}",
            result.preflight.refusal
        );
        assert_eq!(result.preflight.optimistic_preview.is_some(), ok);
        assert_eq!(result.committable, ok);
        if !ok {
            assert_eq!(
                result.preflight.refusal.ok_or("server refusal")?.code,
                "core.out_of_range"
            );
        }
    }
    Ok(())
}

#[test]
fn registry_targets_without_a_core_declaration_defer_to_the_live_contract() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let request = msg("reconcile_count", "registry");
    let shift = serde_json::from_value(json!({"name":"treasury.CashShift","properties":[
        {"id":"status","type":{"kind":"ref","name":"treasury.state"}}
    ]}))?;
    let incomplete = Definitions::from_json(&definitions)?;
    bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .retain(|def| def["binding"] != "CashShift");
    let defs = Definitions::from_json(&bundle.to_string())?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let local = wasm::decide(&ctx, &request);
    assert!(
        !local.preflight.can_run
            && local.preflight.optimistic_preview.is_none()
            && !local.committable
    );
    assert_eq!(
        local.preflight.refusal.ok_or("local refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    for (max, ok) in [(6, true), (5, false)] {
        let types = [serde_json::from_value(json!({"name":"treasury.state",
            "type":{"kind":"text"},"constraints":{"maxLength":max},"markings":["treasury.restricted"]}))?];
        let catalog = norn_kernel::TypeCatalog::new([&shift]).with_property_types(&types);
        let result = wasm::decide_with_catalog(&ctx, &request, Some(&catalog));
        assert_eq!(
            result.preflight.can_run, ok,
            "{max}: {:?}",
            result.preflight.refusal
        );
        assert_eq!(result.committable, ok);
        assert_eq!(result.preflight.optimistic_preview.is_some(), ok);
        if let Some(preview) = result.preflight.optimistic_preview {
            let state = preview
                .output
                .get("shift")
                .and_then(|values| values.get("status"));
            assert_eq!(state, Some(&RuntimeValue::Null));
        } else {
            assert_eq!(
                result.preflight.refusal.ok_or("server refusal")?.code,
                "core.out_of_range"
            );
        }
        let mismatched = wasm::decide_with_catalog(
            &Ctx {
                defs: &incomplete,
                ..ctx
            },
            &request,
            Some(&catalog),
        );
        assert!(!mismatched.preflight.can_run && !mismatched.committable);
    }
    Ok(())
}

#[test]
fn a_local_save_checks_the_limits_of_the_values_it_gives() -> Res {
    let (definitions, policies) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let authored = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?;
    authored.retain(|def| def["binding"] != "CashShift");
    let at = authored
        .iter()
        .position(|def| def["binding"] == "reconcileCount")
        .ok_or("action")?;
    let cell = seeded()?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let request = msg("reconcile_count", "limits");
    let text = json!({"kind":"text"});
    for shared in [false, true] {
        for (field, given, longest, ok) in [
            ("status", "closed", 6, true),
            ("status", "closed", 5, false),
            ("status", "counting", 8, true),
            ("status", "counting", 5, false),
            ("opened_on", "closed", 5, true),
        ] {
            let step = bundle
                .pointer_mut(&format!(
                    "/authoring/definitions/{at}/payload/writes/3/rule/program/body/lets/0"
                ))
                .ok_or("status")?;
            step["op"]["value"]["value"] = json!(given);
            step["ty"]["values"] = json!([given]);
            let defs = Definitions::from_json(&bundle.to_string())?;
            let ctx = Ctx {
                defs: &defs,
                host: &cell,
                principal: &sup,
                consumed: &BTreeSet::new(),
                now_ms: 10,
                authz: &policies,
                withheld: &|_| false,
            };
            let limit = json!({"maxLength":longest});
            let types = [serde_json::from_value(json!({"name":"treasury.limited",
                "type":text,"constraints":limit}))?];
            let property = if shared {
                json!({"id":field,"type":{"kind":"ref","name":"treasury.limited"}})
            } else {
                json!({"id":field,"type":text,"constraints":limit})
            };
            let shift = serde_json::from_value(
                json!({"name":"treasury.CashShift","properties":[property]}),
            )?;
            let catalog = norn_kernel::TypeCatalog::new([&shift]).with_property_types(&types);
            let result = wasm::decide_with_catalog(&ctx, &request, Some(&catalog));
            let case = format!("{shared} {field} {given} {longest} {:?}", result.preflight);
            assert_eq!(result.preflight.can_run, ok, "{case}");
            assert_eq!(result.preflight.optimistic_preview.is_some(), ok, "{case}");
            assert_eq!(result.committable, ok, "{case}");
            let refused = result.preflight.refusal.map(|refusal| refusal.code);
            let code = (!ok).then_some("core.out_of_range");
            assert_eq!(refused.as_deref(), code, "{case}");
        }
    }
    Ok(())
}

const DQ: &str = r#"{"objectType":"treasury.CashDrawer","select":["expected_balance"]}"#;
const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");
const KEYS: &str = r#"[["treasury.CashShift","s1"],["treasury.CashDrawer","d1"],["treasury.CashCount","c-t1"],["norn.ActionCall","treasury.reconcile_count/t1"],["treasury.CashCount","c-t2"],["norn.ActionCall","treasury.reconcile_count/t2"],["treasury.CashCount","c-t3"],["norn.ActionCall","treasury.reconcile_count/t3"]]"#;
const PRINCIPALS: &str = r#"[{"subject":"sam","kind":"user","roles":["supervisor"],"clearance":["treasury.blind_count"]},{"subject":"ivy","kind":"user","roles":[],"clearance":["treasury.blind_count"]},{"subject":"cal","kind":"user","roles":["cashier"],"clearance":[]},{"subject":"sam","kind":"agent","roles":["supervisor"],"clearance":["treasury.blind_count"]}]"#;
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end local preflight vs server parity test"
)]
fn a_snapshot_decides_like_the_store_it_was_taken_from() -> Res {
    fn rcode(pf: &wasm::Preflight) -> Option<&str> {
        pf.refusal.as_ref().map(|r| r.code.as_str())
    }
    let (key, cell) = (SigningKey::from_bytes(&[7; 32]), seeded()?);
    let (definitions, policies) = fixture(&key);
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ivy, cal, agent]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let ks: Vec<_> = raw.into_iter().map(|(t, k)| FactKey::new(t, k)).collect();
    let mut cases = Vec::new();
    let pin =
        wasm::Snapshot::capture(&cell, sup.clone(), &ks, BTreeSet::new(), 10)?.pinned(SCOPE, 3);
    let mut loc = LocalCell::load(&definitions, &serde_json::to_string(&pin)?)?;
    let mut head = 3;
    let check_oracle =
        |head: &mut i32, s: &str, b: i32, v: i32| match (s != SCOPE, b != *head, v <= *head) {
            (true, _, _) => Some("delta.scope_mismatch"),
            (_, true, _) => Some("delta.out_of_order"),
            (_, _, true) => Some("delta.not_advancing"),
            _ => {
                *head = v;
                None
            }
        };
    for s in ["other/dev", SCOPE] {
        for b in 1..=6 {
            for v in 1..=7 {
                let d = json!({"scopeKey": s, "baseVersion": b, "version": v}).to_string();
                let err = loc.apply(&d).err();
                let got = err.as_ref().and_then(|e| e.0.split(':').next());
                assert_eq!(got, check_oracle(&mut head, s, b, v));
                let q: Value = from_str(&loc.query_json(DQ)?)?;
                assert_eq!(q.get("version"), Some(&json!(head)));
            }
        }
    }
    let issue = |w: &Principal, m: &ActionMsg| {
        let g = Grant {
            now_ms: 10,
            ttl_ms: 10,
            nonce: "n10".into(),
            key: &key,
        };
        policies.issue(&defs, w, m, g)
    };
    let mut run_snapshot = |held: &wasm::Snapshot,
                            m: &ActionMsg,
                            tok: Option<wasm::CapabilityToken>,
                            t|
     -> Res<_> {
        let snap = serde_json::to_string(held)?;
        let pf = LocalCell::load(&definitions, &snap)?.preflight(m, tok.as_ref(), t);
        let name = format!("{}:{}", held.principal.subject, rcode(&pf).unwrap_or("ok"));
        cases.push(json!({"name": name, "snapshot": snap, "msg": m, "token": tok, "nowMs": t, "preflight": pf}));
        Ok(pf)
    };
    let capture = |w: &Principal| -> Res<_> {
        let seen = cell.consumed_claims(&ks)?;
        Ok(wasm::Snapshot::capture(&cell, w.clone(), &ks, seen, 10)?)
    };
    let mut assert_differential = |w: &Principal, m: &ActionMsg| -> Res<_> {
        let pf = run_snapshot(&capture(w)?, m, Some(issue(w, m)?), 10)?;
        let consumed = cell.consumed_claims(&ks)?;
        let ctx = Ctx {
            defs: &defs,
            host: &cell,
            principal: w,
            consumed: &consumed,
            now_ms: 10,
            authz: &policies,
            withheld: &|_| false,
        };
        let srv_reference = wasm::decide(&ctx, m);
        assert_eq!(pf, srv_reference.preflight);
        Ok(srv_reference)
    };
    let cleared_cashier = Principal {
        clearance: sup.clearance.clone(),
        ..cal.clone()
    };
    let refusals = [
        (&cleared_cashier, "reconcile_count", "ifc.uncleared"),
        (&ivy, "reconcile_count", "authz.denied"),
        (&cal, "reconcile_count", "ifc.uncleared"),
        (&sup, "begin_count", "treasury.shift_not_open"),
    ];
    norn_testkit::finite::check_oracle(refusals, |(w, a, want)| -> Res {
        let pf = assert_differential(w, &msg(a, "t1"))?.preflight;
        assert!(!pf.can_run && rcode(&pf) == Some(want));
        Ok(())
    })?;
    let ok = assert_differential(&sup, &msg("reconcile_count", "t1"))?;
    assert!(ok.preflight.can_run, "{:?}", ok.preflight.refusal);
    let preview = ok.preflight.optimistic_preview.ok_or("preview")?;
    let count = preview.output.get("count").ok_or("count")?;
    for (field, value) in [("variance", "-10.00"), ("band", "minor")] {
        assert_eq!(count.get(field), Some(&RuntimeValue::String(value.into())));
    }
    let mut spent = wasm::Snapshot::capture(&cell, sup.clone(), &ks, BTreeSet::new(), 10)?;
    treasury::saved(&mut spent, &msg("reconcile_count", "t1"))?;
    for (turn, code) in [
        ("t1", "commit.v2.replayed"),
        ("t2", "claims.already_consumed"),
    ] {
        let m = msg("reconcile_count", turn);
        let pf = run_snapshot(&spent, &m, Some(issue(&sup, &m)?), 10)?;
        assert_eq!(rcode(&pf), Some(code));
    }
    let m3 = msg("reconcile_count", "t3");
    let g = issue(&sup, &m3)?;
    let mut bad = g.clone();
    bad.signature = g.signature.chars().rev().collect();
    for (w, tok, at, code) in [
        (&sup, None, 15, "authz.token_missing"),
        (&sup, Some(bad), 15, "authz.token_invalid"),
        (&agent, Some(g.clone()), 15, "authz.token_mismatch"),
        (&sup, Some(g), 20, "authz.token_expired"),
    ] {
        let r = run_snapshot(&capture(w)?, &m3, tok, at)?;
        let ok = r
            .refusal
            .as_ref()
            .is_some_and(|x| x.code == code && x.explanation == wasm::REFRESH && x.retryable);
        assert!(!r.can_run && ok);
    }
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir)?;
        let out = json!({"definitions": definitions, "cases": cases}).to_string();
        std::fs::write(dir.join("cases.json"), out)?;
        let conformance = wasm::conformance_json(MANIFEST)?;
        std::fs::write(dir.join("conformance.json"), conformance)?;
    }
    Ok(())
}

fn sign_capability(key: &SigningKey, claims: wasm::Capability) -> Res<wasm::CapabilityToken> {
    use ed25519_dalek::Signer as _;
    let bytes = claims.signing_bytes().ok_or("canonical capability")?;
    let signature = wasm::hex(&key.sign(&bytes).to_bytes());
    Ok(wasm::CapabilityToken { claims, signature })
}

#[test]
fn unsigned_principal_clearance_cannot_escalate_past_signed_capability() -> Res {
    let key = SigningKey::from_bytes(&[9; 32]);
    let (definitions, policies) = fixture(&key);
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let ks: Vec<_> = raw.into_iter().map(|(t, k)| FactKey::new(t, k)).collect();
    let cell = seeded()?;
    let consumed = cell.consumed_claims(&ks)?;
    let snap = wasm::Snapshot::capture(&cell, sup.clone(), &ks, consumed, 10)?;
    let snap_json = serde_json::to_string(&snap)?;
    let req = msg("reconcile_count", "forged");
    let uncleared_sup = Principal {
        clearance: Vec::new(),
        ..sup.clone()
    };
    let narrow_token = policies.issue(
        &defs,
        &uncleared_sup,
        &req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "narrow-1".into(),
            key: &key,
        },
    )?;
    assert_eq!(
        narrow_token.claims.clearance,
        Vec::<norn_ir::MarkingId>::new()
    );
    let local = LocalCell::load(&definitions, &snap_json)?;
    let preflight = local.preflight(&req, Some(&narrow_token), 10);
    assert!(preflight.can_run);
    assert!(
        preflight
            .masked_fields
            .iter()
            .any(|field| field.marking.as_str() == "treasury.blind_count")
    );
    let narrow_preview = preflight.optimistic_preview.ok_or("narrow preview")?;
    assert_eq!(
        narrow_preview
            .output
            .get("count")
            .and_then(|row| row.get("variance")),
        Some(&RuntimeValue::Null)
    );
    let mut tampered = narrow_token.clone();
    tampered.claims.clearance = sup.clearance.clone();
    let tampered_pf = local.preflight(&req, Some(&tampered), 10);
    assert!(!tampered_pf.can_run);
    assert_eq!(
        tampered_pf.refusal.ok_or("tampered refusal")?.code,
        "authz.token_invalid"
    );
    let legacy_json = serde_json::to_string(&narrow_token)?;
    assert!(!legacy_json.contains("\"clearance\""));
    let decoded_legacy: wasm::CapabilityToken = from_str(&legacy_json)?;
    assert_eq!(
        decoded_legacy.claims.clearance,
        Vec::<norn_ir::MarkingId>::new()
    );
    let full_token = policies.issue(
        &defs,
        &sup,
        &req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "full-1".into(),
            key: &key,
        },
    )?;
    let full_pf = local.preflight(&req, Some(&full_token), 10);
    assert!(full_pf.can_run && full_pf.masked_fields.is_empty());
    assert_ne!(
        full_pf
            .optimistic_preview
            .ok_or("full preview")?
            .output
            .get("count")
            .and_then(|row| row.get("variance")),
        Some(&RuntimeValue::Null)
    );
    assert_clearance_query_bounds(&local, &narrow_token, &full_token)
}

fn assert_clearance_query_bounds(
    local: &LocalCell,
    narrow_token: &wasm::CapabilityToken,
    full_token: &wasm::CapabilityToken,
) -> Res {
    let query: wasm::Query = from_str(DQ)?;
    for res in [
        local.query(&query),
        local.query_with_token(&query, Some(narrow_token), 10),
    ] {
        assert!(
            res.rows
                .iter()
                .all(|row| !row.values.contains_key("expected_balance"))
        );
    }
    let cleared_query = local.query_with_token(&query, Some(full_token), 10);
    assert!(
        cleared_query
            .rows
            .iter()
            .any(|row| row.values.contains_key("expected_balance"))
    );
    Ok(())
}

#[test]
fn link_hops_and_unbound_slice_links_fail_closed() -> Res {
    let key = SigningKey::from_bytes(&[11; 32]);
    let (definitions, policies) = fixture(&key);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let cell = seeded()?;

    let mut hop_bundle: Value = from_str(&definitions)?;
    let hop_action = hop_bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def["binding"] == "beginCount")
        .ok_or("beginCount")?;
    hop_action["payload"]["preconditions"][0]["rule"]["program"]["body"]["lets"][0]["op"]["path"]
        ["hops"] = json!(["drawer"]);
    let hop_defs = Definitions::from_json(&hop_bundle.to_string())?;
    let hop_ctx = Ctx {
        defs: &hop_defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let hop_decided = wasm::decide(&hop_ctx, &msg("begin_count", "hop-1"));
    assert!(!hop_decided.preflight.can_run && !hop_decided.committable);
    assert_eq!(
        hop_decided.preflight.refusal.ok_or("hop refusal")?.code,
        "v2.wasm.unsupported_clause"
    );

    let mut slice_bundle: Value = from_str(&definitions)?;
    let slice_action = slice_bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .iter_mut()
        .find(|def| def["binding"] == "beginCount")
        .ok_or("beginCount")?;
    slice_action["payload"]["slice"]
        .as_array_mut()
        .ok_or("slice")?
        .push(json!({
            "name": "linked_drawer",
            "objectType": "treasury.CashDrawer",
            "key": { "link": { "from": "shift", "link": "drawer" } }
        }));
    let slice_defs = Definitions::from_json(&slice_bundle.to_string())?;
    let slice_ctx = Ctx {
        defs: &slice_defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let slice_decided = wasm::decide(&slice_ctx, &msg("begin_count", "slice-1"));
    assert!(!slice_decided.preflight.can_run && !slice_decided.committable);
    assert_eq!(
        slice_decided.preflight.refusal.ok_or("slice refusal")?.code,
        "v2.wasm.unsupported_clause"
    );
    Ok(())
}

#[test]
fn unsupported_and_violated_write_laws_fail_closed() -> Res {
    let key = SigningKey::from_bytes(&[12; 32]);
    let (definitions, policies) = fixture(&key);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let cell = seeded()?;

    let mut unsupported_law_bundle: Value = from_str(&definitions)?;
    unsupported_law_bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .push(json!({
            "kind": "noOverlap",
            "binding": "shiftOverlap",
            "payload": { "objectType": "treasury.CashShift" }
        }));
    let unsupported_law_defs = Definitions::from_json(&unsupported_law_bundle.to_string())?;
    let unsupported_law_ctx = Ctx {
        defs: &unsupported_law_defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let law_blocked = wasm::decide(&unsupported_law_ctx, &msg("reconcile_count", "law-block"));
    assert!(!law_blocked.preflight.can_run && !law_blocked.committable);
    assert_eq!(
        law_blocked.preflight.refusal.ok_or("law refusal")?.code,
        "v2.wasm.unsupported_clause"
    );

    let mut violated_law_bundle: Value = from_str(&definitions)?;
    violated_law_bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?
        .push(json!({
            "kind": "law",
            "binding": "forbidClose",
            "payload": {
                "ruleId": "treasury.forbid_close",
                "ruleVersion": "3",
                "params": {},
                "output": { "kind": "bool" },
                "slice": [{
                    "name": "shift",
                    "objectType": "treasury.CashShift",
                    "key": "triggerObject"
                }],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [
                            {
                                "id": 0,
                                "ty": { "kind": "enum", "values": ["open", "counting", "closed"] },
                                "op": { "kind": "read", "path": { "alias": "shift", "property": "status" } }
                            },
                            {
                                "id": 1,
                                "ty": { "kind": "enum", "values": ["closed"] },
                                "op": { "kind": "const", "value": { "kind": "enum", "value": "closed" } }
                            },
                            {
                                "id": 2,
                                "ty": { "kind": "bool" },
                                "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 }
                            }
                        ],
                        "result": 2
                    }
                }
            }
        }));
    let violated_law_defs = Definitions::from_json(&violated_law_bundle.to_string())?;
    let violated_law_ctx = Ctx {
        defs: &violated_law_defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let violated = wasm::decide(&violated_law_ctx, &msg("reconcile_count", "law-violated"));
    assert!(!violated.preflight.can_run && !violated.committable);
    assert_eq!(
        violated.preflight.refusal.ok_or("violated refusal")?.code,
        "law.violated"
    );

    let body = violated_law_bundle["authoring"]["definitions"]
        .as_array_mut()
        .and_then(|definitions| definitions.last_mut())
        .and_then(|law| law.pointer_mut("/payload/program/body/lets"))
        .ok_or("law body")?;
    let text = json!({ "kind": "text", "maxBytes": 40 });
    body[0]["ty"] = text.clone();
    body[0]["op"]["path"]["property"] = json!("drawer");
    body[1]["ty"] = text;
    body[1]["op"]["value"] = json!({ "kind": "text", "value": "d1" });
    let untouched_law_defs = Definitions::from_json(&violated_law_bundle.to_string())?;
    let untouched = wasm::decide(
        &Ctx {
            defs: &untouched_law_defs,
            ..violated_law_ctx
        },
        &msg("reconcile_count", "law-untouched"),
    );
    assert!(
        untouched.preflight.can_run,
        "{:?}",
        untouched.preflight.refusal
    );
    Ok(())
}

#[test]
fn a_write_law_on_whether_a_field_is_set_runs_when_an_action_clears_it() -> Res {
    let key = SigningKey::from_bytes(&[14; 32]);
    let (definitions, policies) = fixture(&key);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let cell = seeded()?;
    let date = json!({ "kind": "date" });
    let optional = json!({ "kind": "option", "inner": date });
    for (written, ty, refusal) in [
        (json!({ "kind": "none" }), &optional, Some("law.violated")),
        (
            json!({ "kind": "date", "value": "2026-12-10" }),
            &date,
            None,
        ),
    ] {
        let mut bundle: Value = from_str(&definitions)?;
        let authored = bundle["authoring"]["definitions"]
            .as_array_mut()
            .ok_or("definitions")?;
        for definition in authored.iter_mut() {
            if definition["binding"] == "CashShift" {
                definition["payload"]["properties"]["opened_on"]["type"] = optional.clone();
            }
            if definition["binding"] == "reconcileCount" {
                let writes = definition["payload"]["writes"]
                    .as_array_mut()
                    .ok_or("writes")?;
                let mut write = writes
                    .iter()
                    .find(|write| write["property"] == "status")
                    .cloned()
                    .ok_or("status write")?;
                write["property"] = json!("opened_on");
                write["rule"]["ruleId"] = json!("treasury.reconcile_count.write.shift.opened_on");
                write["rule"]["output"] = ty.clone();
                write["rule"]["program"]["body"]["lets"] = json!([
                    { "id": 0, "ty": ty, "op": { "kind": "const", "value": written } }
                ]);
                writes.push(write);
            }
        }
        authored.push(json!({
            "kind": "law",
            "binding": "keepsItsDay",
            "payload": {
                "ruleId": "treasury.keeps_its_day",
                "ruleVersion": "3",
                "params": {},
                "output": { "kind": "bool" },
                "slice": [{
                    "name": "shift",
                    "objectType": "treasury.CashShift",
                    "key": "triggerObject"
                }],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [{
                            "id": 0,
                            "ty": { "kind": "bool" },
                            "op": {
                                "kind": "exists",
                                "path": { "alias": "shift", "property": "opened_on" }
                            }
                        }],
                        "result": 0
                    }
                }
            }
        }));
        let defs = Definitions::from_json(&bundle.to_string())?;
        let ctx = Ctx {
            defs: &defs,
            host: &cell,
            principal: &sup,
            consumed: &BTreeSet::new(),
            now_ms: 10,
            authz: &policies,
            withheld: &|_| false,
        };
        let decided = wasm::decide(&ctx, &msg("reconcile_count", "keeps-its-day"));
        let code = decided.preflight.refusal.map(|refusal| refusal.code);
        assert_eq!(code.as_deref(), refusal);
        assert_eq!(decided.preflight.can_run, refusal.is_none());
    }
    Ok(())
}

fn pii_drawer_row() -> wasm::Row {
    wasm::Row {
        object_type: norn_ir::ObjectTypeName("treasury.CashDrawer".into()),
        key: "d-pii".into(),
        version: 1,
        values: Some(BTreeMap::from([
            (
                "email".into(),
                RuntimeValue::String("a@example.test".into()),
            ),
            ("parent".into(), RuntimeValue::String("root".into())),
            ("high".into(), RuntimeValue::String("secret".into())),
            ("unknown".into(), RuntimeValue::String("ghost".into())),
            ("currency".into(), RuntimeValue::String("USD".into())),
        ])),
        markings: BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("email".into(), BTreeSet::from(["pii.email".into()])),
            ("parent".into(), BTreeSet::from(["pii".into()])),
            ("high".into(), BTreeSet::from(["pii.high".into()])),
            ("unknown".into(), BTreeSet::from(["ghost.secret".into()])),
            ("currency".into(), BTreeSet::new()),
        ]),
    }
}

#[test]
fn dotted_hierarchy_query_ifc_and_unknown_markings_fail_closed() -> Res {
    let key = SigningKey::from_bytes(&[13; 32]);
    let (definitions, policies) = fixture(&key);
    let mut bundle: Value = from_str(&definitions)?;
    let markings = bundle["markings"].as_array_mut().ok_or("markings")?;
    for (id, severity) in [
        ("pii", "low"),
        ("pi", "low"),
        ("pii.email", "low"),
        ("pii.phone", "low"),
        ("pii.high", "high"),
    ] {
        markings.push(json!({
            "id": id,
            "label": id,
            "severity": severity,
            "category": "privacy",
            "mask": { "kind": "redacted" }
        }));
    }
    let defs_json = bundle.to_string();
    let defs = Definitions::from_json(&defs_json)?;
    let row = pii_drawer_row();
    let query: wasm::Query = serde_json::from_value(json!({
        "objectType": "treasury.CashDrawer",
        "keys": ["d-pii"]
    }))?;
    let action_msg = msg("begin_count", "q1");

    let run_query =
        |principal_clearance: &[&str], token_clearance: &[&str]| -> Res<BTreeSet<String>> {
            let principal = Principal {
                subject: "sam".into(),
                kind: "user".into(),
                roles: vec!["supervisor".into()],
                clearance: principal_clearance
                    .iter()
                    .map(|id| norn_ir::MarkingId((*id).to_owned()))
                    .collect(),
            };
            let token_principal = Principal {
                clearance: token_clearance
                    .iter()
                    .map(|id| norn_ir::MarkingId((*id).to_owned()))
                    .collect(),
                ..principal.clone()
            };
            let token = policies.issue(
                &defs,
                &token_principal,
                &action_msg,
                Grant {
                    now_ms: 10,
                    ttl_ms: 20,
                    nonce: "q-nonce".into(),
                    key: &key,
                },
            )?;
            let snapshot = wasm::Snapshot {
                principal,
                rows: vec![row.clone()],
                consumed: BTreeSet::new(),
                now_ms: 10,
                scope_key: SCOPE.into(),
                version: 1,
                unpredictable: false,
            };
            let local = LocalCell::load(&defs_json, &serde_json::to_string(&snapshot)?)?;
            let answer = local.query_with_token(&query, Some(&token), 10);
            Ok(answer.rows.first().map_or_else(BTreeSet::new, |found| {
                found.values.keys().cloned().collect()
            }))
        };

    let pii_fields = run_query(&["pii"], &["pii"])?;
    assert!(pii_fields.contains("email"));
    assert!(pii_fields.contains("parent"));
    assert!(pii_fields.contains("currency"));
    assert!(!pii_fields.contains("high"));
    assert!(!pii_fields.contains("unknown"));

    let child_only = run_query(&["pii.email"], &["pii.email"])?;
    assert!(child_only.contains("email"));
    assert!(!child_only.contains("parent"));

    let sibling = run_query(&["pii.phone"], &["pii.phone"])?;
    assert!(!sibling.contains("email"));

    let non_segment_prefix = run_query(&["pi"], &["pi"])?;
    assert!(!non_segment_prefix.contains("email"));

    let unknown_forged = run_query(&["ghost.secret"], &["pii"])?;
    assert!(!unknown_forged.contains("unknown"));
    assert!(!unknown_forged.contains("email"));
    Ok(())
}

#[test]
fn capability_nonce_replay_is_rejected_while_idempotent_preflight_works() -> Res {
    let key = SigningKey::from_bytes(&[17; 32]);
    let (definitions, policies) = fixture(&key);
    let defs = Definitions::from_json(&definitions)?;
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let ks: Vec<_> = raw.into_iter().map(|(t, k)| FactKey::new(t, k)).collect();
    let cell = seeded()?;
    let consumed = cell.consumed_claims(&ks)?;
    let snap = wasm::Snapshot::capture(&cell, sup.clone(), &ks, consumed, 10)?;
    let snap_json = serde_json::to_string(&snap)?;
    let m1 = msg("reconcile_count", "t1");
    let m2 = msg("reconcile_count", "t2");
    let token = policies.issue(
        &defs,
        &sup,
        &m1,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "single-use-1".into(),
            key: &key,
        },
    )?;

    let mut local = LocalCell::load(&definitions, &snap_json)?;
    let mut forged = token.clone();
    forged.signature = token.signature.chars().rev().collect();
    let bad_pf = local.preflight(&m1, Some(&forged), 10);
    assert_eq!(bad_pf.refusal.ok_or("bad sig")?.code, "authz.token_invalid");

    let first_pf = local.preflight(&m1, Some(&token), 10);
    assert!(first_pf.can_run);
    let second_pf = local.preflight(&m1, Some(&token), 10);
    assert!(second_pf.can_run);

    let cross_turn = local.preflight(&m2, Some(&token), 10);
    assert!(!cross_turn.can_run);
    assert_eq!(
        cross_turn.refusal.ok_or("cross turn replay")?.code,
        "authz.token_replayed"
    );

    let committed = local.decide(&m1, Some(&token), 10);
    assert!(committed.preflight.can_run && committed.committable);

    let replayed_decide = local.decide(&m1, Some(&token), 10);
    assert!(!replayed_decide.preflight.can_run && !replayed_decide.committable);
    assert_eq!(
        replayed_decide
            .preflight
            .refusal
            .ok_or("replayed decide")?
            .code,
        "authz.token_replayed"
    );

    let replayed_pf = local.preflight(&m1, Some(&token), 10);
    assert!(!replayed_pf.can_run);
    assert_eq!(
        replayed_pf.refusal.ok_or("replayed pf")?.code,
        "authz.token_replayed"
    );

    let branch = local.fork(wasm::Overlay::default());
    let branch_pf = branch.preflight(&m1, Some(&token), 10);
    assert!(!branch_pf.can_run);
    assert_eq!(
        branch_pf.refusal.ok_or("forked replay")?.code,
        "authz.token_replayed"
    );

    let mut empty_nonce_claims = token.claims;
    empty_nonce_claims.nonce = "   ".into();
    let empty_nonce = sign_capability(&key, empty_nonce_claims)?;
    let fresh = LocalCell::load(&definitions, &snap_json)?;
    let empty_pf = fresh.preflight(&m1, Some(&empty_nonce), 10);
    assert!(!empty_pf.can_run);
    assert_eq!(
        empty_pf.refusal.ok_or("empty nonce")?.code,
        "authz.token_invalid"
    );
    Ok(())
}

#[test]
fn a_partial_snapshot_is_never_used_to_predict() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[17; 32]));
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let mut partial = wasm::Snapshot::capture(&seeded()?, sup, &[], BTreeSet::new(), 10)?;
    partial.unpredictable = true;
    let mut local = LocalCell::load(&definitions, &serde_json::to_string(&partial)?)?
        .fork(wasm::Overlay::default());
    let turn = msg("reconcile_count", "t1");
    for found in [
        local.preflight(&turn, None, 10),
        local.decide(&turn, None, 10).preflight,
    ] {
        assert!(!found.can_run && found.optimistic_preview.is_none());
        assert_eq!(
            found.refusal.ok_or("refusal")?.code,
            "v2.wasm.unpredictable"
        );
    }
    Ok(())
}

#[test]
fn repeated_refusal_definitions_must_agree() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let mut bundle: Value = from_str(&definitions)?;
    let duplicate = bundle
        .pointer("/authoring/definitions")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| item["kind"] == "refusal"))
        .ok_or("missing refusal")?
        .clone();
    bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("missing definitions")?
        .push(duplicate);
    Definitions::from_json(&bundle.to_string())?;
    let payload = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .and_then(|items| items.last_mut())
        .and_then(|item| item.get_mut("payload"))
        .and_then(Value::as_object_mut)
        .ok_or("missing duplicate")?;
    payload.insert("message".into(), json!("Conflicting declaration."));
    assert!(Definitions::from_json(&bundle.to_string()).is_err());
    Ok(())
}

fn patch_refusal(
    definitions: &str,
    code: &str,
    category: Option<&str>,
    message: Option<Value>,
) -> Res<String> {
    let mut bundle: Value = from_str(definitions)?;
    let def = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("definitions")?
        .iter_mut()
        .find(|entry| {
            entry.get("kind").and_then(Value::as_str) == Some("refusal")
                && entry.pointer("/payload/code").and_then(Value::as_str) == Some(code)
        })
        .ok_or("refusal")?;
    let payload = def
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or("payload")?;
    if let Some(cat) = category {
        payload.insert("category".into(), json!(cat));
    }
    if let Some(copy) = message {
        payload.insert("message".into(), copy);
    }
    Ok(bundle.to_string())
}

#[test]
fn wasm_refusal_message_propagates_plain_copy_protects_visibility_and_fails_closed() -> Res {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = fixture(&signer);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let cell = seeded()?;
    let consumed = cell.consumed_claims(&keys)?;
    let snapshot = serde_json::to_string(&wasm::Snapshot::capture(
        &cell,
        sup.clone(),
        &keys,
        consumed,
        10,
    )?)?;
    let patch_defs = |code, category, message| patch_refusal(&definitions, code, category, message);
    let copy = "Cash variance exceeds the allowed threshold.";
    let authored_json = patch_defs("treasury.variance_out_of_band", None, Some(json!(copy)))?;
    let authored_defs = Definitions::from_json(&authored_json)?;
    let mut bad_count = msg("reconcile_count", "t-copy");
    bad_count
        .input
        .insert("counted".into(), RuntimeValue::String("900.00".into()));
    let grant = Grant {
        now_ms: 10,
        ttl_ms: 10,
        nonce: "copy".into(),
        key: &signer,
    };
    let token = policies.issue(&authored_defs, &sup, &bad_count, grant)?;
    let pf = LocalCell::load(&authored_json, &snapshot)?.preflight(&bad_count, Some(&token), 10);
    let refusal = pf.refusal.ok_or("expected refusal")?;
    assert!(!pf.can_run);
    assert_eq!(refusal.code, "treasury.variance_out_of_band");
    assert_eq!(refusal.message, copy);
    assert_eq!(
        refusal
            .reason
            .as_ref()
            .and_then(|reason| reason.values.get("band")),
        Some(&RuntimeValue::String("major".into()))
    );
    let explained: wasm::Explanation =
        from_str(&wasm::explain_json(&serde_json::to_string(&refusal)?)?)?;
    assert_eq!(explained.summary, copy);

    let hidden_json = patch_defs(
        "treasury.variance_out_of_band",
        Some("visibility"),
        Some(json!("Hidden text must not appear.")),
    )?;
    let hidden_defs = Definitions::from_json(&hidden_json)?;
    let hidden_token = policies.issue(
        &hidden_defs,
        &sup,
        &bad_count,
        Grant {
            now_ms: 10,
            ttl_ms: 10,
            nonce: "hidden".into(),
            key: &signer,
        },
    )?;
    let hidden_pf =
        LocalCell::load(&hidden_json, &snapshot)?.preflight(&bad_count, Some(&hidden_token), 10);
    let hidden = hidden_pf.refusal.ok_or("expected hidden refusal")?;
    assert_eq!(hidden.message, norn_kernel::NOT_FOUND_MESSAGE);
    assert!(hidden.reason.is_none());

    for bad in [
        json!(null),
        json!(123),
        json!(""),
        json!(" padded "),
        json!("line1\nline2"),
        json!("bad {band}"),
        json!("x".repeat(norn_ir::v2::refusal::MAX_REFUSAL_MESSAGE_BYTES.saturating_add(1))),
    ] {
        let invalid_json = patch_defs("treasury.variance_out_of_band", None, Some(bad.clone()))?;
        assert!(
            Definitions::from_json(&invalid_json).is_err(),
            "expected Definitions::from_json to fail closed for {bad:?}"
        );
    }
    Ok(())
}

#[test]
fn wasm_non_blank_text_enforced_locally_and_with_catalog() -> Res {
    let key = SigningKey::from_bytes(&[15; 32]);
    let (definitions, policies) = fixture(&key);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let cell = seeded()?;
    let mut bundle: Value = from_str(&definitions)?;
    let text_ty = json!({ "kind": "text", "maxBytes": 32 });
    let authored = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?;
    for definition in authored.iter_mut() {
        if definition["binding"] == "CashShift" {
            definition["payload"]["properties"]["note"] = json!({
                "type": text_ty,
                "nonBlank": true
            });
        }
        if definition["binding"] == "reconcileCount" {
            definition["payload"]["inputSchema"]["note"] = text_ty.clone();
            let writes = definition["payload"]["writes"]
                .as_array_mut()
                .ok_or("writes")?;
            let mut write = writes
                .iter()
                .find(|write| write["property"] == "status")
                .cloned()
                .ok_or("status write")?;
            write["property"] = json!("note");
            write["rule"]["ruleId"] = json!("treasury.reconcile_count.write.shift.note");
            write["rule"]["params"] = json!({ "note": text_ty });
            write["rule"]["output"] = text_ty.clone();
            write["rule"]["program"]["params"] = json!([{ "name": "note", "ty": text_ty }]);
            write["rule"]["program"]["body"]["lets"] = json!([
                { "id": 0, "ty": text_ty, "op": { "kind": "param", "param": 0 } }
            ]);
            writes.push(write);
        }
    }
    let defs = Definitions::from_json(&bundle.to_string())?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let shift: norn_ir::ObjectTypeDef = serde_json::from_value(json!({
        "name": "treasury.CashShift",
        "properties": [
            { "id": "status", "type": { "kind": "enum", "values": [
                { "value": "open" }, { "value": "counting" }, { "value": "closed" }
            ] }, "constraints": { "nullable": false } },
            { "id": "opened_on", "type": { "kind": "text" }, "constraints": { "nullable": true } },
            { "id": "drawer", "type": { "kind": "text" }, "constraints": { "nullable": true } },
            { "id": "note", "type": { "kind": "text" }, "constraints": {
                "nullable": true,
                "maxLength": 32,
                "pattern": r"[^\s\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]"
            } }
        ]
    }))?;
    let drawer: norn_ir::ObjectTypeDef = serde_json::from_value(json!({
        "name": "treasury.CashDrawer",
        "properties": [
            { "id": "expected_balance", "type": { "kind": "decimal", "scale": 2 }, "constraints": { "nullable": true } },
            { "id": "currency", "type": { "kind": "text" }, "constraints": { "nullable": true } }
        ]
    }))?;
    let count: norn_ir::ObjectTypeDef = serde_json::from_value(json!({
        "name": "treasury.CashCount",
        "properties": [
            { "id": "counted", "type": { "kind": "decimal", "scale": 2 }, "constraints": { "nullable": true } },
            { "id": "variance", "type": { "kind": "decimal", "scale": 2 }, "constraints": { "nullable": true } },
            { "id": "band", "type": { "kind": "text" }, "constraints": { "nullable": true } }
        ]
    }))?;
    let catalog = norn_kernel::TypeCatalog::new([&shift, &drawer, &count]);
    norn_testkit::finite::check_oracle(
        [
            ("", false),
            ("   ", false),
            ("\u{2003}", false),
            (" ok ", true),
        ],
        |(note, ok)| -> Res {
            let mut request = msg("reconcile_count", "non-blank");
            request
                .input
                .insert("note".into(), RuntimeValue::String(note.into()));
            let local = wasm::decide(&ctx, &request);
            let server = wasm::decide_with_catalog(&ctx, &request, Some(&catalog));
            for result in [local, server] {
                assert_eq!(
                    result.preflight.can_run, ok,
                    "{note:?}: {:?}",
                    result.preflight.refusal
                );
                assert_eq!(result.committable, ok);
                if !ok {
                    assert_eq!(
                        result.preflight.refusal.ok_or("expected refusal")?.code,
                        "core.out_of_range"
                    );
                }
            }
            Ok(())
        },
    )
}

#[test]
fn wasm_intervals_overlap_evaluates_and_traps_invalid_intervals() -> Res {
    let key = SigningKey::from_bytes(&[16; 32]);
    let (definitions, policies) = fixture(&key);
    let [sup, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let cell = seeded()?;
    let mut bundle: Value = from_str(&definitions)?;
    let instant_ty = json!({ "kind": "instant" });
    let bool_ty = json!({ "kind": "bool" });
    let authored = bundle["authoring"]["definitions"]
        .as_array_mut()
        .ok_or("definitions")?;
    for definition in authored.iter_mut() {
        if definition["binding"] == "CashShift" {
            definition["payload"]["properties"]["overlapped"] = json!({ "type": bool_ty });
        }
        if definition["binding"] == "reconcileCount" {
            for param in ["a_start", "a_end", "b_start", "b_end"] {
                definition["payload"]["inputSchema"][param] = instant_ty.clone();
            }
            let writes = definition["payload"]["writes"]
                .as_array_mut()
                .ok_or("writes")?;
            let mut write = writes
                .iter()
                .find(|write| write["property"] == "status")
                .cloned()
                .ok_or("status write")?;
            write["property"] = json!("overlapped");
            write["rule"]["ruleId"] = json!("treasury.reconcile_count.write.shift.overlapped");
            write["rule"]["params"] = json!({
                "a_start": instant_ty,
                "a_end": instant_ty,
                "b_start": instant_ty,
                "b_end": instant_ty
            });
            write["rule"]["output"] = bool_ty.clone();
            write["rule"]["program"]["params"] = json!([
                { "name": "a_end", "ty": instant_ty },
                { "name": "a_start", "ty": instant_ty },
                { "name": "b_end", "ty": instant_ty },
                { "name": "b_start", "ty": instant_ty }
            ]);
            write["rule"]["program"]["body"] = json!({
                "lets": [
                    { "id": 0, "ty": instant_ty, "op": { "kind": "param", "param": 0 } },
                    { "id": 1, "ty": instant_ty, "op": { "kind": "param", "param": 1 } },
                    { "id": 2, "ty": instant_ty, "op": { "kind": "param", "param": 2 } },
                    { "id": 3, "ty": instant_ty, "op": { "kind": "param", "param": 3 } },
                    { "id": 4, "ty": bool_ty, "op": {
                        "kind": "intervals-overlap",
                        "aStart": 1,
                        "aEnd": 0,
                        "bStart": 3,
                        "bEnd": 2
                    } }
                ],
                "result": 4
            });
            writes.push(write);
        }
    }
    let defs = Definitions::from_json(&bundle.to_string())?;
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &sup,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    norn_testkit::finite::check_oracle(
        [
            (
                "2026-06-01T10:00:00Z",
                "2026-06-01T12:00:00Z",
                "2026-06-01T11:00:00Z",
                "2026-06-01T13:00:00Z",
                Some(true),
            ),
            (
                "2026-06-01T10:00:00Z",
                "2026-06-01T12:00:00Z",
                "2026-06-01T12:00:00Z",
                "2026-06-01T14:00:00Z",
                Some(false),
            ),
            (
                "2026-06-01T12:00:00Z",
                "2026-06-01T10:00:00Z",
                "2026-06-01T11:00:00Z",
                "2026-06-01T13:00:00Z",
                None,
            ),
            (
                "2026-06-01T10:00:00Z",
                "2026-06-01T10:00:00Z",
                "2026-06-01T09:00:00Z",
                "2026-06-01T11:00:00Z",
                None,
            ),
        ],
        |(a_start, a_end, b_start, b_end, expected)| -> Res {
            let mut request = msg("reconcile_count", "overlap");
            for (name, raw) in [
                ("a_start", a_start),
                ("a_end", a_end),
                ("b_start", b_start),
                ("b_end", b_end),
            ] {
                request
                    .input
                    .insert(name.into(), RuntimeValue::String(raw.into()));
            }
            let decided = wasm::decide(&ctx, &request);
            if let Some(expect_bool) = expected {
                assert!(decided.preflight.can_run, "{:?}", decided.preflight.refusal);
                let preview = decided
                    .preflight
                    .optimistic_preview
                    .ok_or("missing preview")?;
                let shift_preview = preview
                    .changes
                    .iter()
                    .find(|change| change.property == "overlapped")
                    .map(|change| &change.after);
                assert_eq!(shift_preview, Some(&RuntimeValue::Bool(expect_bool)));
            } else {
                assert!(!decided.preflight.can_run && !decided.committable);
                assert_eq!(
                    decided.preflight.refusal.ok_or("expected trap")?.code,
                    "core.trap"
                );
            }
            Ok(())
        },
    )
}

type MarkedField = (RuntimeValue, Option<BTreeSet<String>>);

fn marked_fields(wide: &[String], present: RuntimeValue) -> Vec<Option<MarkedField>> {
    let sets = [
        Some(Vec::new()),
        Some(wide.iter().take(1).cloned().collect()),
        Some(wide.iter().rev().take(1).cloned().collect()),
        Some(wide.to_vec()),
        Some(vec!["undeclared".to_owned()]),
        None,
    ]
    .map(|ids| ids.map(|ids| ids.into_iter().collect::<BTreeSet<_>>()));
    let values = [RuntimeValue::Null, present];
    let marked = values
        .iter()
        .flat_map(|value| sets.iter().map(|ids| Some((value.clone(), ids.clone()))));
    marked.chain([None]).collect()
}

fn marked_rows(wide: &[String]) -> Vec<wasm::Row> {
    let balances = marked_fields(wide, RuntimeValue::from(1_i64));
    let notes = marked_fields(wide, RuntimeValue::from("1.00"));
    let row_marks = [
        Some(BTreeSet::new()),
        Some(wide.iter().take(1).cloned().collect()),
        None,
    ];
    let mut rows = Vec::new();
    for balance in &balances {
        for note in &notes {
            for row_mark in &row_marks {
                let mut values = BTreeMap::new();
                let mut markings: BTreeMap<String, BTreeSet<String>> = row_mark
                    .iter()
                    .map(|ids| (String::new(), ids.clone()))
                    .collect();
                for (name, field) in [("expected_balance", balance), ("note", note)] {
                    if let Some((value, ids)) = field {
                        values.insert(name.to_owned(), value.clone());
                        markings.extend(ids.iter().map(|ids| (name.to_owned(), ids.clone())));
                    }
                }
                rows.push(wasm::Row {
                    object_type: norn_ir::ObjectTypeName("treasury.CashDrawer".into()),
                    key: format!("d{}", rows.len()),
                    version: 1,
                    values: Some(values),
                    markings,
                });
            }
        }
    }
    rows
}

#[test]
fn a_local_query_answers_from_the_fields_its_caller_may_see() -> Res {
    let key = SigningKey::from_bytes(&[19; 32]);
    let (definitions, policies) = fixture(&key);
    let mut bundle: Value = from_str(&definitions)?;
    let wide: Vec<String> = (0..70_u32).map(|slot| format!("wide.{slot:02}")).collect();
    let declared = bundle["markings"].as_array_mut().ok_or("markings")?;
    declared.extend(wide.iter().map(|id| {
        json!({
            "id": id, "label": id, "severity": "low", "category": "wide",
            "mask": {"kind": "redacted"}
        })
    }));
    let bundle = bundle.to_string();
    let defs = Definitions::from_json(&bundle)?;
    let rows = marked_rows(&wide);
    let blind = "treasury.blind_count".to_owned();
    let last = wide.last().ok_or("wide")?.clone();
    let everything: BTreeSet<String> = wide.iter().cloned().chain([blind.clone()]).collect();
    let text = RuntimeValue::String("1.00".into());
    let filters = [
        BTreeMap::new(),
        BTreeMap::from([("note".to_owned(), RuntimeValue::Null)]),
        BTreeMap::from([("note".to_owned(), text.clone())]),
        BTreeMap::from([("note".to_owned(), RuntimeValue::String("2.00".into()))]),
        BTreeMap::from([("expected_balance".to_owned(), RuntimeValue::Null)]),
        BTreeMap::from([
            ("expected_balance".to_owned(), text),
            ("note".to_owned(), RuntimeValue::Null),
        ]),
        BTreeMap::from([("undeclared".to_owned(), RuntimeValue::Null)]),
    ];
    let clearances = [
        BTreeSet::new(),
        BTreeSet::from([last.clone()]),
        BTreeSet::from([blind.clone(), last]),
        wide.iter().cloned().collect(),
        everything,
    ];
    norn_testkit::finite::check_oracle(clearances, |cleared| -> Res {
        let [mut supervisor, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
        supervisor.clearance = cleared.iter().cloned().map(norn_ir::MarkingId).collect();
        let grant = Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "marked-rows".into(),
            key: &key,
        };
        let token = policies.issue(&defs, &supervisor, &msg("begin_count", "q1"), grant)?;
        let snapshot = wasm::Snapshot {
            principal: supervisor,
            rows: rows.clone(),
            consumed: BTreeSet::new(),
            now_ms: 10,
            scope_key: SCOPE.into(),
            version: 1,
            unpredictable: false,
        };
        let local = LocalCell::load(&bundle, &serde_json::to_string(&snapshot)?)?;
        for (filter, select) in filters.iter().flat_map(|filter| {
            [None, Some(BTreeSet::from(["note".to_owned()]))].map(|select| (filter, select))
        }) {
            let query: wasm::Query = serde_json::from_value(json!({
                "objectType": "treasury.CashDrawer", "where": filter, "select": select
            }))?;
            let answer = local.query_with_token(&query, Some(&token), 10);
            let got: BTreeMap<_, _> = answer
                .rows
                .into_iter()
                .map(|row| (row.key, row.values))
                .collect();
            let mut want = BTreeMap::new();
            for row in &rows {
                let may_see = |name: &str| {
                    (name != "expected_balance" || cleared.contains(&blind))
                        && row
                            .markings
                            .get(name)
                            .is_some_and(|ids| ids.is_subset(&cleared))
                };
                let mut shown = row.values.clone().ok_or("values")?;
                shown.retain(|name, _| may_see(name));
                if let Some(balance @ RuntimeValue::Number(_)) = shown.get_mut("expected_balance") {
                    *balance = RuntimeValue::from("1.00");
                }
                if may_see("")
                    && filter
                        .iter()
                        .all(|term| shown.iter().any(|seen| seen == term))
                {
                    shown.retain(|name, _| select.as_ref().is_none_or(|kept| kept.contains(name)));
                    want.insert(row.key.clone(), shown);
                }
            }
            assert_eq!(got, want, "{cleared:?} {filter:?} {select:?}");
        }
        Ok(())
    })
}

#[test]
fn a_local_reader_sees_what_both_the_caller_and_the_token_hold() -> Res {
    const MARKS: [(&str, &str, &str); 3] = [
        ("untrusted.a", "untrusted", "low"),
        ("yard.b", "untrusted", "high"),
        ("yard.c", "yard", "critical"),
    ];
    let key = SigningKey::from_bytes(&[23; 32]);
    let (definitions, policies) = fixture(&key);
    let mut bundle: Value = from_str(&definitions)?;
    let declared = bundle["markings"].as_array_mut().ok_or("markings")?;
    declared.extend(MARKS.map(|(id, category, severity)| {
        json!({
            "id": id, "label": id, "severity": severity, "category": category,
            "mask": {"kind": "redacted"}
        })
    }));
    bundle["authoring"]["definitions"][3]["payload"]["properties"]["variance"]["markings"] =
        json!(MARKS.map(|(id, _, _)| id));
    let bundle = bundle.to_string();
    let defs = Definitions::from_json(&bundle)?;
    let ids = |chosen: usize| -> BTreeSet<String> {
        let marks = MARKS.iter().enumerate();
        let marks = marks.filter(|(index, _)| chosen & (1_usize << index) != 0);
        marks.map(|(_, (id, _, _))| (*id).to_owned()).collect()
    };
    let holding = |chosen: usize| ids(chosen).into_iter().map(norn_ir::MarkingId).collect();
    let fields: BTreeMap<String, RuntimeValue> = (0..8)
        .map(|field| (format!("field_{field}"), RuntimeValue::from("kept")))
        .collect();
    let row = wasm::Row {
        object_type: norn_ir::ObjectTypeName("treasury.CashDrawer".into()),
        key: "d-marks".into(),
        version: 1,
        values: Some(fields),
        markings: (0..8)
            .map(|field| (format!("field_{field}"), ids(field)))
            .chain([(String::new(), BTreeSet::new())])
            .collect(),
    };
    let query: wasm::Query = serde_json::from_value(json!({
        "objectType": "treasury.CashDrawer", "keys": ["d-marks"]
    }))?;
    let request = msg("reconcile_count", "marks");
    let pairs = (0_usize..8).flat_map(|held| (0_usize..8).map(move |signed| (held, signed)));
    norn_testkit::finite::check_oracle(pairs, |(held, signed)| -> Res {
        let [mut caller, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
        caller.clearance = holding(signed);
        let grant = Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "both-hold".into(),
            key: &key,
        };
        let token = policies.issue(&defs, &caller, &request, grant)?;
        caller.clearance = holding(held);
        let snapshot = wasm::Snapshot {
            principal: caller,
            rows: vec![row.clone()],
            consumed: BTreeSet::new(),
            now_ms: 10,
            scope_key: SCOPE.into(),
            version: 1,
            unpredictable: false,
        };
        let local = LocalCell::load(&bundle, &serde_json::to_string(&snapshot)?)?;
        let both = held & signed;
        let answer = local.query_with_token(&query, Some(&token), 10);
        let shown: BTreeSet<String> = answer
            .rows
            .into_iter()
            .flat_map(|row| row.values.into_keys())
            .collect();
        let open = (0_usize..8).filter(|field| field & !both == 0);
        let open: BTreeSet<String> = open.map(|field| format!("field_{field}")).collect();
        assert_eq!(shown, open, "{held:03b} {signed:03b}");
        let preflight = local.preflight(&request, Some(&token), 10);
        let masked: BTreeSet<String> = preflight
            .masked_fields
            .into_iter()
            .filter(|field| field.pointer == "/count/variance")
            .map(|field| field.marking.0)
            .collect();
        assert_eq!(masked, ids(7 & !both), "{held:03b} {signed:03b}");
        Ok(())
    })
}

const STATED_MARKS: [(&str, &str, &str); 3] = [
    ("untrusted.a", "untrusted", "low"),
    ("yard.b", "untrusted", "high"),
    ("yard.c", "yard", "critical"),
];

fn stated_marks(chosen: usize) -> Vec<&'static str> {
    let marks = STATED_MARKS.iter().enumerate();
    let marks = marks.filter(|(index, _)| chosen & (1_usize << index) != 0);
    marks.map(|(_, (id, _, _))| *id).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decides {
    Never,
    Declared,
    Stored,
}

fn reconciling(definitions: &str, mark: &str, decides: Decides, released: usize) -> Res<String> {
    let mut bundle: Value = from_str(&definitions.replace("treasury.blind_count", mark))?;
    let marks = STATED_MARKS.map(|(id, category, severity)| {
        json!({
            "id": id, "label": id, "severity": severity, "category": category,
            "mask": {"kind": "redacted"}
        })
    });
    let grants = "/declassify/grants/treasury.reconcile_count/supervisor";
    *bundle.pointer_mut("/markings").ok_or("markings")? = json!(marks);
    *bundle.pointer_mut(grants).ok_or("grants")? = json!(stated_marks(released));
    let definitions = bundle
        .pointer_mut("/authoring/definitions")
        .and_then(Value::as_array_mut)
        .ok_or("definitions")?;
    if decides != Decides::Never {
        for (object, property) in [(2, "status"), (3, "counted"), (3, "band")] {
            definitions
                .get_mut(object)
                .and_then(|object| object.pointer_mut("/payload/properties"))
                .and_then(|properties| properties.get_mut(property))
                .and_then(Value::as_object_mut)
                .ok_or("property")?
                .insert("markings".into(), json!([mark]));
        }
    }
    if decides == Decides::Stored {
        *definitions
            .get_mut(3)
            .and_then(|count| count.pointer_mut("/payload/invariants"))
            .ok_or("invariants")? = json!([]);
        definitions
            .retain(|definition| definition.get("kind").and_then(Value::as_str) != Some("law"));
    }
    Ok(bundle.to_string())
}

#[test]
fn a_preview_needs_each_marking_it_decides_by_or_releases() -> Res {
    let key = SigningKey::from_bytes(&[29; 32]);
    let (definitions, policies) = fixture(&key);
    let raw: Vec<(&str, &str)> = from_str(KEYS)?;
    let keys: Vec<_> = raw
        .into_iter()
        .map(|(ty, id)| FactKey::new(ty, id))
        .collect();
    let [supervisor, ..]: [Principal; 4] = from_str(PRINCIPALS)?;
    let taken =
        wasm::Snapshot::capture(&seeded()?, supervisor.clone(), &keys, BTreeSet::new(), 10)?;
    let taken = serde_json::to_string(&taken)?;
    let request = msg("reconcile_count", "named");
    let cases = (0_usize..3).flat_map(|mark| {
        [Decides::Never, Decides::Declared, Decides::Stored]
            .into_iter()
            .flat_map(move |decides| (0_usize..8).map(move |released| (mark, decides, released)))
    });
    norn_testkit::finite::check_oracle(cases, |(mark, decides, released)| -> Res {
        let needed = 1_usize << mark;
        let name = STATED_MARKS.get(mark).ok_or("no marking")?.0;
        let bundle = reconciling(&definitions, name, decides, released)?;
        let defs = Definitions::from_json(&bundle)?;
        for held in 0_usize..8 {
            let caller = Principal {
                clearance: stated_marks(held)
                    .into_iter()
                    .map(|id| norn_ir::MarkingId(id.to_owned()))
                    .collect(),
                ..supervisor.clone()
            };
            let grant = Grant {
                now_ms: 10,
                ttl_ms: 20,
                nonce: "named".into(),
                key: &key,
            };
            let token = policies.issue(&defs, &caller, &request, grant)?;
            let mut snapshot: wasm::Snapshot =
                from_str(&taken.replace("treasury.blind_count", name))?;
            snapshot.principal = caller;
            if decides == Decides::Stored {
                let mut rows = snapshot.rows.iter_mut();
                let shift = rows.find(|row| row.object_type.as_str() == "treasury.CashShift");
                let marks = BTreeSet::from([name.to_owned()]);
                shift
                    .ok_or("no shift")?
                    .markings
                    .insert("status".into(), marks);
            }
            let local = LocalCell::load(&bundle, &serde_json::to_string(&snapshot)?)?;
            let answer = local.preflight(&request, Some(&token), 10);
            let open = decides == Decides::Never || held & needed != 0;
            let wanted = released & needed != 0 && open;
            assert_eq!(
                answer.can_run, wanted,
                "{name} {decides:?} {released:03b} {held:03b}: {:?}",
                answer.refusal
            );
        }
        Ok(())
    })
}

fn demo_bundle(
    key: &SigningKey,
    entity_name: &str,
    actions: &[&str],
    markings: &Value,
    definitions: &Value,
    endorse_granted: bool,
) -> Res<(String, Policies)> {
    let scope = BTreeMap::from([("org".to_owned(), "branch-1".to_owned())]);
    let action_list = actions
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let cedar = format!(
        "namespace demo {{ entity {entity_name} = {{ scope: Norn::Scope }}; }}\n\
         namespace Norn {{\n  entity Actor in [Role] = {{ scope: Scope }};\n  \
         action {action_list} appliesTo {{ principal: [Actor], resource: [demo::{entity_name}], context: {{ scope: Scope }} }};\n}}"
    );
    let access: Vec<norn_ir::access::AccessIr> = serde_json::from_value(json!([{
        "accessVersion": "0.1",
        "policyId": "demo.policy",
        "rules": [{
            "ruleId": "allow_demo",
            "actions": actions,
            "resourceType": format!("demo.{entity_name}"),
            "scope": { "dimensions": ["org"] },
            "allOf": [{ "role": { "anyOf": ["operator"] } }]
        }]
    }]))?;
    let policies = Policies::compile(&cedar, &access, &scope)?;
    let pk = wasm::hex(key.verifying_key().as_bytes());
    let bundle = json!({
        "authoring": { "definitions": definitions },
        "markings": markings,
        "declassify": {
            "ledgerCategory": "demo",
            "endorseGranted": endorse_granted
        },
        "authz": { "key": pk, "policies": policies.hashes() },
        "scope": scope,
        "checkerReceipt": "norn-checker/receipt@2:demo-fixture"
    });
    Ok((bundle.to_string(), policies))
}

fn demo_principal(clearance: &[&str]) -> Principal {
    Principal {
        subject: "op-1".into(),
        kind: "user".into(),
        roles: vec!["operator".into()],
        clearance: clearance
            .iter()
            .map(|id| norn_ir::MarkingId((*id).to_owned()))
            .collect(),
    }
}

fn demo_action_msg(action_id: &str, ids: &[(&str, &str)], turn: &str) -> ActionMsg {
    ActionMsg {
        action_id: action_id.to_owned(),
        ids: ids
            .iter()
            .map(|(binding, id)| ((*binding).to_owned(), (*id).to_owned()))
            .collect(),
        input: BTreeMap::new(),
        idempotency_key: turn.to_owned(),
    }
}

fn demo_text_write(
    binding: &str,
    object_type: &str,
    property: &str,
    rule_id: &str,
    body: &Value,
) -> Value {
    let text_ty = json!({ "kind": "text", "maxBytes": 64 });
    json!({
        "binding": binding,
        "objectType": object_type,
        "property": property,
        "rule": {
            "ruleId": rule_id,
            "ruleVersion": "3",
            "params": {},
            "output": text_ty,
            "slice": [],
            "program": {
                "params": [],
                "body": body
            }
        }
    })
}

fn demo_snapshot_json(principal: Principal, rows: Vec<wasm::Row>) -> Res<String> {
    let snapshot = wasm::Snapshot {
        principal,
        rows,
        consumed: BTreeSet::new(),
        now_ms: 10,
        scope_key: SCOPE.into(),
        version: 1,
        unpredictable: false,
    };
    Ok(serde_json::to_string(&snapshot)?)
}

fn untrusted_copy_fixture(key: &SigningKey) -> Res<(String, Policies)> {
    let text_ty = json!({ "kind": "text", "maxBytes": 64 });
    let markings = json!([
        { "id": "untrusted.a", "label": "untrusted.a", "severity": "low", "category": "untrusted", "mask": { "kind": "redacted" } },
        { "id": "untrusted.b", "label": "untrusted.b", "severity": "low", "category": "untrusted", "mask": { "kind": "redacted" } },
        { "id": "desk.low", "label": "desk.low", "severity": "low", "category": "desk", "mask": { "kind": "redacted" } }
    ]);
    let copy_body = json!({
        "lets": [{ "id": 0, "ty": text_ty, "op": { "kind": "read", "path": { "alias": "v", "property": "secret" } } }],
        "result": 0
    });
    let endorse_body = json!({
        "lets": [
            { "id": 0, "ty": text_ty, "op": { "kind": "read", "path": { "alias": "v", "property": "secret" } } },
            { "id": 1, "ty": text_ty, "op": { "kind": "endorse", "value": 0, "rule": "schema/check" } }
        ],
        "result": 1
    });
    let definitions = json!([
        {
            "kind": "object",
            "payload": {
                "name": "demo.Vault",
                "properties": {
                    "secret": { "type": text_ty, "markings": ["untrusted.a"] },
                    "note": { "type": text_ty, "markings": ["untrusted.b"] },
                    "trusted_note": { "type": text_ty, "markings": ["desk.low"] }
                }
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": "demo.copy_note",
                    "actionVersion": "2",
                    "bindings": [{ "name": "v", "objectType": "demo.Vault", "mode": "pin" }]
                },
                "writes": [demo_text_write("v", "demo.Vault", "note", "demo.copy_note.write", &copy_body)],
                "access": "demo.policy",
                "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": "demo.endorse_note",
                    "actionVersion": "2",
                    "bindings": [{ "name": "v", "objectType": "demo.Vault", "mode": "pin" }]
                },
                "writes": [demo_text_write("v", "demo.Vault", "trusted_note", "demo.endorse_note.write", &endorse_body)],
                "access": "demo.policy",
                "scope": ["org"]
            }
        }
    ]);
    demo_bundle(
        key,
        "Vault",
        &["demo.copy_note", "demo.endorse_note"],
        &markings,
        &definitions,
        true,
    )
}

#[test]
fn untrusted_copy_and_endorsed_writes_mask_source_plaintext_in_preview() -> Res {
    const MARKS: [&str; 3] = ["untrusted.a", "untrusted.b", "desk.low"];
    let key = SigningKey::from_bytes(&[31; 32]);
    let (bundle, policies) = untrusted_copy_fixture(&key)?;
    let defs = Definitions::from_json(&bundle)?;
    let cases = (0_usize..8)
        .flat_map(|held| [false, true].map(move |omit_runtime_secret| (held, omit_runtime_secret)));
    norn_testkit::finite::check_oracle(cases, |(held, omit_runtime_secret)| -> Res {
        let cleared: Vec<&str> = MARKS
            .iter()
            .enumerate()
            .filter(|(idx, _)| held & (1_usize << idx) != 0)
            .map(|(_, id)| *id)
            .collect();
        let caller = demo_principal(&cleared);
        let secret_marks = if omit_runtime_secret {
            BTreeSet::new()
        } else {
            BTreeSet::from(["untrusted.a".to_owned()])
        };
        let row = wasm::Row {
            object_type: norn_ir::ObjectTypeName("demo.Vault".into()),
            key: "v1".into(),
            version: 1,
            values: Some(BTreeMap::from([
                ("secret".into(), RuntimeValue::from("TOP-SECRET-A")),
                ("note".into(), RuntimeValue::from("PRIOR-NOTE-B")),
                ("trusted_note".into(), RuntimeValue::from("PRIOR-TRUSTED")),
            ])),
            markings: BTreeMap::from([
                (String::new(), BTreeSet::new()),
                ("secret".into(), secret_marks),
                ("note".into(), BTreeSet::from(["untrusted.b".to_owned()])),
                (
                    "trusted_note".into(),
                    BTreeSet::from(["desk.low".to_owned()]),
                ),
            ]),
        };
        let snapshot = demo_snapshot_json(caller.clone(), vec![row])?;
        let local = LocalCell::load(&bundle, &snapshot)?;
        for (action_id, prop, target_bit, prior_val) in [
            ("demo.copy_note", "note", 1_usize, "PRIOR-NOTE-B"),
            (
                "demo.endorse_note",
                "trusted_note",
                2_usize,
                "PRIOR-TRUSTED",
            ),
        ] {
            let req = demo_action_msg(action_id, &[("v", "v1")], "t1");
            let grant = Grant {
                now_ms: 10,
                ttl_ms: 20,
                nonce: format!("{action_id}-{held}-{omit_runtime_secret}"),
                key: &key,
            };
            let token = policies.issue(&defs, &caller, &req, grant)?;
            let preflight = local.preflight(&req, Some(&token), 10);
            assert!(
                preflight.can_run,
                "{action_id} {held:03b}: {:?}",
                preflight.refusal
            );
            let preview = preflight
                .optimistic_preview
                .as_ref()
                .ok_or("missing preview")?;
            let change = preview
                .changes
                .iter()
                .find(|change| change.property == prop)
                .ok_or("missing change")?;
            let output_val = preview.output.get("v").and_then(|obj| obj.get(prop));
            let has_source = held & 1_usize != 0;
            let has_target = held & (1_usize << target_bit) != 0;
            let wire = serde_json::to_string(&preflight)?;
            if has_source && has_target {
                assert_eq!(output_val, Some(&RuntimeValue::from("TOP-SECRET-A")));
                assert_eq!(change.before, RuntimeValue::from(prior_val));
                assert_eq!(change.after, RuntimeValue::from("TOP-SECRET-A"));
                assert_eq!(preflight.masked_fields, Vec::<wasm::MaskedField>::new());
            } else {
                assert_eq!(output_val, Some(&RuntimeValue::Null));
                assert_eq!(change.before, RuntimeValue::Null);
                assert_eq!(change.after, RuntimeValue::Null);
                assert!(!wire.contains("TOP-SECRET-A"), "leaked secret: {wire}");
                assert!(!wire.contains(prior_val), "leaked before: {wire}");
                let masked_ids: BTreeSet<&str> = preflight
                    .masked_fields
                    .iter()
                    .filter(|field| field.pointer == format!("/v/{prop}"))
                    .map(|field| field.marking.as_str())
                    .collect();
                assert_eq!(masked_ids.contains("untrusted.a"), !has_source);
                let target_name = MARKS.get(target_bit).copied().ok_or("target")?;
                assert_eq!(masked_ids.contains(target_name), !has_target);
            }
        }
        Ok(())
    })
}

fn runtime_overwrite_fixture(key: &SigningKey) -> Res<(String, Policies)> {
    let text_ty = json!({ "kind": "text", "maxBytes": 64 });
    let markings = json!([
        { "id": "untrusted.a", "label": "untrusted.a", "severity": "low", "category": "untrusted", "mask": { "kind": "redacted" } },
        { "id": "pii.secret", "label": "pii.secret", "severity": "high", "category": "privacy", "mask": { "kind": "redacted" } }
    ]);
    let const_body = |val: &str| {
        json!({
            "lets": [{ "id": 0, "ty": text_ty, "op": { "kind": "const", "value": { "kind": "text", "value": val } } }],
            "result": 0
        })
    };
    let definitions = json!([
        {
            "kind": "object",
            "payload": {
                "name": "demo.Vault",
                "properties": {
                    "note": { "type": text_ty, "markings": [] },
                    "label": { "type": text_ty, "markings": [] }
                }
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": "demo.overwrite_note",
                    "actionVersion": "2",
                    "bindings": [{ "name": "v", "objectType": "demo.Vault", "mode": "pin" }]
                },
                "writes": [
                    demo_text_write("v", "demo.Vault", "note", "demo.overwrite_note.note", &const_body("NEW-PUBLIC-VALUE")),
                    demo_text_write("v", "demo.Vault", "label", "demo.overwrite_note.label", &const_body("OPEN-LABEL"))
                ],
                "access": "demo.policy",
                "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": "demo.overwrite_pair",
                    "actionVersion": "2",
                    "bindings": [
                        { "name": "first", "objectType": "demo.Vault", "mode": "pin" },
                        { "name": "second", "objectType": "demo.Vault", "mode": "pin" }
                    ]
                },
                "writes": [
                    demo_text_write("first", "demo.Vault", "note", "demo.overwrite_pair.first", &const_body("NEW-FIRST")),
                    demo_text_write("second", "demo.Vault", "note", "demo.overwrite_pair.second", &const_body("NEW-SECOND"))
                ],
                "access": "demo.policy",
                "scope": ["org"]
            }
        }
    ]);
    demo_bundle(
        key,
        "Vault",
        &["demo.overwrite_note", "demo.overwrite_pair"],
        &markings,
        &definitions,
        false,
    )
}

#[derive(Debug, Clone, Copy)]
enum RuntimeMarkingCase {
    FieldUntrusted,
    FieldPii,
    OccurrenceUntrusted,
    MissingLineage,
    UnknownMarking,
}

fn runtime_row_markings(case: RuntimeMarkingCase) -> BTreeMap<String, BTreeSet<String>> {
    match case {
        RuntimeMarkingCase::FieldUntrusted => BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("note".into(), BTreeSet::from(["untrusted.a".to_owned()])),
            ("label".into(), BTreeSet::new()),
        ]),
        RuntimeMarkingCase::FieldPii => BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("note".into(), BTreeSet::from(["pii.secret".to_owned()])),
            ("label".into(), BTreeSet::new()),
        ]),
        RuntimeMarkingCase::OccurrenceUntrusted => BTreeMap::from([
            (String::new(), BTreeSet::from(["untrusted.a".to_owned()])),
            ("note".into(), BTreeSet::new()),
            ("label".into(), BTreeSet::new()),
        ]),
        RuntimeMarkingCase::MissingLineage => BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("label".into(), BTreeSet::new()),
        ]),
        RuntimeMarkingCase::UnknownMarking => BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("note".into(), BTreeSet::from(["ghost.secret".to_owned()])),
            ("label".into(), BTreeSet::new()),
        ]),
    }
}

fn assert_runtime_overwrite_preview(
    preflight: &wasm::Preflight,
    mode: RuntimeMarkingCase,
    note_cleared: bool,
    label_cleared: bool,
) -> Res {
    let preview = preflight
        .optimistic_preview
        .as_ref()
        .ok_or("missing preview")?;
    let note_change = preview
        .changes
        .iter()
        .find(|change| change.property == "note")
        .ok_or("note change")?;
    let label_change = preview
        .changes
        .iter()
        .find(|change| change.property == "label")
        .ok_or("label change")?;
    let wire = serde_json::to_string(preflight)?;
    if note_cleared {
        assert_eq!(
            preview.output.get("v").and_then(|obj| obj.get("note")),
            Some(&RuntimeValue::from("NEW-PUBLIC-VALUE"))
        );
        assert_eq!(
            note_change.before,
            RuntimeValue::from("PRIOR-RUNTIME-SECRET")
        );
        assert_eq!(note_change.after, RuntimeValue::from("NEW-PUBLIC-VALUE"));
    } else {
        assert_eq!(
            preview.output.get("v").and_then(|obj| obj.get("note")),
            Some(&RuntimeValue::Null)
        );
        assert_eq!(note_change.before, RuntimeValue::Null);
        assert_eq!(note_change.after, RuntimeValue::Null);
        assert!(
            !wire.contains("PRIOR-RUNTIME-SECRET"),
            "leaked before: {wire}"
        );
        assert!(!wire.contains("NEW-PUBLIC-VALUE"), "leaked after: {wire}");
        let expected_marking = match mode {
            RuntimeMarkingCase::FieldUntrusted | RuntimeMarkingCase::OccurrenceUntrusted => {
                "untrusted.a"
            }
            RuntimeMarkingCase::FieldPii => "pii.secret",
            RuntimeMarkingCase::MissingLineage => "norn.unknown-lineage",
            RuntimeMarkingCase::UnknownMarking => "ghost.secret",
        };
        assert!(
            preflight.masked_fields.iter().any(|field| {
                field.pointer == "/v/note" && field.marking.as_str() == expected_marking
            }),
            "missing masked_fields entry {expected_marking}: {:?}",
            preflight.masked_fields
        );
    }
    if label_cleared {
        assert_eq!(label_change.before, RuntimeValue::from("PRIOR-OPEN-LABEL"));
        assert_eq!(label_change.after, RuntimeValue::from("OPEN-LABEL"));
    } else {
        assert_eq!(label_change.before, RuntimeValue::Null);
        assert_eq!(label_change.after, RuntimeValue::Null);
    }
    Ok(())
}

#[test]
fn stored_runtime_markings_mask_preview_before_after_and_output() -> Res {
    const CLEARANCES: [&[&str]; 4] = [
        &[],
        &["untrusted.a"],
        &["pii.secret"],
        &["untrusted.a", "pii.secret"],
    ];
    const MODES: [RuntimeMarkingCase; 5] = [
        RuntimeMarkingCase::FieldUntrusted,
        RuntimeMarkingCase::FieldPii,
        RuntimeMarkingCase::OccurrenceUntrusted,
        RuntimeMarkingCase::MissingLineage,
        RuntimeMarkingCase::UnknownMarking,
    ];
    let key = SigningKey::from_bytes(&[33; 32]);
    let (bundle, policies) = runtime_overwrite_fixture(&key)?;
    let defs = Definitions::from_json(&bundle)?;
    let cases = MODES
        .into_iter()
        .flat_map(|mode| (0_usize..CLEARANCES.len()).map(move |idx| (mode, idx)));
    norn_testkit::finite::check_oracle(cases, |(mode, idx)| -> Res {
        let held = *CLEARANCES.get(idx).ok_or("clearance")?;
        let caller = demo_principal(held);
        let row = wasm::Row {
            object_type: norn_ir::ObjectTypeName("demo.Vault".into()),
            key: "v1".into(),
            version: 2,
            values: Some(BTreeMap::from([
                ("note".into(), RuntimeValue::from("PRIOR-RUNTIME-SECRET")),
                ("label".into(), RuntimeValue::from("PRIOR-OPEN-LABEL")),
            ])),
            markings: runtime_row_markings(mode),
        };
        let req = demo_action_msg("demo.overwrite_note", &[("v", "v1")], "t1");
        let token = policies.issue(
            &defs,
            &caller,
            &req,
            Grant {
                now_ms: 10,
                ttl_ms: 20,
                nonce: format!("rt-{mode:?}-{idx}"),
                key: &key,
            },
        )?;
        let local = LocalCell::load(&bundle, &demo_snapshot_json(caller, vec![row])?)?;
        let preflight = local.preflight(&req, Some(&token), 10);
        assert!(
            preflight.can_run,
            "{mode:?} {held:?}: {:?}",
            preflight.refusal
        );
        let note_cleared = match mode {
            RuntimeMarkingCase::FieldUntrusted | RuntimeMarkingCase::OccurrenceUntrusted => {
                held.contains(&"untrusted.a")
            }
            RuntimeMarkingCase::FieldPii => held.contains(&"pii.secret"),
            RuntimeMarkingCase::MissingLineage | RuntimeMarkingCase::UnknownMarking => false,
        };
        let label_cleared = !matches!(mode, RuntimeMarkingCase::OccurrenceUntrusted)
            || held.contains(&"untrusted.a");
        assert_runtime_overwrite_preview(&preflight, mode, note_cleared, label_cleared)
    })?;
    check_pair_isolation(&key, &bundle, &defs, &policies)
}

fn pair_row(key: &str, value: &str, mark: Option<&str>) -> wasm::Row {
    let prop_marks = mark.map_or_else(BTreeSet::new, |id| BTreeSet::from([id.to_owned()]));
    wasm::Row {
        object_type: norn_ir::ObjectTypeName("demo.Vault".into()),
        key: key.into(),
        version: 1,
        values: Some(BTreeMap::from([("note".into(), RuntimeValue::from(value))])),
        markings: BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("note".into(), prop_marks),
        ]),
    }
}

fn check_pair_isolation(
    key: &SigningKey,
    bundle: &str,
    defs: &Definitions,
    policies: &Policies,
) -> Res {
    let caller = demo_principal(&[]);
    let rows = vec![
        pair_row("v1", "SECRET-V1", Some("untrusted.a")),
        pair_row("v2", "OPEN-V2", None),
    ];
    let local = LocalCell::load(bundle, &demo_snapshot_json(caller.clone(), rows)?)?;
    let run_pair = |ids: &[(&str, &str)], nonce: &str| -> Res<wasm::Preflight> {
        let req = demo_action_msg("demo.overwrite_pair", ids, nonce);
        let tok = policies.issue(
            defs,
            &caller,
            &req,
            Grant {
                now_ms: 10,
                ttl_ms: 20,
                nonce: nonce.into(),
                key,
            },
        )?;
        Ok(local.preflight(&req, Some(&tok), 10))
    };
    let distinct_pf = run_pair(&[("first", "v1"), ("second", "v2")], "pair-distinct")?;
    assert!(distinct_pf.can_run, "{:?}", distinct_pf.refusal);
    let distinct_preview = distinct_pf.optimistic_preview.ok_or("distinct preview")?;
    assert_eq!(
        distinct_preview
            .output
            .get("first")
            .and_then(|obj| obj.get("note")),
        Some(&RuntimeValue::Null)
    );
    assert_eq!(
        distinct_preview
            .output
            .get("second")
            .and_then(|obj| obj.get("note")),
        Some(&RuntimeValue::from("NEW-SECOND"))
    );
    let aliased_pf = run_pair(&[("first", "v1"), ("second", "v1")], "pair-aliased")?;
    assert!(aliased_pf.can_run, "{:?}", aliased_pf.refusal);
    let aliased_pointers: BTreeSet<&str> = aliased_pf
        .masked_fields
        .iter()
        .map(|field| field.pointer.as_str())
        .collect();
    assert_eq!(
        aliased_pointers,
        BTreeSet::from(["/first/note", "/second/note"])
    );
    let aliased_preview = aliased_pf.optimistic_preview.ok_or("aliased preview")?;
    for alias in ["first", "second"] {
        assert_eq!(
            aliased_preview
                .output
                .get(alias)
                .and_then(|obj| obj.get("note")),
            Some(&RuntimeValue::Null)
        );
    }
    Ok(())
}

fn hierarchy_consistency_fixture(key: &SigningKey) -> Res<(String, Policies)> {
    let text_ty = json!({ "kind": "text", "maxBytes": 64 });
    let bool_ty = json!({ "kind": "bool" });
    let markings = json!([
        { "id": "pii", "label": "pii", "severity": "high", "category": "privacy", "mask": { "kind": "redacted" } },
        { "id": "pii.raw", "label": "pii.raw", "severity": "low", "category": "untrusted", "mask": { "kind": "redacted" } },
        { "id": "pii.top", "label": "pii.top", "severity": "critical", "category": "untrusted", "mask": { "kind": "redacted" } },
        { "id": "yard", "label": "yard", "severity": "high", "category": "untrusted", "mask": { "kind": "redacted" } },
        { "id": "yard.c", "label": "yard.c", "severity": "low", "category": "yard", "mask": { "kind": "redacted" } }
    ]);
    let mut defs = vec![
        json!({
            "kind": "object",
            "payload": {
                "name": "demo.Record",
                "properties": {
                    "raw_field": { "type": text_ty, "markings": ["pii.raw"] },
                    "top_field": { "type": text_ty, "markings": ["pii.top"] },
                    "yard_field": { "type": text_ty, "markings": ["yard.c"] },
                    "flag": { "type": text_ty, "markings": [] }
                }
            }
        }),
        json!({
            "kind": "refusal",
            "payload": {
                "code": "demo.mismatch",
                "category": "precondition",
                "message": "Record value does not match."
            }
        }),
    ];
    let mut action_names = Vec::new();
    for field in ["raw_field", "top_field", "yard_field"] {
        let decide_id = format!("demo.decide_{field}");
        let write_id = format!("demo.write_{field}");
        let const_body = |val: &str| {
            json!({
                "lets": [{ "id": 0, "ty": text_ty, "op": { "kind": "const", "value": { "kind": "text", "value": val } } }],
                "result": 0
            })
        };
        let guard_body = json!({
            "lets": [
                { "id": 0, "ty": text_ty, "op": { "kind": "read", "path": { "alias": "r", "property": field } } },
                { "id": 1, "ty": text_ty, "op": { "kind": "const", "value": { "kind": "text", "value": "expected" } } },
                { "id": 2, "ty": bool_ty, "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 } }
            ],
            "result": 2
        });
        defs.push(json!({
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": decide_id,
                    "actionVersion": "2",
                    "bindings": [{ "name": "r", "objectType": "demo.Record", "mode": "pin" }]
                },
                "preconditions": [{
                    "refusal": "demo.mismatch",
                    "rule": {
                        "ruleId": format!("{decide_id}.guard"),
                        "ruleVersion": "3",
                        "params": {},
                        "output": bool_ty,
                        "slice": [],
                        "program": { "params": [], "body": guard_body }
                    }
                }],
                "refusals": ["demo.mismatch"],
                "writes": [demo_text_write("r", "demo.Record", field, &format!("{decide_id}.write"), &const_body("ok"))],
                "access": "demo.policy",
                "scope": ["org"]
            }
        }));
        defs.push(json!({
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": write_id,
                    "actionVersion": "2",
                    "bindings": [{ "name": "r", "objectType": "demo.Record", "mode": "pin" }]
                },
                "writes": [demo_text_write("r", "demo.Record", field, &format!("{write_id}.write"), &const_body("updated"))],
                "access": "demo.policy",
                "scope": ["org"]
            }
        }));
        action_names.push(decide_id);
        action_names.push(write_id);
    }
    let refs: Vec<&str> = action_names.iter().map(String::as_str).collect();
    let definitions = Value::Array(defs);
    demo_bundle(key, "Record", &refs, &markings, &definitions, false)
}

fn oracle_covers_target(
    held: &[&str],
    target: &str,
    allow_trusted_parent_of_untrusted: bool,
) -> bool {
    let (target_level, target_untrusted) = match target {
        "pii.raw" => (1_u8, true),
        "pii.top" => (4_u8, true),
        "yard.c" => (1_u8, false),
        _ => (u8::MAX, false),
    };
    let meta = |id: &str| match id {
        "pii" => (3_u8, false),
        "pii.raw" => (1_u8, true),
        "pii.top" => (4_u8, true),
        "yard" => (3_u8, true),
        "yard.c" => (1_u8, false),
        _ => (0_u8, true),
    };
    let under = |grant: &str, child: &str| {
        child
            .strip_prefix(grant)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('.'))
    };
    let max_level = held.iter().map(|id| meta(id).0).max().unwrap_or(0);
    let integrity_ok =
        !target_untrusted || allow_trusted_parent_of_untrusted || held.iter().any(|id| meta(id).1);
    max_level >= target_level
        && integrity_ok
        && held
            .iter()
            .any(|id| under(id, target) && (target_untrusted || !meta(id).1))
}

fn oracle_effective_read(p_marks: &[&str], t_marks: &[&str]) -> Vec<&'static str> {
    const ALL: [&str; 5] = ["pii", "pii.raw", "pii.top", "yard", "yard.c"];
    let mut out = Vec::new();
    for &id in &ALL {
        let in_p = p_marks.contains(&id);
        let in_t = t_marks.contains(&id);
        let covers = |holder: &[&str], child: &str| match child {
            "pii" => holder.contains(&"pii"),
            "yard" => holder.contains(&"yard"),
            other => oracle_covers_target(holder, other, false),
        };
        if (in_p && covers(t_marks, id)) || (in_t && covers(p_marks, id)) {
            out.push(id);
        }
    }
    out
}

fn assert_hierarchy_preview(
    write_pf: &wasm::Preflight,
    decide_pf: &wasm::Preflight,
    field: &str,
    (read_expected, action_expected): (bool, bool),
    label: &str,
) -> Res {
    assert!(write_pf.can_run, "{label}: {:?}", write_pf.refusal);
    let write_preview = write_pf
        .optimistic_preview
        .as_ref()
        .ok_or("write preview")?;
    let preview_open = write_preview.output.get("r").and_then(|obj| obj.get(field))
        == Some(&RuntimeValue::from("updated"));
    let change = write_preview
        .changes
        .iter()
        .find(|change| change.property == field)
        .ok_or("change")?;
    assert_eq!(preview_open, read_expected, "preview {label}");
    assert_eq!(
        write_pf.masked_fields.is_empty(),
        read_expected,
        "masked {label}"
    );
    let (want_before, want_after) = if read_expected {
        (
            RuntimeValue::from("expected"),
            RuntimeValue::from("updated"),
        )
    } else {
        (RuntimeValue::Null, RuntimeValue::Null)
    };
    assert_eq!(change.before, want_before);
    assert_eq!(change.after, want_after);
    assert_eq!(decide_pf.can_run, action_expected, "decide {label}");
    if action_expected {
        let decide_preview = decide_pf
            .optimistic_preview
            .as_ref()
            .ok_or("decide preview")?;
        let decide_open = decide_preview
            .output
            .get("r")
            .and_then(|obj| obj.get(field))
            == Some(&RuntimeValue::from("ok"));
        assert_eq!(decide_open, read_expected, "decide preview {label}");
    } else {
        assert_eq!(
            decide_pf.refusal.as_ref().map(|r| r.code.as_str()),
            Some("ifc.uncleared")
        );
    }
    Ok(())
}

fn assert_hierarchy_field(
    (local, defs, policies, key): (&LocalCell, &Definitions, &Policies, &SigningKey),
    query: &wasm::Query,
    (p_marks, t_marks): (&[&str], &[&str]),
    (field, target_mark, tag): (&str, &str, &str),
) -> Res {
    let effective = oracle_effective_read(p_marks, t_marks);
    let read_expected = oracle_covers_target(&effective, target_mark, false);
    let action_expected = oracle_covers_target(&effective, target_mark, true);
    let token_principal = demo_principal(t_marks);
    let decide_msg = demo_action_msg(&format!("demo.decide_{field}"), &[("r", "r1")], "d1");
    let write_msg = demo_action_msg(&format!("demo.write_{field}"), &[("r", "r1")], "w1");
    let decide_tok = policies.issue(
        defs,
        &token_principal,
        &decide_msg,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: format!("dec-{field}-{tag}"),
            key,
        },
    )?;
    let write_tok = policies.issue(
        defs,
        &token_principal,
        &write_msg,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: format!("wr-{field}-{tag}"),
            key,
        },
    )?;
    let query_sees = local
        .query_with_token(query, Some(&write_tok), 10)
        .rows
        .first()
        .is_some_and(|found| found.values.contains_key(field));
    let overlay = wasm::Overlay {
        rows: vec![wasm::Patch {
            object_type: norn_ir::ObjectTypeName("demo.Record".into()),
            key: "r1".into(),
            values: BTreeMap::from([(field.to_owned(), RuntimeValue::from("patched"))]),
        }],
        ..wasm::Overlay::default()
    };
    let forked = local.fork_with_token(overlay, Some(&write_tok), 10);
    let fork_val = forked
        .query_with_token(query, Some(&write_tok), 10)
        .rows
        .first()
        .and_then(|found| found.values.get(field))
        .cloned();
    let label = format!("{field} {p_marks:?} {t_marks:?}");
    assert_eq!(query_sees, read_expected, "query {label}");
    assert_eq!(
        fork_val == Some(RuntimeValue::from("patched")),
        read_expected,
        "overlay {label}"
    );
    let decide_pf = local.preflight(&decide_msg, Some(&decide_tok), 10);
    let write_pf = local.preflight(&write_msg, Some(&write_tok), 10);
    assert_hierarchy_preview(
        &write_pf,
        &decide_pf,
        field,
        (read_expected, action_expected),
        &label,
    )
}

#[test]
fn trusted_parent_and_untrusted_child_matches_server_read_and_action_semantics() -> Res {
    const SETS: [&[&str]; 6] = [
        &[],
        &["pii"],
        &["pii.raw"],
        &["pii.top"],
        &["yard"],
        &["yard.c"],
    ];
    const TARGETS: [(&str, &str); 3] = [
        ("raw_field", "pii.raw"),
        ("top_field", "pii.top"),
        ("yard_field", "yard.c"),
    ];
    let key = SigningKey::from_bytes(&[37; 32]);
    let (bundle, policies) = hierarchy_consistency_fixture(&key)?;
    let defs = Definitions::from_json(&bundle)?;
    let row = wasm::Row {
        object_type: norn_ir::ObjectTypeName("demo.Record".into()),
        key: "r1".into(),
        version: 1,
        values: Some(BTreeMap::from([
            ("raw_field".into(), RuntimeValue::from("expected")),
            ("top_field".into(), RuntimeValue::from("expected")),
            ("yard_field".into(), RuntimeValue::from("expected")),
            ("flag".into(), RuntimeValue::from("init")),
        ])),
        markings: BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("raw_field".into(), BTreeSet::from(["pii.raw".to_owned()])),
            ("top_field".into(), BTreeSet::from(["pii.top".to_owned()])),
            ("yard_field".into(), BTreeSet::from(["yard.c".to_owned()])),
            ("flag".into(), BTreeSet::new()),
        ]),
    };
    let query: wasm::Query = serde_json::from_value(json!({
        "objectType": "demo.Record",
        "keys": ["r1"]
    }))?;
    let cases = (0_usize..SETS.len()).flat_map(|p| (0_usize..SETS.len()).map(move |t| (p, t)));
    norn_testkit::finite::check_oracle(cases, |(p_idx, t_idx)| -> Res {
        let p_marks = *SETS.get(p_idx).ok_or("principal marks")?;
        let t_marks = *SETS.get(t_idx).ok_or("token marks")?;
        let principal = demo_principal(p_marks);
        let local = LocalCell::load(&bundle, &demo_snapshot_json(principal, vec![row.clone()])?)?;
        let tag = format!("{p_idx}-{t_idx}");
        for (field, target_mark) in TARGETS {
            assert_hierarchy_field(
                (&local, &defs, &policies, &key),
                &query,
                (p_marks, t_marks),
                (field, target_mark, &tag),
            )?;
        }
        Ok(())
    })
}

#[derive(Debug, Clone, Copy)]
enum CaptureMode {
    UnknownLineage,
    MissingNoteLineage,
    UntrustedNote,
    Clean,
}

struct CaptureHost {
    row: wasm::Row,
    omit_note_lineage: bool,
}

impl CellHost for CaptureHost {
    type Event = ();
    type Command = ();
    type Input = ();
    type Error = wasm::ReadOnly;

    fn load(&self, key: &FactKey) -> Result<FactState, wasm::ReadOnly> {
        if key.object_type == self.row.object_type && key.key == self.row.key {
            Ok(FactState {
                version: FactVersion(self.row.version),
                values: self.row.values.clone(),
            })
        } else {
            Ok(FactState::default())
        }
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, wasm::ReadOnly> {
        if key.object_type != self.row.object_type
            || key.key != self.row.key
            || FactVersion(self.row.version) != version
        {
            return Ok(None);
        }
        let mut out = self.row.markings.get("").cloned().unwrap_or_default();
        if let Some(props) = properties {
            for prop in props {
                if self.omit_note_lineage && *prop == "note" {
                    return Ok(None);
                }
                let Some(found) = self.row.markings.get(*prop) else {
                    return Ok(None);
                };
                out.extend(found.iter().cloned());
            }
        }
        Ok(Some(out))
    }

    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn load_link(&self, _key: &LinkKey) -> Result<LinkState, wasm::ReadOnly> {
        Err(wasm::ReadOnly)
    }

    fn commit(
        &mut self,
        _commit: CellCommit<(), (), ()>,
    ) -> Result<CommitReceipt, CommitError<wasm::ReadOnly>> {
        Err(CommitError::Host(wasm::ReadOnly))
    }

    fn perform(&mut self) -> Result<Option<Performed<()>>, wasm::ReadOnly> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<()>>, wasm::ReadOnly> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<()>>, wasm::ReadOnly> {
        Ok(None)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), wasm::ReadOnly> {
        Err(wasm::ReadOnly)
    }
}

fn capture_mode_snapshot(mode: CaptureMode, caller: Principal) -> Res<wasm::Snapshot> {
    let key = FactKey::new("demo.Vault", "v1");
    let row = wasm::Row {
        object_type: norn_ir::ObjectTypeName("demo.Vault".into()),
        key: "v1".into(),
        version: 2,
        values: Some(BTreeMap::from([
            ("note".into(), RuntimeValue::from("SERVER-STORED-SECRET")),
            ("label".into(), RuntimeValue::from("OPEN-LABEL-BEFORE")),
        ])),
        markings: BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("note".into(), BTreeSet::new()),
            ("label".into(), BTreeSet::new()),
        ]),
    };
    let host = CaptureHost {
        row,
        omit_note_lineage: matches!(mode, CaptureMode::MissingNoteLineage),
    };
    match mode {
        CaptureMode::UnknownLineage => wasm::Snapshot::capture_with(
            &host,
            caller,
            std::slice::from_ref(&key),
            BTreeSet::new(),
            10,
            |_, _, _| {
                Ok(Some(BTreeMap::from([
                    (String::new(), BTreeSet::new()),
                    (
                        "note".into(),
                        BTreeSet::from(["norn.unknown-lineage".to_owned()]),
                    ),
                    ("label".into(), BTreeSet::new()),
                ])))
            },
        )
        .map_err(Into::into),
        CaptureMode::UntrustedNote => wasm::Snapshot::capture_with(
            &host,
            caller,
            std::slice::from_ref(&key),
            BTreeSet::new(),
            10,
            |_, _, _| {
                Ok(Some(BTreeMap::from([
                    (String::new(), BTreeSet::new()),
                    ("note".into(), BTreeSet::from(["untrusted.a".to_owned()])),
                    ("label".into(), BTreeSet::new()),
                ])))
            },
        )
        .map_err(Into::into),
        CaptureMode::MissingNoteLineage | CaptureMode::Clean => wasm::Snapshot::capture(
            &host,
            caller,
            std::slice::from_ref(&key),
            BTreeSet::new(),
            10,
        )
        .map_err(Into::into),
    }
}

fn check_captured_case(
    bundle: &str,
    defs: &Definitions,
    policies: &Policies,
    key: &SigningKey,
    mode: CaptureMode,
    held: &[&str],
    idx: usize,
) -> Res {
    let caller = demo_principal(held);
    let snapshot = capture_mode_snapshot(mode, caller.clone())?;
    let captured_row = snapshot.rows.first().ok_or("captured row")?;
    let cleared_expected = match mode {
        CaptureMode::UnknownLineage | CaptureMode::MissingNoteLineage => false,
        CaptureMode::UntrustedNote => held.contains(&"untrusted.a"),
        CaptureMode::Clean => true,
    };
    assert_eq!(
        captured_row
            .values
            .as_ref()
            .is_some_and(|values| values.contains_key("note")),
        cleared_expected,
        "captured strip {mode:?} {held:?}"
    );
    let req = demo_action_msg("demo.overwrite_note", &[("v", "v1")], "cap-1");
    let token = policies.issue(
        defs,
        &caller,
        &req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: format!("cap-{mode:?}-{idx}"),
            key,
        },
    )?;
    let local = LocalCell::load(bundle, &serde_json::to_string(&snapshot)?)?;
    let preflight = local.preflight(&req, Some(&token), 10);
    assert!(
        preflight.can_run,
        "{mode:?} {held:?}: {:?}",
        preflight.refusal
    );
    let preview = preflight
        .optimistic_preview
        .as_ref()
        .ok_or("missing preview")?;
    let note_change = preview
        .changes
        .iter()
        .find(|change| change.property == "note")
        .ok_or("note change")?;
    let label_change = preview
        .changes
        .iter()
        .find(|change| change.property == "label")
        .ok_or("label change")?;
    assert_eq!(label_change.after, RuntimeValue::from("OPEN-LABEL"));
    if cleared_expected {
        assert_eq!(
            preview.output.get("v").and_then(|obj| obj.get("note")),
            Some(&RuntimeValue::from("NEW-PUBLIC-VALUE"))
        );
        assert_eq!(note_change.after, RuntimeValue::from("NEW-PUBLIC-VALUE"));
        assert_eq!(preflight.masked_fields, Vec::<wasm::MaskedField>::new());
    } else {
        let expected_mark = match mode {
            CaptureMode::UntrustedNote => "untrusted.a",
            CaptureMode::UnknownLineage | CaptureMode::MissingNoteLineage | CaptureMode::Clean => {
                "norn.unknown-lineage"
            }
        };
        assert_eq!(
            preview.output.get("v").and_then(|obj| obj.get("note")),
            Some(&RuntimeValue::Null)
        );
        assert_eq!(note_change.before, RuntimeValue::Null);
        assert_eq!(note_change.after, RuntimeValue::Null);
        assert!(
            preflight.masked_fields.iter().any(|field| {
                field.pointer == "/v/note" && field.marking.as_str() == expected_mark
            }),
            "missing masked_fields {expected_mark}: {:?}",
            preflight.masked_fields
        );
    }
    Ok(())
}

#[test]
fn captured_snapshots_with_unknown_or_missing_lineage_mask_and_report_fields() -> Res {
    const MODES: [CaptureMode; 4] = [
        CaptureMode::UnknownLineage,
        CaptureMode::MissingNoteLineage,
        CaptureMode::UntrustedNote,
        CaptureMode::Clean,
    ];
    const CLEARANCES: [&[&str]; 2] = [&[], &["untrusted.a"]];
    let key = SigningKey::from_bytes(&[41; 32]);
    let (bundle, policies) = runtime_overwrite_fixture(&key)?;
    let defs = Definitions::from_json(&bundle)?;
    let cases = MODES
        .into_iter()
        .flat_map(|mode| (0_usize..CLEARANCES.len()).map(move |idx| (mode, idx)));
    norn_testkit::finite::check_oracle(cases, |(mode, idx)| -> Res {
        let held = *CLEARANCES.get(idx).ok_or("clearance")?;
        check_captured_case(&bundle, &defs, &policies, &key, mode, held, idx)
    })
}

fn object_and_interface_defs(text_ty: &Value) -> Value {
    let const_body = |val: &str| {
        json!({
            "lets": [{ "id": 0, "ty": text_ty, "op": { "kind": "const", "value": { "kind": "text", "value": val } } }],
            "result": 0
        })
    };
    let read_undeclared_body = json!({
        "lets": [{ "id": 0, "ty": text_ty, "op": { "kind": "read", "path": { "alias": "c", "property": "undeclared_prop" } } }],
        "result": 0
    });
    json!([
        {
            "kind": "interface",
            "payload": {
                "name": "demo.RootGuard",
                "markings": ["iface.root"],
                "properties": [{ "id": "guarded", "markings": ["iface.prop"] }]
            }
        },
        { "kind": "interface", "payload": { "name": "demo.ChildGuard", "extends": ["demo.RootGuard"] } },
        {
            "kind": "object",
            "payload": {
                "name": "demo.Chest",
                "markings": ["pii.secret"],
                "properties": {
                    "label": { "type": text_ty, "markings": [] },
                    "undeclared_prop": { "type": text_ty, "markings": ["ghost.undeclared"] }
                }
            }
        },
        { "kind": "object", "payload": { "name": "demo.SubChest", "extends": "demo.Chest", "properties": {} } },
        {
            "kind": "object",
            "payload": {
                "name": "demo.IfaceBox",
                "implements": ["demo.ChildGuard"],
                "properties": {
                    "label": { "type": text_ty, "markings": [] },
                    "guarded": { "type": text_ty, "markings": [] }
                }
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.create_subchest", "actionVersion": "2", "bindings": [{ "name": "chest", "objectType": "demo.SubChest", "mode": "produce" }] },
                "writes": [demo_text_write("chest", "demo.SubChest", "label", "demo.create_subchest.label", &const_body("PRODUCED-SECRET"))],
                "access": "demo.policy", "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.create_ifacebox", "actionVersion": "2", "bindings": [{ "name": "box", "objectType": "demo.IfaceBox", "mode": "produce" }] },
                "writes": [
                    demo_text_write("box", "demo.IfaceBox", "label", "demo.create_ifacebox.label", &const_body("IFACE-SECRET")),
                    demo_text_write("box", "demo.IfaceBox", "guarded", "demo.create_ifacebox.guarded", &const_body("IFACE-GUARDED"))
                ],
                "access": "demo.policy", "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.read_undeclared", "actionVersion": "2", "bindings": [{ "name": "c", "objectType": "demo.Chest", "mode": "pin" }] },
                "writes": [demo_text_write("c", "demo.Chest", "label", "demo.read_undeclared.label", &read_undeclared_body)],
                "access": "demo.policy", "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.write_undeclared", "actionVersion": "2", "bindings": [{ "name": "c", "objectType": "demo.Chest", "mode": "pin" }] },
                "writes": [demo_text_write("c", "demo.Chest", "undeclared_prop", "demo.write_undeclared.prop", &const_body("PUBLIC-INTO-GHOST"))],
                "access": "demo.policy", "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": {
                    "actionId": "demo.alias_hierarchy", "actionVersion": "2",
                    "bindings": [
                        { "name": "sub", "objectType": "demo.SubChest", "mode": "pin" },
                        { "name": "base", "objectType": "demo.Chest", "mode": "pin" }
                    ]
                },
                "writes": [
                    demo_text_write("sub", "demo.SubChest", "label", "demo.alias_hierarchy.sub", &const_body("SUB-VAL")),
                    demo_text_write("base", "demo.Chest", "label", "demo.alias_hierarchy.base", &const_body("BASE-VAL"))
                ],
                "access": "demo.policy", "scope": ["org"]
            }
        }
    ])
}

fn object_and_interface_fixture(key: &SigningKey) -> Res<(String, Policies)> {
    let text_ty = json!({ "kind": "text", "maxBytes": 64 });
    let markings = json!([
        { "id": "pii.secret", "label": "pii.secret", "severity": "high", "category": "privacy", "mask": { "kind": "redacted" } },
        { "id": "iface.root", "label": "iface.root", "severity": "low", "category": "privacy", "mask": { "kind": "redacted" } },
        { "id": "iface.prop", "label": "iface.prop", "severity": "low", "category": "privacy", "mask": { "kind": "redacted" } }
    ]);
    let definitions = object_and_interface_defs(&text_ty);
    let scope = BTreeMap::from([("org".to_owned(), "branch-1".to_owned())]);
    let cedar = "namespace demo {\n  entity Chest = { scope: Norn::Scope };\n  entity SubChest = { scope: Norn::Scope };\n  entity IfaceBox = { scope: Norn::Scope };\n}\nnamespace Norn {\n  entity Actor in [Role] = { scope: Scope };\n  action \"demo.create_subchest\", \"demo.alias_hierarchy\" appliesTo { principal: [Actor], resource: [demo::SubChest], context: { scope: Scope } };\n  action \"demo.create_ifacebox\" appliesTo { principal: [Actor], resource: [demo::IfaceBox], context: { scope: Scope } };\n  action \"demo.read_undeclared\", \"demo.write_undeclared\" appliesTo { principal: [Actor], resource: [demo::Chest], context: { scope: Scope } };\n}";
    let access: Vec<norn_ir::access::AccessIr> = serde_json::from_value(json!([{
        "accessVersion": "0.1",
        "policyId": "demo.policy",
        "rules": [
            { "ruleId": "allow_sub", "actions": ["demo.create_subchest", "demo.alias_hierarchy"], "resourceType": "demo.SubChest", "scope": { "dimensions": ["org"] }, "allOf": [{ "role": { "anyOf": ["operator"] } }] },
            { "ruleId": "allow_box", "actions": ["demo.create_ifacebox"], "resourceType": "demo.IfaceBox", "scope": { "dimensions": ["org"] }, "allOf": [{ "role": { "anyOf": ["operator"] } }] },
            { "ruleId": "allow_chest", "actions": ["demo.read_undeclared", "demo.write_undeclared"], "resourceType": "demo.Chest", "scope": { "dimensions": ["org"] }, "allOf": [{ "role": { "anyOf": ["operator"] } }] }
        ]
    }]))?;
    let policies = Policies::compile(cedar, &access, &scope)?;
    let pk = wasm::hex(key.verifying_key().as_bytes());
    let bundle = json!({
        "authoring": { "definitions": definitions },
        "markings": markings,
        "declassify": { "ledgerCategory": "demo" },
        "authz": { "key": pk, "policies": policies.hashes() },
        "scope": scope,
        "checkerReceipt": "norn-checker/receipt@2:object-interface"
    });
    Ok((bundle.to_string(), policies))
}

fn check_undeclared_static_marking(
    key: &SigningKey,
    bundle: &str,
    defs: &Definitions,
    policies: &Policies,
    chest_row: &wasm::Row,
) -> Res {
    let full = demo_principal(&["pii.secret", "iface.root", "iface.prop"]);
    let full_clearance = defs
        .catalog
        .clearance_label(&full.clearance)
        .map_err(|err| format!("{err:?}"))?;
    let ghost_label = defs.field_label(
        &norn_ir::ObjectTypeName("demo.Chest".into()),
        "undeclared_prop",
    );
    assert!(!defs.catalog.flows_to(&ghost_label, &full_clearance));
    let full_local = LocalCell::load(
        bundle,
        &demo_snapshot_json(full.clone(), vec![chest_row.clone()])?,
    )?;
    let read_req = demo_action_msg("demo.read_undeclared", &[("c", "c1")], "u1");
    let read_tok = policies.issue(
        defs,
        &full,
        &read_req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "read-u1".into(),
            key,
        },
    )?;
    let read_pf = full_local.preflight(&read_req, Some(&read_tok), 10);
    assert!(!read_pf.can_run);
    assert_eq!(
        read_pf.refusal.as_ref().map(|r| r.code.as_str()),
        Some("ifc.lineage")
    );
    let write_req = demo_action_msg("demo.write_undeclared", &[("c", "c1")], "u2");
    let write_tok = policies.issue(
        defs,
        &full,
        &write_req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "write-u2".into(),
            key,
        },
    )?;
    let write_pf = full_local.preflight(&write_req, Some(&write_tok), 10);
    assert!(write_pf.can_run, "{:?}", write_pf.refusal);
    let write_preview = write_pf.optimistic_preview.ok_or("write preview")?;
    assert_eq!(
        write_preview
            .output
            .get("c")
            .and_then(|obj| obj.get("undeclared_prop")),
        Some(&RuntimeValue::Null)
    );
    assert!(write_pf.masked_fields.iter().any(|field| {
        field.pointer == "/c/undeclared_prop" && field.marking.as_str() == "ghost.undeclared"
    }));
    Ok(())
}

fn check_canonical_hierarchy_aliasing(
    key: &SigningKey,
    bundle: &str,
    defs: &Definitions,
    policies: &Policies,
    chest_row: wasm::Row,
) -> Res {
    let sub_row = wasm::Row {
        object_type: norn_ir::ObjectTypeName("demo.SubChest".into()),
        key: "c1".into(),
        version: 1,
        values: Some(BTreeMap::from([(
            "label".into(),
            RuntimeValue::from("OLD-SUB"),
        )])),
        markings: BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("label".into(), BTreeSet::new()),
        ]),
    };
    let empty = demo_principal(&[]);
    let alias_local = LocalCell::load(
        bundle,
        &demo_snapshot_json(empty.clone(), vec![sub_row, chest_row])?,
    )?;
    let alias_req = demo_action_msg(
        "demo.alias_hierarchy",
        &[("sub", "c1"), ("base", "c1")],
        "al-1",
    );
    let alias_tok = policies.issue(
        defs,
        &empty,
        &alias_req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "alias-1".into(),
            key,
        },
    )?;
    let alias_pf = alias_local.preflight(&alias_req, Some(&alias_tok), 10);
    assert!(alias_pf.can_run, "{:?}", alias_pf.refusal);
    let alias_pointers: BTreeSet<&str> = alias_pf
        .masked_fields
        .iter()
        .map(|field| field.pointer.as_str())
        .collect();
    assert_eq!(
        alias_pointers,
        BTreeSet::from(["/sub/label", "/base/label"])
    );
    let alias_preview = alias_pf.optimistic_preview.ok_or("alias preview")?;
    assert_eq!(
        alias_preview
            .output
            .get("sub")
            .and_then(|obj| obj.get("label")),
        Some(&RuntimeValue::Null)
    );
    assert_eq!(
        alias_preview
            .output
            .get("base")
            .and_then(|obj| obj.get("label")),
        Some(&RuntimeValue::Null)
    );
    Ok(())
}

fn check_object_interface_overlay(
    local: &LocalCell,
    token: &wasm::CapabilityToken,
    queries: (&wasm::Query, &wasm::Query),
    (has_pii, has_root, has_prop): (bool, bool, bool),
) {
    let overlay = wasm::Overlay {
        rows: vec![
            wasm::Patch {
                object_type: norn_ir::ObjectTypeName("demo.SubChest".into()),
                key: "sc-overlay".into(),
                values: BTreeMap::from([("label".into(), RuntimeValue::from("OV-SUB"))]),
            },
            wasm::Patch {
                object_type: norn_ir::ObjectTypeName("demo.IfaceBox".into()),
                key: "bx-overlay".into(),
                values: BTreeMap::from([
                    ("label".into(), RuntimeValue::from("OV-BOX")),
                    ("guarded".into(), RuntimeValue::from("OV-GUARDED")),
                ]),
            },
        ],
        ..wasm::Overlay::default()
    };
    let forked = local.fork_with_token(overlay, Some(token), 10);
    let sub_ans = forked.query_with_token(queries.0, Some(token), 10);
    assert_eq!(sub_ans.rows.len(), usize::from(has_pii));
    let box_ans = forked.query_with_token(queries.1, Some(token), 10);
    assert_eq!(box_ans.rows.len(), usize::from(has_root));
    if let Some(found) = box_ans.rows.first() {
        assert_eq!(found.values.contains_key("guarded"), has_prop);
    }
}

fn check_object_interface_case(
    bundle: &str,
    defs: &Definitions,
    policies: &Policies,
    key: &SigningKey,
    queries: (&wasm::Query, &wasm::Query),
    held: usize,
) -> Res {
    const MARKS: [&str; 3] = ["pii.secret", "iface.root", "iface.prop"];
    let cleared: Vec<&str> = MARKS
        .iter()
        .enumerate()
        .filter(|(idx, _)| held & (1_usize << idx) != 0)
        .map(|(_, id)| *id)
        .collect();
    let caller = demo_principal(&cleared);
    let flags = (
        held & 1_usize != 0,
        held & 2_usize != 0,
        held & 4_usize != 0,
    );
    let local = LocalCell::load(bundle, &demo_snapshot_json(caller.clone(), Vec::new())?)?;
    let sub_req = demo_action_msg("demo.create_subchest", &[("chest", "sc-1")], "s1");
    let sub_tok = policies.issue(
        defs,
        &caller,
        &sub_req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: format!("sub-{held}"),
            key,
        },
    )?;
    let sub_pf = local.preflight(&sub_req, Some(&sub_tok), 10);
    assert!(sub_pf.can_run, "{held:03b}: {:?}", sub_pf.refusal);
    let sub_preview = sub_pf.optimistic_preview.as_ref().ok_or("sub preview")?;
    assert_eq!(
        sub_preview
            .output
            .get("chest")
            .and_then(|obj| obj.get("label")),
        Some(&if flags.0 {
            RuntimeValue::from("PRODUCED-SECRET")
        } else {
            RuntimeValue::Null
        })
    );
    assert_eq!(sub_pf.masked_fields.is_empty(), flags.0);
    let box_req = demo_action_msg("demo.create_ifacebox", &[("box", "bx-1")], "b1");
    let box_tok = policies.issue(
        defs,
        &caller,
        &box_req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: format!("box-{held}"),
            key,
        },
    )?;
    let box_pf = local.preflight(&box_req, Some(&box_tok), 10);
    assert!(box_pf.can_run, "{held:03b}: {:?}", box_pf.refusal);
    let box_preview = box_pf.optimistic_preview.as_ref().ok_or("box preview")?;
    assert_eq!(
        box_preview
            .output
            .get("box")
            .and_then(|obj| obj.get("label")),
        Some(&if flags.1 {
            RuntimeValue::from("IFACE-SECRET")
        } else {
            RuntimeValue::Null
        })
    );
    assert_eq!(
        box_preview
            .output
            .get("box")
            .and_then(|obj| obj.get("guarded")),
        Some(&if flags.1 && flags.2 {
            RuntimeValue::from("IFACE-GUARDED")
        } else {
            RuntimeValue::Null
        })
    );
    check_object_interface_overlay(&local, &sub_tok, queries, flags);
    Ok(())
}

#[test]
fn object_interface_and_undeclared_static_markings_fail_closed() -> Res {
    let key = SigningKey::from_bytes(&[43; 32]);
    let (bundle, policies) = object_and_interface_fixture(&key)?;
    let defs = Definitions::from_json(&bundle)?;
    let sub_query: wasm::Query = serde_json::from_value(json!({
        "objectType": "demo.SubChest",
        "keys": ["sc-overlay"]
    }))?;
    let box_query: wasm::Query = serde_json::from_value(json!({
        "objectType": "demo.IfaceBox",
        "keys": ["bx-overlay"]
    }))?;
    norn_testkit::finite::check_oracle(0_usize..8, |held| -> Res {
        check_object_interface_case(
            &bundle,
            &defs,
            &policies,
            &key,
            (&sub_query, &box_query),
            held,
        )
    })?;
    let chest_row = wasm::Row {
        object_type: norn_ir::ObjectTypeName("demo.Chest".into()),
        key: "c1".into(),
        version: 1,
        values: Some(BTreeMap::from([
            ("label".into(), RuntimeValue::from("OLD-CHEST")),
            ("undeclared_prop".into(), RuntimeValue::from("OLD-GHOST")),
        ])),
        markings: BTreeMap::from([
            (String::new(), BTreeSet::new()),
            ("label".into(), BTreeSet::new()),
            ("undeclared_prop".into(), BTreeSet::new()),
        ]),
    };
    check_undeclared_static_marking(&key, &bundle, &defs, &policies, &chest_row)?;
    check_canonical_hierarchy_aliasing(&key, &bundle, &defs, &policies, chest_row)
}

#[derive(Debug, Clone, Copy)]
enum AbsentOptionalMode {
    CleanAbsent,
    SiblingUnknownLineage,
    StoredWithheldNote,
    StoredMissingLineageNote,
}

fn ticket_closed_law(text_ty: &Value, bool_ty: &Value) -> Value {
    json!({
        "ruleId": "demo.ticket.closed_has_note",
        "ruleVersion": "3",
        "params": {},
        "output": bool_ty,
        "slice": [{ "name": "self", "objectType": "demo.Ticket", "key": "triggerObject" }],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    { "id": 0, "ty": text_ty, "op": { "kind": "read", "path": { "alias": "self", "property": "status" } } },
                    { "id": 1, "ty": text_ty, "op": { "kind": "const", "value": { "kind": "text", "value": "closed" } } },
                    { "id": 2, "ty": bool_ty, "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 } },
                    { "id": 3, "ty": bool_ty, "op": { "kind": "exists", "path": { "alias": "self", "property": "resolved_note" } } },
                    { "id": 4, "ty": bool_ty, "op": { "kind": "bin", "fun": "or", "lhs": 2, "rhs": 3 } }
                ],
                "result": 4
            }
        }
    })
}

fn absent_optional_fixture(key: &SigningKey) -> Res<(String, Policies)> {
    let text_ty = json!({ "kind": "text", "maxBytes": 64 });
    let opt_text = json!({ "kind": "option", "inner": text_ty });
    let bool_ty = json!({ "kind": "bool" });
    let markings = json!([
        { "id": "untrusted.a", "label": "untrusted.a", "severity": "low", "category": "untrusted", "mask": { "kind": "redacted" } }
    ]);
    let text_body = |val: &str| {
        json!({
            "lets": [{ "id": 0, "ty": text_ty, "op": { "kind": "const", "value": { "kind": "text", "value": val } } }],
            "result": 0
        })
    };
    let definitions = json!([
        {
            "kind": "object",
            "payload": {
                "name": "demo.Ticket",
                "properties": {
                    "status": { "type": text_ty, "markings": [] },
                    "resolved_note": { "type": opt_text, "markings": [] },
                    "secret_note": { "type": opt_text, "markings": [] }
                },
                "invariants": [ticket_closed_law(&text_ty, &bool_ty)]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.resolve_ticket", "actionVersion": "2", "bindings": [{ "name": "t", "objectType": "demo.Ticket", "mode": "pin" }] },
                "writes": [
                    demo_text_write("t", "demo.Ticket", "status", "demo.resolve_ticket.status", &text_body("closed")),
                    demo_text_write("t", "demo.Ticket", "resolved_note", "demo.resolve_ticket.note", &text_body("RESOLVED-OK"))
                ],
                "access": "demo.policy", "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.touch_status", "actionVersion": "2", "bindings": [{ "name": "t", "objectType": "demo.Ticket", "mode": "pin" }] },
                "writes": [
                    demo_text_write("t", "demo.Ticket", "status", "demo.touch_status.status", &text_body("triaged"))
                ],
                "access": "demo.policy", "scope": ["org"]
            }
        },
        {
            "kind": "action",
            "payload": {
                "contract": { "actionId": "demo.overwrite_secret", "actionVersion": "2", "bindings": [{ "name": "t", "objectType": "demo.Ticket", "mode": "pin" }] },
                "writes": [
                    demo_text_write("t", "demo.Ticket", "secret_note", "demo.overwrite_secret.note", &text_body("PUBLIC-OVERWRITE"))
                ],
                "access": "demo.policy", "scope": ["org"]
            }
        }
    ]);
    demo_bundle(
        key,
        "Ticket",
        &[
            "demo.resolve_ticket",
            "demo.touch_status",
            "demo.overwrite_secret",
        ],
        &markings,
        &definitions,
        false,
    )
}

fn capture_absent_optional_snapshot(
    mode: AbsentOptionalMode,
    caller: Principal,
) -> Res<wasm::Snapshot> {
    let key = FactKey::new("demo.Ticket", "t1");
    let mut values = BTreeMap::from([("status".into(), RuntimeValue::from("open"))]);
    let mut markings = BTreeMap::from([
        (String::new(), BTreeSet::new()),
        ("status".into(), BTreeSet::new()),
    ]);
    match mode {
        AbsentOptionalMode::CleanAbsent => {}
        AbsentOptionalMode::SiblingUnknownLineage => {
            values.insert("secret_note".into(), RuntimeValue::from("TOP-SECRET"));
            markings.insert(
                "secret_note".into(),
                BTreeSet::from(["norn.unknown-lineage".to_owned()]),
            );
        }
        AbsentOptionalMode::StoredWithheldNote => {
            values.insert("resolved_note".into(), RuntimeValue::from("SECRET-OLD"));
            markings.insert(
                "resolved_note".into(),
                BTreeSet::from(["untrusted.a".to_owned()]),
            );
        }
        AbsentOptionalMode::StoredMissingLineageNote => {
            values.insert("resolved_note".into(), RuntimeValue::from("LOST-OLD"));
        }
    }
    let host = CaptureHost {
        row: wasm::Row {
            object_type: norn_ir::ObjectTypeName("demo.Ticket".into()),
            key: "t1".into(),
            version: 1,
            values: Some(values),
            markings,
        },
        omit_note_lineage: false,
    };
    wasm::Snapshot::capture(
        &host,
        caller,
        std::slice::from_ref(&key),
        BTreeSet::new(),
        10,
    )
    .map_err(Into::into)
}

fn seeded_ticket_cell() -> Res<treasury::Cell> {
    let ticket_type = json!({
        "name": "demo.Ticket",
        "properties": [
            { "id": "status", "type": { "kind": "text" }, "constraints": { "nullable": false }, "markings": [] },
            { "id": "resolved_note", "type": { "kind": "text" }, "constraints": { "nullable": true }, "markings": [] },
            { "id": "secret_note", "type": { "kind": "text" }, "constraints": { "nullable": true }, "markings": [] }
        ]
    });
    let types = json!([ticket_type]);
    let set = json!([{
        "irVersion": "0.1", "artifactId": "demo.Ticket.entity", "kind": "entity",
        "namespace": "demo", "name": "demo.Ticket.entity", "version": "1.0.0",
        "lifecycle": "draft", "scope": {}, "dependencies": [], "provenance": { "source": "system" },
        "payload": { "entityVersion": "2.0", "objectType": ticket_type }
    }]);
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.extend(serde_json::from_value::<Vec<norn_ir::ObjectTypeDef>>(
        types,
    )?);
    let cs = String::from_utf8(RuntimeValue::from_json(set)?.canonical_json()?)?;
    let model = norn_cell::Model::from_definitions(&defs, &[])?;
    let mut store = norn_cell::HostStore::open_in_memory(model.clone())?;
    let install =
        json!({ "canonicalSet": cs, "receiptSha256": "ticket", "diff": {}, "installedAt": 1 });
    store.install_definitions(
        model,
        serde_json::from_value(install)?,
        Some(0),
        treasury::SCOPE,
    )?;
    let mut cell = norn_cell::SqliteCell::new(store, treasury::SCOPE, |_| ())?;
    let mut commit = CellCommit::empty();
    commit.writes.push(FactWrite {
        key: FactKey::new("demo.Ticket", "t1"),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: BTreeMap::from([("status".into(), RuntimeValue::from("open"))]),
        },
    });
    cell.commit(commit)?;
    Ok(cell)
}

fn assert_resolved_preview_unmasked(preflight: &wasm::Preflight, label: &str) -> Res {
    assert!(preflight.can_run, "{label}: {:?}", preflight.refusal);
    assert_eq!(
        preflight.masked_fields,
        Vec::<wasm::MaskedField>::new(),
        "{label}"
    );
    let preview = preflight
        .optimistic_preview
        .as_ref()
        .ok_or("missing preview")?;
    assert_eq!(
        preview
            .output
            .get("t")
            .and_then(|obj| obj.get("resolved_note")),
        Some(&RuntimeValue::from("RESOLVED-OK")),
        "{label}"
    );
    let change = preview
        .changes
        .iter()
        .find(|change| change.property == "resolved_note")
        .ok_or("resolved_note change")?;
    assert_eq!(change.before, RuntimeValue::Null, "{label}");
    assert_eq!(change.after, RuntimeValue::from("RESOLVED-OK"), "{label}");
    Ok(())
}

fn check_absent_optional_snapshot_case(
    bundle: &str,
    defs: &Definitions,
    policies: &Policies,
    key: &SigningKey,
    mode: AbsentOptionalMode,
    direct_decide: bool,
) -> Res {
    let caller = demo_principal(&[]);
    let snapshot = capture_absent_optional_snapshot(mode, caller.clone())?;
    let local = LocalCell::load(bundle, &serde_json::to_string(&snapshot)?)?;
    let host = snapshot.host();
    let run_action = |action_id: &str, nonce: &str| -> Res<wasm::Preflight> {
        let req = demo_action_msg(action_id, &[("t", "t1")], nonce);
        let tok = policies.issue(
            defs,
            &caller,
            &req,
            Grant {
                now_ms: 10,
                ttl_ms: 20,
                nonce: nonce.into(),
                key,
            },
        )?;
        if direct_decide {
            let ctx = Ctx {
                defs,
                host: &host,
                principal: &caller,
                consumed: &snapshot.consumed,
                now_ms: 10,
                authz: policies,
                withheld: &|_| false,
            };
            Ok(wasm::decide(&ctx, &req).preflight)
        } else {
            Ok(local.preflight(&req, Some(&tok), 10))
        }
    };
    let resolve_pf = run_action(
        "demo.resolve_ticket",
        &format!("res-{mode:?}-{direct_decide}"),
    )?;
    let touch_pf = run_action(
        "demo.touch_status",
        &format!("tch-{mode:?}-{direct_decide}"),
    )?;
    match mode {
        AbsentOptionalMode::CleanAbsent => {
            assert_resolved_preview_unmasked(&resolve_pf, "clean resolve")?;
            assert!(touch_pf.can_run, "clean touch: {:?}", touch_pf.refusal);
        }
        AbsentOptionalMode::SiblingUnknownLineage => {
            assert_resolved_preview_unmasked(&resolve_pf, "sibling resolve")?;
            assert!(touch_pf.can_run, "sibling touch: {:?}", touch_pf.refusal);
            let secret_pf = run_action(
                "demo.overwrite_secret",
                &format!("sec-{mode:?}-{direct_decide}"),
            )?;
            assert!(secret_pf.can_run, "{:?}", secret_pf.refusal);
            let preview = secret_pf.optimistic_preview.ok_or("secret preview")?;
            assert_eq!(
                preview
                    .output
                    .get("t")
                    .and_then(|obj| obj.get("secret_note")),
                Some(&RuntimeValue::Null)
            );
            assert!(secret_pf.masked_fields.iter().any(|field| {
                field.pointer == "/t/secret_note"
                    && field.marking.as_str() == "norn.unknown-lineage"
            }));
        }
        AbsentOptionalMode::StoredWithheldNote => {
            assert!(!resolve_pf.can_run);
            assert_eq!(
                resolve_pf.refusal.as_ref().map(|r| r.code.as_str()),
                Some("ifc.uncleared")
            );
            assert!(!touch_pf.can_run);
            assert_eq!(
                touch_pf.refusal.as_ref().map(|r| r.code.as_str()),
                Some("ifc.uncleared")
            );
        }
        AbsentOptionalMode::StoredMissingLineageNote => {
            assert!(!resolve_pf.can_run);
            assert_eq!(
                resolve_pf.refusal.as_ref().map(|r| r.code.as_str()),
                Some("ifc.lineage")
            );
            assert!(!touch_pf.can_run);
            assert_eq!(
                touch_pf.refusal.as_ref().map(|r| r.code.as_str()),
                Some("ifc.lineage")
            );
        }
    }
    Ok(())
}

#[test]
fn absent_optional_property_writes_and_laws_work_on_snapshot_and_sqlite() -> Res {
    const MODES: [AbsentOptionalMode; 4] = [
        AbsentOptionalMode::CleanAbsent,
        AbsentOptionalMode::SiblingUnknownLineage,
        AbsentOptionalMode::StoredWithheldNote,
        AbsentOptionalMode::StoredMissingLineageNote,
    ];
    let key = SigningKey::from_bytes(&[47; 32]);
    let (bundle, policies) = absent_optional_fixture(&key)?;
    let defs = Definitions::from_json(&bundle)?;
    let cases = MODES
        .into_iter()
        .flat_map(|mode| [false, true].into_iter().map(move |direct| (mode, direct)));
    norn_testkit::finite::check_oracle(cases, |(mode, direct)| {
        check_absent_optional_snapshot_case(&bundle, &defs, &policies, &key, mode, direct)
    })?;
    let cell = seeded_ticket_cell()?;
    let caller = demo_principal(&[]);
    let ctx = Ctx {
        defs: &defs,
        host: &cell,
        principal: &caller,
        consumed: &BTreeSet::new(),
        now_ms: 10,
        authz: &policies,
        withheld: &|_| false,
    };
    let resolve_req = demo_action_msg("demo.resolve_ticket", &[("t", "t1")], "sql-res");
    let touch_req = demo_action_msg("demo.touch_status", &[("t", "t1")], "sql-tch");
    assert_resolved_preview_unmasked(
        &wasm::decide(&ctx, &resolve_req).preflight,
        "sqlite resolve",
    )?;
    let sql_touch = wasm::decide(&ctx, &touch_req).preflight;
    assert!(sql_touch.can_run, "sqlite touch: {:?}", sql_touch.refusal);
    let ticket_key = FactKey::new("demo.Ticket", "t1");
    let captured = wasm::Snapshot::capture(
        &cell,
        caller.clone(),
        std::slice::from_ref(&ticket_key),
        BTreeSet::new(),
        10,
    )?;
    let local = LocalCell::load(&bundle, &serde_json::to_string(&captured)?)?;
    let tok = policies.issue(
        &defs,
        &caller,
        &resolve_req,
        Grant {
            now_ms: 10,
            ttl_ms: 20,
            nonce: "sql-cap".into(),
            key: &key,
        },
    )?;
    assert_resolved_preview_unmasked(
        &local.preflight(&resolve_req, Some(&tok), 10),
        "sqlite captured resolve",
    )
}
