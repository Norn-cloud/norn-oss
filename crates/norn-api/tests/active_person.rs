#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "a complete check over synthetic definitions"
)]

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use hegel::generators as gs;
use norn_api::authz::ReadCapability;
use norn_api::cell_restore::{ExportSights, backup_cell, restore_cell, restore_export};
use norn_api::live::{CHANGES_PROTOCOL, LiveCell as _, LiveReads, LiveSession, Outgoing};
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::{ObjectAccess, get_object_query, get_queried_object};
use norn_api::policy::{LocalActor, PolicyObjectAccess, with_actor};
use norn_api::refusal::Refusal;
use norn_api::route_table::{ROUTE_TABLE, RouteEffect, effect, is_public_health};
use norn_api::runtime::{
    CellRuntime, DEFAULT_LOCAL_CLOCK_MS, DISCLOSURE_AUTHORITY_HEADER, HttpRequest, HttpResponse,
    LocalCellPacks,
};
use norn_api::scope::CellScope;
use norn_api::signed_in::SignedIn;
use norn_cell::engine::{
    CallbackEngine, CallbackStorageEmulator, NativeEngine, SqlEngine, SqlValue,
};
use norn_cell::engine_release::{EngineStamp, LAYOUT_VERSION, StoredVersion, stored_version};
use norn_cell::{
    CellError, CommitBatch, EmergencyAccess, FactWriteRow, ObjectRecord, StoreOptions, day_in,
};
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::authz::{AccessRequest, ActorKind};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, kept, opened};
use crate::cell_fixture::{demo_query, demo_scope, put_row, writes};
use crate::later_markings::installed_as_given;
use crate::query_support::governed::commit_owned;

const MEMBER: &str = "sample.Member";
const HELPER: &str = "sample.Helper";
const SCAN: &str = "sample.Scan";
const ZONE: &str = "Africa/Cairo";
const REVIEW_SUBJECT: &str = "/payload/extensions/norn.v2~11.0.0/action/review/subjectType";
const DAY_MS: u64 = 86_400_000;
const EIGHT_HOURS_MS: u64 = 28_800_000;
const STATUSES: [Option<&str>; 3] = [Some("active"), Some("suspended"), None];
const DAYS: [Option<Day>; 4] = [
    None,
    Some(Day::Yesterday),
    Some(Day::Today),
    Some(Day::Tomorrow),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Day {
    Yesterday,
    Today,
    Tomorrow,
}

impl Day {
    fn text(self) -> Result<String, Failure> {
        let now = DEFAULT_LOCAL_CLOCK_MS;
        let at = match self {
            Self::Yesterday => now.saturating_sub(DAY_MS),
            Self::Today => now,
            Self::Tomorrow => now.saturating_add(DAY_MS),
        };
        Ok(day_in(at, ZONE)?)
    }
}

#[derive(Debug, Clone, Copy)]
struct Held {
    status: Option<&'static str>,
    from: Option<Day>,
    until: Option<Day>,
}

impl Held {
    const ACTIVE: Self = Self {
        status: Some("active"),
        from: None,
        until: None,
    };
    const SUSPENDED: Self = Self {
        status: Some("suspended"),
        ..Self::ACTIVE
    };

    fn every() -> Vec<Self> {
        let mut every = Vec::new();
        for status in STATUSES {
            for from in DAYS {
                every.extend(DAYS.map(|until| Self {
                    status,
                    from,
                    until,
                }));
            }
        }
        every
    }

    fn counts(self) -> bool {
        self.status == Some("active")
            && self.from.is_none_or(|first| first <= Day::Today)
            && self.until.is_none_or(|last| last >= Day::Today)
    }

    fn row(self, key: &str, subject: &str) -> Result<FactWriteRow, Failure> {
        let mut values: BTreeMap<String, RuntimeValue> = BTreeMap::from([
            ("person".to_owned(), subject.into()),
            ("role".to_owned(), "clerk".into()),
        ]);
        if let Some(status) = self.status {
            values.insert("status".to_owned(), status.into());
        }
        for (name, day) in [("starts", self.from), ("ends", self.until)] {
            if let Some(day) = day {
                values.insert(name.to_owned(), day.text()?.as_str().into());
            }
        }
        Ok(FactWriteRow::Put {
            object_type: MEMBER.to_owned(),
            key: key.to_owned(),
            values,
        })
    }
}

fn artifact(id: &str, kind: &str, name: &str, version: &str, payload: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "sample",
        "name": name, "version": version, "lifecycle": "draft", "dependencies": [],
        "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "provenance": {"source": "authoring_sdk"}, "payload": payload
    })
}

fn declaration(version: &str, active: &[&str], keepers: &[&str], free: &[&str]) -> Value {
    artifact(
        "sample.members.membership",
        "membership",
        "members",
        version,
        &json!({
            "membershipVersion": "0.1", "objectType": MEMBER, "subject": "person",
            "status": "status", "active": active, "from": "starts", "until": "ends",
            "timezone": ZONE, "keepers": {"property": "role", "anyOf": keepers},
            "withoutRecord": free
        }),
    )
}

fn documents() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/later_markings.json"))?;
    let property = |id: &str, kind: &str| json!({"id": id, "type": {"kind": kind}});
    let optional = |id: &str, kind: &str| json!({"id": id, "type": {"kind": kind}, "constraints": {"nullable": true}});
    documents.push(artifact(
        "sample.Member.entity",
        "entity",
        "Member",
        "1.0.0",
        &json!({"entityVersion": "2.0", "objectType": {
            "name": MEMBER,
            "properties": [
                property("person", "text"), property("role", "text"), optional("status", "text"),
                optional("starts", "date"), optional("ends", "date")
            ]
        }}),
    ));
    let free = ["service:importer"];
    documents.push(declaration("1.0.0", &["active"], &["keeper"], &free));
    Ok(documents)
}

fn roles() -> Vec<String> {
    ["owner", "admin", "clerk", "holder", "reviewer"]
        .map(str::to_owned)
        .into()
}

fn person(name: &str) -> LocalActor {
    LocalActor::new(format!("user:{name}"), roles())
}

fn key(name: &str, responsible: Option<&str>) -> LocalActor {
    LocalActor {
        actor_kind: ActorKind::Service,
        responsible: responsible.map(|name| format!("user:{name}")),
        ..LocalActor::new(format!("service:{name}"), roles()).with_auth_method("api_key")
    }
}

fn keeper(name: &str) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: MEMBER.to_owned(),
        key: name.to_owned(),
        values: BTreeMap::from([
            ("person".to_owned(), format!("user:{name}").as_str().into()),
            ("role".to_owned(), "keeper".into()),
            ("status".to_owned(), "active".into()),
        ]),
    }
}

fn callers(rows: &mut Vec<FactWriteRow>) -> Result<Vec<(LocalActor, bool)>, Failure> {
    let mut callers = vec![
        (person("kept"), true),
        (person("stranger"), false),
        (key("alone", None), false),
        (key("importer", None), true),
        (key("led-by-a-stranger", Some("stranger")), false),
        (person("twice"), true),
    ];
    rows.push(keeper("kept"));
    rows.push(Held::SUSPENDED.row("twice-1", "user:twice")?);
    rows.push(Held::ACTIVE.row("twice-2", "user:twice")?);
    for (index, held) in Held::every().into_iter().enumerate() {
        let name = format!("p{index}");
        rows.push(held.row(&name, &format!("user:{name}"))?);
        callers.push((person(&name), held.counts()));
        callers.push((key(&format!("led-{index}"), Some(&name)), held.counts()));
        let own = format!("own-{index}");
        rows.push(held.row(&own, &format!("service:{own}"))?);
        callers.push((key(&own, Some("kept")), held.counts()));
    }
    Ok(callers)
}

fn routes() -> Vec<(&'static str, String)> {
    ROUTE_TABLE
        .iter()
        .filter(|route| {
            route.template != "/v1/openapi.json" && !is_public_health(route.method, route.template)
        })
        .map(|route| {
            let path = [
                ("{type}", "sample.Card"),
                ("{viewId}", "sample.all"),
                ("{goalId}", "sample.goal"),
                ("{actionId}", "sample.from_scan"),
                ("{connector}", "sample.mail"),
                ("{id}", "c1"),
            ]
            .into_iter()
            .fold(route.template.to_owned(), |path, (name, value)| {
                path.replace(name, value)
            });
            (route.method, path)
        })
        .collect()
}

fn asked<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    actor: Option<&LocalActor>,
    (method, path): (&str, &str),
) -> (u16, Value) {
    let request = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: if method == "GET" { "" } else { "{}" }.to_owned(),
    };
    let answer = runtime.dispatch(&request, actor);
    let told: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
    (answer.status, told["code"].clone())
}

fn followed(
    runtime: &CellRuntime<NativeEngine>,
    actor: &LocalActor,
) -> Result<LiveSession, String> {
    LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor.clone()), runtime)
        .map_err(|refusal| refusal.code)
}

fn entries(stored: &Path) -> Result<Vec<EmergencyAccess>, Failure> {
    let ledger = kept(stored)?.read().ledger(1)?;
    Ok(ledger
        .iter()
        .filter_map(|entry| EmergencyAccess::from_ledger_event(&entry.event))
        .collect())
}

fn saved(stored: &Path) -> Result<u64, Failure> {
    Ok(kept(stored)?.read().snapshot_version()?.0)
}

#[test]
fn only_a_record_in_force_opens_the_workspace() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut rows = vec![card()];
    let callers = callers(&mut rows)?;
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(
        &stored,
        &documents()?,
        &writes(demo_scope().key(), time, rows),
    )?;
    let before = saved(&stored)?;
    let runtime = opened(&stored, &[])?;
    let refused = (403, json!("authz.no_active_access"));
    let cards = ("GET", "/v1/objects/sample.Card");
    let routes = routes();
    for (actor, allowed) in &callers {
        let who = format!("{} {:?}", actor.user_id, actor.responsible);
        let admission = runtime.admission(Some(&actor.clone().attested()));
        assert_eq!(admission.is_ok(), *allowed, "{who}");
        let told = followed(&runtime, actor).err();
        let wanted = (!allowed).then(|| "authz.no_active_access".to_owned());
        assert_eq!(told, wanted, "{who}");
        if *allowed {
            assert_eq!(
                asked(&runtime, Some(actor), cards),
                (200, Value::Null),
                "{who}"
            );
        } else {
            for (method, path) in &routes {
                let told = asked(&runtime, Some(actor), (method, path));
                assert_eq!(told, refused, "{who} {method} {path}");
            }
        }
    }
    for (method, path) in &routes {
        let told = asked(&runtime, None, (method, path));
        assert_eq!(told, refused, "nobody {method} {path}");
    }
    drop(runtime);
    assert_eq!(saved(&stored)?, before);
    assert_eq!(callers.iter().filter(|(_, allowed)| *allowed).count(), 30);
    let empty = directory.path().join("empty.sqlite");
    filled(
        &empty,
        &documents()?,
        &writes(demo_scope().key(), time, vec![card()]),
    )?;
    let runtime = opened(&empty, &[])?;
    let owner = person("first");
    let clerk = LocalActor::new(owner.user_id.clone(), roles().split_off(2));
    let shown = (200, Value::Null);
    for (actor, wanted) in [(&owner, &shown), (&clerk, &refused), (&owner, &shown)] {
        assert_eq!(&asked(&runtime, Some(actor), cards), wanted, "{actor:?}");
    }
    Ok(())
}

fn reviewed_members() -> Result<Vec<Value>, Failure> {
    let mut documents = documents()?;
    for document in &mut documents {
        if document["kind"] == "membership" || document["name"] == "Member" {
            document["scope"] = json!({"orgId": "org_demo"});
        }
        if document["name"] == "Scan" {
            document["payload"]["objectType"]["extends"] = json!(MEMBER);
            document["payload"]["extensions"]["norn.v2/1.0.0"]["object"]["extends"] = json!(MEMBER);
        }
    }
    let rules = rules_of(&mut documents)?;
    let mut read = rules
        .iter()
        .find(|rule| rule["resourceType"] == "sample.Card")
        .ok_or("no rule for cards")?
        .clone();
    read["resourceType"] = json!(MEMBER);
    read["ruleId"] = json!("read_members");
    rules.push(read);
    Ok(documents)
}

fn narrower_members() -> Result<Vec<Value>, Failure> {
    let mut documents = reviewed_members()?;
    documents.retain(|document| document["kind"] != "action");
    rules_of(&mut documents)?.retain(|rule| rule["ruleId"] != "from_scan");
    Ok(documents)
}

fn declared_after(
    stored: &Path,
    documents: &[Value],
    members: &CommitBatch,
) -> Result<(), Failure> {
    let (_declared, others) = documents.split_last().ok_or("no declaration")?;
    filled(stored, others, members)?;
    installed_as_given(stored, documents, 20)
}

