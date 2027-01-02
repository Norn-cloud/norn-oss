#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hegel::generators as gs;
use norn_api::live::{CHANGES_PROTOCOL, LiveReads, LiveSession, Outgoing};
use norn_api::policy::LocalActor;
use norn_api::route_table::{ROUTE_TABLE, template_matches};
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_cell::engine::NativeEngine;
use norn_cell::{CommitBatch, HostStore, StoreOptions};
use norn_ir::ArtifactEnvelope;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::cell_fixture::{demo_query, demo_scope, put_row, writes};
use crate::query_support::governed::commit_owned;

pub(crate) const VAULT: &str = "treasury.Vault";
pub(crate) const EXTENSION: &str = "norn.v2/1.0.0";
const ROLES: [&str; 3] = ["operator", "auditor", "visitor"];
const MARKINGS: [&str; 2] = ["treasury.balance", "treasury.audit"];
const OWNERS: [(&str, &[&str]); 5] = [
    (VAULT, &["treasury.Held", "treasury.Other"]),
    ("treasury.Held", &["treasury.Base"]),
    ("treasury.Base", &["treasury.Root"]),
    ("treasury.Root", &[]),
    ("treasury.Other", &[]),
];

pub(crate) type Failure = Box<dyn std::error::Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Form {
    Both,
    ObjectType,
    Extension,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Statement {
    form: Form,
    owner: usize,
    whole: bool,
    marking: usize,
}

type Statements = BTreeSet<Statement>;

fn stated(
    statements: &Statements,
    owner: usize,
    whole: bool,
    form: Form,
) -> BTreeSet<&'static str> {
    statements
        .iter()
        .filter(|statement| statement.owner == owner && statement.whole == whole)
        .filter(|statement| [Form::Both, form].contains(&statement.form))
        .map(|statement| MARKINGS[statement.marking])
        .collect()
}

fn on_the_type(statements: &Statements) -> Statements {
    statements
        .iter()
        .map(|statement| Statement {
            form: Form::Both,
            owner: 0,
            ..*statement
        })
        .collect()
}

fn mark(place: &mut Value, markings: &BTreeSet<&str>) {
    if markings.is_empty() {
        if let Some(fields) = place.as_object_mut() {
            fields.remove("markings");
        }
    } else {
        place["markings"] = json!(markings);
    }
}

const FIELD_MARKINGS: [(&str, &str, &str); 3] = [
    ("treasury.first", "untrusted", "low"),
    ("treasury.second", "untrusted", "high"),
    ("treasury.third", "treasury", "critical"),
];

pub(crate) fn held_markings(chosen: usize) -> Vec<&'static str> {
    FIELD_MARKINGS
        .iter()
        .enumerate()
        .filter(|(index, _)| chosen & (1_usize << index) != 0)
        .map(|(_, (id, _, _))| *id)
        .collect()
}

pub(crate) fn declared_markings() -> [Value; 3] {
    FIELD_MARKINGS.map(|(id, category, severity)| {
        json!({
            "id": id, "label": id, "severity": severity, "category": category,
            "mask": {"kind": "null"}
        })
    })
}

pub(crate) fn view(id: &str, columns: &[&str]) -> Value {
    let select: Vec<Value> = columns
        .iter()
        .map(|column| {
            let ty = if *column == "label" {
                json!({"kind": "text", "maxBytes": 32})
            } else {
                json!({"kind": "int", "lo": 0, "hi": 1000})
            };
            json!({"name": column, "ty": ty, "value": {"kind": "field", "path": {"property": column}}})
        })
        .collect();
    json!({
        "viewId": id, "from": VAULT, "access": "treasury.policy", "filter": null,
        "groupBy": [], "select": select,
        "orderBy": [{"column": "label", "direction": "asc"}], "defaultLimit": 10, "maxLimit": 100
    })
}

