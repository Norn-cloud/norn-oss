use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use hegel::generators as gs;
use norn_api::authz::ReadRequest;
use norn_api::policy::{LocalActor, PolicyObjectAccess, with_actor};
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_api::search_routes::{self, DEADLINE};
use norn_cell::engine::{NativeEngine, ReadIsolation, SqlEngine, SqlValue};
use norn_cell::{CellError, HostStore, ProofStep, StoreOptions};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, VAULT, filled, kept, opened};
use crate::cell_fixture::{demo_query, demo_scope, dev_host, put_row, writes};
use crate::hosted_read::{Mapping, ReadPolicy};

const LEDGER: &str = "treasury.Ledger";
const SAFE: &str = "treasury.Safe";
const CHEST: &str = "treasury.Chest";
const OPEN_GOAL: &str = "treasury.tally";
const WITHHELD_GOAL: &str = "treasury.hoard";
const FORMS: [&str; 2] = [
    "/payload/objectType",
    "/payload/extensions/norn.v2~11.0.0/object",
];
static NOTHING: Value = Value::Null;
const TYPES: [&str; 3] = [LEDGER, SAFE, VAULT];
const ROLES: [&str; 3] = ["operator", "auditor", "visitor"];
const SEARCH: &str = "/v2/search/query";
const DISBURSE: &str = "treasury.disburse";
const SECRET_WORD: &str = "qq";
const WORDS: [&str; 12] = [
    "a", "b", "c", "ab", "ac", "ba", "bc", "abc", "acb", "bca", "cab", "cc",
];
const LEDGER_NAMES: [&str; 12] = [
    "ledger",
    "Cash book",
    "Cash books",
    "Till",
    "دفتر النقد",
    "دفترا النقد",
    "دفاتر النقد",
    "سجل",
    "نقد book",
    "دفتر Cash",
    "سجل الخزينة",
    "Register",
];
const OPEN_NAMES: [&str; 3] = ["Still open", "مفتوح", "open"];
const STEPS_TO_FINISH: usize = 400;

struct World {
    notes: Vec<(String, bool)>,
    labels: Vec<String>,
}

#[derive(Debug)]
struct Secrets {
    memos: Vec<String>,
    safes: Vec<String>,
    derived: Vec<String>,
    balance: i64,
    amount: i64,
}

fn drawn_text(tc: &hegel::TestCase, longest: usize) -> String {
    tc.draw(
        gs::vecs(gs::sampled_from(WORDS.to_vec()))
            .min_size(1)
            .max_size(longest),
    )
    .join(" ")
}

fn drawn_texts(tc: &hegel::TestCase, least: usize, most: usize) -> Vec<String> {
    let size = tc.draw(crate::ints(least, most));
    (0..size).map(|_| drawn_text(tc, 3)).collect()
}

fn drawn_world(tc: &hegel::TestCase) -> World {
    let notes = drawn_texts(tc, 1, 4)
        .into_iter()
        .map(|note| (note, tc.draw(gs::booleans())))
        .collect();
    World {
        notes,
        labels: drawn_texts(tc, 1, 4),
    }
}

fn drawn_secrets(tc: &hegel::TestCase, world: &World, derived: usize) -> Secrets {
    let vaults = world.labels.len().saturating_add(derived);
    Secrets {
        memos: drawn_texts(tc, vaults, vaults),
        safes: drawn_texts(tc, 0, 4),
        derived: drawn_texts(tc, derived, derived),
        balance: tc.draw(crate::ints(500_i64, 1_000)),
        amount: tc.draw(crate::ints(1_i64, 100)),
    }
}

fn part<'a>(value: &'a Value, path: &str) -> &'a Value {
    value.pointer(path).unwrap_or(&NOTHING)
}

fn parts<'a>(value: &'a Value, path: &str) -> impl Iterator<Item = &'a Value> {
    part(value, path).as_array().into_iter().flatten()
}

fn at<'a>(value: &'a mut Value, path: &str) -> Result<&'a mut Value, Failure> {
    value
        .pointer_mut(path)
        .ok_or_else(|| format!("nothing at {path}").into())
}

fn put(value: &mut Value, path: &str, key: &str, item: Value) -> Result<(), Failure> {
    let object = at(value, path)?.as_object_mut().ok_or("not an object")?;
    object.insert(key.to_owned(), item);
    Ok(())
}