#[test]
fn an_account_with_a_record_of_its_own_never_follows_its_responsible_person() -> Result<(), Failure>
{
    let directory = tempfile::tempdir()?;
    let documents = narrower_members()?;
    let (declared, undeclared) = documents.split_last().ok_or("no declaration")?;
    let mut rows = vec![keeper("kept")];
    let mut accounts = vec![(key("without-a-record", Some("kept")), true)];
    for (kind, object_type) in [("member", MEMBER), ("scan", "sample.Scan")] {
        for (state, held) in [("active", Held::ACTIVE), ("ended", Held::SUSPENDED)] {
            let name = format!("{kind}-{state}");
            let mut row = held.row(&name, &format!("service:{name}"))?;
            if let FactWriteRow::Put {
                object_type: stored_as,
                values,
                ..
            } = &mut row
                && object_type != MEMBER
            {
                object_type.clone_into(stored_as);
                let _none = values.insert("graph".to_owned(), "one".into());
            }
            rows.push(row);
            accounts.push((key(&name, Some("kept")), held.counts()));
        }
    }
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let members = writes(demo_scope().key(), time, rows);
    let [with, without, reviewed] =
        ["with", "without", "reviewed"].map(|name| directory.path().join(format!("{name}.sqlite")));
    filled(&with, &documents, &members)?;
    filled(&without, undeclared, &members)?;
    declared_after(&reviewed, &reviewed_members()?, &members)?;
    let (installed, planning) = (opened(&with, &[])?, opened(&without, &[])?);
    let reviewing = opened(&reviewed, &[])?;
    let cards = ("GET", "/v1/objects/sample.Card");
    for (account, allowed) in &accounts {
        let who = &account.user_id;
        let set_aside = who.starts_with("service:scan-");
        for (runtime, opens) in [(&installed, *allowed), (&reviewing, *allowed && !set_aside)] {
            let wanted = if opens {
                (200, Value::Null)
            } else {
                (403, json!("authz.no_active_access"))
            };
            assert_eq!(asked(runtime, Some(account), cards), wanted, "{who}");
        }
        let (status, plan) = planned(&planning, account, std::slice::from_ref(declared));
        let wanted = if *allowed {
            (200, Value::Null)
        } else {
            (409, json!("membership.installer_without_access"))
        };
        assert_eq!((status, plan["code"].clone()), wanted, "{who} {plan}");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Saved {
    Member,
    Scan,
    Deleted,
}

fn every_order(longest: usize) -> Vec<Vec<Saved>> {
    let mut last = vec![Vec::new()];
    let mut all = last.clone();
    for _ in 0..longest {
        last = last
            .iter()
            .flat_map(|done: &Vec<Saved>| {
                let next = match done.last() {
                    None | Some(Saved::Deleted) => [Saved::Member, Saved::Scan],
                    Some(kind) => [*kind, Saved::Deleted],
                };
                next.map(|next| [done.as_slice(), &[next]].concat())
            })
            .collect();
        all.extend(last.iter().cloned());
    }
    all
}

fn as_scan(mut row: FactWriteRow) -> FactWriteRow {
    if let FactWriteRow::Put {
        object_type,
        values,
        ..
    } = &mut row
    {
        SCAN.clone_into(object_type);
        let _none = values.insert("graph".to_owned(), "one".into());
    }
    row
}

fn card() -> FactWriteRow {
    let values = [("label", "one".into()), ("cost", 5_i64.into())];
    put_row("sample.Card", "c1", values)
}

fn installed(
    runtime: &CellRuntime<NativeEngine>,
    actor: &LocalActor,
    artifact: &Value,
) -> Result<Value, Failure> {
    let (status, plan) = planned(runtime, actor, std::slice::from_ref(artifact));
    assert_eq!(status, 200, "{plan}");
    let body = json!({"artifacts": [artifact], "expectedVersion": plan["baseVersion"]});
    let (status, told) = posted(runtime, actor, "/v1/cell/definitions:apply", &body)?;
    assert_eq!(status, 200, "{told}");
    Ok(plan)
}

#[test]
fn only_a_record_of_the_declared_type_ends_the_first_setup() -> Result<(), Failure> {
    let mut undeclared = narrower_members()?;
    let _declaration = undeclared.pop();
    let declared = |free: &[&str]| {
        let mut declared = declaration("1.0.0", &["active"], &["keeper"], free);
        declared["payload"]["objectType"] = json!(SCAN);
        declared
    };
    let cards = ("GET", "/v1/objects/sample.Card");
    let owner = person("owner");
    let clerk = LocalActor::new(owner.user_id.clone(), roles().split_off(2));
    let shown = (200, Value::Null);
    let closed = (403, json!("authz.no_active_access"));
    for order in every_order(4) {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("sample.sqlite");
        let mut time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        filled(
            &stored,
            &undeclared,
            &writes(demo_scope().key(), time, vec![card()]),
        )?;
        let mut kind = MEMBER;
        let mut deleted = 0_usize;
        for saved in &order {
            let id = format!("m{deleted}");
            let row = Held::ACTIVE.row(&id, "user:reader")?;
            let row = match saved {
                Saved::Member => row,
                Saved::Scan => as_scan(row),
                Saved::Deleted => FactWriteRow::Delete {
                    object_type: kind.to_owned(),
                    key: id,
                },
            };
            deleted = deleted.saturating_add(usize::from(*saved == Saved::Deleted));
            kind = if *saved == Saved::Scan { SCAN } else { MEMBER };
            time = time.saturating_add(10);
            let batch = writes(demo_scope().key(), time, vec![row]);
            drop(commit_owned(kept(&stored)?, &batch)?);
        }
        let had_one = order.contains(&Saved::Scan);
        let runtime = opened(&stored, &[])?;
        for (free, code) in [
            (&[][..], "membership.installer_without_access"),
            (&["user:owner"][..], "membership.last_keeper"),
        ] {
            let (status, plan) = planned(&runtime, &owner, &[declared(free)]);
            let wanted = if had_one {
                (409, json!(code))
            } else {
                shown.clone()
            };
            assert_eq!((status, plan["code"].clone()), wanted, "{order:?} {plan}");
        }
        if had_one {
            continue;
        }
        let _plan = installed(&runtime, &owner, &declared(&[]))?;
        assert_eq!(asked(&runtime, Some(&owner), cards), shown, "{order:?}");
        assert_eq!(asked(&runtime, Some(&clerk), cards), closed, "{order:?}");
        let rows = vec![as_scan(keeper("first"))];
        let batch = writes(demo_scope().key(), time.saturating_add(10_000), rows);
        drop(commit_owned(kept(&stored)?, &batch)?);
        let first = person("first");
        assert_eq!(asked(&runtime, Some(&owner), cards), closed, "{order:?}");
        assert_eq!(asked(&runtime, Some(&first), cards), shown, "{order:?}");
    }
    Ok(())
}

#[test]
fn no_message_is_answered_after_the_last_day() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let last_day = Held {
        until: Some(Day::Today),
        ..Held::ACTIVE
    };
    let rows = vec![card(), keeper("kept"), last_day.row("m1", "user:reader")?];
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let batch = writes(demo_scope().key(), time, rows);
    filled(&stored, &documents()?, &batch)?;
    let runtime = opened(&stored, &[])?;
    let last = last_of_the_day()?;
    let _now = runtime.advance_clock_to(last);
    let reads = LiveReads::default();
    let path = "/v1/objects/sample.Card?orgId=org_demo&environmentId=dev";
    let subscribe = |id: &str| json!({"type": "subscribe", "id": id, "path": path});
    let messages = [
        subscribe("cards"),
        subscribe("more"),
        json!({"type": "unsubscribe", "id": "cards"}),
        json!({"type": "catchUp", "id": "cards"}),
        json!({"type": "renew", "id": "cards", "token": "next"}),
        json!({"type": "confirmed"}),
        json!({"type": "other", "id": "cards"}),
        json!({"type": "subscribe"}),
    ];
    let reader = person("reader");
    let mut sessions = Vec::new();
    for message in &messages {
        for first in [None, Some(subscribe("cards"))] {
            let mut session = followed(&runtime, &reader)?;
            if let Some(first) = first {
                let told = session.receive(&reads, &runtime, &first.to_string());
                let shown = |sent: &Outgoing| matches!(sent, Outgoing::Message(text) if text.to_string().contains("label"));
                assert!(told.iter().any(shown), "{told:?}");
            }
            sessions.push((message, session));
        }
    }
    let _now = runtime.advance_clock_to(last.saturating_add(1));
    for (message, mut session) in sessions {
        let told = session.receive(&reads, &runtime, &message.to_string());
        assert!(
            matches!(told.as_slice(), [Outgoing::Close { code: 4401, .. }]),
            "{message} {told:?}"
        );
    }
    Ok(())
}

struct Counting {
    inner: NativeEngine,
    asked: Rc<Cell<usize>>,
}

impl SqlEngine for Counting {
    forward_engine_metadata!();
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.asked.set(self.asked.get().saturating_add(1));
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Current {
    Nothing,
    InForce,
    Narrower,
    SetAside,
    Damaged,
}

#[derive(Debug, Clone, Copy)]
struct Kept {
    split: bool,
    current: Current,
    first: bool,
}

impl Kept {
    fn documents(self) -> Result<Vec<Value>, Failure> {
        let mut documents = if self.current == Current::SetAside {
            reviewed_members()?
        } else {
            narrower_members()?
        };
        if !self.split {
            return Ok(documents);
        }
        let at = documents
            .iter()
            .position(|document| document["name"] == "Member")
            .ok_or("no member type")?;
        let mut party = documents[at].clone();
        party["artifactId"] = json!("sample.Party.entity");
        party["name"] = json!("Party");
        party["payload"]["objectType"]["name"] = json!("sample.Party");
        let member = &mut documents[at]["payload"]["objectType"];
        member["extends"] = json!("sample.Party");
        let own = member["properties"]
            .as_array_mut()
            .ok_or("no properties")?
            .split_off(2);
        party["payload"]["objectType"]["properties"] = member["properties"].take();
        member["properties"] = json!(own);
        documents.insert(at, party);
        Ok(documents)
    }

    const fn key(self) -> &'static str {
        if self.first { "a" } else { "z" }
    }

    fn rows(self, ended: &[Held]) -> Result<Vec<FactWriteRow>, Failure> {
        let row = |held: Held, key: &str, narrower: bool| {
            let mut row = held.row(key, "user:reader")?;
            if let FactWriteRow::Put {
                object_type,
                values,
                ..
            } = &mut row
                && narrower
            {
                "sample.Scan".clone_into(object_type);
                let _none = values.insert("graph".to_owned(), "one".into());
            }
            Ok::<_, Failure>(row)
        };
        let mut rows = vec![keeper("kept")];
        for (at, held) in ended.iter().enumerate() {
            rows.push(row(*held, &format!("m{at}"), at % 2 == 1)?);
        }
        if self.current != Current::Nothing {
            let narrower = matches!(self.current, Current::Narrower | Current::SetAside);
            rows.push(row(Held::ACTIVE, self.key(), narrower)?);
        }
        Ok(rows)
    }

    fn told(self, ended: &[Held]) -> Result<((u16, Value), usize), Failure> {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("sample.sqlite");
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        let members = writes(demo_scope().key(), time, self.rows(ended)?);
        let documents = self.documents()?;
        if self.current == Current::SetAside {
            declared_after(&stored, &documents, &members)?;
        } else {
            filled(&stored, &documents, &members)?;
        }
        let count = Rc::new(Cell::new(0));
        let engine = Counting {
            inner: NativeEngine::open(&stored, StoreOptions::default())?,
            asked: Rc::clone(&count),
        };
        let packs = LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &[],
        };
        let runtime =
            CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
                .map_err(|error| format!("{error:?}"))?;
        if self.current == Current::Damaged {
            NativeEngine::open(&stored, StoreOptions::default())?.execute(
                "DELETE FROM \"o:sample.Member\" WHERE \"_id\"=?1",
                &[SqlValue::Text(self.key().to_owned())],
            )?;
        }
        let cards = ("GET", "/v1/objects/sample.Card");
        let reader = person("reader");
        let first = asked(&runtime, Some(&reader), cards);
        count.set(0);
        let again = asked(&runtime, Some(&reader), cards);
        assert_eq!(first, again);
        Ok((again, count.get()))
    }
}