fn documents(
    statements: &Statements,
    disclosed: bool,
    direct: bool,
) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let mut second = documents[0]["payload"]["markings"][0].clone();
    second["id"] = json!(MARKINGS[1]);
    documents[0]["payload"]["markings"]
        .as_array_mut()
        .ok_or("no markings")?
        .push(second);
    let rules = documents[4]["payload"]["rules"]
        .as_array_mut()
        .ok_or("no rules")?;
    let mut keeper = rules.last().cloned().ok_or("no reveal rule")?;
    keeper["ruleId"] = json!("reveal_keeper");
    keeper["allOf"] = json!([
        {"role": {"anyOf": ["keeper"]}}, {"marking": {"anyOf": [MARKINGS[1]]}}
    ]);
    rules.push(keeper);
    let stub = documents.last().cloned().ok_or("no interface")?;
    for (owner, (name, parents)) in OWNERS.iter().enumerate() {
        let place = |form| [true, false].map(|whole| stated(statements, owner, whole, form));
        let [whole, field] = place(Form::ObjectType);
        if *name == VAULT {
            let vault = &mut documents[2]["payload"];
            let object = &mut vault["objectType"];
            mark(object, &whole);
            mark(&mut object["properties"][1], &field);
            object["identity"] = json!([{"name": "named", "properties": ["label"]}]);
            let extension = &mut vault["extensions"][EXTENSION];
            extension["views"] = json!([
                view("treasury.all", &["label", "balance"]),
                view("treasury.labels", &["label"]),
            ]);
            let object = &mut extension["object"];
            let [whole, field] = place(Form::Extension);
            mark(object, &whole);
            mark(&mut object["properties"]["balance"], &field);
            for form in ["/objectType", "/extensions/norn.v2~11.0.0/object"] {
                vault
                    .pointer_mut(form)
                    .and_then(|form| form["implements"].as_array_mut())
                    .ok_or("no interfaces")?
                    .extend(parents.iter().map(|parent| json!(parent)));
            }
            continue;
        }
        let mut entity = stub.clone();
        entity["artifactId"] = json!(format!("{name}.entity"));
        entity["namespace"] = json!("treasury");
        entity["name"] = json!(name.trim_start_matches("treasury."));
        let mut balance = json!({"id": "balance", "type": {"kind": "integer"}});
        mark(&mut balance, &field);
        let mut interface = json!({"name": name, "properties": [balance]});
        mark(&mut interface, &whole);
        if !parents.is_empty() {
            interface["extends"] = json!(parents);
        }
        entity["payload"]["interface"] = interface;
        documents.push(entity);
    }
    let action = &mut documents[3]["payload"]["extensions"][EXTENSION]["action"];
    if direct {
        action["writes"][0]["rule"]["program"]["body"] = json!({
            "lets": [{
                "id": 0, "ty": {"kind": "int", "lo": 1, "hi": 1000},
                "op": {"kind": "param", "param": 0}
            }],
            "result": 0
        });
    }
    let named: BTreeSet<&str> = statements
        .iter()
        .map(|statement| MARKINGS[statement.marking])
        .collect();
    if disclosed || named.is_empty() {
        action
            .as_object_mut()
            .ok_or("no action")?
            .remove("confidentialOutcome");
    } else {
        action["confidentialOutcome"] = json!(named);
    }
    Ok(documents)
}

fn admitted(documents: &[Value]) -> Result<bool, Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    Ok(norn_api::kernel_set::admit_kernel_set(&artifacts).is_ok())
}

pub(crate) fn escaped(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || b"-_.~:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            for digit in [byte >> 4, byte & 15] {
                out.extend(char::from_digit(u32::from(digit), 16));
            }
        }
        out
    })
}

