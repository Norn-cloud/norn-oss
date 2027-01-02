use ed25519_dalek::SigningKey;
use norn_cell_wasm::{
    self as wasm, ActionMsg, Ctx, Definitions, Grant, LocalCell, Policies, Principal,
};
use norn_ir::RuntimeValue;
use norn_ir::v2::claims::BindingMode;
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
fn a_new_record_that_needs_a_link_is_left_to_the_server() -> Res {
    let (definitions, _) = fixture(&SigningKey::from_bytes(&[7; 32]));
    let plain = Definitions::from_json(&definitions)?;
    let makes = |id: &str, linked: &str| {
        let action = plain.actions.get(id);
        let bindings = action.map(|action| &action.def.contract.bindings);
        bindings
            .into_iter()
            .flatten()
            .any(|held| held.mode == BindingMode::Produce && held.object_type.as_str() == linked)
    };
    let count = "treasury.CashCount";
    let reconcile = plain.actions.get("treasury.reconcile_count");
    assert!(makes("treasury.reconcile_count", count));
    let runs = reconcile.map(|action| plain.unsupported_wasm_clause(action));
    assert_eq!(runs, Some(None));
    let types = [count, "treasury.CashShift", "treasury.CashDrawer"];
    norn_testkit::finite::check_oracle(types, |linked| {
        let mut bundle: Value = from_str(&definitions)?;
        bundle["authoring"]["definitions"]
            .as_array_mut()
            .ok_or("definitions")?
            .push(json!({"kind": wasm::CHANGE_RULES,
                "payload": {"objectTypes": [], "linkedTypes": [linked]}}));
        let defs = Definitions::from_json(&bundle.to_string())?;
        for (id, action) in &plain.actions {
            let before = plain.unsupported_wasm_clause(action);
            let held = defs.actions.get(id).ok_or("action")?;
            let after = defs.unsupported_wasm_clause(held);
            let expected = before.or_else(|| makes(id, linked).then_some(wasm::CHANGE_RULES));
            assert_eq!(after, expected, "{linked} {id}");
        }
        Ok(())
    })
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
