use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;

use super::{CellRuntime, HttpRequest, HttpResponse};
use crate::object_routes::activity::{ActivityParams, get_activity};
use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

const KNOWN: [&str; 10] = [
    "orgId",
    "environmentId",
    "objectType",
    "id",
    "actor",
    "actionId",
    "from",
    "to",
    "limit",
    "cursor",
];

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn dispatch_activity(
        &self,
        req: &HttpRequest,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        if req.method != "GET" {
            return HttpResponse::method_not_allowed("GET");
        }
        let given = req
            .query
            .split('&')
            .filter(|field| !field.is_empty())
            .count();
        if given != params.len() || params.keys().any(|name| !KNOWN.contains(&name.as_str())) {
            return HttpResponse::refusal(&Refusal::invalid(
                "activity accepts each of its documented parameters once",
            ));
        }
        let take = |name: &str| params.get(name).cloned();
        let asked = ActivityParams {
            object_type: take("objectType"),
            id: take("id"),
            actor: take("actor"),
            action_id: take("actionId"),
            from: take("from"),
            to: take("to"),
            limit: take("limit"),
            cursor: take("cursor"),
        };
        let result = self
            .definitions_epoch
            .read()
            .map_err(Refusal::host)
            .and_then(|_epoch| {
                with_actor(actor, || {
                    get_activity(
                        &self.host.reads(),
                        scope,
                        actor.map(|caller| caller.user_id.as_str()),
                        &asked,
                        &PolicyObjectAccess,
                    )
                })
            });
        match result {
            Ok(page) => HttpResponse::disclosed(&page),
            Err(refusal) => HttpResponse::refusal(&refusal),
        }
    }
}

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;
    use std::sync::{Mutex, OnceLock};

    use norn_cell::engine::{NativeEngine, SqlEngine as _};
    use norn_cell::{ObjectRecord, StoreOptions};
    use norn_ir::RuntimeValue;
    use norn_kernel::{
        CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    };
    use serde_json::{Value, json, value::RawValue};

    use super::{ActivityParams, CellRuntime};
    use crate::authz::{ReadCapability, read_denied};
    use crate::object_routes::ObjectAccess;
    use crate::object_routes::activity::{ActivityPage, activity_within};
    use crate::policy::{LocalActor, PolicyObjectAccess, with_actor};
    use crate::refusal::Refusal;
    use crate::runtime::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
    use crate::scope::{CellScope, ScopeQuery};

    mod answers;

    const CARD: &str = "sample.Card";
    const READER: &str = "clerk@demo";
    const DAY_MS: u64 = 86_400_000;
    const HALF_DAY_MS: u64 = 43_200_000;
    const WINDOW: u64 = 256;
    const WHOLE: usize = 100;
    const PUSHED: usize = 4;
    const LONG: usize = 320;

    type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
    type Written = (u64, usize, u64, bool);
    type Answered = (Option<BTreeSet<String>>, BTreeSet<(String, u64)>);

    #[derive(Clone, Copy, Debug)]
    enum AfterInstall {
        Keep,
        ReopenEmpty,
        ReopenSame,
    }

    struct Case {
        writes: Vec<Written>,
        unseen: BTreeSet<String>,
        released: Option<usize>,
        after: AfterInstall,
        limit: usize,
    }

    struct Asked {
        unseen: BTreeSet<String>,
        walked: Mutex<BTreeSet<(String, u64)>>,
        opened: Mutex<BTreeMap<String, u64>>,
    }

    impl ObjectAccess for Asked {
        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
            row: Option<&ObjectRecord>,
        ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
            if let Some(row) = row {
                let mut walked = self.walked.lock().map_err(Refusal::host)?;
                walked.insert((row.id.clone(), row.version));
            }
            if let Some(row) = row
                && self.unseen.contains(&row.id)
            {
                let mut opened = self.opened.lock().map_err(Refusal::host)?;
                let times = opened.entry(row.id.clone()).or_default();
                *times = times.saturating_add(1);
                return Err(read_denied());
            }
            PolicyObjectAccess.access(scope, actor, capability, object_type, row)
        }
    }

    fn said<T>(outcome: Result<T, Refusal>) -> Test<T> {
        outcome.map_err(|refusal| format!("{}: {}", refusal.code, refusal.explanation).into())
    }

    fn opened(stored: &Path, documents: &[Value]) -> Test<CellRuntime<NativeEngine>> {
        let app_artifacts: Vec<Box<RawValue>> =
            serde_json::from_str(&serde_json::to_string(documents)?)?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
        said(CellRuntime::open_engine(
            engine,
            scope,
            DEFAULT_LOCAL_CLOCK_MS,
            &packs,
            None,
        ))
    }

    fn base_cards_db() -> Test<&'static [u8]> {
        static DB: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
        let build = || -> Test<Vec<u8>> {
            let directory = tempfile::tempdir()?;
            let stored = directory.path().join("cards.sqlite");
            let runtime = opened(&stored, &documents(false)?)?;
            let _ = said(runtime.checkpoint_wal_truncate())?;
            drop(runtime);
            Ok(std::fs::read(&stored)?)
        };
        match DB.get_or_init(|| build().map_err(|error| error.to_string())) {
            Ok(bytes) => Ok(bytes.as_slice()),
            Err(error) => Err(error.as_str().into()),
        }
    }

    fn documents(marked: bool) -> Test<Vec<Value>> {
        let mut documents: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/later_markings.json"))?;
        let action = documents
            .iter()
            .find(|document| document.get("artifactId") == Some(&"sample.from_scan.action".into()))
            .ok_or("no action")?
            .to_string();
        for by in ["kim", "lee"] {
            documents.push(serde_json::from_str(&action.replace("from_scan", by))?);
        }
        documents
            .iter_mut()
            .find(|document| document.get("kind") == Some(&"policy".into()))
            .and_then(|policy| policy.pointer_mut("/payload/rules/0/actions"))
            .and_then(Value::as_array_mut)
            .ok_or("no grant")?
            .extend([json!("sample.kim"), json!("sample.lee")]);
        let card = documents
            .iter_mut()
            .find(|document| document.get("artifactId") == Some(&"sample.Card.entity".into()))
            .ok_or("no card")?;
        card.pointer_mut("/payload/objectType/properties")
            .and_then(Value::as_array_mut)
            .ok_or("no fields")?
            .push(json!({"id": "note", "type": {"kind": "text"}}));
        card.pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties")
            .and_then(Value::as_object_mut)
            .ok_or("no form")?
            .insert(
                "note".to_owned(),
                json!({"type": {"kind": "text", "maxBytes": 32}}),
            );
        for field in [
            "/payload/objectType/properties/0",
            "/payload/objectType/properties/2",
            "/payload/extensions/norn.v2~11.0.0/object/properties/cost",
            "/payload/extensions/norn.v2~11.0.0/object/properties/note",
        ] {
            let field = card.pointer_mut(field).and_then(Value::as_object_mut);
            let field = field.ok_or("no field")?;
            if marked {
                field.insert("markings".to_owned(), json!(["sample.first"]));
            } else {
                field.remove("markings");
            }
        }
        Ok(documents)
    }

    fn release(stored: &Path, id: &str, version: u64, field: &str) -> Test {
        let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
        let version = i64::try_from(version)?;
        for lifted in include_str!("../../tests/fixtures/release_marking.sql").split(';') {
            let held = r#"["sample.first"]"#;
            engine.execute(
                lifted,
                &[
                    CARD.into(),
                    id.into(),
                    version.into(),
                    held.into(),
                    field.into(),
                ],
            )?;
        }
        Ok(())
    }

    fn written(
        stored: &Path,
        case: &Case,
    ) -> Test<(CellRuntime<NativeEngine>, BTreeMap<String, u64>)> {
        std::fs::write(stored, base_cards_db()?)?;
        let runtime = opened(stored, &[])?;
        let mut versions = BTreeMap::<String, u64>::new();
        let mut time = DEFAULT_LOCAL_CLOCK_MS;
        let mut cell = said(runtime.host.cell())?;
        let mut labels = BTreeMap::<String, u64>::new();
        for (days, record, times, hidden) in &case.writes {
            time = time.saturating_add(days.saturating_mul(DAY_MS));
            for _ in 0..*times {
                time = time.saturating_add(1);
                let id = format!("c{record}");
                let version = versions.entry(id.clone()).or_default();
                let label = labels.entry(id.clone()).or_default();
                if !hidden {
                    *label = label.saturating_add(1);
                }
                let values = BTreeMap::from([
                    (
                        "label".to_owned(),
                        RuntimeValue::from(format!("label {label}").as_str()),
                    ),
                    ("note".to_owned(), RuntimeValue::from("kept")),
                    (
                        "cost".to_owned(),
                        RuntimeValue::from(i64::try_from(*version)?),
                    ),
                ]);
                cell.advance_to(LogicalTime::from_millis(time));
                let commit = cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: FactKey::new(CARD, id.as_str()),
                        expected: FactVersion(*version),
                        mutation: FactMutation::Put { values },
                    }],
                    ..CellCommit::empty()
                });
                drop(commit.map_err(|error| format!("{error:?}"))?);
                *version = version.saturating_add(1);
            }
        }
        drop(cell);
        drop(runtime);
        let marked = documents(true)?;
        let runtime = opened(stored, &marked)?;
        if let Some(record) = case.released {
            drop(runtime);
            let id = format!("c{record}");
            release(
                stored,
                &id,
                *versions.get(&id).ok_or("never saved")?,
                "note",
            )?;
            let reload = match case.after {
                AfterInstall::ReopenSame => marked.as_slice(),
                AfterInstall::Keep | AfterInstall::ReopenEmpty => &[],
            };
            return Ok((opened(stored, reload)?, versions));
        }
        let runtime = match case.after {
            AfterInstall::Keep => runtime,
            AfterInstall::ReopenEmpty => {
                drop(runtime);
                opened(stored, &[])?
            }
            AfterInstall::ReopenSame => {
                drop(runtime);
                opened(stored, &marked)?
            }
        };
        Ok((runtime, versions))
    }

    fn answered(
        runtime: &CellRuntime<NativeEngine>,
        (limit, allowed): (usize, u64),
        roles: &[&str],
        access: &dyn ObjectAccess,
    ) -> Result<ActivityPage, Refusal> {
        let scope = ScopeQuery {
            org_id: Some("org_demo".into()),
            environment_id: Some("dev".into()),
        };
        let params = ActivityParams {
            limit: Some(limit.to_string()),
            ..ActivityParams::default()
        };
        let roles = roles.iter().map(|role| (*role).to_owned()).collect();
        let reader = LocalActor::new(READER, roles);
        with_actor(Some(&reader), || {
            let (host, reader) = (&runtime.host, Some(READER));
            activity_within(
                &host.reads(),
                &scope,
                reader,
                &params,
                access,
                allowed,
                None,
            )
        })
    }

    fn page(runtime: &CellRuntime<NativeEngine>, case: &Case, allowed: u64) -> Test<Answered> {
        let asked = Asked {
            unseen: case.unseen.clone(),
            walked: Mutex::default(),
            opened: Mutex::default(),
        };
        let asking = (case.limit, allowed);
        let page = answered(runtime, asking, &["clerk", "member"], &asked);
        let seen = match page {
            Ok(page) => {
                let page = serde_json::to_value(&page)?;
                let entries = page.get("entries").and_then(|entries| entries.as_array());
                let ids = entries.ok_or("no entries")?.iter();
                Some(
                    ids.filter_map(|entry| Some(entry.get("id")?.as_str()?.to_owned()))
                        .collect(),
                )
            }
            Err(refusal) => {
                assert_eq!(refusal.code, "activity.range_too_wide");
                None
            }
        };
        let opened = asked.opened.into_inner();
        let opened = opened.map_err(|error| error.to_string())?;
        assert!(opened.values().all(|times| *times == 1), "{opened:?}");
        let walked = asked.walked.into_inner();
        Ok((seen, walked.map_err(|error| error.to_string())?))
    }

    fn charged_for_each_walked_version(case: &Case) -> Test {
        let directory = tempfile::tempdir()?;
        let (runtime, versions) = written(&directory.path().join("cards.sqlite"), case)?;
        let readable = || versions.iter().filter(|(id, _)| !case.unseen.contains(*id));
        if case.limit == WHOLE {
            let work: u64 = readable()
                .map(|(_, version)| version.saturating_add(*version.min(&WINDOW)))
                .sum();
            let (seen, _) = page(&runtime, case, work)?;
            assert_eq!(seen, Some(readable().map(|(id, _)| id.clone()).collect()));
            if let Some(less) = work.checked_sub(1) {
                assert_eq!(page(&runtime, case, less)?.0, None, "{work}");
            }
            return Ok(());
        }
        let (seen, walked) = page(&runtime, case, u64::MAX)?;
        assert!(seen.is_some());
        let pushed = format!("c{PUSHED}");
        let long = walked.iter().filter(|(id, _)| *id == pushed).count();
        assert!(long > LONG, "{long}");
        let walked = walked.iter().filter(|(id, _)| !case.unseen.contains(id));
        let less = u64::try_from(walked.count())?.saturating_sub(1);
        assert_eq!(page(&runtime, case, less)?.0, None, "{less}");
        Ok(())
    }

    #[hegel::test(crate::hegel_cases(48))]
    fn a_feed_is_charged_for_every_version_it_walks_and_opens_a_record_once(tc: hegel::TestCase) {
        let pushed = tc.draw(hegel::generators::booleans());
        let mut writes: Vec<Written> = (0..tc.draw(crate::ints(1_usize, 12)))
            .map(|_| {
                let long = !pushed && tc.draw(crate::ints(0_u8, 19)) == 0;
                let times = if long {
                    tc.draw(crate::ints(250_u64, 300))
                } else {
                    tc.draw(crate::ints(1_u64, 3))
                };
                (
                    tc.draw(crate::ints(0_u64, 2)),
                    tc.draw(crate::ints(0_usize, PUSHED)),
                    times,
                    tc.draw(hegel::generators::booleans()),
                )
            })
            .collect();
        let mut limit = WHOLE;
        if pushed {
            limit = tc.draw(crate::ints(1_usize, PUSHED.saturating_sub(1)));
            let first = (0..=PUSHED).map(|record| (0, record, 1, false));
            drop(writes.splice(0..0, first));
            let times = u64::try_from(LONG.saturating_add(tc.draw(crate::ints(0_usize, 40))));
            let times = times.unwrap_or_default();
            writes.push((1, PUSHED, 1, false));
            writes.extend((0..=limit).map(|record| (0, record, 1, true)));
            writes.push((0, PUSHED, times, false));
        }
        let last = if pushed {
            PUSHED.saturating_sub(1)
        } else {
            PUSHED
        };
        let case = Case {
            released: pushed.then_some(PUSHED),
            after: match tc.draw(crate::ints(0_u8, 2)) {
                0 => AfterInstall::Keep,
                1 => AfterInstall::ReopenEmpty,
                _ => AfterInstall::ReopenSame,
            },
            unseen: (0..tc.draw(crate::ints(0_usize, 2)))
                .map(|_| format!("c{}", tc.draw(crate::ints(0_usize, last))))
                .collect(),
            writes,
            limit,
        };
        assert_eq!(
            charged_for_each_walked_version(&case).map_err(|error| error.to_string()),
            Ok(()),
            "{:?} {:?} {:?} {}",
            case.after,
            case.writes,
            case.unseen,
            case.limit
        );
    }

    const GOLD: &str = "sample.Gold";
    const SLIP: &str = "sample.Slip";
    const TYPES: [&str; 3] = [CARD, GOLD, SLIP];

    type Save = (Vec<(usize, u64, u64)>, Option<&'static str>);

    #[derive(Debug, Clone, Copy)]
    enum Rule {
        Unruled,
        Role(&'static str),
        Label(&'static str, u64),
    }

    struct Shared(Mutex<BTreeMap<String, BTreeMap<String, RuntimeValue>>>);

    impl ObjectAccess for Shared {
        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
            row: Option<&ObjectRecord>,
        ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
            let mut first = self.0.lock().map_err(Refusal::host)?;
            let row = row.map(|row| {
                let values = first
                    .entry(row.object_type.clone())
                    .or_insert_with(|| row.values.clone());
                ObjectRecord {
                    values: values.clone(),
                    ..row.clone()
                }
            });
            PolicyObjectAccess.access(scope, actor, capability, object_type, row.as_ref())
        }
    }

    fn ruled(rules: [Rule; 3], wide: Option<(&str, &str)>) -> Test<Vec<Value>> {
        stated(rules, wide, true)
    }

    fn stated(rules: [Rule; 3], wide: Option<(&str, &str)>, marked: bool) -> Test<Vec<Value>> {
        let mut documents = documents(marked)?;
        let named = |documents: &[Value], id: &str| -> Test<Value> {
            let found = documents
                .iter()
                .find(|document| document.get("artifactId") == Some(&id.into()));
            Ok(found.ok_or("no document")?.clone())
        };
        let put = |document: &mut Value, path: &str, value: Value| -> Test {
            *document.pointer_mut(path).ok_or("no place")? = value;
            Ok(())
        };
        let extension = "/payload/extensions/norn.v2~11.0.0/object";
        let mut slip = named(&documents, "sample.Card.entity")?;
        let mut gold = slip.clone();
        put(&mut slip, "/artifactId", "sample.Slip.entity".into())?;
        put(&mut slip, "/name", "Slip".into())?;
        put(&mut slip, "/payload/objectType/name", SLIP.into())?;
        put(&mut slip, &format!("{extension}/name"), SLIP.into())?;
        if matches!(rules, [_, _, Rule::Unruled]) {
            for field in [
                "/payload/objectType/properties/0",
                "/payload/objectType/properties/2",
                "/payload/extensions/norn.v2~11.0.0/object/properties/cost",
                "/payload/extensions/norn.v2~11.0.0/object/properties/note",
            ] {
                let field = slip.pointer_mut(field).and_then(Value::as_object_mut);
                field.ok_or("no field")?.remove("markings");
            }
        }
        put(&mut gold, "/artifactId", "sample.Gold.entity".into())?;
        put(&mut gold, "/name", "Gold".into())?;
        put(
            &mut gold,
            "/payload/objectType",
            json!({"name": GOLD, "extends": CARD, "properties": []}),
        )?;
        put(
            &mut gold,
            extension,
            json!({
                "name": GOLD, "extends": CARD, "properties": {},
                "scope": ["org", "environment"], "version": "1.0.0"
            }),
        )?;
        documents.extend([gold, slip]);
        let policy = documents
            .iter_mut()
            .find(|document| document.get("kind") == Some(&"policy".into()))
            .and_then(|policy| policy.get_mut("payload"))
            .ok_or("no policy")?;
        if wide.is_some() {
            let payload = policy.as_object_mut().ok_or("no policy")?;
            payload.remove("extensions");
        }
        let held = policy
            .get_mut("rules")
            .and_then(Value::as_array_mut)
            .ok_or("no rules")?;
        let of_cards = |rule: &Value| rule.get("ruleId") == Some(&"read_Card".into());
        let read = held.iter().find(|rule| of_cards(rule));
        let read = read.ok_or("no rule")?.clone();
        held.retain(|rule| !of_cards(rule));
        for (object_type, rule) in TYPES.into_iter().zip(rules) {
            let mut own = read.clone();
            put(&mut own, "/resourceType", object_type.into())?;
            put(&mut own, "/ruleId", format!("read_{object_type}").into())?;
            match rule {
                Rule::Unruled => continue,
                Rule::Role(role) => {
                    put(&mut own, "/allOf", json!([{"role": {"anyOf": [role]}}]))?;
                }
                Rule::Label(op, label) => own
                    .pointer_mut("/allOf")
                    .and_then(Value::as_array_mut)
                    .ok_or("no conditions")?
                    .push(json!({"resource": {
                        "name": "label", "op": op, "value": format!("label {label}")
                    }})),
            }
            held.push(own);
        }
        if let Some((object_type, action)) = wide {
            let mut every = read;
            put(&mut every, "/resourceType", object_type.into())?;
            put(&mut every, "/ruleId", "every_record".into())?;
            put(&mut every, "/actions", json!([action]))?;
            held.push(every);
        }
        Ok(documents)
    }

    fn saved(runtime: &CellRuntime<NativeEngine>, saves: &[Save]) -> Test {
        let mut versions = BTreeMap::<(&str, String), u64>::new();
        let mut time = DEFAULT_LOCAL_CLOCK_MS;
        let mut cell = said(runtime.host.cell())?;
        for (records, by) in saves {
            time = time.saturating_add(HALF_DAY_MS);
            let records: BTreeMap<(&str, String), u64> = records
                .iter()
                .filter_map(|(ty, id, label)| {
                    Some(((*TYPES.get(*ty)?, format!("r{ty}-{id}")), *label))
                })
                .collect();
            let first = records.keys().next().cloned();
            let mut writes = Vec::new();
            for (record, label) in records {
                let version = versions.entry(record.clone()).or_default();
                let label = format!("label {label}");
                writes.push(FactWrite {
                    key: FactKey::new(record.0, record.1.as_str()),
                    expected: FactVersion(*version),
                    mutation: FactMutation::Put {
                        values: BTreeMap::from([
                            ("label".to_owned(), RuntimeValue::from(label.as_str())),
                            ("note".to_owned(), RuntimeValue::from("kept")),
                            (
                                "cost".to_owned(),
                                RuntimeValue::from(i64::try_from(*version)?),
                            ),
                        ]),
                    },
                });
                *version = version.saturating_add(1);
            }
            if let (Some(actor), Some((object_type, id))) = (by, first) {
                let call: norn_kernel::ActionCallRecord = serde_json::from_value(json!({
                    "actionId": format!("sample.{actor}"),
                    "object": {"objectType": object_type, "key": id},
                    "input": {}, "actor": actor, "turn": time.to_string(),
                    "transition": "", "from": "", "to": ""
                }))?;
                let key = format!("sample.{actor}/{time}");
                writes.push(FactWrite {
                    key: FactKey::new(norn_kernel::ACTION_CALL_TYPE, key.as_str()),
                    expected: FactVersion(0),
                    mutation: FactMutation::Put {
                        values: call.to_values(),
                    },
                });
            }
            cell.advance_to(LogicalTime::from_millis(time));
            let commit = cell.commit(CellCommit {
                writes,
                ..CellCommit::empty()
            });
            drop(commit.map_err(|error| format!("{error:?}"))?);
        }
        Ok(())
    }

    fn actions_are_the_saved_ones(page: &Value, saves: &[Save]) -> Test {
        let entries = page.get("entries").and_then(Value::as_array);
        for change in entries
            .ok_or("no entries")?
            .iter()
            .filter_map(|entry| entry.get("change"))
        {
            let at = change.get("at").and_then(Value::as_u64).ok_or("no time")?;
            let turn = at.saturating_sub(DEFAULT_LOCAL_CLOCK_MS) / HALF_DAY_MS;
            let save = usize::try_from(turn.saturating_sub(1))?;
            let (_, by) = saves.get(save).ok_or("never saved")?;
            let called = change.get("attribution") != Some(&"none".into());
            assert_eq!(called, by.is_some());
            let actions = change.get("actions").and_then(Value::as_array);
            for action in actions.ok_or("no actions")? {
                let by = by.ok_or("no action")?;
                let known = json!({"actionId": format!("sample.{by}"), "actor": by});
                assert_eq!(*action, known);
            }
        }
        Ok(())
    }

    fn remembered_as_asked(
        saves: &[Save],
        (rules, wide): ([Rule; 3], Option<(&str, &str)>),
        roles: &[&str],
        limit: usize,
    ) -> Test {
        let directory = tempfile::tempdir()?;
        let runtime = opened(&directory.path().join("cards.sqlite"), &ruled(rules, wide)?)?;
        saved(&runtime, saves)?;
        let page = |limit: usize, access: &dyn ObjectAccess| -> Test<Value> {
            let page = said(answered(&runtime, (limit, u64::MAX), roles, access))?;
            Ok(serde_json::to_value(&page)?)
        };
        let each_time = Asked {
            unseen: BTreeSet::new(),
            walked: Mutex::default(),
            opened: Mutex::default(),
        };
        let remembered = page(limit, &PolicyObjectAccess)?;
        assert_eq!(remembered, page(limit, &each_time)?);
        actions_are_the_saved_ones(&remembered, saves)?;
        let every = wide.is_some_and(|(_, action)| action == norn_ir::access::READ_ACTION);
        if roles.contains(&"clerk") && !every {
            let shared = Shared(Mutex::default());
            assert_ne!(page(WHOLE, &shared)?, page(WHOLE, &each_time)?);
        }
        Ok(())
    }

    #[hegel::test(crate::hegel_cases(48))]
    fn a_remembered_access_answer_gives_the_activity_of_asking_each_time(tc: hegel::TestCase) {
        let label = |op| Rule::Label(op, 1);
        let ruled = vec![
            Rule::Role("clerk"),
            Rule::Role("reviewer"),
            label("eq"),
            label("ne"),
        ];
        let any = || {
            let unruled = tc.draw(crate::ints(0_u8, 2)) == 0;
            if unruled {
                Rule::Unruled
            } else {
                tc.draw(hegel::generators::sampled_from(ruled.clone()))
            }
        };
        let own = tc.draw(hegel::generators::sampled_from(vec!["eq", "ne"]));
        let (rules, conditional) = if tc.draw(hegel::generators::booleans()) {
            let card = tc.draw(hegel::generators::sampled_from(ruled.clone()));
            ([card, any(), label(own)], SLIP)
        } else {
            ([label(own), any(), any()], CARD)
        };
        let wide = tc
            .draw(hegel::generators::sampled_from(vec![
                None,
                Some(norn_ir::access::SLICE_READ_ACTION),
                Some(norn_ir::access::READ_ACTION),
            ]))
            .map(|action| (conditional, action));
        let roles = tc.draw(hegel::generators::sampled_from(vec![
            vec!["clerk", "member"],
            vec!["clerk", "reviewer", "admin"],
            vec!["reviewer", "member"],
            vec!["admin"],
        ]));
        let mut saves: Vec<Save> = (0..tc.draw(crate::ints(1_usize, 7)))
            .map(|_| {
                let records = (0..tc.draw(crate::ints(1_usize, 5)))
                    .map(|_| {
                        (
                            tc.draw(crate::ints(0_usize, 2)),
                            tc.draw(crate::ints(0_u64, 2)),
                            tc.draw(crate::ints(1_u64, 2)),
                        )
                    })
                    .collect();
                let by = vec![None, Some("kim"), Some("lee")];
                (records, tc.draw(hegel::generators::sampled_from(by)))
            })
            .collect();
        let split = [0, 2].map(|ty| [(ty, 3, 1), (ty, 4, 2)]);
        saves.push((split.concat(), None));
        let limit = tc.draw(hegel::generators::sampled_from(vec![2, WHOLE]));
        assert_eq!(
            remembered_as_asked(&saves, (rules, wide), &roles, limit)
                .map_err(|error| error.to_string()),
            Ok(()),
            "{rules:?} {wide:?} {roles:?} {limit} {saves:?}"
        );
    }
}