pub(crate) type Question = (&'static str, String, String, Value);

pub(crate) fn filter(property: &str, op: &str, value: Option<&str>) -> String {
    let mut clause = json!({"property": property, "op": op});
    if let Some(value) = value {
        clause["value"] = json!(value);
    }
    let filter = json!({"all": [clause]}).to_string();
    format!("&filter={}", escaped(&filter))
}

pub(crate) fn drop_the_asked_filter(page: &mut Value) {
    if let Some(query) = page.pointer_mut("/query").and_then(Value::as_object_mut) {
        query.remove("filter");
    }
}

fn questions(secret: i64) -> Vec<Question> {
    let secret = secret.to_string();
    let list = "/v1/objects/treasury.Vault";
    let mut asked = vec![
        ("GET", list.to_owned(), String::new(), Value::Null),
        ("GET", list.to_owned(), "&limit=1".to_owned(), Value::Null),
        ("GET", format!("{list}/v1"), String::new(), Value::Null),
        (
            "GET",
            format!("{list}/v1/lineage"),
            String::new(),
            Value::Null,
        ),
        ("GET", "/v1/activity".to_owned(), String::new(), Value::Null),
        (
            "GET",
            "/v1/activity".to_owned(),
            format!("&objectType={VAULT}&id=v1"),
            Value::Null,
        ),
        (
            "GET",
            "/v1/views/treasury.all".to_owned(),
            String::new(),
            Value::Null,
        ),
        (
            "GET",
            "/v1/views/treasury.labels".to_owned(),
            String::new(),
            Value::Null,
        ),
    ];
    for order in ["asc", "desc"] {
        asked.push((
            "GET",
            list.to_owned(),
            format!("&sort=balance:{order}"),
            Value::Null,
        ));
    }
    for (property, op, value) in [
        ("label", "contains", Some("a")),
        ("balance", "eq", Some(secret.as_str())),
        ("balance", "gte", Some(secret.as_str())),
        ("balance", "present", None),
        ("balance", "empty", None),
    ] {
        asked.push((
            "GET",
            list.to_owned(),
            filter(property, op, value),
            Value::Null,
        ));
    }
    asked
}

fn calls(amount: i64, confidential: bool) -> Vec<Question> {
    let action = "/v2/actions/treasury.disburse";
    let call = |amount: i64, key: &str| {
        json!({
            "ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount},
            "idempotencyKey": key
        })
    };
    let save = |amount: i64, key: &str| {
        let mut body = call(amount, key);
        if confidential {
            body["outcome"] = json!("closed");
        }
        body
    };
    let reveal = json!({"property": "balance", "purpose": "audit", "idempotencyKey": "seen"});
    let steps = ["/capability", "/definitions", "/snapshot", "/preflight"]
        .into_iter()
        .map(|step| (format!("{action}{step}"), call(amount, "paid")));
    let runs = [
        (action.to_owned(), save(amount, "paid")),
        (action.to_owned(), save(amount, "paid")),
        (action.to_owned(), save(1000, "over")),
        (format!("{action}/snapshot"), call(amount, "paid")),
        ("/v1/objects/treasury.Vault/v1/reveal".to_owned(), reveal),
    ];
    steps
        .chain(runs)
        .map(|(path, body)| ("POST", path, String::new(), body))
        .collect()
}

pub(crate) fn settled(value: Value) -> Value {
    match value {
        Value::String(text) => {
            let opaque = |part: &str, length: usize| {
                part.len() >= length && part.bytes().any(|byte| byte.is_ascii_digit())
            };
            if opaque(&text, 40) && !text.contains(' ') {
                return json!("#");
            }
            let parts: Vec<&str> = text
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .map(|part| if opaque(part, 16) { "#" } else { part })
                .collect();
            json!(parts.join(" "))
        }
        Value::Array(items) => items.into_iter().map(settled).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (name, settled(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        plain @ (Value::Null | Value::Bool(_) | Value::Number(_)) => plain,
    }
}

pub(crate) fn holds(value: &Value, wanted: i64) -> bool {
    match value {
        Value::Number(number) => number.as_i64() == Some(wanted),
        Value::String(text) => text.split(' ').any(|part| part == wanted.to_string()),
        Value::Array(items) => items.iter().any(|item| holds(item, wanted)),
        Value::Object(fields) => fields.values().any(|field| holds(field, wanted)),
        Value::Null | Value::Bool(_) => false,
    }
}

const DEFINING: [&str; 3] = ["/definitions ", "/v1/defs", "/v1/labels"];
const FIXED: &str = "/v1/openapi.json";
const OUTSIDE_THIS_RUNTIME: [&str; 4] = [
    "/v1/subscribe",
    "/v2/agents/",
    "/v2/analytics/",
    "/v2/search/",
];

fn route_bodies(known: &Value, confidential: bool) -> BTreeMap<&'static str, Value> {
    let goal = json!({
        "population": "label", "period": "balance", "count": "balance", "through": 1000,
        "horizon": 1, "historyBlocks": 1, "maxMae": 1000, "minCoverageBps": 1,
        "capacityPerUnit": 1, "unitCost": 1, "changeCost": 1, "maxCost": 1000,
        "current": [1], "committed": [null], "alternatives": [[1]]
    });
    let plan = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {
            "name": "norn_plan_capacity",
            "arguments": {"viewId": "treasury.all", "goal": goal}
        }
    });
    let ids = json!({"ledger": "l1", "vault": "v1"});
    let mut aimed = goal.clone();
    aimed["target"] = json!({"actionId": "treasury.disburse", "ids": ids, "input": "amount"});
    let mut selection = json!({
        "viewId": "treasury.all", "certificateId": "none", "goal": aimed, "index": 0,
        "call": {"ids": ids, "input": {"amount": 1}, "idempotencyKey": "capacity"}
    });
    if confidential {
        selection["call"]["outcome"] = json!("closed");
    }
    let evidence = json!({
        "definitionsVersion": 1, "evidence": {"objectType": VAULT, "key": "v1", "version": 1}
    });
    let mut accepted = evidence.clone();
    accepted["acceptance"] = json!("none");
    let mut bodies = BTreeMap::from([
        (
            "/v1/views/{viewId}/lookup",
            json!({"key": {"label": "main"}}),
        ),
        ("/v1/views/{viewId}/decision", goal),
        ("/v1/mcp", plan),
        ("/v2/actions/{actionId}/apply-capacity", selection),
        ("/v2/actions/{actionId}/open-review", evidence.clone()),
        ("/v2/actions/{actionId}/review", evidence),
        ("/v2/actions/{actionId}/accept-review", accepted),
        (
            "/v1/cell:provision",
            json!({"baseSha256": "0".repeat(64), "artifacts": [known]}),
        ),
        (
            "/v1/cell/definitions:plan",
            json!({"artifacts": [known], "expectedVersion": 1}),
        ),
        (
            "/v1/cell/definitions:apply",
            json!({"artifacts": [known], "expectedVersion": 1}),
        ),
        (
            "/v1/views/reveal",
            json!({
                "views": [{"viewId": "treasury.all"}], "purpose": "audit",
                "idempotencyKey": "report"
            }),
        ),
        (
            "/v1/objects/{type}/{id}:reveal",
            json!({"property": "balance", "purpose": "audit", "idempotencyKey": "again"}),
        ),
    ]);
    bodies.extend(companion_route_bodies());
    bodies
}