#[test]
fn ended_records_change_neither_the_answer_nor_the_number_of_queries() -> Result<(), Failure> {
    let mut ended = Held::every();
    ended.retain(|held| !held.counts());
    let closed = (403, json!("authz.no_active_access"));
    let situations = [
        (Current::Nothing, closed.clone(), closed.clone()),
        (Current::InForce, (200, Value::Null), (200, Value::Null)),
        (Current::Narrower, (200, Value::Null), (200, Value::Null)),
        (Current::SetAside, closed.clone(), closed.clone()),
        (Current::Damaged, closed, (500, json!("host.error"))),
    ];
    for (current, together, apart) in situations {
        for (split, answer) in [(false, &together), (true, &apart)] {
            for first in [false, true] {
                let kept = Kept {
                    split,
                    current,
                    first,
                };
                let alone = kept.told(&[])?;
                assert_eq!(&alone.0, answer, "{kept:?}");
                for count in [1, ended.len()] {
                    let some = ended.get(..count).ok_or("too few records")?;
                    assert_eq!(kept.told(some)?, alone, "{kept:?} {count}");
                }
            }
        }
    }
    Ok(())
}

struct EndedDuring {
    stored: PathBuf,
    step: usize,
    steps: AtomicUsize,
    failed: Mutex<Option<String>>,
}

impl EndedDuring {
    fn end(&self) -> Result<(), Failure> {
        let rows = vec![
            Held::SUSPENDED.row("m1", "user:reader")?,
            put_row(
                "sample.Card",
                "c1",
                [("label", "after".into()), ("cost", 5_i64.into())],
            ),
        ];
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(20);
        let batch = writes(demo_scope().key(), time, rows);
        drop(commit_owned(kept(&self.stored)?, &batch)?);
        Ok(())
    }
}

impl ObjectAccess for EndedDuring {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<AccessRequest, Refusal> {
        PolicyObjectAccess.access(scope, actor, capability, object_type, row)
    }

    fn is_row_independent_mapping(&self) -> bool {
        true
    }

    fn within_snapshot(&self) {
        if self.steps.fetch_add(1, Ordering::Relaxed) == self.step
            && let Err(error) = self.end()
            && let Ok(mut failed) = self.failed.lock()
        {
            *failed = Some(error.to_string());
        }
    }
}

#[test]
fn access_that_ends_during_a_read_never_shows_what_was_saved_with_its_end() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let full = directory.path().join("full.sqlite");
    let card = [("label", "before".into()), ("cost", 5_i64.into())];
    let rows = vec![
        keeper("kept"),
        Held::ACTIVE.row("m1", "user:reader")?,
        put_row("sample.Card", "c1", card),
    ];
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let batch = writes(demo_scope().key(), time, rows);
    filled(&full, &documents()?, &batch)?;
    let reader = person("reader");
    for (listed, beside) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut told = BTreeSet::new();
        for step in 0..64 {
            let name = format!("{listed}-{beside}-{step}.sqlite");
            let stored = directory.path().join(name);
            CellRuntime::backup_file(&full, &stored).map_err(|refusal| refusal.message)?;
            let runtime = opened(&stored, &[])?;
            let access = EndedDuring {
                stored,
                step,
                steps: AtomicUsize::new(0),
                failed: Mutex::default(),
            };
            let (host, scope, who) = (runtime.host(), demo_query(), Some(reader.user_id.as_str()));
            let answer = with_actor(Some(&reader), || {
                let reads = if beside {
                    host.reads()
                } else {
                    host.reads_with_writes()
                };
                if listed {
                    let query = ObjectQueryParams::default();
                    get_object_query(&reads, &scope, who, "sample.Card", &query, &access)
                        .map(|page| json!(page.records))
                } else {
                    get_queried_object(&reads, &scope, who, "sample.Card", "c1", &access)
                        .map(|record| json!([record.as_inner()]))
                }
            });
            let answer = match answer {
                Ok(records) => records[0]["values"]["label"]
                    .as_str()
                    .ok_or("no label")?
                    .to_owned(),
                Err(refusal) => refusal.code,
            };
            assert_eq!(access.failed.lock().as_deref().ok(), Some(&None));
            let ended = access.steps.load(Ordering::Relaxed) > step;
            told.insert((ended, answer));
            let card = ("GET", "/v1/objects/sample.Card/c1");
            let next = asked(&runtime, Some(&reader), card);
            let refused = (403, json!("authz.no_active_access"));
            let shown = (200, Value::Null);
            assert_eq!(next, if ended { refused } else { shown }, "step {step}");
            if !ended {
                break;
            }
        }
        let answers = |of: &[(bool, &str)]| -> BTreeSet<(bool, String)> {
            of.iter()
                .map(|(ended, answer)| (*ended, (*answer).to_owned()))
                .collect()
        };
        if beside {
            assert_eq!(told, answers(&[(false, "before"), (true, "before")]));
            continue;
        }
        let met = answers(&[(false, "before"), (true, "authz.no_active_access")]);
        assert!(met.is_subset(&told), "{told:?}");
        let mut allowed = met;
        allowed.extend(answers(&[
            (true, "before"),
            (true, "object.snapshot_moved"),
        ]));
        assert!(told.is_subset(&allowed), "{told:?}");
    }
    Ok(())
}

fn copied(stored: &Path) -> Result<Vec<(&'static str, PathBuf)>, Failure> {
    let beside = |name: &str| stored.with_file_name(name);
    let copies = ["file", "cell", "export", "fork"].map(|name| (name, beside(name)));
    let [(_, file), (_, cell), (_, export), (_, fork)] = &copies;
    CellRuntime::backup_file(stored, file).map_err(|refusal| refusal.message)?;
    let _cell = restore_cell(stored, cell, &beside("staging"), None, false)?;
    let folder = beside("backup");
    let _backup = backup_cell(stored, &folder, None, None)?;
    let _export = restore_export(&folder, export, None, ExportSights::Without)?;
    let store = kept(stored)?;
    let head = store.verified_head()?;
    store.fork("trial", &head)?.backup_to_file(fork)?;
    Ok(copies.into())
}

#[test]
fn every_copy_of_a_workspace_opens_to_the_same_people() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut rows = Vec::new();
    let callers = callers(&mut rows)?;
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(
        &stored,
        &documents()?,
        &writes(demo_scope().key(), time, rows),
    )?;
    let mut workspaces = copied(&stored)?;
    workspaces.push(("original", stored));
    let closed = (403, json!("authz.no_active_access"));
    let cards = ("GET", "/v1/objects/sample.Card");
    for (copy, path) in workspaces {
        let StoredVersion::Stamped(stamp) = stored_version(&NativeEngine::open_read_only(&path)?)?
        else {
            return Err(format!("{copy} has no engine stamp").into());
        };
        let stamp: EngineStamp = serde_json::from_str(&stamp)?;
        assert_eq!(stamp.storage, LAYOUT_VERSION, "{copy}");
        let runtime = opened(&path, &[])?;
        for (actor, allowed) in &callers {
            let who = format!("{copy} {} {:?}", actor.user_id, actor.responsible);
            let admission = runtime.admission(Some(&actor.clone().attested()));
            assert_eq!(admission.is_ok(), *allowed, "{who}");
            let wanted = match (*allowed, copy) {
                (false, _) => closed.clone(),
                (true, "fork") => (403, json!("authz.denied")),
                (true, _) => (200, Value::Null),
            };
            assert_eq!(asked(&runtime, Some(actor), cards), wanted, "{who}");
        }
        assert_eq!(asked(&runtime, None, cards), closed, "{copy}");
        drop(runtime);
        for successor in [None, Some("next")] {
            let mut rows = vec![Held::SUSPENDED.row("kept", "user:kept")?];
            rows.extend(successor.map(keeper));
            let batch = writes(demo_scope().key(), time.saturating_add(10), rows);
            let told = commit_owned(kept(&path)?, &batch)
                .err()
                .map(|refusal| refusal.to_string());
            let last = told.as_deref().map(|told| told.contains("LastKeeper"));
            assert_eq!(
                last,
                successor.is_none().then_some(true),
                "{copy}: {told:?}"
            );
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fields {
    Open,
    ReadByReviewers,
    Marked(usize),
    MarkedWhenSaved,
}

fn member_place(at: usize) -> String {
    ["/0", "/1", "/2", "/3", "/4"].get(at).map_or_else(
        || "/payload/objectType".to_owned(),
        |property| format!("/payload/objectType/properties{property}"),
    )
}

fn planned(
    runtime: &CellRuntime<NativeEngine>,
    actor: &LocalActor,
    artifacts: &[Value],
) -> (u16, Value) {
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: "/v1/cell/definitions:plan".to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: json!({"artifacts": artifacts}).to_string(),
    };
    let answer = runtime.dispatch(&request, Some(actor));
    let told = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
    (answer.status, told)
}

#[test]
fn a_declaration_reads_no_protected_field() -> Result<(), Failure> {
    let kinds = [
        Fields::Open,
        Fields::ReadByReviewers,
        Fields::MarkedWhenSaved,
    ];
    for fields in kinds.into_iter().chain((0..6).map(Fields::Marked)) {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("sample.sqlite");
        let mut documents = documents()?;
        let _declaration = documents.pop();
        if let Fields::Marked(at) = fields {
            documents
                .last_mut()
                .and_then(|member| member.pointer_mut(&member_place(at)))
                .ok_or("no such place")?["markings"] = json!(["sample.first"]);
        }
        let rules = rules_of(&mut documents)?;
        let mut read = rules
            .iter()
            .find(|rule| rule["resourceType"] == "sample.Card")
            .ok_or("no rule for cards")?
            .clone();
        read["resourceType"] = json!(MEMBER);
        read["ruleId"] = json!("read_members");
        if fields == Fields::ReadByReviewers {
            read["allOf"] = json!([{"role": {"anyOf": ["reviewer"]}}]);
        }
        rules.push(read);
        let mut rows = Vec::new();
        let _callers = callers(&mut rows)?;
        rows.truncate(1);
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        let card = put_row(
            "sample.Card",
            "c1",
            [("label", "one".into()), ("cost", 5_i64.into())],
        );
        let cards = writes(demo_scope().key(), time, vec![card]);
        filled(&stored, &documents, &cards)?;
        let mut members = writes(demo_scope().key(), time.saturating_add(1), rows);
        if fields == Fields::MarkedWhenSaved {
            members.marking_reads = vec![FactExpectation {
                key: FactKey::new("sample.Card", "c1"),
                expected: FactVersion(1),
            }];
        }
        drop(commit_owned(kept(&stored)?, &members)?);
        let runtime = opened(&stored, &[])?;
        for (named, trusted) in [(roles(), true), (roles()[..3].to_vec(), false)] {
            let caller = LocalActor::new("user:owner", named);
            let told = |role: &str| {
                let declared = declaration("1.0.0", &["active"], &[role], &["user:owner"]);
                planned(&runtime, &caller, &[declared])
            };
            let (right, wrong) = (told("keeper"), told("somebody"));
            let who = format!("{fields:?} trusted {trusted}: {right:?} {wrong:?}");
            let open = fields == Fields::Open || (trusted && !matches!(fields, Fields::Marked(_)));
            if open {
                assert_eq!((right.0, wrong.0), (200, 409), "{who}");
                assert_eq!(wrong.1["code"], "membership.last_keeper", "{who}");
            } else {
                assert!(right.0 != 200 && right == wrong, "{who}");
                if !matches!(fields, Fields::Marked(_)) {
                    let refused = (403, json!("membership.confidential_records"));
                    assert_eq!((right.0, right.1["code"].clone()), refused, "{who}");
                }
            }
        }
    }
    Ok(())
}

fn rules_of(documents: &mut [Value]) -> Result<&mut Vec<Value>, Failure> {
    Ok(documents
        .iter_mut()
        .find(|document| document["kind"] == "policy")
        .and_then(|policy| policy.pointer_mut("/payload/rules"))
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?)
}

fn audit_rule() -> Value {
    json!({
        "actions": ["norn.audit"], "allOf": [{"role": {"anyOf": ["reviewer"]}}],
        "resourceType": "norn.Activity", "ruleId": "audit",
        "scope": {"dimensions": ["org", "environment"]}
    })
}

#[test]
fn a_plan_names_people_only_to_an_auditor_who_reads_their_records() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/members.json"))?;
    let rules = rules_of(&mut documents)?;
    rules
        .iter_mut()
        .find(|rule| rule["ruleId"] == "read_Member")
        .ok_or("no rule for members")?["allOf"] = json!([{"role": {"anyOf": ["holder"]}}]);
    rules.push(audit_rule());
    documents.push(declaration("1.0.0", &["active"], &["keeper"], &[]));
    let mut rows = vec![
        put_row("sample.Card", "c1", [("label", "one".into())]),
        Held::ACTIVE.row("ben", "user:ben")?,
    ];
    rows.push(put_row(
        MEMBER,
        "ada",
        [
            ("person", "user:ada".into()),
            ("role", "keeper".into()),
            ("status", "active".into()),
        ],
    ));
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(&stored, &documents, &writes(demo_scope().key(), time, rows))?;
    let runtime = opened(&stored, &[])?;
    let body = json!({
        "ids": {"card": "c1"}, "input": {"label": "user:ada"}, "idempotencyKey": "ben"
    });
    let done = posted(
        &runtime,
        &person("ben"),
        "/v2/actions/sample.relabel",
        &body,
    )?;
    assert_eq!(done.0, 200, "{done:?}");
    let mut next = declaration("1.0.1", &["user:ada"], &["user:ada"], &[]);
    let payload = next["payload"].as_object_mut().ok_or("no payload")?;
    let _dates = (payload.remove("from"), payload.remove("until"));
    payload.insert("objectType".to_owned(), json!("sample.Card"));
    payload.insert("subject".to_owned(), json!("label"));
    payload.insert("status".to_owned(), json!("label"));
    payload["keepers"]["property"] = json!("label");
    for audits in [false, true] {
        for reads in [false, true] {
            let roles = [
                Some("admin"),
                Some("clerk"),
                audits.then_some("reviewer"),
                reads.then_some("holder"),
            ];
            let roles = roles.into_iter().flatten().map(str::to_owned).collect();
            let caller = LocalActor::new("user:ada", roles);
            let (status, plan) = planned(&runtime, &caller, std::slice::from_ref(&next));
            assert_eq!(status, 200, "{plan}");
            let told = plan.to_string();
            let named = told.contains("defs.access_ends") && told.contains("user:ben");
            assert_eq!(named, audits && reads, "{audits} {reads} {told}");
            assert!(named || !told.contains("user:ben"), "{told}");
        }
    }
    Ok(())
}

