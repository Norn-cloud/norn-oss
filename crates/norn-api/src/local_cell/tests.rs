//! Unit tests for `LocalCell` actor scoping, fail-closed `AccessIR` policy
//! evaluation, definitions/policy epoch atomicity, and base/app layer isolation.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::sync::{Arc, RwLock};

use norn_ir::access::{
    AccessCondition, AccessIr, AccessLiteral, AccessRule, AccessScope, PolicyRoot,
    ResourceCompareOp, ResourceCondition, ResourceOperand, RoleCondition, ScopeDimension,
};
use norn_ir::{ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::{ActionAuthzRequest, ActionDenial, FactKey};
use serde_json::json;
use serde_json::value::RawValue;

use crate::actions::{ActionAnswer, ActionCallOutcome, ActionQuery};
use crate::authz::{AccessRequest, Authorizer as _, Operation};
use crate::clock::Clock as _;
use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};

use super::access_eval::PolicySnapshot;
use super::policy::{LocalPolicy, with_actor};
use super::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};

type TestResult = Result<(), Box<dyn Error>>;

fn refusal_err(r: &Refusal) -> String {
    format!("{}: {} ({}) {r:?}", r.code, r.message, r.explanation)
}

fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}

fn demo_scope_map() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".into(), "org_demo".into()),
        ("environmentId".into(), "dev".into()),
    ])
}

fn raw_artifact(value: &serde_json::Value) -> Result<Box<RawValue>, Box<dyn Error>> {
    Ok(RawValue::from_string(value.to_string())?)
}

fn demo_artifact(
    id: &str,
    kind: &str,
    name: &str,
    payload: &serde_json::Value,
) -> serde_json::Value {
    json!({"artifactId":id,"kind":kind,"name":name,"payload":payload,"namespace":"demo","dependencies":[],"irVersion":"0.1","lifecycle":"draft","version":"0.1.0","scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"authoring_sdk","sourcePath":"demo.ts"}})
}

fn sample_entity_json() -> serde_json::Value {
    demo_artifact(
        "demo.Item.entity",
        "entity",
        "Item",
        &json!({"entityVersion":"2.0","objectType":{"name":"demo.Item","identity":[{"name":"primary","properties":["item_id"]}],"properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"tier","type":{"kind":"text"}},{"id":"priority","type":{"kind":"integer"}}]}}),
    )
}

fn sample_action_json(access_artifact_id: Option<&str>) -> serde_json::Value {
    let mut payload = json!({"actionId":"demo.item.upsert","title":"Upsert item","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"effectProgram":{"entityArtifactId":"demo.Item.entity","entityArtifactVersion":"0.1.0","kind":"upsert_input_object","objectIdField":"item_id","objectKind":"demo.Item"},"inputSchema":{"additionalProperties":false,"type":"object","properties":{"item_id":{"type":"string"},"tier":{"type":"string"},"priority":{"type":"integer"}},"required":["item_id","tier","priority"]},"outputSchema":{"additionalProperties":false,"type":"object","properties":{"item_id":{"type":"string"}},"required":["item_id"]},"writes":[{"change":"created","entityKind":"demo.Item"},{"change":"modified","entityKind":"demo.Item"}]});
    if let Some(id) = access_artifact_id {
        payload["access"] = json!({"artifactId":id,"version":"0.1.0"});
    }
    demo_artifact("demo.item.upsert.action", "action", "Upsert item", &payload)
}

fn policy_artifact_json(policy: &AccessIr) -> Result<serde_json::Value, Box<dyn Error>> {
    Ok(demo_artifact(
        "demo.item.access.policy",
        "policy",
        "Item access",
        &serde_json::to_value(PolicyRoot::Access(policy.clone()))?,
    ))
}

fn build_policy_from_rule(
    rule: AccessRule,
) -> Result<(LocalPolicy, norn_ir::ActionRoot), Box<dyn Error>> {
    let action_val = sample_action_json(Some("demo.item.access.policy"));
    let policy_val = policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![rule]))?;
    let canonical = serde_json::to_string(&json!([sample_entity_json(), action_val, policy_val]))?;
    let snapshot =
        PolicySnapshot::from_canonical_set(&canonical).map_err(|err| refusal_err(&err))?;
    Ok((
        LocalPolicy {
            scope: demo_scope(),
            policies: Arc::new(RwLock::new(Arc::new(snapshot))),
        },
        serde_json::from_value(action_val["payload"].clone())?,
    ))
}

fn base_rule(all_of: Vec<AccessCondition>) -> AccessRule {
    AccessRule {
        rule_id: "r1".into(),
        actions: vec!["demo.item.upsert".into()],
        resource_type: ObjectTypeName("demo.Item".into()),
        scope: AccessScope {
            dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
        },
        all_of,
    }
}

#[test]
fn independently_open_handles_refresh_newly_governed_action() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shared.sqlite");
    let initial_app = [
        raw_artifact(&sample_entity_json())?,
        raw_artifact(&sample_action_json(None))?,
    ];
    let open = |packs: &LocalCellPacks<'_>| {
        LocalCell::open_file(&path, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, packs)
            .map_err(|error| refusal_err(&error))
    };
    let first = open(&LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &initial_app,
    })?;
    let second = open(&LocalCellPacks::default())?;
    let member = LocalActor::new("member", vec!["member".to_owned()]);
    let admin = LocalActor::new("admin", vec!["admin".to_owned()]);
    let invoke = |actor: &LocalActor, action: &str, key: &str| {
        second.call_action(
            &action_query(None),
            Some(actor),
            action,
            &json!({
                "input": {"item_id": key, "tier": "gold", "priority": 5}, "idempotencyKey": key
            })
            .to_string(),
        )
    };
    let original = "demo.item.upsert";
    let replacement = "demo.item.replace";
    invoke(&member, original, "before").map_err(|error| refusal_err(&error))?;
    let mut action = sample_action_json(Some("demo.item.access.policy"));
    *action.pointer_mut("/payload/actionId").ok_or("action id")? = json!(replacement);
    let mut rule = base_rule(vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["admin".to_owned()],
    })]);
    rule.actions = vec![replacement.to_owned()];
    let policy = policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![rule]))?;
    let expected = first
        .active_definitions_version()
        .map_err(|error| refusal_err(&error))?
        .ok_or("version")?;
    let body = json!({"artifacts": [action, policy], "expectedVersion": expected}).to_string();
    super::AFTER_ACTION_AUTHORITY.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |_| {
            let applied =
                first.apply_definitions(&scope_query(), Some(&LocalActor::owner("owner")), &body);
            assert!(
                applied.is_ok(),
                "{:?}",
                applied.err().map(|error| refusal_err(&error))
            );
        }));
    });
    let stale = invoke(&member, original, "raced")
        .err()
        .ok_or("stale call committed")?;
    assert_eq!(stale.code, "defs.stale", "{}", refusal_err(&stale));
    let denied = invoke(&member, replacement, "after")
        .err()
        .ok_or("revoked member committed")?;
    assert_eq!(denied.code, "authz.denied", "{}", refusal_err(&denied));
    let answer = invoke(&admin, replacement, "after").map_err(|error| refusal_err(&error))?;
    let ActionAnswer::Receipt(receipt) = answer else {
        return Err("an ungated call commits".into());
    };
    assert_eq!(receipt.outcome, ActionCallOutcome::Committed);
    Ok(())
}

#[test]
fn local_cell_rejects_duplicate_base_ids_and_app_reserved_spoofing() -> TestResult {
    let mut reserved = sample_entity_json();
    reserved["artifactId"] = json!("core.spoof.entity");
    reserved["namespace"] = json!("core");
    reserved["scope"] = json!({});
    reserved["lifecycle"] = json!("active");
    reserved["payload"]["objectType"]["name"] = json!("core.Spoof");
    let raw_reserved = raw_artifact(&reserved)?;

    let duplicates = [raw_reserved.clone(), raw_reserved];
    for packs in [
        LocalCellPacks {
            base_artifacts: &duplicates,
            app_artifacts: &[],
        },
        LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &duplicates[..1],
        },
    ] {
        assert!(LocalCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs).is_err());
    }
    Ok(())
}