fn labels(alias: &str) -> Value {
    let entry = |target: Value, english: &str, arabic: &str| json!({"target": target, "label": {"en": english, "ar": arabic}});
    let ledger = json!({
        "target": {"kind": "objectType", "objectType": LEDGER},
        "label": {"en": "Cash book", "ar": "دفتر النقد"},
        "aliases": {"en": [alias, "Register"], "ar": ["سجل", "سجل الخزينة"]},
        "plural": {
            "en": {"one": "Cash book", "other": "Cash books"},
            "ar": {"two": "دفترا النقد", "few": "دفاتر النقد", "other": "دفتر النقد"}
        }
    });
    let open = entry(
        json!({"kind": "enumValue", "objectType": LEDGER, "property": "status", "value": "open"}),
        "Still open",
        "مفتوح",
    );
    let pay = entry(
        json!({"kind": "action", "actionId": DISBURSE}),
        "Pay out",
        "صرف",
    );
    let vault = entry(
        json!({"kind": "objectType", "objectType": VAULT}),
        "Blue box",
        "صندوق",
    );
    json!({
        "irVersion": "0.1", "artifactId": "treasury.names.labels", "kind": "labels",
        "namespace": "treasury", "name": "names", "version": "1.0.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "labelsVersion": "0.1",
            "entries": [ledger, open, pay, vault],
            "glossary": [
                {"term": "Cash", "mode": {"kind": "fixed", "byLocale": {"ar": "النقد"}}},
                {"term": "Blue box vault", "mode": {"kind": "do_not_translate"}}
            ]
        }
    })
}

fn push(value: &mut Value, path: &str, item: Value) -> Result<(), Failure> {
    let list = at(value, path)?.as_array_mut().ok_or("not a list")?;
    list.push(item);
    Ok(())
}

fn rule(documents: &Value, rule_id: &str) -> Result<Value, Failure> {
    parts(documents, "/4/payload/rules")
        .find(|rule| part(rule, "/ruleId") == rule_id)
        .cloned()
        .ok_or_else(|| format!("no rule {rule_id}").into())
}

fn read_rule(documents: &Value, name: &str, roles: &[&str]) -> Result<Value, Failure> {
    let mut read = rule(documents, "read_Ledger")?;
    let local = name.trim_start_matches("treasury.");
    put(&mut read, "", "ruleId", json!(format!("read_{local}")))?;
    put(&mut read, "", "resourceType", json!(name))?;
    put(&mut read, "/allOf/0/role", "anyOf", json!(roles))?;
    Ok(read)
}

fn entity_like(entity: &Value, name: &str) -> Result<Value, Failure> {
    let mut entity = entity.clone();
    let artifact_id = json!(format!("{name}.entity"));
    let local = json!(name.trim_start_matches("treasury."));
    put(&mut entity, "", "artifactId", artifact_id)?;
    put(&mut entity, "", "name", local)?;
    for form in FORMS {
        put(&mut entity, form, "name", json!(name))?;
    }
    Ok(entity)
}

fn documents(alias: &str, safe_readers: &[&str]) -> Result<Vec<Value>, Failure> {
    let mut documents: Value =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let safe = entity_like(part(&documents, "/1"), SAFE)?;
    let [listed, declared] = FORMS;
    let values = json!([{"value": "open"}, {"value": "shut"}]);
    let status = json!({"id": "status", "type": {"kind": "enum", "values": values}});
    push(&mut documents, &format!("/1{listed}/properties"), status)?;
    let status = json!({"type": {"kind": "enum", "values": ["open", "shut"]}});
    let ledger = format!("/1{declared}/properties");
    put(&mut documents, &ledger, "status", status)?;
    let markings = json!(["treasury.balance"]);
    let memo = json!({"id": "memo", "type": {"kind": "text"}, "markings": markings});
    push(&mut documents, &format!("/2{listed}/properties"), memo)?;
    let memo = json!({"type": {"kind": "text", "maxBytes": 32}, "markings": markings});
    let vault = format!("/2{declared}/properties");
    put(&mut documents, &vault, "memo", memo)?;
    let hidden = read_rule(&documents, SAFE, safe_readers)?;
    push(&mut documents, "/4/payload/rules", hidden)?;
    push(&mut documents, "", safe)?;
    push(&mut documents, "", labels(alias))?;
    Ok(serde_json::from_value(documents)?)
}

