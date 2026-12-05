//! JSON CLI harness driving `SqliteCell`, `norn_checker::metric::compute::admit`,
//! `CellStore::evaluate_question`, `CellStore::evaluate_question_known_at`, and
//! `StoreReader::verify_ledger` for differential metric and typed-question benchmarks.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read as _, Write as _};
use std::process::ExitCode;

use norn_cell::compute::{QueryContext, QueryResult, Watermark};
use norn_cell::{CellStore, KnowledgeCutoff, MAIN_WORLD, Model, ObjectRecord, SqliteCell};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::admit;
use norn_ir::{
    ArtifactEnvelope, Decimal, EntityIrVersion, EntityRootV2, MetricDefinition, ObjectTypeDef,
    QuestionIR, RuntimeValue,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
    LinkMutation, LinkWrite, LogicalTime,
};
use serde_json::{Value, json};

type GovernedCell = SqliteCell<RuntimeValue, JsonObject, JsonObject>;

fn main() -> ExitCode {
    match run() {
        Ok(output) => {
            let mut stdout = io::stdout().lock();
            if writeln!(stdout, "{output}").is_err() {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            let mut stderr = io::stderr().lock();
            let _written = writeln!(stderr, "question_oracle_cli: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<String, String> {
    let mut raw = String::new();
    io::stdin()
        .read_to_string(&mut raw)
        .map_err(|err| format!("failed to read stdin: {err}"))?;
    let req: Value =
        serde_json::from_str(&raw).map_err(|err| format!("invalid JSON request: {err}"))?;

    let scope = req_str(&req, "scope")?;
    let object_types: Vec<ObjectTypeDef> = parse_field(&req, "objectTypes")?;
    let metrics: Vec<MetricDefinition> = parse_field(&req, "metrics")?;
    let artifacts = build_entity_artifacts(&object_types, scope)?;
    let catalog = ScopedView::uniform(&artifacts, &BTreeSet::new()).into_catalog();
    let model = Model::from_definitions(&object_types, &[]).map_err(|err| err.to_string())?;
    let store = CellStore::open_in_memory(model).map_err(|err| err.to_string())?;
    let mut cell = GovernedCell::new(store, scope.to_owned(), |command| command.payload.clone())
        .map_err(|err| err.to_string())?;

    let batches = req
        .get("batches")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing `batches` array".to_owned())?;
    let mut frontiers: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut latest_ms = 0_u64;
    for batch in batches {
        let clock_ms = req_u64(batch, "logicalTimeMs")?;
        latest_ms = latest_ms.max(clock_ms);
        commit_batch(&mut cell, batch, clock_ms)?;
        if let Some(tag) = batch.get("tag").and_then(Value::as_str) {
            let head = cell
                .store()
                .verified_head()
                .map_err(|err| err.to_string())?;
            frontiers.insert(tag.to_owned(), (clock_ms, head.commits));
        }
    }

    let ledger_head = cell
        .store()
        .read()
        .verify_ledger()
        .map_err(|err| format!("verify_ledger failed: {err}"))?;
    let questions = req
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing `questions` array".to_owned())?;
    let mut answers = Vec::with_capacity(questions.len());
    for entry in questions {
        let result = eval_one(
            cell.store(),
            &catalog,
            &metrics,
            scope,
            latest_ms,
            &frontiers,
            entry,
        )?;
        answers.push(result);
    }

    let response = json!({
        "ledgerVerified": true,
        "ledgerCommits": ledger_head.commits,
        "ledgerHeadHash": ledger_head.hash,
        "answers": answers,
    });
    serde_json::to_string(&response).map_err(|err| format!("failed to serialize output: {err}"))
}

fn build_entity_artifacts(
    objects: &[ObjectTypeDef],
    scope: &str,
) -> Result<Vec<ArtifactEnvelope>, String> {
    let mut artifacts = Vec::with_capacity(objects.len());
    for object in objects {
        let root = EntityRootV2 {
            entity_version: EntityIrVersion::V2_0,
            object_type: object.clone(),
            mutation_authority: None,
            extensions: None,
        };
        let root_val = serde_json::to_value(root).map_err(|err| err.to_string())?;
        let namespace = object
            .name
            .as_str()
            .split('.')
            .next()
            .unwrap_or("bench")
            .to_owned();
        let envelope = json!({
            "artifactId": format!("{}.entity.v2", object.name.as_str()),
            "irVersion": "0.1",
            "kind": "entity",
            "lifecycle": "active",
            "name": object.name.as_str(),
            "namespace": namespace,
            "version": "1.0.0",
            "dependencies": [],
            "provenance": { "source": "import", "sourcePath": "scripts/benchmarks" },
            "scope": { "orgId": scope, "environmentId": "bench" },
            "payload": root_val,
        });
        let parsed: ArtifactEnvelope =
            serde_json::from_value(envelope).map_err(|err| err.to_string())?;
        artifacts.push(parsed);
    }
    Ok(artifacts)
}

fn commit_batch(cell: &mut GovernedCell, batch: &Value, clock_ms: u64) -> Result<(), String> {
    let mut writes = Vec::new();
    let mut events = Vec::new();
    if let Some(objects) = batch.get("objects").and_then(Value::as_array) {
        let reader = cell.store().read();
        for item in objects {
            let object_type = req_str(item, "type")?;
            let key = req_str(item, "key")?;
            let values = parse_runtime_map(item.get("values"))?;
            let current = reader
                .version(MAIN_WORLD, object_type, key)
                .map_err(|err| err.to_string())?;
            writes.push(FactWrite {
                key: FactKey::new(object_type, key),
                expected: FactVersion(current),
                mutation: FactMutation::Put {
                    values: values.clone(),
                },
            });
            let op = if current == 0 { "created" } else { "updated" };
            events.push(RuntimeValue::Object(BTreeMap::from([
                ("op".to_owned(), RuntimeValue::from(op)),
                (
                    "key".to_owned(),
                    RuntimeValue::Object(BTreeMap::from([
                        ("objectType".to_owned(), RuntimeValue::from(object_type)),
                        ("key".to_owned(), RuntimeValue::from(key)),
                    ])),
                ),
                ("values".to_owned(), RuntimeValue::Object(values)),
            ])));
        }
    }

    let mut links = Vec::new();
    if let Some(link_items) = batch.get("links").and_then(Value::as_array) {
        let reader = cell.store().read();
        for item in link_items {
            let object_type = req_str(item, "objectType")?;
            let link = req_str(item, "link")?;
            let source = req_str(item, "source")?;
            let target_type = req_str(item, "targetType")?;
            let target = req_str(item, "target")?;
            let current = reader
                .link_version(MAIN_WORLD, object_type, link, source, target_type, target)
                .map_err(|err| err.to_string())?;
            links.push(LinkWrite {
                key: LinkKey::new(
                    FactKey::new(object_type, source),
                    link,
                    FactKey::new(target_type, target),
                ),
                expected: FactVersion(current),
                mutation: LinkMutation::Add {
                    values: BTreeMap::new(),
                },
            });
        }
    }

    cell.advance_to(LogicalTime::from_millis(clock_ms));
    cell.commit(CellCommit {
        writes,
        links,
        events,
        ..CellCommit::empty()
    })
    .map(|_receipt| ())
    .map_err(|refusal| format!("governed commit refused: {refusal:?}"))
}

fn eval_one(
    store: &CellStore,
    catalog: &norn_checker::EffectiveCatalog,
    metrics: &[MetricDefinition],
    scope: &str,
    latest_ms: u64,
    frontiers: &BTreeMap<String, (u64, u64)>,
    entry: &Value,
) -> Result<Value, String> {
    let id = req_str(entry, "id")?;
    let question: QuestionIR = parse_field(entry, "question")?;
    let max_rows = entry
        .get("maxRows")
        .and_then(Value::as_u64)
        .map_or(10_000_u32, |v| u32::try_from(v).unwrap_or(10_000));

    let plan = match admit(metrics, &question, catalog, max_rows) {
        Ok(plan) => plan,
        Err(diagnostics) => {
            let codes: Vec<Value> = diagnostics
                .iter()
                .map(|diag| {
                    json!({
                        "code": diag.code.as_str(),
                        "message": diag.message,
                    })
                })
                .collect();
            return Ok(json!({
                "id": id,
                "admitted": false,
                "diagnostics": codes,
            }));
        }
    };

    let visible_rule = parse_visibility(entry.get("visibleWhere"))?;
    let mut visible_fn = |rec: &ObjectRecord| -> Result<bool, norn_cell::CellError> {
        let Some((ref prop, ref allowed)) = visible_rule else {
            return Ok(true);
        };
        let Some(val) = rec.values.get(prop) else {
            return Ok(true);
        };
        Ok(match val {
            RuntimeValue::String(text) => allowed.contains(text.as_str()),
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::Array(_)
            | RuntimeValue::Object(_) => false,
        })
    };

    let known_tag = entry.get("knownAtTag").and_then(Value::as_str);
    let outcome: Result<QueryResult, norn_cell::CellError> = if let Some(tag) = known_tag {
        let &(rec_ms, frontier) = frontiers
            .get(tag)
            .ok_or_else(|| format!("unknown knownAtTag `{tag}`"))?;
        let ctx = build_context(scope, rec_ms);
        let cutoff = KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(rec_ms),
            frontier,
        };
        store
            .evaluate_question_known_at(&plan, ctx, cutoff, &mut visible_fn)
            .map(|hist| hist.result)
    } else {
        let ctx = build_context(scope, latest_ms);
        store.evaluate_question(&plan, ctx, &mut visible_fn)
    };

    match outcome {
        Ok(result) => {
            let mut rows = serde_json::Map::new();
            for (bucket, cell) in &result.rows {
                let value_str = cell.value.as_ref().map(Decimal::canonical);
                rows.insert(
                    bucket.clone(),
                    json!({
                        "value": value_str,
                        "memberCount": cell.members.len(),
                    }),
                );
            }
            Ok(json!({
                "id": id,
                "admitted": true,
                "evaluated": true,
                "rows": rows,
            }))
        }
        Err(err) => Ok(json!({
            "id": id,
            "admitted": true,
            "evaluated": false,
            "error": err.to_string(),
        })),
    }
}

fn build_context(scope: &str, now_ms: u64) -> QueryContext {
    QueryContext {
        world: MAIN_WORLD.to_owned(),
        scope: scope.to_owned(),
        population_pin: "benchmark-population".to_owned(),
        authorization_epoch: 1,
        mapping_pin: "benchmark-mapping:1".to_owned(),
        now_ms,
        source_cursors: BTreeMap::from([(
            "bench".to_owned(),
            BTreeMap::from([("main".to_owned(), format!("cursor/{now_ms}"))]),
        )]),
        watermarks: BTreeMap::from([(
            "bench".to_owned(),
            BTreeMap::from([(
                "main".to_owned(),
                Watermark {
                    observed: format!("cursor/{now_ms}"),
                    heartbeat_ms: Some(now_ms),
                    complete: true,
                },
            )]),
        )]),
    }
}

fn parse_visibility(value: Option<&Value>) -> Result<Option<(String, BTreeSet<String>)>, String> {
    let Some(obj) = value else {
        return Ok(None);
    };
    if obj.is_null() {
        return Ok(None);
    }
    let prop = req_str(obj, "property")?.to_owned();
    let allowed_arr = obj
        .get("allow")
        .and_then(Value::as_array)
        .ok_or_else(|| "visibleWhere.allow must be an array".to_owned())?;
    let mut allowed = BTreeSet::new();
    for item in allowed_arr {
        let s = item
            .as_str()
            .ok_or_else(|| "visibleWhere.allow entries must be strings".to_owned())?;
        allowed.insert(s.to_owned());
    }
    Ok(Some((prop, allowed)))
}

fn parse_runtime_map(value: Option<&Value>) -> Result<BTreeMap<String, RuntimeValue>, String> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| "missing `values` object".to_owned())?;
    let mut out = BTreeMap::new();
    for (key, val) in obj {
        out.insert(key.clone(), parse_runtime_value(val)?);
    }
    Ok(out)
}

fn parse_runtime_value(val: &Value) -> Result<RuntimeValue, String> {
    match val {
        Value::Null => Ok(RuntimeValue::Null),
        Value::Bool(b) => Ok(RuntimeValue::Bool(*b)),
        Value::String(s) => Ok(RuntimeValue::String(s.clone())),
        Value::Number(n) => {
            let dec = Decimal::parse(&n.to_string()).map_err(|err| err.to_string())?;
            Ok(RuntimeValue::Number(dec))
        }
        Value::Object(map) => {
            if let Some(dec_str) = map.get("$decimal").and_then(Value::as_str) {
                let dec = Decimal::parse(dec_str).map_err(|err| err.to_string())?;
                return Ok(RuntimeValue::Number(dec));
            }
            let mut inner = BTreeMap::new();
            for (k, v) in map {
                inner.insert(k.clone(), parse_runtime_value(v)?);
            }
            Ok(RuntimeValue::Object(inner))
        }
        Value::Array(arr) => {
            let mut inner = Vec::with_capacity(arr.len());
            for item in arr {
                inner.push(parse_runtime_value(item)?);
            }
            Ok(RuntimeValue::Array(inner))
        }
    }
}

fn parse_field<T: serde::de::DeserializeOwned>(obj: &Value, key: &str) -> Result<T, String> {
    let val = obj
        .get(key)
        .ok_or_else(|| format!("missing field `{key}`"))?;
    serde_json::from_value(val.clone()).map_err(|err| format!("invalid `{key}`: {err}"))
}

fn req_str<'a>(obj: &'a Value, key: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field `{key}`"))
}

fn req_u64(obj: &Value, key: &str) -> Result<u64, String> {
    obj.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing u64 field `{key}`"))
}