#[test]
fn normal_api_declared_till_reads_allow_manager_and_refuse_standard_roles() -> TestResult {
    let docs = role_read_documents("store_manager")?;
    let docs = serde_json::to_string(&docs)?
        .replace("demo.Item", "hr.CashTillShift")
        .replace("priority", "expected");
    let cell = open_cell(&serde_json::from_str::<Vec<_>>(&docs)?)?;
    let scope = scope_query();
    let query = action_query(None);
    let member = LocalActor::new("cashier", vec!["member".to_owned(), "cashier".to_owned()]);
    let body = json!({"input": {"item_id": "synthetic-till", "tier": "gold", "expected": 12345}, "idempotencyKey": "synthetic-till"}).to_string();
    cell.call_action(&query, Some(&member), "demo.item.upsert", &body)
        .map_err(|err| refusal_err(&err))?;
    let manager = LocalActor::new("manager", vec!["store_manager".to_owned()]);
    let point = |scope: &ScopeQuery, actor: &LocalActor| {
        cell.get_object(scope, Some(actor), "hr.CashTillShift", "synthetic-till")
    };
    let list = |actor: &LocalActor| {
        cell.query_objects(
            &scope,
            Some(actor),
            "hr.CashTillShift",
            &crate::object_query::ObjectQueryParams::default(),
        )
    };
    let object = point(&scope, &manager).map_err(|e| refusal_err(&e))?;
    let page = list(&manager).map_err(|e| refusal_err(&e))?;
    assert!(serde_json::to_string(&object)?.contains("expected"));
    assert!(serde_json::to_string(&page)?.contains("expected"));
    for role in ["viewer", "member", "cashier", "admin", "owner"] {
        let actor = LocalActor::new("cashier", vec![role.to_owned()]);
        for refusal in [point(&scope, &actor).err(), list(&actor).err()] {
            let refusal = refusal.ok_or("declared read policy must refuse")?;
            let payload = refusal_err(&refusal);
            for private in ["expected", "12345", "gold", "synthetic-till"] {
                assert!(!payload.contains(private));
            }
        }
    }
    let other_scope = ScopeQuery {
        org_id: Some("other".to_owned()),
        environment_id: scope.environment_id,
    };
    assert!(point(&other_scope, &manager).is_err());
    Ok(())
}

/// A seed upsert, an inspect action reading `demo.Item` by key slice or by
/// aggregate, and a read policy: managers read only `priority == 5` rows,
/// auditors read every row.
fn inspect_documents(aggregate: bool) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    let mut entity = sample_entity_json();
    let properties = entity["payload"]["objectType"]["properties"]
        .as_array_mut()
        .ok_or("properties")?;
    properties.push(json!({"id":"source_id", "type":{"kind":"text"}}));
    let priority = properties
        .iter_mut()
        .find(|p| p.get("id").and_then(serde_json::Value::as_str) == Some("priority"))
        .ok_or("priority")?;
    priority["type"] = json!({"kind":"integer", "additivity":{"kind":"additive"}});
    let mut seed = sample_action_json(None);
    seed["payload"]["inputSchema"]["properties"]["source_id"] = json!({"type":"string"});
    seed["payload"]["inputSchema"]["required"]
        .as_array_mut()
        .ok_or("required")?
        .push(json!("source_id"));
    let mut inspect = seed.clone();
    inspect["artifactId"] = json!("demo.item.inspect.action");
    inspect["payload"]["actionId"] = json!("demo.item.inspect");
    inspect["payload"]["sliceReadPolicy"] = json!("explicit_grant");
    if aggregate {
        inspect["payload"]["aggregates"] = json!([
            {"name":"rows", "objectType":"demo.Item", "filter":{"tier":"tier"}, "aggregate":{"kind":"count"}, "maxItems":10},
            {"name":"total", "objectType":"demo.Item", "filter":{"tier":"tier"}, "aggregate":{"kind":"sum","property":"priority"}, "maxItems":10}
        ]);
        inspect["payload"]["preconditions"] =
            json!(["aggregates.rows == 1 and aggregates.total == 5"]);
    } else {
        inspect["payload"]["slice"] = json!([{"name":"source", "objectType":"demo.Item",
            "key":{"property":{"from":"input","property":"source_id"}}}]);
        inspect["payload"]["preconditions"] = json!(["slice.source.priority == 5"]);
    }
    let rule = read_rule(
        "r1",
        &["manager"],
        Some(("priority", AccessLiteral::Long(5))),
    );
    let full = read_rule("auditor.full", &["auditor"], None);
    let policy = policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![rule, full]))?;
    Ok(vec![entity, seed, inspect, policy])
}

#[test]
fn action_slice_and_aggregate_reads_require_the_declared_read_grant() -> TestResult {
    for aggregate in [false, true] {
        let cell = open_cell(&inspect_documents(aggregate)?)?;
        let query = action_query(None);
        let invoke =
            |actor: &LocalActor, action: &str, id: &str, source: &str, priority: i64, key: &str| {
                cell.call_action(&query, Some(actor), action, &json!({
                "input": {"item_id": id, "source_id": source, "tier": "gold", "priority": priority},
                "idempotencyKey": key
            }).to_string())
            };
        let member = LocalActor::new("cashier", vec!["member".to_owned()]);
        let seed = |id, priority, key| {
            invoke(&member, "demo.item.upsert", id, id, priority, key).map_err(|e| refusal_err(&e))
        };
        let inspect =
            |actor, id, source, key: &str| invoke(actor, "demo.item.inspect", id, source, 7, key);
        seed("secret", 5, "seed")?;
        let denied = ["secret", "absent"].map(|source| {
            let refusal = inspect(&member, "copy", source, &format!("denied-{source}"))
                .err()
                .ok_or("unreadable action input")?;
            assert_eq!(refusal.code, "authz.denied");
            Ok::<_, Box<dyn Error>>(serde_json::to_string(&refusal)?)
        });
        let [hidden, absent] = denied;
        assert_eq!(hidden?, absent?);
        let manager = LocalActor::new("manager", vec!["member".to_owned(), "manager".to_owned()]);
        let allowed = inspect(&manager, "copy", "secret", "allowed");
        if aggregate {
            let refusal = allowed.err().ok_or("row-conditional aggregate")?;
            assert_eq!(refusal.code, "authz.denied");
            let auditor =
                LocalActor::new("auditor", vec!["member".to_owned(), "auditor".to_owned()]);
            inspect(&auditor, "copy", "secret", "full-read").map_err(|e| refusal_err(&e))?;
            continue;
        }
        allowed.map_err(|e| refusal_err(&e))?;
        seed("private", 6, "private")?;
        let refusal = inspect(&manager, "blocked", "private", "row-denied")
            .err()
            .ok_or("denied row")?;
        assert_eq!(refusal.code, "authz.denied");
    }
    Ok(())
}

/// `first` installs `body` while `second` holds a commit fenced at
/// `expected`: that commit is refused and writes nothing, and the fence is
/// restored afterwards so the new version commits.
fn install_under_fenced_commit(
    first: &LocalCell,
    second: &LocalCell,
    body: &str,
    expected: u64,
) -> TestResult {
    let owner = LocalActor::owner("owner");
    let mut prepared = second.host.cell().map_err(|error| refusal_err(&error))?;
    prepared.advance_to(second.clock.now());
    let fenced = prepared.with_definitions_version(expected, |prepared| -> TestResult {
        first
            .apply_definitions(&scope_query(), Some(&owner), body)
            .map_err(|error| refusal_err(&error))?;
        advance_to_floor(prepared)?;
        let before = prepared.store().read().head_commit_seq()?;
        let denied_commit =
            norn_kernel::CellHost::commit(prepared, norn_kernel::CellCommit::empty());
        assert!(matches!(
            denied_commit,
            Err(norn_kernel::CommitError::Host(norn_cell::CellError::DefinitionVersionConflict {
                expected: Some(pin), actual: Some(actual)
            })) if pin == expected && actual == expected.saturating_add(1)
        ));
        assert_eq!(prepared.store().read().head_commit_seq()?, before);
        Ok(())
    })?;
    fenced?;
    advance_to_floor(&mut prepared)?;
    prepared.with_definitions_version(expected.saturating_add(1), |prepared| {
        norn_kernel::CellHost::commit(prepared, norn_kernel::CellCommit::empty())
    })??;
    Ok(())
}