fn with_a_subtype() -> Result<Vec<Value>, Failure> {
    let mut documents = json!(documents("Till", &["auditor"])?);
    let mut chest = entity_like(part(&documents, "/1"), CHEST)?;
    let [listed, declared] = FORMS;
    for (form, properties) in [(listed, json!([])), (declared, json!({}))] {
        let object = at(&mut chest, form)?;
        put(object, "", "extends", json!(SAFE))?;
        put(object, "", "properties", properties)?;
        if let Some(object) = object.as_object_mut() {
            object.remove("implements");
        }
    }
    let read = read_rule(&documents, CHEST, &["auditor"])?;
    push(&mut documents, "/4/payload/rules", read)?;
    push(&mut documents, "", chest)?;
    Ok(serde_json::from_value(documents)?)
}

fn aggregate(view_id: &str, column: &str, range: (i64, i64), value: &Value) -> Value {
    json!({
        "viewId": view_id, "from": VAULT, "access": "treasury.policy", "filter": null,
        "groupBy": [], "orderBy": [], "defaultLimit": 10, "maxLimit": 100,
        "select": [{
            "name": column, "ty": {"kind": "int", "lo": range.0, "hi": range.1}, "value": value
        }]
    })
}

fn goal(goal_id: &str, view_id: &str, column: &str) -> Value {
    json!({
        "goalId": goal_id, "access": "treasury.policy", "constraints": [],
        "objectives": [{
            "id": "total", "view": view_id, "column": column, "unit": "EGP", "per": "1",
            "direction": "max", "weight": 1, "minWeight": 0, "maxWeight": 1
        }]
    })
}

fn with_goals(withheld: bool) -> Result<Vec<Value>, Failure> {
    const MOST: i64 = 9_007_199_254_740_991;
    let mut documents = json!(documents("Till", &["auditor"])?);
    let total = json!({"kind": "aggregate", "fun": "sum", "path": {"property": "balance"}});
    let count = json!({"kind": "aggregate", "fun": "count"});
    let views = json!([
        aggregate("treasury.sum", "total", (-MOST, MOST), &total),
        aggregate("treasury.count", "vaults", (0, MOST), &count),
    ]);
    let extension = "/payload/extensions/norn.v2~11.0.0";
    put(&mut documents, &format!("/2{extension}"), "views", views)?;
    let mut goals = vec![goal(OPEN_GOAL, "treasury.count", "vaults")];
    if withheld {
        goals.push(goal(WITHHELD_GOAL, "treasury.sum", "total"));
    }
    let goals = json!(goals);
    put(&mut documents, &format!("/4{extension}"), "goals", goals)?;
    Ok(serde_json::from_value(documents)?)
}

fn fill(stored: &Path, world: &World, secrets: &Secrets) -> Result<(), Failure> {
    fill_with(stored, &documents("Till", &["auditor"])?, world, secrets)
}

fn fill_with(
    stored: &Path,
    documents: &[Value],
    world: &World,
    secrets: &Secrets,
) -> Result<(), Failure> {
    let memo = |at: usize| {
        let memo = secrets.memos.get(at).map_or("", String::as_str);
        format!("{SECRET_WORD} {memo}")
    };
    let vault = |id: String, label: &str, at: usize| {
        put_row(
            VAULT,
            &id,
            [
                ("label", label.into()),
                ("balance", secrets.balance.into()),
                ("memo", memo(at).as_str().into()),
            ],
        )
    };
    let mut rows = Vec::new();
    for (at, (note, open)) in world.notes.iter().enumerate() {
        let status = if *open { "open" } else { "shut" };
        let fields = [("note", note.as_str().into()), ("status", status.into())];
        rows.push(put_row(LEDGER, &format!("l{at}"), fields));
    }
    for (at, label) in world.labels.iter().enumerate() {
        rows.push(vault(format!("v{at}"), label, at));
    }
    for (at, note) in secrets.safes.iter().enumerate() {
        rows.push(put_row(
            SAFE,
            &format!("s{at}"),
            [("note", note.as_str().into())],
        ));
    }
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let batch = writes(demo_scope().key(), time, rows);
    filled(stored, documents, &batch)?;
    let shown = world.labels.len();
    let rows = secrets
        .derived
        .iter()
        .enumerate()
        .map(|(at, label)| vault(format!("d{at}"), label, shown.saturating_add(at)))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Ok(());
    }
    let mut batch = writes(demo_scope().key(), time.saturating_add(1), rows);
    batch.marking_reads = vec![FactExpectation {
        key: FactKey::new(VAULT, "v0"),
        expected: FactVersion(1),
    }];
    filled(stored, &[], &batch)
}