fn companion_route_bodies() -> [(&'static str, Value); 4] {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    let sample_key = p256::ecdsa::SigningKey::from_bytes(&[7_u8; 32].into())
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    let sample_p256_b64 =
        URL_SAFE_NO_PAD.encode(sample_key.verifying_key().to_sec1_point(false).as_bytes());
    let sample_auth_b64 = URL_SAFE_NO_PAD.encode([1_u8; 16]);
    [
        (
            "/v1/companion/passkeys",
            json!({
                "credential_id": "cred-carried",
                "challenge_id": "missing-registration",
                "algorithm": "es256",
                "public_key_b64": sample_p256_b64,
                "client_data_json_b64": "e30",
                "authenticator_data_b64": "e30",
                "proof_signature_b64": "e30"
            }),
        ),
        (
            "/v1/companion/step-up/challenges",
            json!({
                "proposal_digest": "0".repeat(64),
                "action_id": "treasury.disburse",
                "rp_id": "cell.example.test",
                "expected_origin": "https://cell.example.test"
            }),
        ),
        (
            "/v1/companion/step-up/verify",
            json!({
                "challenge_id": "missing-challenge",
                "credential_id": "missing-credential",
                "client_data_json_b64": "e30",
                "authenticator_data_b64": "e30",
                "signature_b64": "e30",
                "proposal_digest": "0".repeat(64),
                "action_id": "treasury.disburse"
            }),
        ),
        (
            "/v1/companion/push/subscriptions",
            json!({
                "device_id": "device-carried",
                "endpoint": "https://push.example.test/v1/sub/opaque",
                "keys": {
                    "p256dh": sample_p256_b64,
                    "auth": sample_auth_b64
                }
            }),
        ),
    ]
}

fn on_every_route(asked: &[Question], known: &Value, confidential: bool) -> Vec<Question> {
    let bodies = route_bodies(known, confidential);
    ROUTE_TABLE
        .iter()
        .filter(|route| {
            !asked.iter().any(|(method, path, ..)| {
                *method == route.method && template_matches(route.template, path)
            })
        })
        .map(|route| {
            let path = [
                ("{type}", VAULT),
                ("{viewId}", "treasury.all"),
                ("{goalId}", "treasury.balance_goal"),
                ("{actionId}", "treasury.disburse"),
                ("{credentialId}", "cred-carried"),
                ("{deviceId}", "device-carried"),
                ("{id}", "v1"),
            ]
            .into_iter()
            .fold(route.template.to_owned(), |path, (name, value)| {
                path.replace(name, value)
            });
            let body = if route.method == "GET" {
                Value::Null
            } else {
                bodies
                    .get(route.template)
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            };
            (route.method, path, String::new(), body)
        })
        .collect()
}

fn unanswered(answers: &Answers, asked: &[Question]) -> Vec<String> {
    asked
        .iter()
        .map(|(method, path, ..)| format!("{method} {path}"))
        .filter(|route| {
            let question = format!("auditor {route} ");
            answers.iter().any(|((known, _), (status, told))| {
                known.starts_with(&question)
                    && ([400, 501].contains(status) || told["code"] == json!("route not found"))
            })
        })
        .collect()
}

pub(crate) type Answers = BTreeMap<(String, usize), (u16, Value)>;

pub(crate) fn opened(
    stored: &Path,
    documents: &[Value],
) -> Result<CellRuntime<NativeEngine>, Failure> {
    opened_with(stored, documents, StoreOptions::default())
}

pub(crate) fn opened_with(
    stored: &Path,
    documents: &[Value],
    options: StoreOptions,
) -> Result<CellRuntime<NativeEngine>, Failure> {
    let app_artifacts: Vec<Box<RawValue>> = serde_json::from_value(json!(documents))?;
    CellRuntime::open_engine(
        NativeEngine::open_unsynced(stored, options)?,
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &app_artifacts,
        },
        None,
    )
    .map_err(|error| format!("{error:?}").into())
}