/// The other handle's install advanced the store's recorded clock floor;
/// a commit from this handle must not record an earlier time.
fn advance_to_floor(
    cell: &mut crate::host::ActionCell<norn_cell::engine::NativeEngine>,
) -> TestResult {
    let floor = cell.store().read().clock_floor()?;
    let now = cell.now().max(norn_kernel::LogicalTime::from_millis(floor));
    cell.advance_to(now);
    Ok(())
}

#[test]
fn independently_open_handles_refresh_revoked_and_new_read_grants() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shared.sqlite");
    let initial = role_read_documents("member")?
        .iter()
        .map(raw_artifact)
        .collect::<Result<Vec<_>, _>>()?;
    let first = open_scoped_file(&path, &initial)?;
    let second = open_scoped_file(&path, &[])?;
    let (scope, query) = (scope_query(), action_query(None));
    let member = LocalActor::new("m", vec!["member".into()]);
    let manager = LocalActor::new("manager", vec!["manager".into()]);
    let upsert = json!({"input":{"item_id":"shared", "tier":"gold", "priority":5}, "idempotencyKey":"shared"}).to_string();
    first
        .call_action(&query, Some(&member), "demo.item.upsert", &upsert)
        .map_err(|e| refusal_err(&e))?;
    assert!(
        second
            .get_object(&scope, Some(&member), "demo.Item", "shared")
            .is_ok()
    );
    for (role, denied, allowed) in [
        ("manager", &member, &manager),
        ("member", &manager, &member),
    ] {
        let expected = first
            .active_definitions_version()
            .map_err(|e| refusal_err(&e))?
            .ok_or("version")?;
        let body =
            json!({"artifacts":role_read_documents(role)?,"expectedVersion":expected}).to_string();
        install_under_fenced_commit(&first, &second, &body, expected)?;
        let q = crate::object_query::ObjectQueryParams::default();
        assert!(
            second
                .get_object(&scope, Some(denied), "demo.Item", "shared")
                .is_err()
        );
        assert!(
            second
                .query_objects(&scope, Some(denied), "demo.Item", &q)
                .is_err()
        );
        second
            .get_object(&scope, Some(allowed), "demo.Item", "shared")
            .map_err(|e| refusal_err(&e))?;
    }
    Ok(())
}

fn read_requests<'a>(
    action: &'a norn_ir::ActionRoot,
    scope: &'a BTreeMap<String, String>,
    input: &'a RuntimeObject,
    target: &'a FactKey,
    target_values: Option<&'a RuntimeObject>,
) -> (
    norn_kernel::ActionReadAuthzRequest<'a>,
    norn_kernel::ActionReadTypeAuthzRequest<'a>,
) {
    (
        norn_kernel::ActionReadAuthzRequest {
            action,
            scope,
            actor: "u",
            input,
            declared_type: &target.object_type,
            target,
            target_values,
        },
        norn_kernel::ActionReadTypeAuthzRequest {
            action,
            scope,
            actor: "u",
            input,
            object_type: &target.object_type,
        },
    )
}

#[test]
fn action_permission_alone_does_not_grant_slice_or_aggregate_reads() -> TestResult {
    let role = |r: &str| {
        vec![AccessCondition::Role(RoleCondition {
            any_of: vec![r.into()],
        })]
    };
    let actor = |roles: &[&str]| LocalActor::new("u", roles.iter().map(|&r| r.into()).collect());
    let (policy, mut action) = build_policy_from_rule(base_rule(role("editor")))?;
    action.slice_read_policy = norn_ir::SliceReadPolicy::ExplicitGrant;
    let (scope, input, target) = (
        demo_scope_map(),
        RuntimeObject::new(),
        FactKey::new("demo.Item", "private"),
    );
    let (read, col) = read_requests(&action, &scope, &input, &target, None);
    let ds = demo_scope();
    let req = AccessRequest {
        scope: &ds,
        actor: Some("u"),
        operation: Operation::CallAction(action.action_id.clone()),
    };
    let mut slice_rule = base_rule(role("payroll_runner"));
    slice_rule.actions = vec!["norn.read.slice".into()];
    let (sp, mut sa) = build_policy_from_rule(slice_rule)?;
    sa.slice_read_policy = norn_ir::SliceReadPolicy::ExplicitGrant;
    let sr = norn_kernel::ActionReadAuthzRequest {
        action: &sa,
        target_values: Some(&input),
        ..read
    };
    let sc = norn_kernel::ActionReadTypeAuthzRequest { action: &sa, ..col };
    let cap = crate::authz::ReadCapability::Values;
    let da = super::policy::build_read_access(&ds, "u", cap, "demo.Item", None);
    let dr = crate::authz::ReadRequest {
        capability: cap,
        access: &da,
    };
    for (p, r, c, roles, expect_call, expect_slice, expect_direct) in [
        (
            &policy,
            &read,
            &col,
            &["editor"][..],
            Some(true),
            false,
            None,
        ),
        (
            &policy,
            &read,
            &col,
            &["editor", "member"],
            None,
            true,
            None,
        ),
        (&sp, &sr, &sc, &["payroll_runner"], None, true, Some(false)),
        (&sp, &sr, &sc, &["member"], None, false, Some(false)),
    ] {
        with_actor(Some(&actor(roles)), || {
            if let Some(ok) = expect_call {
                assert_eq!(p.authorize(&req).is_ok(), ok);
            }
            assert_eq!(
                (p.action_read(r).is_ok(), p.action_read_type(c).is_ok()),
                (expect_slice, expect_slice)
            );
            if let Some(ok) = expect_direct {
                assert_eq!(p.read(&dr).is_ok(), ok);
            }
        });
    }
    Ok(())
}

#[test]
fn relation_dependent_action_reads_refuse_before_loading_rows() -> TestResult {
    let rule: AccessRule = serde_json::from_value(
        json!({"ruleId":"r1","actions":["norn.read"],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["Staff"]}},{"rel":{"from":"resource","role":"account"}}]}),
    )?;
    let (policy, mut action) = build_policy_from_rule(rule)?;
    action.slice_read_policy = norn_ir::SliceReadPolicy::ExplicitGrant;
    let actor = LocalActor::new("u", vec!["Staff".into(), "member".into()]).representing(
        serde_json::from_value(json!({"objectType":"crm.Account","key":"account"}))?,
    );
    let (scope, input, target) = (
        demo_scope_map(),
        RuntimeObject::new(),
        FactKey::new("demo.Item", "private"),
    );
    let (row, col) = read_requests(&action, &scope, &input, &target, Some(&input));
    with_actor(Some(&actor), || {
        assert!(policy.action_read_type(&col).is_err() && policy.action_read(&row).is_err());
    });
    Ok(())
}

fn read_rule(rule_id: &str, roles: &[&str], resource: Option<(&str, AccessLiteral)>) -> AccessRule {
    let mut all_of = vec![AccessCondition::Role(RoleCondition {
        any_of: roles.iter().map(|role| (*role).to_owned()).collect(),
    })];
    if let Some((name, value)) = resource {
        all_of.push(AccessCondition::Resource(ResourceCondition {
            name: name.to_owned(),
            op: ResourceCompareOp::Eq,
            value: ResourceOperand::Literal(value),
        }));
    }
    let mut rule = base_rule(all_of);
    rule.rule_id = rule_id.to_owned();
    rule.actions = vec!["norn.read".to_owned()];
    rule
}

fn scope_query() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    }
}

fn action_query(version: Option<u64>) -> ActionQuery {
    ActionQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        version,
    }
}

/// `demo.Item` with a boolean `flag`, and its upsert action taking `flag`.
fn flagged_item_documents() -> Result<(serde_json::Value, serde_json::Value), Box<dyn Error>> {
    let mut entity = sample_entity_json();
    entity["payload"]["objectType"]["properties"]
        .as_array_mut()
        .ok_or("properties")?
        .push(json!({"id":"flag", "type":{"kind":"boolean"}}));
    let mut upsert = sample_action_json(None);
    upsert["payload"]["inputSchema"]["properties"]["flag"] = json!({"type":"boolean"});
    upsert["payload"]["inputSchema"]["required"]
        .as_array_mut()
        .ok_or("required")?
        .push(json!("flag"));
    Ok((entity, upsert))
}