fn told<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    role: &str,
    (method, path): (&str, &str),
    body: &Value,
) -> (u16, String) {
    let request = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: if body.is_null() {
            String::new()
        } else {
            body.to_string()
        },
    };
    let roles = [role, "viewer"].map(str::to_owned).into();
    let actor = LocalActor::new(format!("{role}@demo"), roles);
    let answer = runtime.dispatch(&request, Some(&actor));
    (answer.status, answer.body)
}

fn search<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    role: &str,
    text: &str,
    limit: usize,
) -> (u16, String) {
    let body = json!({"text": text, "limit": limit});
    told(runtime, role, ("POST", SEARCH), &body)
}

fn answered<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    role: &str,
    text: &str,
    limit: usize,
) -> Result<Value, Failure> {
    let (status, body) = search(runtime, role, text, limit);
    if status != 200 {
        return Err(format!("{role} {text:?} answers {status} {body}").into());
    }
    Ok(serde_json::from_str(&body)?)
}

fn settle<E: SqlEngine>(runtime: &CellRuntime<E>) -> Result<(), Failure> {
    for _ in 0..STEPS_TO_FINISH {
        if part(&answered(runtime, "auditor", "a", 1)?, "/complete") == true {
            return Ok(());
        }
        let _step = runtime
            .prove_next_records()
            .map_err(|refusal| format!("{refusal:?}"))?;
    }
    Err("the search index did not finish".into())
}

fn install<E: SqlEngine>(runtime: &CellRuntime<E>, documents: &[Value]) -> Result<(), Failure> {
    let version = runtime
        .active_definitions_version()
        .map_err(|refusal| format!("{refusal:?}"))?;
    let body = json!({"artifacts": documents, "expectedVersion": version});
    let owner = LocalActor::owner("keeper").attested();
    runtime
        .apply_definitions(&demo_query(), Some(&owner), &body.to_string())
        .map(drop)
        .map_err(|refusal| format!("{refusal:?}").into())
}

type Record = (String, String);
type Reads = fn(&ReadRequest<'_>) -> bool;

fn shown<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    role: &str,
) -> Result<BTreeMap<Record, Vec<String>>, Failure> {
    let mut shown = BTreeMap::new();
    for object_type in TYPES {
        let path = format!("/v1/objects/{object_type}");
        let (status, body) = told(runtime, role, ("GET", &path), &Value::Null);
        if status != 200 {
            continue;
        }
        let page: Value = serde_json::from_str(&body)?;
        for record in parts(&page, "/records") {
            let id = part(record, "/id").as_str().ok_or("no id")?;
            let texts = part(record, "/values")
                .as_object()
                .into_iter()
                .flat_map(serde_json::Map::values)
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            shown.insert((object_type.to_owned(), id.to_owned()), texts);
        }
    }
    Ok(shown)
}

fn holding(shown: &BTreeMap<Record, Vec<String>>, text: &str) -> BTreeSet<Record> {
    let parts = text.split(' ').collect::<Vec<_>>();
    let last = parts.len().saturating_sub(1);
    shown
        .iter()
        .filter(|(_, texts)| {
            parts.iter().enumerate().all(|(at, part)| {
                texts
                    .iter()
                    .flat_map(|text| text.split(' '))
                    .any(|word| word == *part || (at == last && word.starts_with(part)))
            })
        })
        .map(|(record, _)| record.clone())
        .collect()
}

fn told_text(value: &Value, path: &str) -> String {
    part(value, path).as_str().unwrap_or_default().to_owned()
}

fn ranked(answer: &Value) -> Vec<(u64, String, String)> {
    parts(answer, "/hits")
        .map(|hit| {
            let score = part(hit, "/score").as_u64().unwrap_or_default();
            (score, told_text(hit, "/type"), told_text(hit, "/id"))
        })
        .collect()
}

fn found(answer: &Value) -> BTreeSet<Record> {
    ranked(answer)
        .into_iter()
        .map(|(_, object_type, id)| (object_type, id))
        .collect()
}