pub(crate) fn template_db(
    setup: impl FnOnce(&Path) -> Result<CellRuntime<NativeEngine>, Failure>,
) -> Result<Vec<u8>, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("template.sqlite");
    let runtime = setup(&stored)?;
    let _ = runtime
        .checkpoint_wal_truncate()
        .map_err(|error| error.explanation)?;
    drop(runtime);
    Ok(std::fs::read(&stored)?)
}

pub(crate) fn filled(
    stored: &Path,
    documents: &[Value],
    batch: &CommitBatch,
) -> Result<(), Failure> {
    drop(opened(stored, documents)?);
    drop(commit_owned(kept(stored)?, batch)?);
    Ok(())
}

pub(crate) fn kept(stored: &Path) -> Result<HostStore<NativeEngine>, Failure> {
    let store = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
    let active = HostStore::read_active_definitions(&store)?.ok_or("no definitions")?;
    let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set)?;
    let model = norn_api::kernel_set::serving_model_installed(&retained, &active.model_hash)?;
    Ok(HostStore::from_engine(store, model)?)
}

fn answers(documents: &[Value], secret: i64, amount: i64, paid: i64) -> Result<Answers, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    let rows = vec![
        put_row("treasury.Ledger", "l1", [("note", "ops".into())]),
        put_row(
            VAULT,
            "v1",
            [("label", "main".into()), ("balance", secret.into())],
        ),
        put_row(
            VAULT,
            "v2",
            [("label", "spare".into()), ("balance", 5_i64.into())],
        ),
    ];
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(&stored, documents, &writes(demo_scope().key(), time, rows))?;
    let mut answers = Answers::new();
    let confidential = documents[3]["payload"]["extensions"][EXTENSION]["action"]
        .get("confidentialOutcome")
        .is_some();
    let steps = [
        questions(secret),
        calls(amount, confidential),
        questions(secret),
    ];
    let others = on_every_route(&steps.concat(), &documents[0], confidential);
    let steps = [steps.concat(), others.clone(), questions(paid)];
    ask(
        &opened(&stored, &[])?,
        "here",
        &steps.concat(),
        &mut answers,
    )?;
    let missing: BTreeSet<_> = unanswered(&answers, &others)
        .into_iter()
        .filter(|route| {
            !OUTSIDE_THIS_RUNTIME
                .iter()
                .any(|place| route.contains(&format!(" {place}")))
        })
        .collect();
    assert_eq!(missing, BTreeSet::new(), "a route has no answer");
    let restored = directory.path().join("restored.sqlite");
    drop(HostStore::restore_proven_prefix_sync(
        &stored,
        &restored,
        &directory.path().join("export"),
        None,
        StoreOptions::default(),
        None,
    )?);
    ask(
        &opened(&restored, &[])?,
        "restored",
        &questions(paid),
        &mut answers,
    )?;
    Ok(answers)
}