fn open_scoped_file(
    path: &std::path::Path,
    app: &[Box<RawValue>],
) -> Result<LocalCell, Box<dyn Error>> {
    LocalCell::open_file(
        path,
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: app,
        },
    )
    .map_err(|error| refusal_err(&error).into())
}

fn open_cell(documents: &[serde_json::Value]) -> Result<LocalCell, Box<dyn Error>> {
    let artifacts = documents
        .iter()
        .map(raw_artifact)
        .collect::<Result<Vec<_>, _>>()?;
    LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &artifacts,
        },
    )
    .map_err(|error| refusal_err(&error).into())
}

fn lineage_documents(case: &str, explicit: bool) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    let mut entity = sample_entity_json();
    let mut catalog = entity.clone();
    catalog["artifactId"] = json!("demo.labels.entity");
    catalog["payload"] = json!({"entityVersion":"2.0","markings":[{
        "id":"pii.contact","label":"Contact","category":"contact","severity":"high","mask":{"kind":"redacted"}}]});
    let object = &mut entity["payload"]["objectType"];
    object["properties"] = json!([
        {"id":"item_id","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}},
        {"id":"email","type":{"kind":"text"},"constraints":{"nullable":true},"markings":["pii.contact"]},
        {"id":"parent_id","type":{"kind":"text"},"constraints":{"nullable":true}}]);
    object["links"] =
        json!([{"id":"parent","target":"demo.Item","cardinality":{"from":"many","to":"one"}}]);
    if case == "identity" {
        object["properties"][0]["markings"] = json!(["pii.contact"]);
    }
    if case == "occurrence" {
        object["markings"] = json!(["pii.contact"]);
    }
    let mut docs = vec![entity, catalog];
    for (name, mode, change) in [
        ("seed", "create_only", "created"),
        ("link", "create_only", "created"),
        ("patch", "update_only", "modified"),
    ] {
        let mut action = sample_action_json(None);
        action["artifactId"] = json!(format!("demo.{name}.action"));
        let payload = &mut action["payload"];
        payload["actionId"] = json!(format!("demo.{name}"));
        payload["effectProgram"]["writeMode"] = json!({"kind":mode});
        payload["inputSchema"] = json!({"type":"object","additionalProperties":false,
            "properties":{"item_id":{"type":"string"},"active":{"type":"boolean"}},"required":["item_id","active"]});
        payload["writes"] = json!([{"entityKind":"demo.Item","change":change}]);
        let field = if name == "seed" { "email" } else { "parent_id" };
        if name != "patch" {
            payload["inputSchema"]["properties"][field] = json!({"type":"string"});
            payload["inputSchema"]["required"] = json!(["item_id", "active", field]);
        }
        if name == "link" || (name == "patch" && explicit) {
            let key = if name == "link" {
                "parent_id"
            } else {
                "item_id"
            };
            payload["slice"] = json!([{"name":"row","objectType":"demo.Item","key":{"property":{"from":"input","property":key}}}]);
        }
        if name == "patch" && explicit {
            payload["preconditions"] = json!(["slice.row.active == true"]);
        }
        if name == "link" {
            payload["createLinks"] =
                json!([{"link":"parent","targetType":"demo.Item","targetIdField":"parent_id"}]);
            match case {
                "public-guard" => payload["preconditions"] = json!(["slice.row.active == true"]),
                "public-derive" => {
                    payload["derive"] =
                        json!([{"field":"active","expression":"slice.row.active == true"}]);
                }
                "guard" => payload["preconditions"] = json!(["slice.row.email != null"]),
                "whole" => payload["preconditions"] = json!(["len([slice.row]) > 0"]),
                "row-policy" => payload["sliceReadPolicy"] = json!("explicit_grant"),
                _ => {}
            }
        }
        docs.push(action);
    }
    let filter = (case == "row-policy").then_some(("active", AccessLiteral::Bool(true)));
    let mut rules = vec![read_rule("visible", &["member"], filter)];
    if matches!(case, "guard" | "whole") {
        rules.push(serde_json::from_value(json!({"ruleId":"reveal_contact","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}},{"marking":{"anyOf":["pii.contact"]}}]}))?);
    }
    docs.push(policy_artifact_json(&AccessIr::with_rules(
        "demo.item.access",
        rules,
    ))?);
    Ok(docs)
}

#[test]
fn local_action_link_and_patch_lineage() -> TestResult {
    use norn_cell::engine::{NativeEngine, SqlEngine as _};
    let mut public = Vec::new();
    for (case, email, explicit) in [
        ("public", "first@example.test", false),
        ("public", "second@example.test", false),
        ("public", "first@example.test", true),
        ("public", "second@example.test", true),
        ("public-guard", "private", false),
        ("public-derive", "private", false),
        ("guard", "private", false),
        ("whole", "private", false),
        ("identity", "private", false),
        ("occurrence", "private", false),
        ("row-policy", "private", false),
        ("missing", "private", false),
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cell.db");
        let docs = lineage_documents(case, explicit)?
            .iter()
            .map(raw_artifact)
            .collect::<Result<Vec<_>, _>>()?;
        let cell = open_scoped_file(&path, &docs)?;
        let actor = LocalActor::new("reader", vec!["member".into()]);
        let invoke = |action: &str, input| {
            cell.call_action(
                &action_query(None),
                Some(&actor),
                &format!("demo.{action}"),
                &json!({"input":input,"idempotencyKey":action}).to_string(),
            )
        };
        invoke(
            "seed",
            json!({"item_id":"person","active":true,"email":email}),
        )
        .map_err(|e| refusal_err(&e))?;
        if case == "missing" {
            NativeEngine::open(&path, norn_cell::StoreOptions::default())?.execute(
                "DELETE FROM _norn_marking_snapshot WHERE id = 'person' AND is_current = 0",
                &[],
            )?;
        }
        let image = || -> Result<_, Box<dyn Error>> {
            Ok(cell
                .host
                .cell()
                .map_err(|e| refusal_err(&e))?
                .store()
                .image()?)
        };
        let before = image()?;
        let link = || {
            invoke(
                "link",
                json!({"item_id":"child","active":true,"parent_id":"person"}),
            )
        };
        if !case.starts_with("public") {
            let refusal = link().err().ok_or("classified link was accepted")?;
            assert_eq!(
                (refusal.status, refusal.code.as_str()),
                (422, "commit.classified_link_mutation"),
                "{case}: {}",
                refusal_err(&refusal)
            );
            assert_eq!(image()?, before, "{case}");
            continue;
        }
        let update = || invoke("patch", json!({"item_id":"person","active":false}));
        let mut receipts = Vec::new();
        for (result, outcome) in [
            (link(), ActionCallOutcome::Committed),
            (update(), ActionCallOutcome::Committed),
            (link(), ActionCallOutcome::Replayed),
            (update(), ActionCallOutcome::Replayed),
        ] {
            let ActionAnswer::Receipt(receipt) = result.map_err(|e| refusal_err(&e))? else {
                return Err("missing receipt".into());
            };
            assert_eq!(receipt.outcome, outcome);
            assert_eq!(receipt.receipt.receipt_hash.len(), 64);
            receipts.push((
                receipt.outcome,
                receipt.object_id,
                receipt.version,
                receipt.receipt.commit_seq,
            ));
        }
        let view = cell
            .get_object(&scope_query(), Some(&actor), "demo.Item", "person")
            .map_err(|e| refusal_err(&e))?;
        verify_restored_patch(&cell, dir.path(), email)?;
        public.push((serde_json::to_value(view)?, receipts));
    }
    assert!(public.windows(2).all(|pair| pair.first() == pair.last()));
    Ok(())
}

fn verify_restored_patch(cell: &LocalCell, directory: &std::path::Path, email: &str) -> TestResult {
    let held = cell.host.cell().map_err(|e| refusal_err(&e))?;
    let restored_path = directory.join("restored.db");
    norn_cell::CellStore::restore_proven_prefix_sync(
        &directory.join("cell.db"),
        &restored_path,
        &directory.join("journal"),
        None,
        norn_cell::StoreOptions::default(),
    )?;
    let restored = norn_cell::CellStore::open(
        &restored_path,
        held.store().model().clone(),
        norn_cell::StoreOptions::default(),
    )?;
    let reader = restored.read();
    let marks = reader
        .effective_markings("main", "demo.Item", "person", Some(2))?
        .ok_or("missing snapshot")?;
    assert_eq!(marks.get("active").map(Vec::len), Some(0));
    assert_eq!(marks.get("email"), Some(&vec!["pii.contact".to_owned()]));
    let person = reader
        .object("main", "demo.Item", "person")?
        .ok_or("person")?;
    let expected_email = RuntimeValue::String(email.to_owned());
    let inactive = RuntimeValue::Bool(false);
    assert_eq!(person.values.get("email"), Some(&expected_email));
    assert_eq!(person.values.get("active"), Some(&inactive));
    let links = reader.links("main", "demo.Item", "parent", "child")?;
    assert_eq!(links.len(), 1);
    assert!(links.first().is_some_and(|link| link.target == "person"));
    Ok(())
}

#[test]
fn subtype_rows_obey_every_declared_read_policy_in_their_lineage() -> TestResult {
    let (item, upsert) = flagged_item_documents()?;
    let mut special = demo_artifact(
        "demo.SpecialItem.entity",
        "entity",
        "SpecialItem",
        &json!({
            "entityVersion":"2.0", "objectType":{"name":"demo.SpecialItem","extends":"demo.Item","properties":[]}
        }),
    );
    special["dependencies"] = json!([{"artifactId":"demo.Item.entity","kind":"entity","version":"0.1.0","required":true}]);
    let mut special_upsert = upsert.clone();
    special_upsert["artifactId"] = json!("demo.special.upsert.action");
    special_upsert["payload"]["actionId"] = json!("demo.special.upsert");
    special_upsert["payload"]["effectProgram"]["objectKind"] = json!("demo.SpecialItem");
    special_upsert["payload"]["effectProgram"]["entityArtifactId"] =
        json!("demo.SpecialItem.entity");
    special_upsert["payload"]["writes"] = json!([
        { "change": "created", "entityKind": "demo.SpecialItem" },
        { "change": "modified", "entityKind": "demo.SpecialItem" }
    ]);
    let base = read_rule(
        "visible",
        &["member"],
        Some(("flag", AccessLiteral::Bool(true))),
    );
    let mut child = read_rule("child", &["member", "reviewer"], None);
    child.resource_type = ObjectTypeName("demo.SpecialItem".into());
    let policy =
        policy_artifact_json(&AccessIr::with_rules("demo.item.access", vec![base, child]))?;
    let docs = [item, special, upsert, special_upsert, policy];
    let artifacts: Vec<_> = docs
        .iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()?;
    let warnings = norn_checker::check_entity_artifacts(
        &artifacts,
        &norn_checker::EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert!(warnings.iter().any(|d| d.code.as_str()
        == "artifact_set.access.subtype_read_intersection"
        && d.severity == norn_ir::DiagnosticSeverity::Warning
        && d.message.contains("demo.Item (reviewer)")));
    let cell = open_cell(&docs)?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    for (action, id, flag, tier) in [
        ("demo.special.upsert", "hidden", false, "subtype-secret"),
        ("demo.special.upsert", "shown", true, "subtype-visible"),
        ("demo.item.upsert", "base-hidden", false, "base-secret"),
    ] {
        cell.call_action(
            &action_query(None),
            Some(&member),
            action,
            &json!({
                "input":{"item_id":id, "tier":tier, "priority":1, "flag":flag}, "idempotencyKey":id
            })
            .to_string(),
        )
        .map_err(|error| refusal_err(&error))?;
    }
    let scope = scope_query();
    for queried in ["demo.Item", "demo.SpecialItem"] {
        let hidden = cell
            .get_object(&scope, Some(&member), queried, "hidden")
            .err()
            .ok_or("a subtype row must obey the base type's read policy")?;
        let absent = cell
            .get_object(&scope, Some(&member), queried, "absent")
            .err()
            .ok_or("absent")?;
        assert_eq!(
            serde_json::to_string(&hidden)?,
            serde_json::to_string(&absent)?,
            "{queried}: denial must be indistinguishable from absence"
        );
        let shown = cell
            .get_object(&scope, Some(&member), queried, "shown")
            .map_err(|error| refusal_err(&error))?;
        assert!(serde_json::to_string(&shown)?.contains("subtype-visible"));
        let page = serde_json::to_string(
            &cell
                .query_objects(
                    &scope,
                    Some(&member),
                    queried,
                    &crate::object_query::ObjectQueryParams::default(),
                )
                .map_err(|error| refusal_err(&error))?,
        )?;
        assert!(page.contains("subtype-visible"), "{queried}: {page}");
        for secret in ["subtype-secret", "base-secret"] {
            assert!(!page.contains(secret), "{queried}: {page}");
        }
    }
    Ok(())
}

#[test]
fn aggregate_outcome_never_depends_on_rows_the_caller_cannot_read() -> TestResult {
    let (item, upsert) = flagged_item_documents()?;
    let mut count = upsert.clone();
    count["artifactId"] = json!("demo.item.count.action");
    count["payload"]["actionId"] = json!("demo.item.count");
    count["payload"]["sliceReadPolicy"] = json!("explicit_grant");
    count["payload"]["aggregates"] = json!([
        {"name":"rows", "objectType":"demo.Item", "filter":{"tier":"tier"}, "aggregate":{"kind":"count"}, "maxItems":10}
    ]);
    count["payload"]["preconditions"] = json!(["aggregates.rows == 2"]);
    let policy = policy_artifact_json(&AccessIr::with_rules(
        "demo.item.access",
        vec![
            read_rule(
                "published",
                &["member"],
                Some(("flag", AccessLiteral::Bool(true))),
            ),
            read_rule("auditor", &["auditor"], None),
        ],
    ))?;
    let cell = open_cell(&[item, upsert, count, policy])?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let invoke = |actor: &LocalActor, action: &str, id: &str, tier: &str, flag: bool, key: &str| {
        cell.call_action(
            &action_query(None),
            Some(actor),
            action,
            &json!({
                "input":{"item_id":id, "tier":tier, "priority":1, "flag":flag}, "idempotencyKey":key
            })
            .to_string(),
        )
    };
    let seed = |id, flag, key| {
        invoke(&member, "demo.item.upsert", id, "gold", flag, key).map_err(|e| refusal_err(&e))
    };
    let count = |actor, tier, key| invoke(actor, "demo.item.count", "copy", tier, true, key);
    seed("published", true, "seed-published")?;
    let mut documents = Vec::new();
    for (tier, key) in [
        ("gold", "count-visible"),
        ("lead", "count-empty"),
        ("gold", "count-hidden"),
    ] {
        if key == "count-hidden" {
            seed("unpublished", false, "seed-unpublished")?;
        }
        let refusal = count(&member, tier, key)
            .err()
            .ok_or("row-conditional aggregate")?;
        assert_eq!(refusal.code, "authz.denied", "{}", refusal_err(&refusal));
        documents.push(serde_json::to_string(&refusal)?);
    }
    assert!(documents.windows(2).all(|pair| pair.first() == pair.last()));
    let auditor = LocalActor::new("a", vec!["member".to_owned(), "auditor".to_owned()]);
    count(&auditor, "gold", "count-full").map_err(|e| refusal_err(&e))?;
    Ok(())
}

fn role_read_documents(role: &str) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
    Ok(vec![
        sample_entity_json(),
        sample_action_json(None),
        policy_artifact_json(&AccessIr::with_rules(
            "demo.item.access",
            vec![read_rule("role", &[role], None)],
        ))?,
    ])
}

#[test]
fn action_authority_and_commit_fence_share_one_definitions_version() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("raced.sqlite");
    let initial = role_read_documents("member")?
        .iter()
        .map(raw_artifact)
        .collect::<Result<Vec<_>, _>>()?;
    let first = open_scoped_file(&path, &initial)?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let upsert = |key: &str| {
        json!({"input":{"item_id":key, "tier":"gold", "priority":5}, "idempotencyKey":key})
            .to_string()
    };
    for (role, pinned) in [("manager", false), ("member", true)] {
        let racer = open_scoped_file(&path, &[])?;
        let expected = first
            .active_definitions_version()
            .map_err(|error| refusal_err(&error))?
            .ok_or("version")?;
        let next = expected.saturating_add(1);
        let body = json!({"artifacts": role_read_documents(role)?, "expectedVersion": expected})
            .to_string();
        super::AFTER_ACTION_AUTHORITY.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |raced: &LocalCell| {
                let applied = racer.apply_definitions(
                    &scope_query(),
                    Some(&LocalActor::owner("owner")),
                    &body,
                );
                assert!(
                    applied.is_ok(),
                    "racing install: {:?}",
                    applied.err().map(|error| refusal_err(&error))
                );
                assert!(raced.refresh_policies().is_ok());
            }));
        });
        let key = format!("raced-{role}");
        let refusal = first
            .call_action(
                &action_query(pinned.then_some(next)),
                Some(&member),
                "demo.item.upsert",
                &upsert(&key),
            )
            .err()
            .ok_or("a call authorized under a superseded version must not commit")?;
        assert_eq!(refusal.code, "defs.stale", "{}", refusal_err(&refusal));
        assert_eq!(
            first
                .active_definitions_version()
                .map_err(|error| refusal_err(&error))?,
            Some(next)
        );
        let answer = first
            .call_action(
                &action_query(pinned.then_some(next)),
                Some(&member),
                "demo.item.upsert",
                &upsert(&key),
            )
            .map_err(|error| refusal_err(&error))?;
        let ActionAnswer::Receipt(receipt) = answer else {
            return Err("an ungated call commits".into());
        };
        assert_eq!(receipt.outcome, ActionCallOutcome::Committed);
    }
    Ok(())
}