fn agrees<E: SqlEngine>(runtime: &CellRuntime<E>, role: &str, text: &str) -> Result<(), Failure> {
    let shown = shown(runtime, role)?;
    let all = answered(runtime, role, text, 100)?;
    let hits = ranked(&all);
    assert_eq!(found(&all), holding(&shown, text), "{role} {text:?}");
    assert_eq!(part(&all, "/hasMore"), &json!(false));
    assert!(
        hits.is_sorted_by_key(|(score, object_type, id)| {
            (std::cmp::Reverse(*score), object_type.clone(), id.clone())
        }),
        "{hits:?}"
    );
    for hit in parts(&all, "/hits") {
        let Some(cited) = part(hit, "/snippet/text").as_str() else {
            continue;
        };
        let texts = shown.get(&(told_text(hit, "/type"), told_text(hit, "/id")));
        assert!(
            texts.into_iter().flatten().any(|text| text == cited),
            "{role} {text:?} cites {cited:?}"
        );
    }
    for limit in 1..=3 {
        let page = answered(runtime, role, text, limit)?;
        let first = hits.iter().take(limit).cloned().collect::<Vec<_>>();
        assert_eq!(ranked(&page), first, "{role} {text:?} {limit}");
        assert_eq!(part(&page, "/hasMore"), &json!(hits.len() > limit));
    }
    Ok(())
}

fn equals_brute_force(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("cell.sqlite");
    let world = drawn_world(tc);
    let secrets = drawn_secrets(tc, &world, tc.draw(crate::ints(0_usize, 2)));
    fill(&stored, &world, &secrets)?;
    let runtime = opened(&stored, &[])?;
    settle(&runtime)?;
    for _ in 0..4 {
        let text = drawn_text(tc, 2);
        for role in ["operator", "auditor"] {
            agrees(&runtime, role, &text)?;
        }
    }
    for role in ["operator", "auditor"] {
        agrees(&runtime, role, SECRET_WORD)?;
        let answer = answered(&runtime, role, SECRET_WORD, 100)?;
        assert_eq!(found(&answer), BTreeSet::new());
    }
    Ok(())
}

fn asked(tc: &hegel::TestCase) -> Vec<(String, usize)> {
    let fixed = [
        SECRET_WORD,
        "safe",
        "vault",
        "treasury",
        "pay out",
        "till",
        "disburse",
    ];
    (0..4)
        .map(|_| drawn_text(tc, 2))
        .chain(fixed.map(str::to_owned))
        .map(|text| (text, tc.draw(crate::ints(1_usize, 5))))
        .collect()
}

fn told_everywhere<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    roles: &[&str],
    questions: &[(String, usize)],
) -> Vec<(u16, String)> {
    roles
        .iter()
        .flat_map(|role| {
            questions
                .iter()
                .map(move |(text, limit)| search(runtime, role, text, *limit))
        })
        .collect()
}

fn hides_everything_hidden(tc: &hegel::TestCase) -> Result<(), Failure> {
    let world = drawn_world(tc);
    let derived = tc.draw(crate::ints(0_usize, 2));
    let questions = asked(tc);
    let mut answers = Vec::new();
    for _ in 0..2 {
        let secrets = drawn_secrets(tc, &world, derived);
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("cell.sqlite");
        fill(&stored, &world, &secrets)?;
        let runtime = opened(&stored, &[])?;
        let call = json!({
            "ids": {"ledger": "l0", "vault": "v0"}, "input": {"amount": secrets.amount},
            "idempotencyKey": "paid"
        });
        let path = format!("/v2/actions/{DISBURSE}");
        let (paid, answer) = told(&runtime, "auditor", ("POST", &path), &call);
        assert_eq!(paid, 200, "{answer}");
        let roles = ["operator", "visitor"];
        let before = told_everywhere(&runtime, &roles, &questions);
        settle(&runtime)?;
        let after = told_everywhere(&runtime, &roles, &questions);
        let own = answered(&runtime, "operator", SECRET_WORD, 100)?;
        assert_eq!(found(&own), BTreeSet::new(), "{secrets:?}");
        answers.push((before, after));
    }
    assert_eq!(answers.first(), answers.last());
    Ok(())
}