struct Followed {
    role: &'static str,
    session: LiveSession,
}

fn followed(
    runtime: &CellRuntime<NativeEngine>,
    (reads, place): (&LiveReads, &str),
    questions: &[Question],
    answers: &mut Answers,
) -> Result<Vec<Followed>, Failure> {
    ROLES
        .into_iter()
        .map(|role| {
            let mut session =
                LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor(role)), runtime)
                    .map_err(|refusal| refusal.message)?;
            for (step, (_, path, query, _)) in questions.iter().enumerate() {
                let path = format!("{path}?orgId=org_demo&environmentId=dev{query}");
                let message = json!({"type": "subscribe", "id": format!("s{step}"), "path": path});
                let heard = session.receive(reads, runtime, &message.to_string());
                answers.insert(
                    (format!("{role} unmarked {path} {place}"), step),
                    (200, unmarked(&heard)),
                );
                answers.insert(
                    (format!("{role} live {path} {place}"), step),
                    (200, received(heard)),
                );
                if query.contains("balance") {
                    let message = json!({
                        "type": "subscribe", "id": format!("f{step}"), "path": path,
                        "fields": ["label"]
                    });
                    let heard = session.receive(reads, runtime, &message.to_string());
                    answers.insert(
                        (format!("{role} unmarked labels {path} {place}"), step),
                        (200, unmarked(&heard)),
                    );
                }
            }
            Ok(Followed { role, session })
        })
        .collect()
}

pub(crate) fn received(heard: Vec<Outgoing>) -> Value {
    heard
        .into_iter()
        .map(|message| match message {
            Outgoing::Message(text) => {
                serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.into()))
            }
            other @ (Outgoing::Renew { .. } | Outgoing::Close { .. }) => {
                json!(format!("{other:?}"))
            }
        })
        .map(settled)
        .collect()
}

const RECORD: &str = r#""version":"#;
const CHANGE: &str = r#""ops":[{"#;
const SNAPSHOT: &str = r#""type":"snapshot""#;
const ON_THE_DEVICE: &str = r#""keep":"device""#;

fn unmarked(heard: &[Outgoing]) -> Value {
    let unmarked = |sent: &&Outgoing| matches!(sent, Outgoing::Message(text) if text.is_unmarked());
    for sent in heard.iter().filter(|sent| !unmarked(sent)) {
        if let Outgoing::Message(text) = sent {
            let stays = text.contains(SNAPSHOT) && text.contains(ON_THE_DEVICE);
            assert!(!stays, "{text}");
        }
    }
    received(heard.iter().filter(unmarked).cloned().collect())
}

fn unmarked_records<'a>(answers: &'a Answers, parts: &[&str]) -> Vec<&'a str> {
    answers
        .iter()
        .filter(|((question, _), (_, told))| {
            let told = told.to_string();
            question.contains(" unmarked ") && parts.iter().any(|part| told.contains(part))
        })
        .map(|((question, _), _)| question.as_str())
        .collect()
}