fn seed_approval_gate(cell: &LocalCell, id: &str, action: &str) -> TestResult {
    let canonical = json!({"action":action,"decider":{"roles":["admin"]},"question":"Approve this synthetic call?","risk":"high"}).to_string();
    let mut held = cell.host.cell().map_err(|e| refusal_err(&e))?;
    let active = held
        .store()
        .read()
        .installed_definitions(None)?
        .ok_or("installed")?;
    let model = held.store().model().clone();
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: active.canonical_set,
        registry: active.registry,
        receipt_sha256: active.receipt_sha256,
        admission_receipt: active.admission_receipt,
        readmission: None,
        diff: json!({}),
        installed_at: active.installed_at.saturating_add(1),
        layout: None,
    };
    let change = norn_cell::retained::RetainedDefinitionChange {
        definition: norn_cell::retained::RetainedDefinition {
            kind: "approval".into(),
            id: id.into(),
            revision: 1,
            lifecycle: norn_cell::retained::RetainedLifecycle::Active,
            title: action.into(),
            payload_sha256: norn_cell::retained::payload_sha256(&canonical),
            payload: canonical,
            signoff: None,
            authority: None,
        },
        expected_revision: None,
    };
    held.install_retained_definition(model, &input, Some(active.version), &change)?;
    Ok(())
}