fn follows_access(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("cell.sqlite");
    let world = drawn_world(tc);
    let secrets = drawn_secrets(tc, &world, 1);
    fill(&stored, &world, &secrets)?;
    let runtime = opened(&stored, &[])?;
    settle(&runtime)?;
    let safe = json!({"kind": "object", "objectType": SAFE});
    let safes = (0..secrets.safes.len())
        .map(|at| (SAFE.to_owned(), format!("s{at}")))
        .collect::<BTreeSet<_>>();
    let mut granted = false;
    for change in tc.draw(gs::vecs(gs::booleans()).min_size(1).max_size(4)) {
        if change {
            granted = !granted;
            let readers: &[&str] = if granted {
                &["auditor", "operator"]
            } else {
                &["auditor"]
            };
            install(&runtime, &documents("Till", readers)?)?;
            settle(&runtime)?;
        }
        let answer = answered(&runtime, "operator", "safe", 100)?;
        assert_eq!(lists(&answer, &safe), granted);
        let expected = if granted {
            safes.clone()
        } else {
            BTreeSet::new()
        };
        assert_eq!(found(&answer), expected);
        let text = drawn_text(tc, 2);
        for role in ["operator", "auditor", "operator"] {
            agrees(&runtime, role, &text)?;
        }
    }
    Ok(())
}

fn survives_a_restore(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let [stored, restored] =
        ["cell.sqlite", "restored.sqlite"].map(|name| directory.path().join(name));
    let world = drawn_world(tc);
    fill(&stored, &world, &drawn_secrets(tc, &world, 1))?;
    let questions = asked(tc);
    let mut answers = Vec::new();
    for path in [&stored, &restored] {
        if path == &restored {
            drop(HostStore::restore_proven_prefix_sync(
                &stored,
                &restored,
                &directory.path().join("export"),
                None,
                StoreOptions::default(),
                None,
            )?);
        }
        let runtime = opened(path, &[])?;
        settle(&runtime)?;
        answers.push(told_everywhere(&runtime, &ROLES, &questions));
    }
    assert_eq!(answers.first(), answers.last());
    Ok(())
}

struct Exclusive(NativeEngine);

impl SqlEngine for Exclusive {
    fn read_isolation(&self) -> ReadIsolation {
        ReadIsolation::ExclusiveSynchronous
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.0.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.0.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.0.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.0.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.0.platform_table_globs()
    }
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.0.read_cache_revision()
    }
    fn admitted(&self) -> Result<(), CellError> {
        self.0.admitted()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.0.definition_writes(f)
    }
}

fn answers_alike_on_both_engines(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let [native, exclusive] =
        ["native.sqlite", "exclusive.sqlite"].map(|name| directory.path().join(name));
    let world = drawn_world(tc);
    fill(&native, &world, &drawn_secrets(tc, &world, 1))?;
    let _copied = std::fs::copy(&native, &exclusive)?;
    let questions = asked(tc);
    let served = opened(&native, &[])?;
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &[],
    };
    let engine = Exclusive(NativeEngine::open(&exclusive, StoreOptions::default())?);
    let hosted =
        CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
            .map_err(|refusal| format!("{refusal:?}"))?;
    assert_eq!(
        told_everywhere(&served, &ROLES, &questions),
        told_everywhere(&hosted, &ROLES, &questions)
    );
    settle(&served)?;
    settle(&hosted)?;
    assert_eq!(
        told_everywhere(&served, &ROLES, &questions),
        told_everywhere(&hosted, &ROLES, &questions)
    );
    Ok(())
}

fn spelled(tc: &hegel::TestCase, name: &str) -> String {
    match tc.draw(crate::ints(0_u8, 4)) {
        0 => name.to_uppercase(),
        1 => name.replace(' ', " - "),
        2 => format!("  {name}. "),
        3 => name
            .chars()
            .flat_map(|symbol| {
                let arabic = ('ا'..='ي').contains(&symbol);
                [Some(symbol), arabic.then_some('\u{064e}')]
            })
            .flatten()
            .collect(),
        _ => name.to_owned(),
    }
}

fn meanings(answer: &Value) -> Vec<Value> {
    parts(answer, "/interpretation")
        .map(|asked| part(asked, "/meanings").clone())
        .collect()
}

fn lists(answer: &Value, entry: &Value) -> bool {
    parts(answer, "/catalog").any(|listed| listed == entry)
}

