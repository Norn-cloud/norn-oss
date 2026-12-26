use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_cell::engine::{NativeEngine, ReadIsolation, SqlEngine, SqlValue};
use norn_cell::{CellError, HostStore, StoreOptions};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, VAULT, filled, opened};
use crate::cell_fixture::{demo_query, demo_scope, put_row, writes};

const LEDGER: &str = "treasury.Ledger";
const SAFE: &str = "treasury.Safe";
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

fn labels(alias: &str) -> Value {
    let entry = |target: Value, english: &str, arabic: &str| {
        json!({"target": target, "label": {"en": english, "ar": arabic}})
    };
    let mut ledger = entry(
        json!({"kind": "objectType", "objectType": LEDGER}),
        "Cash book",
        "دفتر النقد",
    );
    ledger["aliases"] = json!({"en": [alias, "Register"], "ar": ["سجل", "سجل الخزينة"]});
    ledger["plural"] = json!({
        "en": {"one": "Cash book", "other": "Cash books"},
        "ar": {"two": "دفترا النقد", "few": "دفاتر النقد", "other": "دفتر النقد"}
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

fn push(list: &mut Value, item: Value) -> Result<(), Failure> {
    list.as_array_mut().ok_or("not a list")?.push(item);
    Ok(())
}

fn documents(alias: &str, revealing: &[&str]) -> Result<Vec<Value>, Failure> {
    let mut documents: Value =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let mut safe = documents[1].clone();
    safe["artifactId"] = json!("treasury.Safe.entity");
    safe["name"] = json!("Safe");
    safe["payload"]["objectType"]["name"] = json!(SAFE);
    safe["payload"]["extensions"][EXTENSION]["object"]["name"] = json!(SAFE);
    let ledger = &mut documents[1]["payload"];
    let values = json!([{"value": "open"}, {"value": "shut"}]);
    push(
        &mut ledger["objectType"]["properties"],
        json!({"id": "status", "type": {"kind": "enum", "values": values}}),
    )?;
    ledger["extensions"][EXTENSION]["object"]["properties"]["status"] =
        json!({"type": {"kind": "enum", "values": ["open", "shut"]}});
    let vault = &mut documents[2]["payload"];
    let markings = json!(["treasury.balance"]);
    push(
        &mut vault["objectType"]["properties"],
        json!({"id": "memo", "type": {"kind": "text"}, "markings": markings}),
    )?;
    vault["extensions"][EXTENSION]["object"]["properties"]["memo"] =
        json!({"type": {"kind": "text", "maxBytes": 32}, "markings": markings});
    let rules = documents[4]["payload"]["rules"]
        .as_array_mut()
        .ok_or("no rules")?;
    let mut hidden = None;
    for rule in rules.iter_mut() {
        if rule["ruleId"] == "read_Ledger" {
            let mut read = rule.clone();
            read["ruleId"] = json!("read_Safe");
            read["resourceType"] = json!(SAFE);
            read["allOf"] = json!([{"role": {"anyOf": ["auditor"]}}]);
            hidden = Some(read);
        }
        if rule["ruleId"] == "reveal_auditor" {
            rule["allOf"][0]["role"]["anyOf"] = json!(revealing);
        }
    }
    rules.push(hidden.ok_or("no read rule")?);
    push(&mut documents, safe)?;
    push(&mut documents, labels(alias))?;
    Ok(serde_json::from_value(documents)?)
}

fn fill(stored: &Path, world: &World, secrets: &Secrets) -> Result<(), Failure> {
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
    filled(stored, &documents("Till", &["auditor"])?, &batch)?;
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
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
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
        if answered(runtime, "auditor", "a", 1)?["complete"] == true {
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
        for record in page["records"].as_array().into_iter().flatten() {
            let id = record["id"].as_str().ok_or("no id")?;
            let texts = record["values"]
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

fn ranked(answer: &Value) -> Vec<(u64, String, String)> {
    let named = |hit: &Value, field: &str| hit[field].as_str().unwrap_or_default().to_owned();
    answer["hits"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|hit| {
            let score = hit["score"].as_u64().unwrap_or_default();
            (score, named(hit, "type"), named(hit, "id"))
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
    assert_eq!(all["hasMore"], false);
    assert!(
        hits.is_sorted_by_key(|(score, object_type, id)| {
            (std::cmp::Reverse(*score), object_type.clone(), id.clone())
        }),
        "{hits:?}"
    );
    for hit in all["hits"].as_array().into_iter().flatten() {
        let Some(cited) = hit["snippet"]["text"].as_str() else {
            continue;
        };
        let named = |field: &str| hit[field].as_str().unwrap_or_default().to_owned();
        let texts = shown.get(&(named("type"), named("id")));
        assert!(
            texts.into_iter().flatten().any(|text| text == cited),
            "{role} {text:?} cites {cited:?}"
        );
    }
    for limit in 1..=3 {
        let page = answered(runtime, role, text, limit)?;
        let first = hits.iter().take(limit).cloned().collect::<Vec<_>>();
        assert_eq!(ranked(&page), first, "{role} {text:?} {limit}");
        assert_eq!(page["hasMore"], hits.len() > limit);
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
    agrees(&runtime, "auditor", SECRET_WORD)?;
    assert_ne!(
        found(&answered(&runtime, "auditor", SECRET_WORD, 100)?),
        BTreeSet::new()
    );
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
        let (paid, _) = told(&runtime, "auditor", ("POST", &path), &call);
        let roles = ["operator", "visitor"];
        let before = told_everywhere(&runtime, &roles, &questions);
        settle(&runtime)?;
        let after = told_everywhere(&runtime, &roles, &questions);
        let own = answered(&runtime, "operator", SECRET_WORD, 100)?;
        assert_eq!(found(&own), BTreeSet::new(), "{secrets:?}");
        answers.push((paid, before, after));
    }
    assert_eq!(answers.first(), answers.last());
    Ok(())
}

fn follows_access(tc: &hegel::TestCase) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("cell.sqlite");
    let world = drawn_world(tc);
    fill(&stored, &world, &drawn_secrets(tc, &world, 1))?;
    let runtime = opened(&stored, &[])?;
    settle(&runtime)?;
    let mut revealing = false;
    for change in tc.draw(gs::vecs(gs::booleans()).min_size(1).max_size(4)) {
        if change {
            revealing = !revealing;
            let revealed: &[&str] = if revealing {
                &["auditor", "operator"]
            } else {
                &["auditor"]
            };
            install(&runtime, &documents("Till", revealed)?)?;
            settle(&runtime)?;
        }
        let secret = answered(&runtime, "operator", SECRET_WORD, 100)?;
        assert_eq!(!found(&secret).is_empty(), revealing);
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
    answer["interpretation"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|part| part["meanings"].clone())
        .collect()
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
        let mut listed = answer["catalog"].as_array().into_iter().flatten();
        assert!(listed.any(|hit| *hit == object), "{name}");
        let status = tc.draw(gs::sampled_from(OPEN_NAMES.to_vec()));
        let answer = answered(&runtime, "operator", &format!("{name} {status}"), 100)?;
        assert_eq!(found(&answer), ledgers(true), "{name} {status}");
        assert!(!search(&runtime, "visitor", &name, 100).1.contains(LEDGER));
    }
    for name in ["Pay out", "صرف", "disburse"] {
        let answer = answered(&runtime, "operator", &spelled(tc, name), 100)?;
        let action = json!({"kind": "action", "actionId": DISBURSE});
        assert_eq!(answer["catalog"], json!([action]), "{name}");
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

#[hegel::test(crate::hegel_cases(12))]
fn lexicon_forms_resolve_alike(tc: hegel::TestCase) {
    hold(every_name_means_the_same(&tc));
}