#[test]
fn unrelated_install_keeps_an_unpinned_parked_call_identity() -> TestResult {
    let mut other = sample_action_json(None);
    other["artifactId"] = json!("demo.item.other.action");
    other["payload"]["actionId"] = json!("demo.item.other");
    let cell = open_cell(&[sample_entity_json(), sample_action_json(None), other])?;
    seed_approval_gate(&cell, "gate.item.upsert", "demo.item.upsert")?;
    let member = LocalActor::new("m", vec!["member".to_owned()]);
    let body = json!({
        "input":{"item_id":"parked", "tier":"gold", "priority":5}, "idempotencyKey":"parked"
    })
    .to_string();
    let parked = |cell: &LocalCell| -> Result<crate::approvals::PendingAction, Box<dyn Error>> {
        match cell
            .call_action(
                &action_query(None),
                Some(&member),
                "demo.item.upsert",
                &body,
            )
            .map_err(|error| refusal_err(&error))?
        {
            ActionAnswer::Pending(pending) => Ok(pending),
            ActionAnswer::Receipt(_) => Err("a gated call parks".into()),
        }
    };
    let before = cell
        .active_definitions_version()
        .map_err(|error| refusal_err(&error))?;
    let first = parked(&cell)?;
    seed_approval_gate(&cell, "gate.item.other", "demo.item.other")?;
    let after = cell
        .active_definitions_version()
        .map_err(|error| refusal_err(&error))?;
    assert_ne!(
        before, after,
        "the unrelated install must change the version"
    );
    assert_eq!(parked(&cell)?, first);
    Ok(())
}

const RECEIPT_MANIFEST: &str =
    "sha256:5f1c0a54b8f0e5d6a1d3c2b4e6f8091a2b3c4d5e6f708192a3b4c5d6e7f80910";

fn receipt_set() -> Result<Vec<Box<RawValue>>, Box<dyn Error>> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/function_receipt_set.json");
    let artifacts: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    artifacts.iter().map(raw_artifact).collect()
}

struct AllowResults;

impl norn_kernel::result_reconciliation::ResultAuthorizer for AllowResults {
    fn authorize(
        &self,
        _request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
        Ok(())
    }
}

impl norn_kernel::result_reconciliation::ReceiptValidator for AllowResults {
    fn validate(
        &self,
        _dispatched: &norn_kernel::result_reconciliation::DispatchedCommand,
        _receipt: &norn_ir::function::FunctionReceipt,
    ) -> Result<(), norn_kernel::result_reconciliation::InvalidReceipt> {
        Ok(())
    }
}

fn dispatched_week(
    tenant: &str,
) -> Result<norn_kernel::result_reconciliation::DispatchedCommand, Box<dyn Error>> {
    let invocation: norn_ir::function::FunctionInvocation = serde_json::from_value(
        json!({"tenant":tenant,"world":"main","authority":{"id":"svc.roster-solver","kind":"service"},"commandId":"week-1/solve","run":{"id":"week-1","generation":1},"manifest":RECEIPT_MANIFEST,"inputs":{"week":"week-1"},"blobs":{},"provenanceCommit":1,"dependency":{"facts":[],"predicates":[],"collections":[]},"freshness":"relevant_state","destination":null,"deadlineMillis":u64::MAX,"retry":{"maxAttempts":1,"maxCostUnits":1},"fencing":{"cancellationGeneration":0,"token":"fence-week-1"}}),
    )?;
    Ok(norn_kernel::result_reconciliation::DispatchedCommand::pin(
        invocation,
        norn_ir::function::Digest::from_hex(&"7".repeat(64)),
    )?)
}

fn receipt_of(
    d: &norn_kernel::result_reconciliation::DispatchedCommand,
) -> Result<norn_ir::function::FunctionReceipt, Box<dyn Error>> {
    let summary = RuntimeObject::from([(
        "assignment".into(),
        RuntimeValue::String("S1:worker-a".into()),
    )]);
    let digest = norn_ir::function::output_manifest_digest(&[], &summary)?;
    Ok(serde_json::from_value(
        json!({"commandId":d.invocation.command_id,"run":d.invocation.run,"attempt":1,"dispatch":d.dispatch,"manifest":d.invocation.manifest,"executionProfile":d.execution_profile,"inputIdentity":d.input_identity,"dependencyToken":d.dependency_token,"outcome":{"success":{"outputManifest":digest,"outputs":[],"summary":summary}},"provenance":{"executor":"pool.roster","placement":"pool/node-1","runtime":format!("sha256:{}", "5".repeat(64))},"resources":{"cpuMillis":1,"wallMillis":1,"peakMemoryBytes":0,"outputBytes":0,"fuel":null},"cache":{"miss":{}}}),
    )?)
}