fn every_name_means_the_same(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("cell.sqlite");
    let world = drawn_world(tc);
    fill(&stored, &world, &drawn_secrets(tc, &world, 0))?;
    let runtime = opened(&stored, &[])?;
    settle(&runtime)?;
    let ledgers = |open: bool| {
        (0..)
            .zip(&world.notes)
            .filter(|(_, (_, status))| *status || !open)
            .map(|(at, _): (usize, _)| (LEDGER.to_owned(), format!("l{at}")))
            .collect::<BTreeSet<_>>()
    };
    let named = json!([{"kind": "type", "objectType": LEDGER}]);
    for _ in 0..6 {
        let name = spelled(tc, tc.draw(gs::sampled_from(LEDGER_NAMES.to_vec())));
        let answer = answered(&runtime, "operator", &name, 100)?;
        assert_eq!(meanings(&answer), vec![named.clone()], "{name}");
        assert_eq!(found(&answer), ledgers(false), "{name}");
        let object = json!({"kind": "object", "objectType": LEDGER});
        assert!(lists(&answer, &object), "{name}");
        let status = tc.draw(gs::sampled_from(OPEN_NAMES.to_vec()));
        let answer = answered(&runtime, "operator", &format!("{name} {status}"), 100)?;
        assert_eq!(found(&answer), ledgers(true), "{name} {status}");
        assert!(!search(&runtime, "visitor", &name, 100).1.contains(LEDGER));
    }
    for name in ["Pay out", "صرف", "disburse"] {
        let answer = answered(&runtime, "operator", &spelled(tc, name), 100)?;
        let action = json!({"kind": "action", "actionId": DISBURSE});
        assert_eq!(part(&answer, "/catalog"), &json!([action]), "{name}");
        assert!(!search(&runtime, "visitor", name, 100).1.contains(DISBURSE));
    }
    let kept = answered(&runtime, "operator", "blue box vault", 100)?;
    assert_eq!(meanings(&kept), vec![json!([])]);
    install(&runtime, &documents("Drawer", &["auditor"])?)?;
    settle(&runtime)?;
    let replaced = answered(&runtime, "operator", "till", 100)?;
    assert_eq!(meanings(&replaced), vec![json!([])]);
    let current = answered(&runtime, "operator", "drawer", 100)?;
    assert_eq!(meanings(&current), vec![named]);
    assert_eq!(found(&current), ledgers(false));
    Ok(())
}

fn rested(store: &HostStore<NativeEngine>) -> Result<(), Failure> {
    for _ in 0..STEPS_TO_FINISH {
        if store.prove_next_records(DEFAULT_LOCAL_CLOCK_MS)? == ProofStep::Rested {
            return Ok(());
        }
    }
    Err("the search index did not finish".into())
}

fn names_no_unreadable_parent(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("cell.sqlite");
    let notes = drawn_texts(tc, 1, 4);
    let rows = notes.iter().enumerate().map(|(at, note)| {
        let fields = [("note", note.as_str().into())];
        put_row(CHEST, &format!("c{at}"), fields)
    });
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let batch = writes(demo_scope().key(), time, rows.collect());
    filled(&stored, &with_a_subtype()?, &batch)?;
    let chests = (0..notes.len())
        .map(|at| (CHEST.to_owned(), format!("c{at}")))
        .collect::<BTreeSet<_>>();
    let [parent, subtype] = [SAFE, CHEST].map(|name| json!({"kind": "object", "objectType": name}));
    let policies: [(bool, Reads); 2] = [
        (true, |_| true),
        (false, |request| {
            request.access.resource().object_type != SAFE
        }),
    ];
    for (reads_parent, reads) in policies {
        let store = kept(&stored)?;
        let settled = tc.draw(gs::booleans());
        if settled {
            rested(&store)?;
        }
        let host = dev_host(store, demo_scope(), ReadPolicy(reads))?;
        let asked = |name: &str| -> Result<Value, Failure> {
            let body = json!({"text": spelled(tc, name), "limit": 100}).to_string();
            let (scope, reader) = (demo_query(), Some("reader"));
            let answer = search_routes::search(&host, &scope, reader, &body, &Mapping, DEADLINE)
                .map_err(|refusal| format!("{refusal:?}"))?;
            Ok(serde_json::to_value(answer)?)
        };
        let answer = asked("safe")?;
        assert_eq!(answer.to_string().contains(SAFE), reads_parent, "{answer}");
        assert_eq!(lists(&answer, &parent), reads_parent);
        let expected = if reads_parent {
            chests.clone()
        } else {
            BTreeSet::new()
        };
        let hits = found(&answer);
        assert!(hits.is_subset(&expected) && (!settled || hits == expected));
        let answer = asked("chest")?;
        let hits = found(&answer);
        assert!(hits.is_subset(&chests) && (!settled || hits == chests));
        assert!(lists(&answer, &subtype));
    }
    Ok(())
}