fn actor(role: &str) -> LocalActor {
    LocalActor::new(format!("{role}@demo"), vec![role.to_owned()])
}

fn ask(
    runtime: &CellRuntime<NativeEngine>,
    place: &str,
    questions: &[Question],
    answers: &mut Answers,
) -> Result<(), Failure> {
    let reads = LiveReads::default();
    let opened: Vec<Question> = questions
        .iter()
        .take_while(|(method, ..)| *method == "GET")
        .cloned()
        .collect();
    let mut screens = followed(runtime, (&reads, place), &opened, answers)?;
    for (step, (method, path, query, body)) in questions.iter().enumerate() {
        for role in ROLES {
            let body = if body.is_null() {
                String::new()
            } else {
                let mut body = body.clone();
                if let Some(key) = body["idempotencyKey"].as_str() {
                    body["idempotencyKey"] = json!(format!("{role}-{key}"));
                }
                body.to_string()
            };
            let request = HttpRequest {
                method: (*method).to_owned(),
                path: path.clone(),
                query: format!("orgId=org_demo&environmentId=dev{query}"),
                headers: BTreeMap::new(),
                body,
            };
            let answer = runtime.dispatch(&request, Some(&actor(role)));
            let told = serde_json::from_str(&answer.body).unwrap_or(Value::String(answer.body));
            answers.insert(
                (format!("{role} {method} {path}{query} {place}"), step),
                (answer.status, settled(told)),
            );
        }
        if *method == "GET" {
            continue;
        }
        reads.committed(runtime, None);
        for Followed { role, session } in &mut screens {
            let heard = session.refresh(&reads, runtime);
            answers.insert(
                (format!("{role} unmarked after {path} {place}"), step),
                (200, unmarked(&heard)),
            );
            answers.insert(
                (format!("{role} live after {path} {place}"), step),
                (200, received(heard)),
            );
        }
    }
    for role in ROLES {
        let found = runtime.get_object(&demo_query(), Some(&actor(role)), VAULT, "v1");
        let (status, told) = match found {
            Ok(object) => (200, serde_json::to_value(object)?),
            Err(refusal) => (refusal.status, json!(refusal.code)),
        };
        answers.insert(
            (format!("{role} terminal {VAULT}/v1 {place}"), 0),
            (status, settled(told)),
        );
    }
    Ok(())
}

fn content(question: &str, answer: &Value) -> Value {
    let mut content = answer.clone();
    if question.contains(" live ") || question.contains(" unmarked ") {
        for message in content.as_array_mut().into_iter().flatten() {
            if let Some(fields) = message.as_object_mut() {
                fields.remove("status");
            }
            if let Some(body) = message.get_mut("body") {
                drop_the_asked_filter(body);
            }
        }
    }
    drop_the_asked_filter(&mut content);
    content
}

fn told(answers: &Answers, role: &str, wanted: i64) -> Vec<String> {
    answers
        .iter()
        .filter(|((question, _), (_, answer))| {
            question.starts_with(role)
                && !question.contains(FIXED)
                && holds(&content(question, answer), wanted)
        })
        .map(|((question, step), _)| format!("{step} {question}"))
        .collect()
}