fn install_without_function_commands(path: &std::path::Path, set: &[Box<RawValue>]) -> TestResult {
    let cell = open_scoped_file(path, &[])?;
    let active = cell
        .host
        .active_definitions()
        .map_err(|err| refusal_err(&err))?
        .ok_or("provisioned")?;
    let tenant = super::decode_base_artifacts(set).map_err(|err| refusal_err(&err))?;
    let admitted = crate::kernel_set::admit_over(
        &active.canonical_set,
        active.admission_receipt.as_deref(),
        &tenant,
    )
    .map_err(|err| format!("{err:?}"))?;
    let retained = crate::kernel_set::retained_artifacts(&admitted.canonical_set)?;
    let projected = crate::kernel_set::kernel_model(&retained).map_err(|err| format!("{err:?}"))?;
    let legacy = crate::action_admission::prepare_action_model(&projected)
        .map_err(|err| refusal_err(&err))?;
    assert!(!crate::action_admission::Serving::of(&legacy).function_commands);
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: admitted.canonical_set,
        registry: Vec::new(),
        receipt_sha256: admitted.receipt_sha256,
        admission_receipt: Some(admitted.receipt),
        readmission: None,
        diff: json!({}),
        installed_at: active.installed_at.saturating_add(1),
        layout: None,
    };
    let _installed = cell
        .host
        .cell()
        .map_err(|err| refusal_err(&err))?
        .install_definitions(legacy, input, Some(active.version))?;
    Ok(())
}

#[test]
fn a_receipt_cell_installed_before_function_commands_reopens_and_then_accepts_a_receipt()
-> TestResult {
    use norn_kernel::CellHost as _;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    let set = receipt_set()?;
    install_without_function_commands(&path, &set)?;
    {
        let reopened = open_scoped_file(&path, &set)?;
        assert!(
            reopened
                .host
                .serving()
                .map_err(|err| refusal_err(&err))?
                .function_commands
        );
    }
    let engine = norn_cell::engine::NativeEngine::open(&path, norn_cell::StoreOptions::default())?;
    let active = norn_cell::CellStore::read_active_definitions(&engine)?.ok_or("installed")?;
    let retained = crate::kernel_set::retained_artifacts(&active.canonical_set)?;
    let model = crate::kernel_set::serving_model_installed(&retained, &active.model_hash)?;
    let store = norn_cell::CellStore::from_engine(engine, model)?;
    let tenant = demo_scope().key();
    let dispatched = dispatched_week(&tenant)?;
    let receipt = receipt_of(&dispatched)?;
    let RuntimeValue::Object(answer) = norn_ir::runtime::encode(&receipt)? else {
        return Err("a receipt encodes as an object".into());
    };
    let mut cell = crate::host::ActionCell::<norn_cell::engine::NativeEngine>::new(
        store,
        tenant.as_str(),
        move |_command| answer.clone(),
    )?;
    let state = norn_ir::runtime::encode(
        &norn_kernel::result_reconciliation::CommandState::dispatched(&dispatched),
    )?;
    let invocation = norn_ir::runtime::encode(&dispatched.invocation)?;
    let _enqueued = cell
        .commit(norn_kernel::CellCommit {
            writes: vec![norn_kernel::FactWrite {
                key: FactKey::new(
                    norn_cell::function_receipt::FUNCTION_COMMAND_TYPE,
                    dispatched.invocation.command_id.as_str(),
                ),
                expected: norn_kernel::FactVersion::ABSENT,
                mutation: norn_kernel::FactMutation::Put {
                    values: RuntimeObject::from([("state".to_owned(), state)]),
                },
            }],
            effects: vec![norn_kernel::Effect::Perform(norn_kernel::Command {
                id: dispatched.command_id(),
                generation: dispatched.generation(),
                idempotency_key: norn_kernel::IdempotencyKey("week-1/solve/1".to_owned()),
                freshness: dispatched.freshness().ok_or("freshness")?,
                deadline: None,
                payload: RuntimeObject::from([
                    (
                        "type".to_owned(),
                        RuntimeValue::String(
                            norn_cell::function_receipt::FUNCTION_PAYLOAD_TYPE.to_owned(),
                        ),
                    ),
                    ("invocation".to_owned(), invocation),
                ]),
            })],
            ..norn_kernel::CellCommit::empty()
        })
        .map_err(|err| err.to_string())?;
    assert!(cell.perform()?.is_some());
    let command = dispatched.command_id();
    let digest = cell
        .retain_function_receipt(
            &dispatched,
            &norn_kernel::result_reconciliation::Completion {
                receipt: &receipt,
                command: &command,
                generation: dispatched.generation(),
                authenticated_executor: Some("pool.roster"),
            },
            &norn_kernel::result_reconciliation::ResultChecks {
                authorizer: &AllowResults,
                validator: &AllowResults,
            },
        )
        .map_err(|err| err.to_string())?;
    assert_eq!(digest, receipt.content_digest()?);
    Ok(())
}

fn envelopes_of(path: &std::path::Path) -> Result<Vec<norn_ir::ArtifactEnvelope>, String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let value = RuntimeValue::from_json_text(&text).map_err(|err| err.to_string())?;
    if let RuntimeValue::Array(items) = &value {
        items.iter().map(norn_ir::runtime::decode).collect()
    } else {
        norn_ir::runtime::decode(&value).map(|one| vec![one])
    }
}

fn json_files(dir: &std::path::Path, suffix: &str, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if path.is_dir() {
            json_files(&path, suffix, found);
        } else if path.to_string_lossy().ends_with(suffix) {
            found.push(path);
        }
    }
}

fn golden_rows(
    repo: &std::path::Path,
) -> Vec<(String, Result<Vec<norn_ir::ArtifactEnvelope>, String>)> {
    let mut rows = Vec::new();
    let mut fixtures = Vec::new();
    json_files(
        &repo.join("tools/norn-ts/fixtures"),
        ".ir.json",
        &mut fixtures,
    );
    fixtures.push(repo.join("crates/norn-api/tests/function_receipt_set.json"));
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(repo.join("registry/packs")) {
        dirs.extend(
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("artifacts"))
                .filter(|path| path.is_dir()),
        );
    }
    dirs.push(repo.join("registry/core/artifacts"));
    for dir in dirs {
        let mut files = Vec::new();
        json_files(&dir, ".json", &mut files);
        files.sort();
        let artifacts = files
            .iter()
            .map(|file| envelopes_of(file))
            .collect::<Result<Vec<_>, _>>()
            .map(|sets| sets.into_iter().flatten().collect());
        rows.push((relative(repo, &dir), artifacts));
    }
    for fixture in fixtures {
        rows.push((relative(repo, &fixture), envelopes_of(&fixture)));
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows
}