fn a_withheld_goal_is_an_undeclared_goal(tc: &hegel::TestCase) -> Result<(), Failure> {
    let world = drawn_world(tc);
    let secrets = drawn_secrets(tc, &world, 0);
    let asks = |name: &str| (spelled(tc, name), tc.draw(crate::ints(1_usize, 5)));
    let questions = ["hoard", "tally", "sum", "count", "treasury"].map(asks);
    let mut answers = Vec::new();
    for withheld in [false, true] {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("cell.sqlite");
        fill_with(&stored, &with_goals(withheld)?, &world, &secrets)?;
        let runtime = opened(&stored, &[])?;
        settle(&runtime)?;
        for role in ["operator", "auditor"] {
            let answer = answered(&runtime, role, "tally", 1)?;
            let goal = json!({"kind": "goal", "goalId": OPEN_GOAL});
            assert_eq!(lists(&answer, &goal), cfg!(feature = "datafusion"));
        }
        answers.push(told_everywhere(&runtime, &ROLES, &questions));
    }
    assert_eq!(answers.first(), answers.last());
    assert!(!format!("{answers:?}").contains(WITHHELD_GOAL));
    Ok(())
}

fn refuses_without_a_partial_answer(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("cell.sqlite");
    let world = drawn_world(tc);
    fill(&stored, &world, &drawn_secrets(tc, &world, 1))?;
    let body = json!({"text": drawn_text(tc, 3)}).to_string();
    let store = kept(&stored)?;
    let fork = store.fork("branch", &store.verified_head()?)?;
    let forked = dev_host(fork, demo_scope(), ReadPolicy(|_| true))?;
    let reader = Some("operator@demo");
    let refused = search_routes::search(&forked, &demo_query(), reader, &body, &Mapping, DEADLINE);
    assert_eq!(
        refused.map_err(|refusal| (refusal.status, refusal.code)),
        Err((501, "search.unavailable".to_owned()))
    );
    drop(store);
    let runtime = opened(&stored, &[])?;
    if tc.draw(gs::booleans()) {
        settle(&runtime)?;
    }
    for (roles, status, code) in [
        (vec!["operator"], 403, "authz.denied"),
        (vec!["operator", "viewer"], 503, "search.deadline"),
    ] {
        let roles = roles.into_iter().map(str::to_owned).collect();
        let actor = LocalActor::new("operator@demo", roles);
        let refused = with_actor(Some(&actor), || {
            let (host, access) = (runtime.host(), &PolicyObjectAccess);
            search_routes::search(host, &demo_query(), reader, &body, access, Duration::ZERO)
        });
        assert_eq!(
            refused.map_err(|refusal| (refusal.status, refusal.code)),
            Err((status, code.to_owned()))
        );
    }
    Ok(())
}

fn hold(checked: Result<(), Failure>) {
    assert_eq!(checked.map_err(|error| error.to_string()), Ok(()));
}

#[hegel::test(crate::hegel_cases(16))]
fn search_equals_disclosed_brute_force(tc: hegel::TestCase) {
    hold(equals_brute_force(&tc));
}

#[hegel::test(crate::hegel_cases(12))]
fn hidden_data_is_inert(tc: hegel::TestCase) {
    hold(hides_everything_hidden(&tc));
}

#[hegel::test(crate::hegel_cases(8))]
fn access_change_applies_next_query(tc: hegel::TestCase) {
    hold(follows_access(&tc));
}

#[hegel::test(crate::hegel_cases(8))]
fn restored_store_searches_unchanged(tc: hegel::TestCase) {
    hold(survives_a_restore(&tc));
}

#[hegel::test(crate::hegel_cases(8))]
fn hosts_agree(tc: hegel::TestCase) {
    hold(answers_alike_on_both_engines(&tc));
}

#[hegel::test(crate::hegel_cases(8))]
fn an_unreadable_parent_type_is_not_named(tc: hegel::TestCase) {
    hold(names_no_unreadable_parent(&tc));
}

#[hegel::test(crate::hegel_cases(6))]
fn a_withheld_goal_is_inert(tc: hegel::TestCase) {
    hold(a_withheld_goal_is_an_undeclared_goal(&tc));
}

#[hegel::test(crate::hegel_cases(8))]
fn a_fork_and_a_late_search_are_refused(tc: hegel::TestCase) {
    hold(refuses_without_a_partial_answer(&tc));
}

#[hegel::test(crate::hegel_cases(12))]
fn lexicon_forms_resolve_alike(tc: hegel::TestCase) {
    hold(every_name_means_the_same(&tc));
}