type Finding = (String, String, Option<String>);

fn membership_faults(own: &[Value], base: &[Value]) -> Result<BTreeSet<Finding>, Failure> {
    let decoded = |documents: &[Value]| -> Result<Vec<ArtifactEnvelope>, Failure> {
        Ok(serde_json::from_value(json!(documents))?)
    };
    let context = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &decoded(base)?,
        tenant: None,
    };
    let found = check_artifact_set(&decoded(own)?, &context);
    Ok(found
        .into_iter()
        .filter(|found| found.code.as_str().starts_with("membership."))
        .map(|found| {
            let place = found.span.map(|span| span.pointer);
            (found.code.as_str().to_owned(), found.message, place)
        })
        .collect())
}

fn member_forms() -> Result<Vec<(Option<Value>, bool)>, Failure> {
    let documents = documents()?;
    let member = documents.iter().rev().nth(1).ok_or("no member type")?;
    let mut forms = vec![(Some(member.clone()), true), (None, false)];
    let mut status = |values: Value, fits: bool| -> Result<(), Failure> {
        let mut form = member.clone();
        let kind = json!({"kind": "enum", "values": values});
        *form
            .pointer_mut(&format!("{}/type", member_place(2)))
            .ok_or("no such place")? = kind;
        forms.push((Some(form), fits));
        Ok(())
    };
    status(json!([{"value": "active"}, {"value": "ended"}]), true)?;
    status(json!([{"value": "ended"}]), false)?;
    for at in 0..5 {
        let mut dropped = member.clone();
        dropped
            .pointer_mut("/payload/objectType/properties")
            .and_then(Value::as_array_mut)
            .ok_or("no properties")?
            .remove(at);
        let mut marked = member.clone();
        let mut counted = member.clone();
        for (form, name, value) in [
            (&mut marked, "markings", json!(["sample.first"])),
            (&mut counted, "type", json!({"kind": "integer"})),
        ] {
            form.pointer_mut(&member_place(at)).ok_or("no such place")?[name] = value;
        }
        forms.extend([dropped, marked, counted].map(|form| (Some(form), false)));
    }
    Ok(forms)
}

#[test]
fn a_declaration_is_judged_alike_however_the_set_is_split() -> Result<(), Failure> {
    let mut others = documents()?;
    let declared = others.pop().ok_or("no declaration")?;
    let _member = others.pop();
    for (member, fits) in member_forms()? {
        let parts = [
            vec![declared.clone()],
            member.into_iter().collect(),
            others.clone(),
        ];
        let whole = judged_alike(&parts)?;
        assert_eq!(whole.is_empty(), fits, "{whole:?}");
    }
    Ok(())
}

fn every_split(parts: &[Vec<Value>; 3]) -> Result<Vec<BTreeSet<Finding>>, Failure> {
    (0..8_u8)
        .map(|mask| {
            let own = [1, 2, 4].map(|part| mask & part != 0);
            let side = |wanted: bool| -> Vec<Value> {
                let held = parts.iter().zip(own).filter(|(_, own)| *own == wanted);
                held.flat_map(|(part, _)| part.clone()).collect()
            };
            membership_faults(&side(true), &side(false))
        })
        .collect()
}

fn judged_alike(parts: &[Vec<Value>; 3]) -> Result<BTreeSet<Finding>, Failure> {
    let mut splits = every_split(parts)?;
    let whole = splits.pop().ok_or("no split")?;
    for split in splits {
        assert_eq!(split, whole);
    }
    Ok(whole)
}

fn in_one_scope(documents: &mut [Value]) {
    for document in documents {
        document["scope"] = json!({"orgId": "org_demo", "environmentId": "dev"});
    }
}

fn place_of(documents: &[Value], name: &str) -> Result<usize, Failure> {
    Ok(documents
        .iter()
        .position(|document| document["name"] == name)
        .ok_or("no such definition")?)
}

fn marked_scans() -> Result<Vec<(Vec<Value>, bool)>, Failure> {
    const FIRST: &str = "/payload/objectType";
    const SECOND: &str = "/payload/extensions/norn.v2~11.0.0/object";
    let documents = narrower_members()?;
    let (member, scan) = (
        place_of(&documents, "Member")?,
        place_of(&documents, "Scan")?,
    );
    let shared = place_of(&documents, "Scanned")?;
    let marks = json!(["sample.first"]);
    let mut sets = vec![(documents.clone(), true)];
    let mut change = |at: usize, place: &str, name: &str, value: Value, fits: bool| {
        let mut set = documents.clone();
        set[at].pointer_mut(place).ok_or("no such place")?[name] = value;
        sets.push((set, fits));
        Ok::<_, Failure>(())
    };
    let graph = format!("{FIRST}/properties/0");
    change(scan, &graph, "markings", marks.clone(), true)?;
    for (at, place) in [
        (scan, FIRST),
        (scan, SECOND),
        (shared, "/payload/interface"),
    ] {
        change(at, place, "markings", marks.clone(), false)?;
    }
    let own = documents[scan].pointer(&graph).ok_or("no graph")?;
    let read = documents[member]["payload"]["objectType"]["properties"]
        .as_array()
        .ok_or("no properties")?;
    for property in read {
        let mut marked = property.clone();
        marked["markings"] = marks.clone();
        change(scan, FIRST, "properties", json!([own, marked]), false)?;
        let mut kind = if property["type"]["kind"] == "date" {
            json!({"kind": "date"})
        } else {
            json!({"kind": "text", "maxBytes": 64})
        };
        if property["constraints"]["nullable"] == json!(true) {
            kind = json!({"kind": "option", "inner": kind});
        }
        let name = property["id"].as_str().ok_or("no id")?;
        let place = format!("{SECOND}/properties");
        let marked = json!({"type": kind, "markings": marks});
        change(scan, &place, name, marked, false)?;
    }
    Ok(sets)
}

#[test]
fn a_declaration_reads_no_field_that_a_narrower_type_marks() -> Result<(), Failure> {
    for (documents, fits) in marked_scans()? {
        for together in [false, true] {
            let mut others = documents.clone();
            if together {
                in_one_scope(&mut others);
            }
            let declared = others.pop().ok_or("no declaration")?;
            let member = others.remove(place_of(&others, "Member")?);
            let whole = judged_alike(&[vec![declared], vec![member], others])?;
            assert_eq!(whole.is_empty(), fits, "{together} {whole:?}");
            for (code, _message, place) in &whole {
                assert_eq!(code, "membership.admission.property_kind");
                assert_eq!(place.as_deref(), Some("/payload/objectType"));
            }
        }
    }
    Ok(())
}