fn check(statements: &Statements, direct: bool, secret: i64, amount: i64) -> Result<(), Failure> {
    let plain = on_the_type(statements);
    for disclosed in [false, true] {
        assert_eq!(
            admitted(&documents(statements, disclosed, direct)?)?,
            admitted(&documents(&plain, disclosed, direct)?)?,
            "the publish check differs, disclosed: {disclosed}"
        );
    }
    assert!(admitted(&documents(&Statements::new(), true, direct)?)?);
    assert!(!admitted(&documents(statements, true, direct)?)?);
    let paid = if direct {
        amount
    } else {
        secret.saturating_sub(amount.saturating_mul(2))
    };
    let carried = answers(&documents(statements, false, direct)?, secret, amount, paid)?;
    let own = answers(&documents(&plain, false, direct)?, secret, amount, paid)?;
    let mut wrong: Vec<String> = own
        .iter()
        .filter(|((question, _), _)| {
            question.contains(" live after ")
                || !DEFINING.iter().any(|path| question.contains(path))
        })
        .filter_map(|(question, answer)| {
            let given = carried.get(question);
            (given != Some(answer))
                .then(|| format!("{question:?} answers {given:?} and not {answer:?}"))
        })
        .collect();
    assert_eq!(carried.len(), own.len());
    for role in ["operator", "visitor"] {
        let balances = (0..=2).map(|times| secret.saturating_sub(amount.saturating_mul(times)));
        let written = ["GET", "live", "terminal"].map(|way| (format!("{role} {way}"), amount));
        let asked = balances
            .filter(|value| !direct || *value == secret)
            .map(|value| (role.to_owned(), value))
            .chain(written.into_iter().filter(|_| direct));
        for (question, value) in asked {
            let told = told(&carried, &question, value);
            wrong.extend(
                told.iter()
                    .map(|question| format!("{question} tells {value}")),
            );
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let cleared = statements
        .iter()
        .all(|statement| statement.marking == 0 && !statement.whole);
    if cleared {
        let revealed = "auditor POST /v1/objects/treasury.Vault/v1/reveal here";
        assert_ne!(told(&carried, revealed, paid), Vec::<String>::new());
    }
    let open = answers(
        &documents(&Statements::new(), false, direct)?,
        secret,
        amount,
        paid,
    )?;
    assert_ne!(told(&open, "operator", secret), Vec::<String>::new());
    for answers in [&carried, &own] {
        assert_eq!(
            unmarked_records(answers, &[RECORD, CHANGE]),
            Vec::<&str>::new()
        );
        let on_the_balance = statements.iter().any(|statement| !statement.whole);
        for (question, (_, told)) in answers {
            let compared = question.0.contains(" unmarked labels ");
            assert!(
                !on_the_balance || !compared || *told == json!([]),
                "{question:?} {told}"
            );
        }
    }
    for (way, part) in [
        ("/v1/objects/", RECORD),
        ("labels", RECORD),
        ("after", CHANGE),
    ] {
        let way = format!("operator unmarked {way}");
        let sent = unmarked_records(&open, &[part]);
        assert!(
            sent.iter().any(|question| question.starts_with(&way)),
            "{way}"
        );
    }
    for (way, value) in [
        ("operator live /v1", secret),
        ("operator live after", paid),
        ("operator GET", paid),
        ("operator POST /v1/views/treasury.all/lookup", paid),
        ("operator terminal", paid),
    ] {
        assert_ne!(told(&open, way, value), Vec::<String>::new(), "{way}");
    }
    for op in ["eq", "gte"] {
        let asked = filter("balance", op, Some(&paid.to_string()));
        for place in ["here", "restored"] {
            let way = format!("operator GET /v1/objects/{VAULT}{asked} {place}");
            assert_ne!(told(&open, &way, paid), Vec::<String>::new(), "{way}");
        }
    }
    for (question, (status, told)) in carried.iter().chain(&own).chain(&open) {
        let refused = question.0.contains(" GET ")
            && question.0.contains("&filter=")
            && told["code"] == json!("query invalid");
        assert!(!refused, "{question:?} {status} {told}");
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_marking_answers_the_same_wherever_it_is_stated(tc: hegel::TestCase) {
    let drawn = hegel::tuples!(
        gs::sampled_from(vec![Form::Both, Form::ObjectType, Form::Extension]),
        crate::ints(0_usize, OWNERS.len().saturating_sub(1)),
        crate::ints(0_u8, 3),
        crate::ints(0_usize, MARKINGS.len().saturating_sub(1))
    );
    let statements: Statements = tc
        .draw(gs::vecs(drawn).min_size(1).max_size(4))
        .into_iter()
        .map(|(form, owner, whole, marking)| Statement {
            form: if owner == 0 { form } else { Form::Both },
            owner,
            whole: whole == 3,
            marking,
        })
        .collect();
    let secret = tc.draw(crate::ints(700_i64, 999));
    let amount = tc.draw(crate::ints(101_i64, 160));
    let direct = tc.draw(gs::booleans());
    assert_eq!(
        check(&statements, direct, secret, amount).map_err(|error| error.to_string()),
        Ok(())
    );
}