fn relative(repo: &std::path::Path, path: &std::path::Path) -> String {
    path.strip_prefix(repo)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn served_hashes(artifacts: &Result<Vec<norn_ir::ArtifactEnvelope>, String>) -> serde_json::Value {
    match artifacts
        .as_ref()
        .map_err(String::clone)
        .and_then(|artifacts| crate::kernel_set::serving_model(artifacts))
    {
        Ok(model) => json!({ "model": model.model_hash(), "ddl": model.ddl_hash() }),
        Err(error) => json!({ "error": error }),
    }
}

#[test]
fn only_sets_that_accept_function_receipts_change_their_served_model() -> TestResult {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden_path = manifest.join("tests/serving_model_hashes.json");
    let rows = golden_rows(&manifest.join("../.."));
    let current: serde_json::Map<String, serde_json::Value> = rows
        .iter()
        .map(|(name, artifacts)| (name.clone(), served_hashes(artifacts)))
        .collect();
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        let mut text = serde_json::to_string_pretty(&current)?;
        text.push('\n');
        std::fs::write(&golden_path, text)?;
        return Ok(());
    }
    let golden: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(&golden_path)?)?;
    let mut receipt_rows = Vec::new();
    let changed_inputs = [
        "registry/core/artifacts",
        "registry/packs/agreements/artifacts",
        "registry/packs/goals/artifacts",
        "registry/packs/governance/artifacts",
        "registry/packs/place/artifacts",
        "registry/packs/rea/artifacts",
        "tools/norn-ts/fixtures/definitions/pack.ir.json",
    ];
    for (name, artifacts) in &rows {
        let now = current.get(name).ok_or("current row")?;
        if changed_inputs.contains(&name.as_str()) {
            let artifacts = artifacts.as_ref().map_err(String::clone)?;
            assert!(!crate::action_admission::accepts_function_receipts(
                artifacts
            ));
            match crate::kernel_set::kernel_model(artifacts) {
                Ok(kernel) => {
                    let actions = crate::action_admission::prepare_action_model(&kernel)
                        .map_err(|error| error.message)?;
                    assert_eq!(
                        *now,
                        json!({ "model": actions.model_hash(), "ddl": actions.ddl_hash() }),
                        "{name} must serve the action-only model"
                    );
                }
                Err(_) => assert!(now.get("error").is_some(), "{name} must refuse"),
            }
            continue;
        }
        let then = golden
            .get(name)
            .ok_or_else(|| format!("{name} has no golden row"))?;
        let recorded = then.get("model").and_then(serde_json::Value::as_str);
        let accepts = artifacts
            .as_ref()
            .is_ok_and(|set| crate::action_admission::accepts_function_receipts(set));
        let has_mapping = artifacts.as_ref().is_ok_and(|set| {
            set.iter()
                .any(|env| env.kind() == norn_ir::ArtifactKind::Mapping)
        });
        let (Some(recorded), true, Ok(artifacts)) = (recorded, accepts || has_mapping, artifacts)
        else {
            assert_eq!(now, then, "{name} changed its served model");
            continue;
        };
        let served = crate::kernel_set::serving_model(artifacts)?;
        let serving = crate::action_admission::Serving::of(&served);
        if accepts {
            receipt_rows.push(name.as_str());
            assert!(serving.function_commands, "{name}");
        }
        assert!(
            !has_mapping || serving.serves_observed_tombstone(),
            "{name}"
        );
        assert_ne!(served.model_hash(), recorded, "{name}");
        let reopened = crate::kernel_set::serving_model_installed(artifacts, recorded)?;
        assert_eq!(
            json!({ "model": reopened.model_hash(), "ddl": reopened.ddl_hash() }),
            *then,
            "{name} must reopen under its recorded model"
        );
    }
    assert!(
        receipt_rows.contains(&"crates/norn-api/tests/function_receipt_set.json"),
        "{receipt_rows:?}"
    );
    assert!(golden.keys().all(|name| current.contains_key(name)));
    Ok(())
}

#[test]
fn policy_enforces_resource_type_and_scope_dimensions_fail_closed() -> TestResult {
    let actor = LocalActor::new("u1", vec!["editor".to_owned()]);
    let role_only = vec![AccessCondition::Role(RoleCondition {
        any_of: vec!["editor".to_owned()],
    })];
    let scope = demo_scope_map();
    let mut spoofed = scope.clone();
    spoofed.insert("tenantId".to_owned(), "t-spoofed".to_owned());
    let mut wrong_type = base_rule(role_only.clone());
    wrong_type.resource_type = ObjectTypeName("demo.Other".to_owned());
    let mut tenant = base_rule(role_only);
    tenant.scope.dimensions.push(ScopeDimension::Tenant);
    let (empty, target) = (RuntimeObject::new(), FactKey::new("demo.Item", "i-1"));
    for (rule, pre_storage, scopes) in [
        (wrong_type, false, &[&scope][..]),
        (tenant, true, &[&scope, &spoofed]),
    ] {
        let (policy, action) = build_policy_from_rule(rule)?;
        let cell_scope = demo_scope();
        with_actor(Some(&actor), || {
            if pre_storage {
                let op = Operation::CallAction("demo.item.upsert".to_owned());
                let req = AccessRequest {
                    scope: &cell_scope,
                    actor: Some("u1"),
                    operation: op,
                };
                assert!(policy.authorize(&req).is_err());
            }
            for s in scopes {
                let req = ActionAuthzRequest {
                    action: &action,
                    scope: s,
                    actor: "u1",
                    input: &empty,
                    target: &target,
                    target_values: None,
                };
                assert!(matches!(
                    policy.action(&req),
                    Err(ActionDenial::Forbidden { .. })
                ));
            }
        });
    }
    for dimension in ["tenantId", "workspaceId", "businessUnitId", "unknown"] {
        let mut extra = scope.clone();
        extra.insert(dimension.to_owned(), "foreign".to_owned());
        assert!(super::access_eval::kernel_scope_matches_cell(&demo_scope(), &extra).is_err());
    }
    assert!(super::access_eval::kernel_scope_matches_cell(&demo_scope(), &scope).is_ok());
    Ok(())
}

#[test]
fn wave2_hub_ifc_precondition_clearance_and_action_governed_slices() -> TestResult {
    let docs: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/wave2_hub_ifc.json"))?;
    let cell = open_cell(&docs)?;
    let actor = |id: &str, role: &str| LocalActor::new(id, vec![role.into()]);
    let ops = actor("ops-1", "ops").with_attributes(BTreeMap::from([(
        "allowed_party".into(),
        norn_kernel::authz::AttrValue::String("P-1".into()),
    )]));
    let (payroll, auditor) = (actor("pay-1", "payroll"), actor("aud-1", "auditor"));
    let call = |who: &LocalActor, action: &str, key: &str, input: serde_json::Value| {
        let body = json!({"input": input, "idempotencyKey": key}).to_string();
        cell.call_action(&action_query(None), Some(who), action, &body)
    };
    for (k, id, phone, sal) in [
        ("seed-p1", "P-1", "555-0100", 250),
        ("seed-p2", "P-2", "555-0200", 50),
    ] {
        let input = json!({"party_id":id,"active":true,"phone":phone,"salary":sal});
        call(&ops, "hr.seed_party", k, input).map_err(|e| refusal_err(&e))?;
    }
    assert!(
        cell.get_object(&scope_query(), Some(&ops), "hr.Party", "P-1")
            .is_err()
    );
    for (action, key, cid) in [
        ("hr.link_create", "c1", "C-1"),
        ("hr.link_upsert", "c2", "C-2"),
        ("hr.link_update", "c3", "C-1"),
        ("hr.link_activate", "c4", "C-1"),
        ("hr.link_opt", "c6", "C-6"),
        ("hr.link_scoped", "c7", "C-7"),
    ] {
        let input = json!({"contract_id":cid,"party_id":"P-1"});
        call(&ops, action, key, input).map_err(|e| format!("{action}: {}", refusal_err(&e)))?;
    }
    for (label, id, role) in [
        ("wrong-role", "intruder", "viewer"),
        ("missing-attr", "ops-2", "ops"),
    ] {
        let who = actor(id, role);
        let input = json!({"contract_id":"C-DENY","party_id":"P-1"});
        let err = call(&who, "hr.link_scoped", label, input)
            .err()
            .ok_or("denied")?;
        assert!(matches!(err.status, 403 | 404), "{label}");
    }
    for (id, memo) in [("n-ok", "ok"), ("n-no", "nope")] {
        let input = json!({"note_id":id,"party_id":"P-1","memo":memo});
        call(&payroll, "hr.payroll_note", id, input).map_err(|e| refusal_err(&e))?;
    }
    assert!(
        cell.get_object(&scope_query(), Some(&payroll), "hr.PayrollNote", "n-ok")
            .is_ok()
    );
    let hidden = cell.get_object(&scope_query(), Some(&auditor), "hr.PayrollNote", "n-ok");
    assert_eq!(hidden.err().ok_or("hidden")?.status, 404);
    for (label, src, who, ok) in [
        ("cleared-check", "n-ok", &payroll, true),
        ("uncleared-true", "n-ok", &auditor, false),
        ("uncleared-false", "n-no", &auditor, false),
    ] {
        let input = json!({"note_id":label,"source_note_id":src,"party_id":"P-1","memo":"checked"});
        let res = call(who, "hr.check_note", label, input);
        if ok {
            res.map_err(|e| refusal_err(&e))?;
        } else {
            let err = res.err().ok_or("refuse")?;
            assert_eq!(
                (err.status, err.code.as_str()),
                (403, "authz.denied"),
                "{label}"
            );
        }
    }
    Ok(())
}