#[test]
fn a_declaration_needs_every_type_and_marking_to_be_readable() -> Result<(), Failure> {
    let documents = narrower_members()?;
    for name in ["Card", "Scan", "Member"] {
        for (place, part, value) in [
            ("/payload/objectType", "markings", json!(5)),
            ("/payload/objectType", "markings", json!([5])),
            ("/payload/objectType/properties/0", "markings", json!({})),
            ("/payload/objectType", "extends", json!("sample.Missing")),
            (
                "/payload/objectType/properties/0",
                "type",
                json!({"kind": 5}),
            ),
        ] {
            let mut others = documents.clone();
            let declared = others.pop().ok_or("no declaration")?;
            let mut unread = others.remove(place_of(&others, name)?);
            let held = unread.pointer_mut(place).ok_or("no such place")?;
            held[part] = value.clone();
            for found in every_split(&[vec![declared], vec![unread], others])? {
                let refused = found.iter().any(|(code, message, _place)| {
                    code == "membership.validation.invalid_declaration"
                        && message.contains("can't be read")
                });
                assert!(refused, "{name} {place} {part} {value} {found:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn reviewed_evidence_is_no_narrower_record_of_the_declared_type() -> Result<(), Failure> {
    let reviewing = documents()?;
    let reviewing = &reviewing[place_of(&reviewing, "from_scan")?];
    for narrower in [false, true] {
        for together in [false, true] {
            for subject in [SCAN, "sample.Scanned"] {
                let mut action = reviewing.clone();
                *action
                    .pointer_mut(REVIEW_SUBJECT)
                    .ok_or("no reviewed type")? = json!(subject);
                let mut others = narrower_members()?;
                if together {
                    in_one_scope(&mut others);
                }
                let declared = others.pop().ok_or("no declaration")?;
                if !narrower {
                    let scan = place_of(&others, "Scan")?;
                    for form in ["objectType", "extensions/norn.v2~11.0.0/object"] {
                        let _parent = others[scan]
                            .pointer_mut(&format!("/payload/{form}"))
                            .and_then(Value::as_object_mut)
                            .ok_or("no such form")?
                            .remove("extends");
                    }
                }
                for found in every_split(&[vec![declared], vec![action], others])? {
                    let refused = found
                        .iter()
                        .any(|(code, ..)| code == "membership.validation.invalid_declaration");
                    assert_eq!(refused, narrower, "{together} {subject} {found:?}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_declared_value_is_one_line_without_space_around_it() -> Result<(), Failure> {
    const LISTS: [&str; 3] = [
        "/payload/active",
        "/payload/keepers/anyOf",
        "/payload/withoutRecord",
    ];
    let mut others = documents()?;
    let _declaration = others.pop();
    let blank = |at: char| {
        matches!(
            u32::from(at),
            0x09..=0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f
                | 0x205f | 0x3000 | 0xfeff
        )
    };
    let control = |at: char| matches!(u32::from(at), 0..=0x1f | 0x7f..=0x9f);
    let characters = ('\0'..='\u{ff}')
        .chain('\u{2000}'..='\u{206f}')
        .chain(['\u{1680}', '\u{180e}', '\u{3000}', '\u{feff}', '\u{4e2d}']);
    for at in characters {
        let forms = [
            (format!("{at}ab"), control(at) || blank(at)),
            (format!("a{at}b"), control(at)),
            (format!("ab{at}"), control(at) || blank(at)),
        ];
        for turn in 0..3 {
            let mut turned = forms.iter().cycle().skip(turn);
            let mut next = || turned.next().ok_or("no form");
            let (active, keepers, free) = (next()?, next()?, next()?);
            let declared = declaration("1.0.0", &[&active.0], &[&keepers.0], &[&free.0]);
            let found: BTreeSet<String> = membership_faults(&[declared], &others)?
                .into_iter()
                .filter(|(code, ..)| code == "membership.validation.invalid_declaration")
                .filter_map(|(_code, _message, place)| place)
                .collect();
            let wanted: BTreeSet<String> = LISTS
                .into_iter()
                .zip([active, keepers, free])
                .filter(|(_list, form)| form.1)
                .map(|(list, _form)| list.to_owned())
                .collect();
            assert_eq!(found, wanted, "{:x} {turn}", u32::from(at));
        }
    }
    Ok(())
}

#[test]
fn reviewed_evidence_never_says_who_has_access() -> Result<(), Failure> {
    let mut documents = documents()?;
    let _declaration = documents.pop();
    let reviewed: BTreeSet<String> = documents
        .iter()
        .filter_map(|document| {
            document
                .pointer(REVIEW_SUBJECT)?
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    let directory = tempfile::tempdir()?;
    let runtime = opened(&directory.path().join("sample.sqlite"), &documents)?;
    let mut refused = BTreeSet::new();
    for held in documents.iter().filter_map(|document| {
        let held = document.pointer("/payload/objectType")?;
        (!held.is_null()).then_some(held)
    }) {
        for property in held["properties"].as_array().into_iter().flatten() {
            if property["type"]["kind"] != "text" {
                continue;
            }
            let mut declared = declaration("1.0.0", &["active"], &["keeper"], &["user:owner"]);
            let payload = declared["payload"].as_object_mut().ok_or("no payload")?;
            let _dates = (payload.remove("from"), payload.remove("until"));
            payload.insert("objectType".to_owned(), held["name"].clone());
            payload.insert("subject".to_owned(), property["id"].clone());
            payload.insert("status".to_owned(), property["id"].clone());
            payload["keepers"]["property"] = property["id"].clone();
            let told = planned(&runtime, &person("owner"), std::slice::from_ref(&declared));
            let name = held["name"].as_str().ok_or("no name")?.to_owned();
            assert_eq!(told.0 == 200, !reviewed.contains(&name), "{told:?}");
            let (actions, mut rest): (Vec<Value>, Vec<Value>) = documents
                .iter()
                .cloned()
                .partition(|document| document["kind"] == "action");
            rest.push(declared.clone());
            let whole = [documents.clone(), vec![declared.clone()]].concat();
            for (own, base) in [
                (vec![declared], documents.clone()),
                (actions, rest),
                (whole.clone(), Vec::new()),
                (Vec::new(), whole),
            ] {
                let found = membership_faults(&own, &base)?;
                let fits = !found
                    .iter()
                    .any(|(code, ..)| code == "membership.validation.invalid_declaration");
                assert_eq!(fits, !reviewed.contains(&name), "{name}");
            }
            if told.0 != 200 {
                refused.insert(name);
            }
        }
    }
    assert_eq!(refused, reviewed);
    Ok(())
}

fn check_emergency(
    (person_id, operator, reason): (&str, &str, &str),
    mut waits: Vec<u64>,
) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut rows = Vec::new();
    let _callers = callers(&mut rows)?;
    let kept_only = rows.into_iter().take(1).collect();
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(
        &stored,
        &documents()?,
        &writes(demo_scope().key(), time, kept_only),
    )?;
    let named = [
        person("stranger"),
        person("other"),
        key("alone", None),
        key("led-by-a-stranger", Some("stranger")),
        LocalActor {
            actor_kind: ActorKind::Service,
            ..person("stranger")
        },
    ];
    let cards = ("GET", "/v1/objects/sample.Card");
    let answers = |runtime: &CellRuntime<NativeEngine>, open: bool| {
        for actor in &named {
            let let_in =
                open && actor.actor_kind == ActorKind::User && actor.user_id == "user:stranger";
            let wanted = if let_in { 200 } else { 403 };
            let (status, _) = asked(runtime, Some(actor), cards);
            assert_eq!(status, wanted, "{} {:?}", actor.user_id, actor.actor_kind);
        }
    };
    let runtime = opened(&stored, &[])?;
    answers(&runtime, false);
    let stated = |text: &str| !text.trim().is_empty() && !text.contains('\n');
    let complete = person_id == "user:stranger" && stated(operator) && stated(reason);
    let entry = runtime.open_in_emergency(person_id, operator, reason).ok();
    assert_eq!(entry.is_some(), complete);
    answers(&runtime, complete);
    if let Some(entry) = &entry {
        assert_eq!(entry.until.saturating_sub(entry.from), EIGHT_HOURS_MS);
        let again = runtime.open_in_emergency("user:other", "operator", "a second person");
        assert!(again.is_err());
        waits.sort_unstable();
        for wait in waits {
            let _now = runtime.advance_clock_to(entry.from.saturating_add(wait));
            answers(&runtime, wait < EIGHT_HOURS_MS);
        }
    }
    drop(runtime);
    assert_eq!(entries(&stored)?, Vec::from_iter(entry));
    answers(&opened(&stored, &[])?, false);
    Ok(())
}

fn check_ends(steps: Vec<(usize, u64, &str, bool)>) -> Result<(), Failure> {
    const WHO: [&str; 3] = ["user:kept", "service:importer", "user:kept-too"];
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let rows = writes(demo_scope().key(), time, vec![keeper("kept")]);
    filled(&stored, &documents()?, &rows)?;
    let mut runtime = opened(&stored, &[])?;
    let (mut epochs, mut newest) = ([0_u64; 3], 0);
    for (who, at, reason, reopens) in steps {
        let ended = runtime.end_sign_ins(WHO[who], ("operator", reason), at);
        assert_eq!(ended.is_ok(), !reason.is_empty() && at < u64::MAX);
        if let Ok(ended) = ended {
            epochs[who] = epochs[who].max(at.saturating_add(30));
            assert_eq!(ended.revocation_epoch, epochs[who]);
            assert_eq!(runtime.revocation_epoch(WHO[who]), Some(epochs[who]));
            let latest = runtime.newest_end_of_sign_ins();
            assert!(latest > Some(newest));
            newest = latest.unwrap_or_default();
        }
        if reopens {
            drop(runtime);
            runtime = opened(&stored, &[])?;
        }
        assert_eq!(runtime.newest_end_of_sign_ins(), Some(newest));
        for (who, epoch) in WHO.iter().zip(epochs) {
            assert_eq!(runtime.revocation_epoch(who), Some(epoch), "{who}");
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn ended_sign_ins_stay_ended_after_a_restart(tc: hegel::TestCase) {
    let steps = (0..tc.draw(crate::ints(1_usize, 6)))
        .map(|_| {
            let reason = tc.draw(gs::sampled_from(vec!["left", "lost phone", ""]));
            let at = tc.draw(crate::ints(0_u64, 200));
            let at = if at == 200 { u64::MAX } else { at };
            (
                tc.draw(crate::ints(0_usize, 2)),
                at,
                reason,
                tc.draw(gs::booleans()),
            )
        })
        .collect::<Vec<_>>();
    let shown = format!("{steps:?}");
    let checked = check_ends(steps).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{shown}");
}

#[derive(Debug)]
struct Ending {
    wait_secs: u64,
    operator: usize,
    person: usize,
    while_asking: bool,
}

const ASKERS: [&str; 3] = ["user:kept", "user:twice", "service:led"];

fn asking(who: usize, issued: u64) -> SignedIn {
    let actor = match who {
        0 => person("kept"),
        1 => person("twice"),
        _ => key("led", Some("twice")),
    };
    SignedIn::new(Some(actor), issued)
}

fn holds(epochs: &[u64; 3], who: usize, issued: u64) -> bool {
    let stands = |ended: u64| ended == 0 || issued > ended;
    stands(epochs[who]) && (who < 2 || stands(epochs[1]))
}

fn check_requests_after_an_end(steps: &[Ending]) -> Result<(), Failure> {
    const END: &str = "/v1/cell/sign-ins:end";
    let signed_out = (401, json!("auth.unauthenticated"));
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let rows = vec![card(), keeper("kept"), keeper("twice")];
    filled(
        &stored,
        &documents()?,
        &writes(demo_scope().key(), time, rows),
    )?;
    let runtime = opened(&stored, &[])?;
    let mut epochs = [0_u64; 3];
    for step in steps {
        let waited = step.wait_secs.saturating_mul(1_000);
        let now = runtime.advance_clock_to(runtime.clock_ms().saturating_add(waited)) / 1_000;
        let body = json!({"person": ASKERS[step.person], "reason": "left"});
        let clerk = LocalActor::new("user:kept", vec!["clerk".to_owned()]);
        let before = runtime.head_commit_seq();
        assert_eq!(posted(&runtime, &clerk, END, &body)?.0, 403);
        assert_eq!(runtime.head_commit_seq(), before);
        for named in ["kept", "user:", "service:", " user:kept", "User:kept"] {
            let body = json!({"person": named, "reason": "left"});
            let (status, told) = posted(&runtime, &person("kept"), END, &body)?;
            assert_eq!(status, 400, "{named}: {told}");
            assert_eq!(runtime.head_commit_seq(), before);
        }
        let (status, told) = asking(step.operator, now).ask(|actor| {
            let actor = actor.ok_or("no operator")?;
            posted(&runtime, actor, END, &body)
        })?;
        if holds(&epochs, step.operator, now) {
            epochs[step.person] = epochs[step.person].max(now.saturating_add(30));
            assert_eq!(status, 200, "{told}");
            assert_eq!(told["issuedThrough"], json!(epochs[step.person]));
        } else {
            assert_eq!((status, told["code"].clone()), signed_out);
            assert_eq!(runtime.head_commit_seq(), before);
        }
        if step.while_asking {
            let issued = epochs[step.person].max(epochs[1]).saturating_add(1);
            let read = asking(step.person, issued).ask(|actor| {
                let read = || runtime.get_object(&demo_query(), actor, "sample.Card", "c1");
                assert!(read().is_ok());
                let by = ("operator", "left");
                let _ended = runtime.end_sign_ins(ASKERS[step.person], by, issued)?;
                Ok::<_, Refusal>(read().err().map(|refusal| refusal.status))
            });
            epochs[step.person] = issued.saturating_add(30);
            assert_eq!(read.map_err(|refusal| refusal.code)?, Some(401));
        }
        for (who, name) in ASKERS.iter().enumerate() {
            for issued in epochs.into_iter().flat_map(|at| [at, at.saturating_add(1)]) {
                let cards = ("GET", "/v1/objects/sample.Card");
                let told = asking(who, issued).ask(|actor| asked(&runtime, actor, cards));
                let wanted = if holds(&epochs, who, issued) {
                    (200, Value::Null)
                } else {
                    signed_out.clone()
                };
                assert_eq!(told, wanted, "{name} signed in at {issued}");
            }
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(40))]
fn an_ended_sign_in_gets_no_answer_and_saves_nothing(tc: hegel::TestCase) {
    let steps = (0..tc.draw(crate::ints(1_usize, 6)))
        .map(|_| Ending {
            wait_secs: tc.draw(crate::ints(0_u64, 90)),
            operator: tc.draw(crate::ints(0_usize, 2)),
            person: tc.draw(crate::ints(0_usize, 2)),
            while_asking: tc.draw(gs::booleans()),
        })
        .collect::<Vec<_>>();
    let checked = check_requests_after_an_end(&steps).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{steps:?}");
}

#[hegel::test(crate::hegel_cases(24))]
fn an_emergency_start_lets_one_person_in_until_it_ends(tc: hegel::TestCase) {
    let person = tc.draw(gs::sampled_from(vec![
        "user:stranger",
        "user:stranger",
        "user:stranger",
        "user:",
        "service:alone",
    ]));
    let texts = vec![
        "locked out",
        "locked out",
        "locked out",
        "",
        " ",
        "locked\nout",
    ];
    let operator = tc.draw(gs::sampled_from(texts.clone()));
    let reason = tc.draw(gs::sampled_from(texts));
    let edge = EIGHT_HOURS_MS.saturating_sub(1);
    let mut waits = vec![edge, EIGHT_HOURS_MS];
    waits.push(tc.draw(crate::ints(0, EIGHT_HOURS_MS.saturating_mul(2))));
    assert_eq!(
        check_emergency((person, operator, reason), waits).map_err(|error| error.to_string()),
        Ok(()),
        "{person:?} {operator:?} {reason:?}"
    );
}

const FIRST_DAY: u64 = 10;
const NAMES: [&str; 3] = ["ada", "ben", "cleo"];
const KINDS: [(&str, &str); 2] = [(MEMBER, "change_member"), (HELPER, "change_helper")];

type Records = [Option<Member>; 3];

#[derive(Debug, Clone, Copy)]
struct Member {
    keeper: bool,
    active: bool,
    from: Option<u64>,
    until: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rules {
    helpers: bool,
    suspended_count: bool,
    clerks_keep: bool,
    free: Option<usize>,
}

impl Rules {
    fn declared(self, version: &str) -> Value {
        let named = |first: &'static str, second: &'static str, both: bool| {
            if both {
                vec![first, second]
            } else {
                vec![first]
            }
        };
        let free: Vec<String> = self
            .free
            .map(|free| format!("user:{}", NAMES[free]))
            .into_iter()
            .collect();
        let mut declared = declaration(
            version,
            &named("active", "suspended", self.suspended_count),
            &named("keeper", "clerk", self.clerks_keep),
            &free.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        declared["payload"]["objectType"] = json!(KINDS[usize::from(self.helpers)].0);
        declared
    }

    fn in_force(self, member: Member, today: u64) -> bool {
        (member.active || self.suspended_count) && member.covers(today)
    }

    fn keeps(self, member: Member, today: u64) -> bool {
        (member.keeper || self.clerks_keep)
            && member.until.is_none()
            && self.in_force(member, today)
    }
}

#[derive(Debug, Clone, Copy)]
struct Workspace {
    rules: Rules,
    records: [Records; 2],
    let_in: Option<(usize, u64)>,
    today: u64,
}

impl Workspace {
    fn declared(&self) -> Records {
        self.records[usize::from(self.rules.helpers)]
    }

    fn has(&self, who: usize) -> bool {
        let own = self.declared()[who];
        self.rules.free == Some(who)
            || own.is_some_and(|member| self.rules.in_force(member, self.today))
    }

    fn opens_to(&self, who: usize) -> bool {
        self.let_in == Some((who, self.today))
            || self.has(who)
            || self.declared().iter().all(Option::is_none)
    }

    fn keeper(&self, who: usize) -> bool {
        self.declared()[who].is_some_and(|member| self.rules.keeps(member, self.today))
    }

    fn change(&self, rules: Rules, by: usize) -> Result<Self, (u16, Value)> {
        let refused = |status: u16, code: &str| Err((status, json!(code)));
        let next = Self { rules, ..*self };
        let let_in = self.let_in == Some((by, self.today));
        let first = next.declared().iter().all(Option::is_none);
        if !self.opens_to(by) {
            refused(403, "authz.no_active_access")
        } else if rules == self.rules {
            Ok(next)
        } else if !let_in && !self.keeper(by) {
            refused(403, "membership.keeper_required")
        } else if !first && !next.has(by) {
            refused(409, "membership.installer_without_access")
        } else if !(0..NAMES.len()).any(|who| next.keeper(who)) {
            refused(409, "membership.last_keeper")
        } else {
            Ok(next)
        }
    }
}

impl Member {
    fn covers(self, today: u64) -> bool {
        self.from.is_none_or(|first| first <= today) && self.until.is_none_or(|last| today <= last)
    }

    fn values(self) -> Result<Value, Failure> {
        let day = |day: Option<u64>| {
            let first = DEFAULT_LOCAL_CLOCK_MS.saturating_sub(DAY_MS.saturating_mul(FIRST_DAY));
            day.map(|day| day_in(first.saturating_add(DAY_MS.saturating_mul(day)), ZONE))
                .transpose()
        };
        Ok(json!({
            "role": if self.keeper { "keeper" } else { "clerk" },
            "status": if self.active { "active" } else { "suspended" },
            "starts": day(self.from)?, "ends": day(self.until)?
        }))
    }

    fn row(self, object_type: &str, name: &str) -> Result<FactWriteRow, Failure> {
        let person = format!("user:{name}");
        let mut values: BTreeMap<String, RuntimeValue> =
            BTreeMap::from([("person".to_owned(), person.as_str().into())]);
        for (field, value) in self.values()?.as_object().ok_or("no fields")? {
            if let Some(text) = value.as_str() {
                values.insert(field.clone(), text.into());
            }
        }
        Ok(FactWriteRow::Put {
            object_type: object_type.to_owned(),
            key: name.to_owned(),
            values,
        })
    }
}

fn with_helpers() -> Result<Vec<Value>, Failure> {
    let renamed = |held: &Value| -> Result<Value, Failure> {
        let text = held.to_string().replace("Member", "Helper");
        Ok(serde_json::from_str(
            &text.replace("change_member", "change_helper"),
        )?)
    };
    let mut documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/members.json"))?;
    let of_members = |held: &&Value| held["name"] == "Member" || held["name"] == "change_member";
    let helpers = documents.iter().filter(of_members).map(renamed);
    let helpers = helpers.collect::<Result<Vec<_>, _>>()?;
    documents.extend(helpers);
    let rules = rules_of(&mut documents)?;
    let on_members = |rule: &&Value| rule["resourceType"] == MEMBER;
    let on_helpers = rules.iter().filter(on_members).map(renamed);
    let on_helpers = on_helpers.collect::<Result<Vec<_>, _>>()?;
    rules.extend(on_helpers);
    rules.push(audit_rule());
    Ok(documents)
}

#[derive(Debug, Clone, Copy)]
enum Step {
    NextDay,
    Relabel {
        by: usize,
    },
    Change {
        by: usize,
        helper: bool,
        of: usize,
        to: Member,
    },
    Declare {
        by: usize,
        next: Rules,
    },
    Emergency {
        who: usize,
    },
}

fn posted(
    runtime: &CellRuntime<NativeEngine>,
    by: &LocalActor,
    path: &str,
    body: &Value,
) -> Result<(u16, Value), Failure> {
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let answer = runtime.dispatch(&request, Some(by));
    Ok((answer.status, serde_json::from_str(&answer.body)?))
}

fn acted(
    runtime: &CellRuntime<NativeEngine>,
    by: usize,
    action: &str,
    body: &Value,
) -> Result<(u16, Value), Failure> {
    let path = format!("/v2/actions/sample.{action}");
    let (status, told) = posted(runtime, &person(NAMES[by]), &path, body)?;
    let code = told
        .pointer("/refusal/code")
        .unwrap_or_else(|| &told["code"]);
    Ok((status, code.clone()))
}

fn declared(
    runtime: &CellRuntime<NativeEngine>,
    by: usize,
    artifact: &Value,
) -> Result<Result<BTreeSet<&'static str>, (u16, Value)>, Failure> {
    let mut body = json!({"artifacts": [artifact]});
    let caller = person(NAMES[by]);
    let (status, plan) = posted(runtime, &caller, "/v1/cell/definitions:plan", &body)?;
    let unaudited = LocalActor::new(caller.user_id.clone(), roles()[..3].to_vec());
    let (same, untold) = posted(runtime, &unaudited, "/v1/cell/definitions:plan", &body)?;
    let names_nobody = untold["diagnostics"]
        .as_array()
        .is_none_or(|told| told.iter().all(|told| told["code"] != "defs.access_ends"));
    assert_eq!((same, &untold["code"]), (status, &plan["code"]));
    assert!(names_nobody, "{untold}");
    let named = plan["diagnostics"].as_array().into_iter().flatten();
    let ending: Vec<&str> = named
        .filter(|found| found["code"] == json!("defs.access_ends"))
        .filter_map(|found| found["message"].as_str())
        .collect();
    let losing = NAMES
        .into_iter()
        .filter(|name| {
            ending
                .iter()
                .any(|text| text.contains(&format!("user:{name}")))
        })
        .collect();
    let version = match status {
        200 => plan["baseVersion"].clone(),
        _ => json!(
            runtime
                .installed_app_definitions_version()
                .map_err(|refusal| refusal.message)?
                .unwrap_or(1)
        ),
    };
    body["expectedVersion"] = version;
    let (applied, told) = posted(runtime, &caller, "/v1/cell/definitions:apply", &body)?;
    assert_eq!((status, &plan["code"]), (applied, &told["code"]));
    Ok(match status {
        200 => Ok(losing),
        _ => Err((status, plan["code"].clone())),
    })
}

fn check_steps(helpers: Records, steps: &[Step]) -> Result<usize, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut documents = with_helpers()?;
    let members = [true, false, false].map(|keeper| {
        Some(Member {
            keeper,
            active: true,
            from: None,
            until: None,
        })
    });
    let mut now = Workspace {
        rules: Rules {
            helpers: false,
            suspended_count: false,
            clerks_keep: false,
            free: None,
        },
        records: [members, helpers],
        let_in: None,
        today: FIRST_DAY,
    };
    documents.push(now.rules.declared("1.0.0"));
    let mut rows = vec![put_row(
        "sample.Card",
        "c1",
        [("label", "label-start".into())],
    )];
    for ((object_type, _action), records) in KINDS.iter().zip(now.records) {
        for (name, member) in NAMES.iter().zip(records) {
            if let Some(member) = member {
                rows.push(member.row(object_type, name)?);
            }
        }
    }
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(&stored, &documents, &writes(demo_scope().key(), time, rows))?;
    let runtime = opened(&stored, &[])?;
    let reads = LiveReads::default();
    let mut moves = 0_usize;
    let mut known = BTreeSet::new();
    let mut screens = NAMES.map(|_name| None::<LiveSession>);
    let mut idle = NAMES.map(|_name| None::<LiveSession>);
    let mut authorities = BTreeMap::new();
    for (at, step) in std::iter::once(None)
        .chain(steps.iter().map(Some))
        .enumerate()
    {
        let mut label = None;
        let key = format!("step-{at}");
        let closed = (403, json!("authz.no_active_access"));
        match step.copied() {
            Some(Step::NextDay) => {
                now.today = now.today.saturating_add(1);
                let days = DAY_MS.saturating_mul(now.today.saturating_sub(FIRST_DAY));
                let _now = runtime.advance_clock_to(DEFAULT_LOCAL_CLOCK_MS.saturating_add(days));
            }
            Some(Step::Relabel { by }) => {
                let text = format!("label-{at}");
                let body = json!({
                    "ids": {"card": "c1"}, "input": {"label": text}, "idempotencyKey": key
                });
                let open = now.opens_to(by);
                let wanted = if open { (200, Value::Null) } else { closed };
                assert_eq!(acted(&runtime, by, "relabel", &body)?, wanted, "{at}");
                label = open.then_some(text);
                known.extend(open.then_some(by));
            }
            Some(Step::Change { by, helper, of, to })
                if now.records[usize::from(helper)][of].is_some() =>
            {
                let body = json!({
                    "ids": {"member": NAMES[of]}, "input": to.values()?, "idempotencyKey": key
                });
                let mut next = now;
                next.records[usize::from(helper)][of] = Some(to);
                let wanted = if !now.opens_to(by) {
                    closed
                } else if (0..NAMES.len()).any(|who| next.keeper(who)) {
                    now = next;
                    known.insert(by);
                    (200, Value::Null)
                } else {
                    (409, json!("membership.last_keeper"))
                };
                let action = KINDS[usize::from(helper)].1;
                assert_eq!(acted(&runtime, by, action, &body)?, wanted, "{at}");
            }
            Some(Step::Declare { by, next }) => {
                let changed = now.change(next, by);
                let wanted = changed.clone().map(|next| {
                    let ends = |who: &usize| now.has(*who) && !next.has(*who);
                    known
                        .iter()
                        .copied()
                        .filter(ends)
                        .map(|who| NAMES[who])
                        .collect()
                });
                let told = declared(&runtime, by, &next.declared(&format!("1.0.{at}")))?;
                assert_eq!(told, wanted, "{at}");
                if let Ok(next) = changed {
                    let moved = next.rules.helpers != now.rules.helpers;
                    moves = moves.saturating_add(usize::from(moved));
                    now = next;
                }
            }
            Some(Step::Emergency { who }) => {
                let person = format!("user:{}", NAMES[who]);
                let entry = runtime.open_in_emergency(&person, "operator", "locked out");
                assert_eq!(entry.is_ok(), now.let_in.is_none(), "{at}");
                now.let_in = now.let_in.or(Some((who, now.today)));
            }
            None | Some(Step::Change { .. }) => {}
        }
        reads.committed(&runtime, None);
        for (((who, name), screen), idle) in
            NAMES.iter().enumerate().zip(&mut screens).zip(&mut idle)
        {
            let (actor, open) = (person(name), now.opens_to(who));
            let emergency = now.let_in == Some((who, now.today));
            let who = format!("{name} at step {at}");
            let admission = runtime.admission(Some(&actor.clone().attested()));
            assert_eq!(admission.is_ok(), open, "{who}");
            let authority = |answer: Result<HttpResponse, Refusal>| {
                answer
                    .ok()
                    .and_then(|sent| sent.header(DISCLOSURE_AUTHORITY_HEADER).map(str::to_owned))
            };
            let named = authority(admission);
            assert_eq!(named.is_some(), open && !emergency, "{who}");
            assert_eq!(
                authority(runtime.admission(Some(&actor.clone().attested()))),
                named,
                "{who}"
            );
            if let Some(named) = named {
                let state = (*name, runtime.head_commit_seq(), now.today);
                assert_eq!(*authorities.entry(named).or_insert(state), state, "{who}");
            }
            let quiet = idle
                .as_mut()
                .map_or_else(Vec::new, |session| session.refresh_likely(&reads, &runtime));
            let ended = matches!(quiet.last(), Some(Outgoing::Close { code: 4401, .. }));
            assert_eq!(ended, idle.is_some() && !open, "{who}: {quiet:?}");
            let newcomer = followed(&runtime, &actor);
            let told = newcomer.as_ref().err().map(String::as_str);
            let refused = (!open).then_some("authz.no_active_access");
            assert_eq!(told, refused, "{who}");
            *idle = newcomer.ok().map(|fresh| idle.take().unwrap_or(fresh));
            let mut out = Vec::new();
            let session = if let Some(mut session) = screen.take() {
                out.extend(session.refresh(&reads, &runtime));
                if !matches!(out.last(), Some(Outgoing::Close { .. })) {
                    out.extend(session.pulse(&reads, &runtime));
                }
                session
            } else {
                let Ok(mut session) = followed(&runtime, &actor) else {
                    continue;
                };
                let path = "/v1/objects/sample.Card?orgId=org_demo&environmentId=dev";
                let message = json!({"type": "subscribe", "id": "cards", "path": path});
                out.extend(session.receive(&reads, &runtime, &message.to_string()));
                session
            };
            let ended = matches!(out.last(), Some(Outgoing::Close { code: 4401, .. }));
            assert_eq!(ended, !open, "{who}: {out:?}");
            let shown = |text: &str| {
                out.iter().any(
                    |sent| matches!(sent, Outgoing::Message(message) if message.to_string().contains(text)),
                )
            };
            if open {
                assert!(label.as_deref().is_none_or(shown), "{who}: {out:?}");
                *screen = Some(session);
            } else {
                assert!(!shown("label-"), "{who}: {out:?}");
            }
        }
    }
    Ok(moves)
}

#[test]
fn a_declaration_names_another_type_only_while_a_keeper_stays() -> Result<(), Failure> {
    let rules = |helpers: bool| Rules {
        helpers,
        suspended_count: false,
        clerks_keep: false,
        free: None,
    };
    let keeper = Member {
        keeper: true,
        active: true,
        from: None,
        until: None,
    };
    let ending = Member {
        until: Some(FIRST_DAY),
        ..keeper
    };
    let clerk = Member {
        keeper: false,
        ..keeper
    };
    for (helpers, moves) in [
        ([None, None, None], 0),
        ([Some(ending), Some(clerk), None], 0),
        ([Some(keeper), Some(clerk), None], 4),
    ] {
        let to = |by: usize, helpers: bool| Step::Declare {
            by,
            next: rules(helpers),
        };
        let steps = [
            to(0, true),
            to(0, false),
            to(2, true),
            Step::Emergency { who: 1 },
            to(1, true),
            to(1, false),
            Step::NextDay,
            to(1, true),
        ];
        assert_eq!(check_steps(helpers, &steps)?, moves, "{helpers:?}");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Start,
    Keeper,
    Clerk,
}

#[test]
fn a_declaration_is_replaced_by_a_keeper_or_by_the_start_and_keeps_a_keeper() -> Result<(), Failure>
{
    let directory = tempfile::tempdir()?;
    let undeclared = with_helpers()?;
    let first = declaration("1.0.0", &["active"], &["keeper"], &[]);
    let rows = vec![
        put_row("sample.Card", "c1", [("label", "one".into())]),
        keeper("kept"),
        Held::ACTIVE.row("m1", "user:clerk")?,
    ];
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let batch = writes(demo_scope().key(), time, rows);
    let cards = ("GET", "/v1/objects/sample.Card");
    for declared in [false, true] {
        let mut documents = undeclared.clone();
        documents.extend(declared.then(|| first.clone()));
        let full = directory.path().join(format!("{declared}.sqlite"));
        filled(&full, &documents, &batch)?;
        for (at, (object_type, role)) in
            [(MEMBER, "keeper"), (MEMBER, "somebody"), (HELPER, "keeper")]
                .into_iter()
                .enumerate()
        {
            let mut next = declaration("1.0.1", &["active", "leave"], &[role], &[]);
            next["payload"]["objectType"] = json!(object_type);
            let stays = role == "keeper" && (object_type == MEMBER || !declared);
            for by in [By::Start, By::Keeper, By::Clerk] {
                let which = format!("{declared} {object_type} {role} {by:?}");
                let stored = directory
                    .path()
                    .join(format!("{declared}-{at}-{by:?}.sqlite"));
                CellRuntime::backup_file(&full, &stored).map_err(|refusal| refusal.message)?;
                let before = saved(&stored)?;
                let wanted = if by == By::Clerk && declared {
                    Some("membership.keeper_required")
                } else {
                    (!stays).then_some("membership.last_keeper")
                };
                if by == By::Start {
                    let mut documents = undeclared.clone();
                    documents.push(next.clone());
                    let told = opened(&stored, &documents).map(drop);
                    let told = told.err().map(|error| error.to_string());
                    assert_eq!(told.is_some(), wanted.is_some(), "{which} {told:?}");
                    for part in wanted.into_iter().flat_map(|code| {
                        [
                            code,
                            "start with their source",
                            "first save a record that they name as a keeper",
                        ]
                    }) {
                        assert!(
                            told.as_deref().is_some_and(|told| told.contains(part)),
                            "{told:?}"
                        );
                    }
                } else {
                    let name = if by == By::Keeper { "kept" } else { "clerk" };
                    let runtime = opened(&stored, &[])?;
                    if wanted.is_none() {
                        let _plan = installed(&runtime, &person(name), &next)?;
                    } else {
                        let (_status, plan) =
                            planned(&runtime, &person(name), std::slice::from_ref(&next));
                        assert_eq!(plan["code"].as_str(), wanted, "{which} {plan}");
                    }
                }
                assert_eq!(saved(&stored)? == before, wanted.is_some(), "{which}");
                let runtime = opened(&stored, &[])?;
                let told = asked(&runtime, Some(&person("kept")), cards);
                assert_eq!(told, (200, Value::Null), "{which}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_plan_names_the_people_who_lose_access_and_says_when_owners_do() -> Result<(), Failure> {
    let declared = declaration("1.0.0", &["active"], &["keeper"], &[]);
    let cards = ("GET", "/v1/objects/sample.Card");
    for mask in [0_u8, 1, 3, 5, 7] {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("sample.sqlite");
        let with_record: Vec<bool> = [1, 2, 4].map(|bit| mask & bit != 0).into();
        let mut rows = vec![put_row("sample.Card", "c1", [("label", "one".into())])];
        for (name, has) in NAMES.iter().zip(&with_record) {
            rows.extend(has.then(|| keeper(name)));
        }
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        let batch = writes(demo_scope().key(), time, rows);
        filled(&stored, &with_helpers()?, &batch)?;
        let runtime = opened(&stored, &[])?;
        for (by, name) in NAMES.iter().enumerate() {
            let body = json!({
                "ids": {"card": "c1"}, "input": {"label": name}, "idempotencyKey": name
            });
            let done = acted(&runtime, by, "relabel", &body)?;
            assert_eq!(done, (200, Value::Null), "{mask}");
        }
        let plan = installed(&runtime, &person(NAMES[0]), &declared)?;
        let ending: Vec<&str> = plan["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|found| found["code"] == "defs.access_ends")
            .filter_map(|found| found["message"].as_str())
            .collect();
        assert_eq!(ending.is_empty(), mask == 7, "{mask} {ending:?}");
        for told in &ending {
            let stay = told.contains("except for callers with the owner role");
            assert_eq!(stay, mask == 0, "{told}");
        }
        let gets_in = |name: &str, owner: bool| {
            let roles = if owner { roles() } else { roles().split_off(2) };
            let caller = LocalActor::new(format!("user:{name}"), roles);
            asked(&runtime, Some(&caller), cards).0 == 200
        };
        for (at, (name, has)) in NAMES.iter().zip(&with_record).enumerate() {
            let named = ending
                .iter()
                .any(|told| told.contains(&format!("user:{name}")));
            assert_eq!(named, !has && at != 0, "{mask} {name} {ending:?}");
            assert_eq!(gets_in(name, false), *has, "{mask} {name}");
            assert_eq!(gets_in(name, true), *has || mask == 0, "{mask} {name}");
        }
        if mask == 0 {
            let rows = vec![keeper(NAMES[0])];
            let batch = writes(demo_scope().key(), time.saturating_add(10_000), rows);
            drop(commit_owned(kept(&stored)?, &batch)?);
            for (at, name) in NAMES.iter().enumerate() {
                assert_eq!(gets_in(name, true), at == 0, "{name}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_moved_declaration_is_reviewed_again_after_a_new_member() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle([false, true], |joins| -> Result<(), Failure> {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("sample.sqlite");
        let mut documents = with_helpers()?;
        documents.push(declaration("1.0.0", &["active"], &["keeper"], &[]));
        let mut helper = keeper("kept");
        if let FactWriteRow::Put { object_type, .. } = &mut helper {
            HELPER.clone_into(object_type);
        }
        let rows = vec![
            keeper("kept"),
            helper,
            Held::ACTIVE.row("m1", "user:clerk")?,
        ];
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        filled(&stored, &documents, &writes(demo_scope().key(), time, rows))?;
        let asks = |who: &str, step: &str, body: Value| {
            let path = format!("/v1/cell/definitions:{step}");
            posted(&opened(&stored, &[])?, &person(who), &path, &body)
        };
        let named = json!({"operation": "moves"});
        let mut next = declaration("1.0.1", &["active"], &["keeper"], &[]);
        next["payload"]["objectType"] = json!(HELPER);
        let proposal = json!({"operation": "moves", "artifacts": [next]});
        let (status, told) = asks("kept", "propose", proposal)?;
        assert_eq!(status, 200, "{told}");
        let (status, told) = asks("clerk", "change", named.clone())?;
        assert_eq!((status, told["terms"].is_object()), (200, true), "{told}");
        let row = if joins {
            Held::ACTIVE.row("m2", "user:new")?
        } else {
            put_row("sample.Card", "c1", [("label", "one".into())])
        };
        let batch = writes(demo_scope().key(), time.saturating_add(10_000), vec![row]);
        drop(commit_owned(kept(&stored)?, &batch)?);
        let (status, told) = asks("clerk", "change", named.clone())?;
        assert_eq!((status, told["terms"].is_null()), (200, joins), "{told}");
        let (status, told) = asks("kept", "apply", named)?;
        let wanted = if joins {
            (409, json!("defs.needs_fresh_review"))
        } else {
            (200, Value::Null)
        };
        assert_eq!((status, told["code"].clone()), wanted, "{told}");
        Ok(())
    })
}

fn some_member(tc: &hegel::TestCase) -> Member {
    let day = || {
        let at = tc.draw(crate::ints(
            FIRST_DAY.saturating_sub(2),
            FIRST_DAY.saturating_add(4),
        ));
        tc.draw(gs::booleans()).then_some(at)
    };
    let (from, until) = (day(), day());
    Member {
        keeper: tc.draw(gs::booleans()),
        active: tc.draw(gs::booleans()),
        from,
        until,
    }
}

#[hegel::test(crate::hegel_cases(80))]
fn access_follows_the_records_while_people_are_connected(tc: hegel::TestCase) {
    let helpers = NAMES.map(|_name| tc.draw(gs::booleans()).then(|| some_member(&tc)));
    let count = tc.draw(crate::ints(1_usize, 12));
    let mut steps = Vec::with_capacity(count);
    for _ in 0..count {
        let who = || crate::ints(0_usize, NAMES.len().saturating_sub(1));
        steps.push(match tc.draw(crate::ints(0_u8, 9)) {
            0 => Step::NextDay,
            1 => Step::Relabel { by: tc.draw(who()) },
            2 => Step::Emergency {
                who: tc.draw(who()),
            },
            3..=5 => Step::Declare {
                by: tc.draw(who()),
                next: Rules {
                    helpers: tc.draw(gs::booleans()),
                    suspended_count: tc.draw(gs::booleans()),
                    clerks_keep: tc.draw(gs::booleans()),
                    free: tc.draw(gs::booleans()).then(|| tc.draw(who())),
                },
            },
            _ => Step::Change {
                by: tc.draw(who()),
                helper: tc.draw(gs::booleans()),
                of: tc.draw(who()),
                to: some_member(&tc),
            },
        });
    }
    let told = check_steps(helpers, &steps).map(|_moves| ());
    assert_eq!(
        told.map_err(|error| error.to_string()),
        Ok(()),
        "{helpers:?} {steps:?}"
    );
}

#[derive(Default)]
struct NextDay {
    asked: Cell<u64>,
    comes_at: Cell<Option<u64>>,
    saved_at: Cell<Option<i64>>,
    present: Cell<u64>,
    comes: OnceCell<Box<dyn Fn() -> u64>>,
}

struct Passing<I> {
    inner: I,
    next_day: Rc<NextDay>,
}

impl<I> Passing<I> {
    fn asked(&self) {
        let day = &self.next_day;
        let asked = day.asked.get();
        day.asked.set(asked.saturating_add(1));
        if day.comes_at.get() == Some(asked)
            && let Some(comes) = day.comes.get()
        {
            day.comes_at.set(None);
            day.present.set(comes());
        }
    }
}

impl<I: SqlEngine> SqlEngine for Passing<I> {
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.asked();
        if sql.starts_with("UPDATE \"_norn_clock\"")
            && let Some(SqlValue::Integer(at)) = params.first()
        {
            self.next_day.saved_at.set(Some(*at));
        }
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.asked();
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
    forward_engine_metadata!();
}

fn whole_answer<I: SqlEngine>(
    runtime: &CellRuntime<Passing<I>>,
    actor: &LocalActor,
    route: Option<&(&str, String)>,
    key: &str,
) -> (u16, String) {
    let request = |method: &str, path: &str, body: String| HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body,
    };
    let answer = if let Some((method, path)) = route {
        let body = if *method == "GET" {
            String::new()
        } else if path == "/v1/mcp" {
            planning().to_string()
        } else if path.starts_with("/v2/actions/") {
            relabelling(key).to_string()
        } else {
            "{}".to_owned()
        };
        runtime.dispatch(&request(method, path, body), Some(actor))
    } else {
        let body = json!([["sample.Card", "c1"], ["sample.Card", "c1"]]);
        match runtime.project_batch(&request("POST", "", body.to_string()), Some(actor)) {
            Ok(answer) => answer,
            Err(refusal) => return (refusal.status, refusal.code),
        }
    };
    let mut told = serde_json::from_str(&answer.body).unwrap_or_else(|_text| json!(answer.body));
    for own in ["/signature", "/claims/nonce"] {
        if let Some(own) = told.pointer_mut(own) {
            *own = Value::Null;
        }
    }
    (answer.status, told.to_string())
}

fn planning() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "norn_plan_capacity",
        "arguments": {"viewId": "sample.all", "goal": {
            "population": "sample.Card", "period": "bucket", "count": "n", "through": 1,
            "horizon": 1, "historyBlocks": 1, "maxMae": 1000, "minCoverageBps": 1,
            "capacityPerUnit": 1, "unitCost": 1, "changeCost": 1, "maxCost": 100,
            "current": [1], "committed": [null], "alternatives": [[1]]
        }}
    }})
}

fn relabelling(key: &str) -> Value {
    json!({"ids": {"card": "c1"}, "input": {"label": key}, "idempotencyKey": key})
}

fn leaving_and_joining(
    days: std::ops::Range<u64>,
) -> Result<(Vec<Value>, Vec<FactWriteRow>), Failure> {
    let mut documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/members.json"))?;
    documents.push(declaration("1.0.0", &["active"], &["keeper"], &[]));
    let mut rows = vec![
        put_row("sample.Card", "c1", [("label", "one".into())]),
        keeper("kept"),
    ];
    for day in days {
        let at = DEFAULT_LOCAL_CLOCK_MS.saturating_add(day.saturating_mul(DAY_MS));
        let tomorrow = at.saturating_add(DAY_MS);
        for (name, limit, on) in [("m", "ends", at), ("j", "starts", tomorrow)] {
            rows.push(put_row(
                MEMBER,
                &format!("{name}{day}"),
                [
                    ("person", format!("user:{name}{day}").as_str().into()),
                    ("role", "clerk".into()),
                    ("status", "active".into()),
                    (limit, day_in(on, ZONE)?.as_str().into()),
                ],
            ));
        }
    }
    Ok((documents, rows))
}

const SAVING: &str = "/v2/actions/sample.relabel";

fn a_day_passes_during_requests(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let now = DEFAULT_LOCAL_CLOCK_MS;
    let days = 0_u64..6;
    let (documents, rows) = leaving_and_joining(days.clone())?;
    let batch = writes(demo_scope().key(), now.saturating_add(10), rows);
    filled(&stored, &documents, &batch)?;
    let native = NativeEngine::open_unsynced(&stored, StoreOptions::default())?;
    let next_day = Rc::new(NextDay::default());
    let engine = Passing {
        inner: CallbackEngine::new(CallbackStorageEmulator::new(native)),
        next_day: Rc::clone(&next_day),
    };
    let packs = LocalCellPacks::default();
    let runtime = CellRuntime::open_engine(engine, demo_scope(), now, &packs, None)
        .map_err(|refusal| refusal.explanation)?;
    let runtime = Rc::new(runtime);
    let moved = Rc::downgrade(&runtime);
    let comes = move || {
        let runtime = moved.upgrade();
        runtime.map_or(0, |runtime| runtime.advance_clock(DAY_MS))
    };
    assert!(next_day.comes.set(Box::new(comes)).is_ok());
    let routes = routes()
        .into_iter()
        .map(|(method, path)| Some((method, path.replace("sample.from_scan", "sample.relabel"))))
        .chain([None])
        .collect::<Vec<_>>();
    let saving = Some(("POST", SAVING.to_owned()));
    let nothing = Some(("GET", "/v1/nothing".to_owned()));
    for day in days {
        let joins = tc.draw(gs::booleans());
        let actor = person(&format!("{}{day}", if joins { "j" } else { "m" })).attested();
        let at = tc.draw(crate::ints(0, routes.len().saturating_add(4)));
        let route = routes.get(at).unwrap_or(&saving);
        let saves = *route == saving;
        let reads = route.as_ref().is_none_or(|(method, path)| {
            *method == "GET"
                || path == "/v1/mcp"
                || effect(method, path) == Some(RouteEffect::Reads)
        });
        let ask = |route: &Option<(&str, String)>, key: &str| {
            next_day.asked.set(0);
            let answer = whole_answer(&runtime, &actor, route.as_ref(), &format!("{day}-{key}"));
            (answer, next_day.asked.get())
        };
        let (before, _statements) = ask(route, "before");
        let answers = saves
            || route.as_ref().is_some_and(|(method, path)| {
                *method == "GET" && path.starts_with("/v1/objects/sample.Card")
                    || path.ends_with("/capability")
                    || path.ends_with("/preflight")
            });
        let (again, statements) = ask(route, "before");
        assert!(!reads || before == again, "{route:?} {before:?} {again:?}");
        let (_missing, admission) = ask(&nothing, "");
        let last = if reads {
            statements.saturating_sub(1)
        } else if saves && !joins {
            admission
        } else {
            0
        };
        let comes_at = tc.draw(crate::ints(0, last));
        next_day.comes_at.set(Some(comes_at));
        next_day.saved_at.set(None);
        let (during, _statements) = ask(route, if reads { "before" } else { "during" });
        assert_eq!(next_day.comes_at.take(), None, "{route:?} {comes_at}");
        let saved_at = next_day.saved_at.take();
        let (after, _statements) = ask(route, "after");
        let (inside, outside) = if joins {
            (&after, &before)
        } else {
            (&before, &after)
        };
        assert!(!answers || inside.0 == 200, "{route:?} {inside:?}");
        if route.is_some() {
            assert_eq!(outside.0, 403, "{route:?} {outside:?}");
            assert!(outside.1.contains("authz.no_active_access"), "{outside:?}");
        }
        assert_ne!(before, after, "{route:?}");
        let wanted = if reads { &before } else { &after };
        if saves {
            let refused = during.1.contains("authz.no_active_access");
            assert_eq!((during.0, refused), (wanted.0, !joins), "{during:?}");
            let present = i64::try_from(next_day.present.get())?;
            assert_eq!(saved_at, joins.then_some(present), "{comes_at}");
        } else {
            assert_eq!(&during, wanted, "{route:?} {comes_at} of {statements}");
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(60))]
fn a_read_is_answered_for_the_time_it_began_and_a_change_for_the_present(tc: hegel::TestCase) {
    let told = a_day_passes_during_requests(&tc);
    assert_eq!(told.map_err(|error| error.to_string()), Ok(()));
}

fn relabelled_elsewhere(stored: &Path, present: u64) -> Result<(), Failure> {
    let label = format!("saved-{present}");
    let rows = vec![put_row(
        "sample.Card",
        "c1",
        [("label", label.as_str().into())],
    )];
    let batch = writes(demo_scope().key(), present, rows);
    drop(commit_owned(kept(stored)?, &batch)?);
    Ok(())
}

fn another_saves_during_reads(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let now = DEFAULT_LOCAL_CLOCK_MS;
    let days = 0_u64..4;
    let (documents, rows) = leaving_and_joining(days.clone())?;
    let batch = writes(demo_scope().key(), now.saturating_add(10), rows);
    filled(&stored, &documents, &batch)?;
    let next_day = Rc::new(NextDay::default());
    let engine = Passing {
        inner: NativeEngine::open_unsynced(&stored, StoreOptions::default())?,
        next_day: Rc::clone(&next_day),
    };
    let packs = LocalCellPacks::default();
    let runtime = CellRuntime::open_engine(engine, demo_scope(), now, &packs, None)
        .map_err(|refusal| refusal.explanation)?;
    let runtime = Rc::new(runtime);
    let failed = Rc::new(Cell::new(None));
    let (moved, told) = (Rc::downgrade(&runtime), Rc::clone(&failed));
    let comes = move || {
        let runtime = moved.upgrade();
        let present = runtime.map_or(0, |runtime| runtime.advance_clock(DAY_MS));
        if let Err(error) = relabelled_elsewhere(&stored, present) {
            told.set(Some(error.to_string()));
        }
        present
    };
    assert!(next_day.comes.set(Box::new(comes)).is_ok());
    let snapshot = Some(("POST", format!("{SAVING}/snapshot")));
    let routes = [
        None,
        Some(("GET", "/v1/objects/sample.Card".to_owned())),
        Some(("GET", "/v1/objects/sample.Card/c1".to_owned())),
        Some(("POST", format!("{SAVING}/preflight"))),
        snapshot.clone(),
    ];
    let mut label = "one".to_owned();
    for day in days {
        let at = tc.draw(crate::ints(0, routes.len().saturating_mul(2)));
        let route = routes.get(at).unwrap_or(&snapshot);
        let previewed = route
            .as_ref()
            .is_some_and(|(_method, path)| path.ends_with("/preflight"));
        let actor = person(&format!("m{day}")).attested();
        let ask = || {
            next_day.asked.set(0);
            let answer = whole_answer(&runtime, &actor, route.as_ref(), "mine");
            (answer, next_day.asked.get())
        };
        let (_first, _statements) = ask();
        let (before, statements) = ask();
        assert_eq!(before.0, 200, "{route:?} {before:?}");
        assert!(
            previewed || before.1.contains(&label),
            "{route:?} {before:?}"
        );
        let emptied = |told: &(u16, String)| {
            route.is_none()
                && told.0 == 200
                && serde_json::from_str::<Value>(&told.1)
                    .is_ok_and(|told| told[1] == json!([null, null]))
        };
        let comes_at = tc.draw(crate::ints(0, statements.saturating_sub(1)));
        next_day.comes_at.set(Some(comes_at));
        let (during, _statements) = ask();
        assert_eq!(failed.take(), None, "{route:?} {comes_at} of {statements}");
        assert_eq!(next_day.comes_at.take(), None, "{route:?} {comes_at}");
        label = format!("saved-{}", next_day.present.get());
        let refused = ["authz.no_active_access", "object.snapshot_moved"]
            .iter()
            .any(|code| during.1.contains(code));
        assert!(
            during == before || (refused || emptied(&during)) && !during.1.contains(&label),
            "{route:?} {comes_at} of {statements}: {during:?}"
        );
        let (after, _statements) = ask();
        let refused = after.1.contains("authz.no_active_access");
        assert!(!after.1.contains(&label), "{route:?} {after:?}");
        assert!(refused || emptied(&after), "{route:?} {after:?}");
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(60))]
fn a_read_never_shows_what_another_connection_saved_after_access_ended(tc: hegel::TestCase) {
    let told = another_saves_during_reads(&tc);
    assert_eq!(told.map_err(|error| error.to_string()), Ok(()));
}

fn last_of_the_day() -> Result<u64, Failure> {
    let today = Day::Today.text()?;
    let mut before = DEFAULT_LOCAL_CLOCK_MS;
    let mut after = before.saturating_add(DAY_MS);
    while after.saturating_sub(before) > 1 {
        let between = before.midpoint(after);
        if day_in(between, ZONE)? == today {
            before = between;
        } else {
            after = between;
        }
    }
    Ok(before)
}

fn both_answers(ahead: u64, installs: u64) -> Result<(u16, u16, bool), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let (documents, rows) = leaving_and_joining(0..1)?;
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(&stored, &documents, &writes(demo_scope().key(), time, rows))?;
    let runtime = opened(&stored, &[])?;
    let _now = runtime.advance_clock_to(last_of_the_day()?.saturating_sub(ahead));
    for install in 1..=installs {
        let free = format!("service:s{install}");
        let next = declaration(
            &format!("1.0.{install}"),
            &["active"],
            &["keeper"],
            &[&free],
        );
        let _plan = installed(&runtime, &person("kept").attested(), &next)?;
    }
    let leaver = person("m0").attested();
    let (read, _code) = asked(&runtime, Some(&leaver), ("GET", "/v1/objects/sample.Card"));
    let (saved, _told) = posted(&runtime, &leaver, SAVING, &relabelling("once"))?;
    let same_day = day_in(runtime.clock_ms(), ZONE)? == Day::Today.text()?;
    Ok((read, saved, same_day))
}

#[hegel::test(crate::hegel_cases(24))]
fn a_read_and_a_change_agree_on_the_day_after_changed_definitions(tc: hegel::TestCase) {
    let ahead = tc.draw(crate::ints(0_u64, 3));
    let installs = tc.draw(crate::ints(0_u64, 5));
    let told = both_answers(ahead, installs).map_err(|error| error.to_string());
    let same_day = installs <= ahead.saturating_add(1);
    let wanted = if same_day { 200 } else { 403 };
    assert_eq!(told, Ok((wanted, wanted, same_day)), "{ahead} {installs}");
}
