use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;

use norn_cell::engine_release::{KEPT_VALUES_VERSION, RESULT_SOURCES_VERSION};
use norn_cell::export::{ExportError, ExportRecord, ExportStorageVersion, Exporter};
use norn_cell::store::FactWriteRow;
use norn_cell::test_door::{TestCommit as _, with_earlier_install_checks};
use norn_cell::{
    CellError, HostStore, InstalledDefinitionInput, Model, PrefixRestore, RestoreError, SqliteCell,
    StoreOptions, WithoutSights,
};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{
    ActionRoot, ArtifactEnvelope, InterfaceDef, ObjectTypeDef, PropertyTypeDef, RuntimeValue,
};
use norn_kernel::action_commit::{preflight_action, v2_exec::V2Policy};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, DecisionTurn, FactEvent, FactKey,
    LogicalTime, Refusable as _, Refusal, World, commit_action,
};
use serde_json::{Value, from_value, json};

use super::builders::{install_input, put_row, writes_batch};
use super::common::{crash_image, export_all, restore_with_source_identity};
use crate::hegel_support::{TestCase, cases, draw};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const BIN: &str = "stock.Bin";
const CRATE: &str = "stock.Crate";
const PLACE: &str = "stock.Place";
const WORDS: &str = "stock.words";
const MARK: &str = "stock.mark";
const RESTRICTED: &str = "stock.restricted";
const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;
const LONGEST: usize = 5;
const SHORT: &str = "abcd";
const LONG: &str = "abcdefgh";
const OTHER: &str = "abcdefgi";

struct Allow<'a>(&'a V2Policy);

impl ActionAuthorizer for Allow<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.0)
    }

    fn reveals_marking(&self, _: &str, _: &str) -> bool {
        false
    }

    fn opens_outcome(&self) -> bool {
        false
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Field,
    SharedType,
    Member,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tightened {
    Length,
    Required,
}

#[derive(Clone, Copy, Debug)]
struct Form {
    place: Place,
    tightened: Tightened,
    inherited: bool,
    evidence: bool,
    noted: bool,
}

const PLACES: [(Place, Tightened); 5] = [
    (Place::Field, Tightened::Length),
    (Place::SharedType, Tightened::Length),
    (Place::Member, Tightened::Length),
    (Place::Field, Tightened::Required),
    (Place::SharedType, Tightened::Required),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Missing,
    Empty,
    Text(&'static str),
}

const HELD: [Held; 5] = [
    Held::Missing,
    Held::Empty,
    Held::Text(SHORT),
    Held::Text(LONG),
    Held::Text(OTHER),
];

pub(crate) fn object(object: &Value) -> Value {
    json!({"entityVersion": "2.0", "objectType": object})
}

pub(crate) fn documents(entities: Vec<Value>) -> Vec<Value> {
    let entities = entities.into_iter().enumerate();
    entities
        .map(|(at, payload)| {
            json!({
                "artifactId": format!("stock.part-{at}.entity"), "kind": "entity",
                "irVersion": "0.1", "namespace": "stock", "name": format!("part-{at}"),
                "version": "1.0.0", "lifecycle": "draft", "scope": {}, "dependencies": [],
                "provenance": {"source": "authoring_sdk"}, "payload": payload
            })
        })
        .collect()
}

pub(crate) fn installing(
    definitions: &[Value],
    at: u64,
) -> TestResult<(Model, InstalledDefinitionInput)> {
    let members = |pointer: &'static str| {
        let documents = definitions.iter();
        documents.filter_map(move |document| document.pointer(pointer).cloned())
    };
    let mut types = members("/payload/objectType")
        .map(from_value)
        .collect::<Result<Vec<ObjectTypeDef>, _>>()?;
    types.extend(norn_cell::kernel_record_types_recording_claim_deltas());
    let shared = members("/payload/propertyTypes")
        .map(from_value::<Vec<PropertyTypeDef>>)
        .collect::<Result<Vec<_>, _>>()?;
    let interfaces = members("/payload/interface")
        .map(from_value)
        .collect::<Result<Vec<InterfaceDef>, _>>()?;
    let model = Model::from_definitions_with_interfaces(&types, &shared.concat(), &interfaces)?;
    let set = RuntimeValue::from_json(json!(definitions))?.canonical_json()?;
    let input = install_input(String::from_utf8(set)?, format!("{at:064x}"), json!({}), at);
    Ok((model, input))
}

impl Form {
    fn drawn(tc: &TestCase) -> TestResult<Self> {
        let (place, tightened) = *PLACES
            .get(draw(tc, 0..PLACES.len()))
            .ok_or("no such place")?;
        Ok(Self {
            place,
            tightened,
            inherited: tc.draw(hegel::generators::booleans()),
            evidence: tc.draw(hegel::generators::booleans()),
            noted: tc.draw(hegel::generators::booleans()),
        })
    }

    fn accepts(self, held: Held) -> bool {
        match (self.tightened, held) {
            (Tightened::Length, Held::Text(text)) => text.len() <= LONGEST,
            (Tightened::Length, Held::Missing | Held::Empty)
            | (Tightened::Required, Held::Text(_)) => true,
            (Tightened::Required, Held::Missing | Held::Empty) => false,
        }
    }

    fn value(self, held: Held) -> Option<Value> {
        match (held, self.place) {
            (Held::Missing, _) => None,
            (Held::Empty, _) => Some(Value::Null),
            (Held::Text(text), Place::Member) => Some(json!({"part": text})),
            (Held::Text(text), Place::Field | Place::SharedType) => Some(json!(text)),
        }
    }

    fn entities(self, tight: bool) -> Vec<Value> {
        let length = if tight && self.tightened == Tightened::Length {
            json!({"maxLength": LONGEST})
        } else {
            json!({})
        };
        let own = if self.place == Place::Field {
            length.clone()
        } else {
            json!({})
        };
        let text = json!({"kind": "text"});
        let kind = match self.place {
            Place::Field => text,
            Place::SharedType => json!({"kind": "ref", "name": WORDS}),
            Place::Member => json!({"kind": "record",
                "members": [{"id": "part", "type": text, "constraints": length}]}),
        };
        let mut held = json!({"id": "held", "type": kind, "constraints": own,
            "markings": [RESTRICTED]});
        held["constraints"]["nullable"] = json!(!tight || self.tightened == Tightened::Length);
        let fields = json!([held, {"id": "note", "type": {"kind": "integer"},
            "constraints": {"nullable": true}, "markings": [RESTRICTED]}]);
        let shared = json!({"name": WORDS, "type": {"kind": "text"},
            "constraints": length});
        let mut entities = vec![
            json!({"entityVersion": "2.0", "markings": [{"id": RESTRICTED, "label": "Restricted",
                "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}]}),
        ];
        if self.place == Place::SharedType {
            entities.push(json!({"entityVersion": "2.0", "propertyTypes": [shared]}));
        }
        if self.inherited {
            entities.push(object(&json!({"name": PLACE, "properties": fields})));
            entities.push(object(
                &json!({"name": BIN, "extends": PLACE, "properties": []}),
            ));
        } else {
            entities.push(object(&json!({"name": BIN, "properties": fields})));
        }
        entities
    }

    fn definitions(self, tight: bool) -> Vec<Value> {
        documents(self.entities(tight))
    }

    fn row(self, held: Held) -> TestResult<BTreeMap<String, RuntimeValue>> {
        let mut row = BTreeMap::new();
        if self.noted {
            row.insert("note".to_owned(), RuntimeValue::from(0_i64));
        }
        if let Some(value) = self.value(held) {
            row.insert("held".to_owned(), RuntimeValue::from_json(value)?);
        }
        Ok(row)
    }

    fn store(self, path: &Path, rows: &[(&str, Held)]) -> TestResult<HostStore> {
        let (first, input) = installing(&self.definitions(false), 1)?;
        let mut store = HostStore::open(path, first.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(first, input, Some(0), SCOPE)?;
        let mut writes = Vec::new();
        for (key, held) in rows {
            writes.push(put_row(BIN, *key, self.row(*held)?));
        }
        let mut batch = writes_batch(SCOPE, 2, writes);
        for (key, held) in rows {
            batch.events.push(self.created(key, *held)?);
        }
        store.commit(&batch)?;
        let (second, input) = installing(&self.definitions(true), 3)?;
        with_earlier_install_checks(|| {
            store.install_definitions(second.clone(), input, Some(1), SCOPE)
        })?;
        drop(store);
        Ok(HostStore::open(path, second, StoreOptions::default())?)
    }

    fn created(self, key: &str, held: Held) -> TestResult<RuntimeValue> {
        let event = FactEvent::Created {
            key: FactKey::new(BIN, key),
            values: self.row(held)?,
        };
        Ok(RuntimeValue::from_json(serde_json::to_value(event)?)?)
    }
}

fn cell(store: HostStore) -> TestResult<Cell> {
    Ok(SqliteCell::new(store, SCOPE, |_| JsonObject::new())?)
}

pub(crate) fn stock_definition(id: &str) -> TestResult<Value> {
    let documents: Vec<Value> = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/v2/stock.json"
    ))?;
    let mut documents = documents.into_iter();
    Ok(documents
        .find(|document| document.get("artifactId") == Some(&json!(id)))
        .ok_or("no such definition")?)
}

fn saving(given: Held, confidential: bool) -> TestResult<Value> {
    let mut action = stock_definition("stock.pick.action")?["payload"].take();
    let form = &mut action["extensions"][V2_EXTENSION_SLOT];
    form["refusals"] = json!([]);
    form["quantityEffects"] = json!([]);
    let stated = &mut form["action"];
    stated["preconditions"] = json!([]);
    stated["refusals"] = json!([]);
    let any = stated["writes"][0].take();
    let write = |field: &str, output: Option<Value>, step: Value| {
        let mut write = any.clone();
        write["property"] = json!(field);
        write["rule"]["ruleId"] = json!(format!("stock.pick.write.bin.{field}"));
        if let Some(output) = output {
            write["rule"]["output"] = output;
        }
        write["rule"]["program"]["body"] = json!({"result": 0, "lets": [step]});
        write
    };
    let whole = json!({"kind": "int", "lo": 1, "hi": 1000});
    let mut writes = vec![write(
        "note",
        None,
        json!({"id": 0, "ty": whole, "op": {"kind": "param", "param": 0}}),
    )];
    let text = json!({"kind": "text", "maxBytes": 64});
    let constant = |kind: Value, value: Value| {
        let step = json!({"id": 0, "ty": kind, "op": {"kind": "const", "value": value}});
        write("held", Some(kind), step)
    };
    match given {
        Held::Missing => {}
        Held::Empty => writes.push(constant(
            json!({"kind": "option", "inner": text}),
            json!({"kind": "none"}),
        )),
        Held::Text(given) => writes.push(constant(text, json!({"kind": "text", "value": given}))),
    }
    stated["writes"] = json!(writes);
    if confidential {
        stated["confidentialOutcome"] = json!([RESTRICTED]);
    }
    Ok(action)
}

type Told = Result<String, Refusal>;

fn save(
    cell: &mut Cell,
    form: Form,
    action: &Value,
    (bin, qty): (&str, u64),
) -> TestResult<[Told; 2]> {
    let mut definitions = form.definitions(true);
    if form.evidence {
        let mut review = stock_definition("stock.pick.action")?;
        review["payload"]["extensions"][V2_EXTENSION_SLOT]["action"]["review"] = json!({
            "subjectType": BIN, "graphProperty": "held",
            "keys": {"bin": "subject"}, "inputs": {"qty": "reading"}, "confirmations": {}
        });
        definitions.push(review);
    }
    ask(cell, definitions, action, (bin, json!({"qty": qty})))
}

fn ask(
    cell: &mut Cell,
    mut definitions: Vec<Value>,
    action: &Value,
    (bin, given): (&str, Value),
) -> TestResult<[Told; 2]> {
    definitions.push(stock_definition("stock.floor.policy")?);
    let artifacts: Vec<ArtifactEnvelope> = from_value(json!(definitions))?;
    let action: ActionRoot = from_value(action.clone())?;
    let qty = given["qty"].as_u64().ok_or("no quantity")?;
    let now = LogicalTime::from_millis(NOW_MS.saturating_add(qty));
    cell.advance_to(now);
    let policy = V2Policy::from_artifacts(&artifacts)?;
    let caller = Allow(&policy);
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let request = ActionCall {
        action: &action,
        action_artifact_id: "stock.pick.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "user:picker".to_owned(),
        approved_intent: None,
        input: from_value(json!({"ids": {"bin": bin}, "input": given}))?,
        idempotency_key: format!("pick-{bin}-{qty}"),
        object_type: None,
        trace: None,
        turn: DecisionTurn {
            id: format!("turn-{bin}-{qty}"),
            now,
            world: World::Main,
            consumes: None,
        },
        seen: norn_kernel::SeenRecords::NotGiven,
    };
    let asked = preflight_action(cell, &catalog, &request, &caller);
    let saved = commit_action(cell, &catalog, &request, &caller);
    Ok([
        asked
            .map(|()| "allowed".to_owned())
            .map_err(|refused| refused.refusal()),
        saved
            .map(|outcome| match outcome {
                ActionOutcome::Committed { record, .. } => {
                    format!("saved {:?} {}", record.effect_kind(), record.transition)
                }
                ActionOutcome::Replayed { record } => format!("known {}", record.transition),
            })
            .map_err(|refused| refused.refusal()),
    ])
}

type Kept = [Option<RuntimeValue>; 2];

fn kept(cell: &Cell, bin: &str) -> TestResult<Kept> {
    let record = cell.owner().read().object("main", BIN, bin)?;
    let values = record.ok_or("no record")?.values;
    Ok(["note", "held"].map(|field| values.get(field).filter(|value| !value.is_null()).cloned()))
}

impl Form {
    fn expected(self, note: Option<i64>, held: Held) -> TestResult<Kept> {
        let held = self.value(held).filter(|value| !value.is_null());
        let held = held.map(RuntimeValue::from_json).transpose()?;
        Ok([note.map(RuntimeValue::from), held])
    }
}

fn checked_answers(
    form: Form,
    held: [Held; 2],
    given: Held,
    confidential: bool,
) -> TestResult<([[Told; 2]; 2], bool)> {
    let action = saving(given, confidential)?;
    let accepted = if form.evidence {
        given == Held::Missing && !confidential
    } else {
        given == Held::Missing || form.accepts(given)
    };
    let answer = |held: Held| -> TestResult<[Told; 2]> {
        let folder = tempfile::tempdir()?;
        let store = form.store(&folder.path().join("cell.sqlite"), &[("bin", held)])?;
        let mut cell = cell(store)?;
        let told = save(&mut cell, form, &action, ("bin", 1))?;
        let expected = match (accepted, given) {
            (false, _) => form.expected(form.noted.then_some(0), held)?,
            (true, Held::Missing) => form.expected(Some(1), held)?,
            (true, given) => form.expected(Some(1), given)?,
        };
        assert_eq!(
            kept(&cell, "bin")?,
            expected,
            "{form:?} {held:?} {given:?} {confidential}"
        );
        Ok(told)
    };
    let [left, right] = held;
    Ok(([answer(left)?, answer(right)?], accepted))
}

#[hegel::test(cases(48))]
fn a_save_answers_the_same_whatever_an_unchanged_field_holds(tc: TestCase) {
    let form = Form::drawn(&tc).map_err(|error| error.to_string());
    let one = || HELD.get(draw(&tc, 0..HELD.len())).copied();
    let drawn = form.and_then(|form| {
        let held = [one().ok_or("no value")?, one().ok_or("no value")?];
        let given = one().ok_or("no value")?;
        let given = if form.place == Place::Member {
            Held::Missing
        } else {
            given
        };
        Ok((form, held, given))
    });
    let confidential = tc.draw(hegel::generators::booleans());
    let answers = drawn.clone().and_then(|(form, held, given)| {
        checked_answers(form, held, given, confidential).map_err(|error| error.to_string())
    });
    assert!(answers.is_ok(), "{drawn:?} {answers:?}");
    if let (Ok((form, ..)), Ok(([left, right], accepted))) = (&drawn, answers) {
        assert_eq!(left, right, "{drawn:?} {confidential}");
        let [asked, saved] = left;
        let answered = accepted || (confidential && !form.evidence);
        assert_eq!(asked.is_ok(), answered, "{drawn:?} {asked:?}");
        assert_eq!(saved.is_ok(), answered, "{drawn:?} {saved:?}");
        let refused = asked.as_ref().err();
        let by_review = refused.is_some_and(|told| told.message.contains("review.evidence"));
        assert_eq!(
            by_review,
            form.evidence && confidential,
            "{drawn:?} {refused:?}"
        );
        assert_eq!(asked.err(), saved.err(), "{drawn:?}");
    }
}

fn image(store: &HostStore) -> TestResult<BTreeMap<String, Vec<String>>> {
    let mut image = store.read().dump()?;
    image.remove("_norn_meta");
    Ok(image)
}

fn restore_cell(source: &Path, target: &Path) -> TestResult<Result<PrefixRestore, RestoreError>> {
    let staging = tempfile::tempdir()?;
    let restored = HostStore::restore_proven_prefix_sync(
        source,
        target,
        &staging.path().join("export"),
        None,
        StoreOptions::default(),
        Some(WithoutSights { restored_at: None }),
    );
    assert_eq!(restored.is_ok(), target.exists());
    Ok(restored)
}

fn with_last_record(
    source: &Path,
    change: impl FnOnce(&mut ExportRecord) -> TestResult,
    sealed: bool,
) -> TestResult<Result<PrefixRestore, RestoreError>> {
    let store = norn_cell::engine::NativeEngine::open_read_only(source)?;
    let mut record =
        norn_cell::export_journal::read_record(&store, 4)?.ok_or("no record of the save")?;
    drop(store);
    change(&mut record)?;
    if sealed {
        record.receipt.body.request_hash = norn_cell::codec::hash_json(&record.batch)?;
        record.receipt.hash = norn_cell::codec::hash_json(&record.receipt.body)?;
    }
    let folder = tempfile::tempdir()?;
    let changed = folder.path().join("changed.sqlite");
    crash_image(source, &changed);
    let raw = rusqlite::Connection::open(&changed)?;
    let rows = raw.execute(
        "UPDATE _norn_export_journal SET record = ?1, hash = ?2 WHERE commit_seq = 4",
        rusqlite::params![String::from_utf8(record.bytes()?)?, record.hash()?],
    )?;
    drop(raw);
    assert_eq!(rows, 1);
    restore_cell(&changed, &folder.path().join("restored.sqlite"))
}

fn hold(record: &mut ExportRecord, held: RuntimeValue) -> TestResult {
    let mut held = Some(held);
    for write in &mut record.batch.writes {
        if let FactWriteRow::Put {
            object_type,
            values,
            ..
        } = write
            && object_type.as_str() == BIN
        {
            values.insert("held".to_owned(), held.take().ok_or("two records")?);
        }
    }
    assert!(held.is_none());
    Ok(())
}

fn assert_changes_refused(source: &Path, form: Form, held: Held) -> TestResult {
    let other = if held == Held::Text(OTHER) {
        LONG
    } else {
        OTHER
    };
    let other = form.value(Held::Text(other)).ok_or("no value")?;
    let other = RuntimeValue::from_json(other)?;
    let changed = with_last_record(source, |record| hold(record, other.clone()), false)?;
    assert!(
        matches!(
            changed,
            Err(RestoreError::Export(ExportError::ReceiptMismatch))
        ),
        "{form:?} {held:?} {changed:?}"
    );
    let earlier = with_last_record(
        source,
        |record| {
            record.storage_version = ExportStorageVersion::Version(RESULT_SOURCES_VERSION);
            Ok(())
        },
        true,
    )?;
    let refused = match form.tightened {
        Tightened::Length => matches!(
            earlier,
            Err(RestoreError::Cell(CellError::EffectiveValues(_)))
        ),
        Tightened::Required => matches!(
            earlier,
            Err(RestoreError::Cell(CellError::MissingValue { .. }))
        ),
    };
    assert!(refused, "{form:?} {held:?} {earlier:?}");
    if form.tightened == Tightened::Length {
        let replaced = with_last_record(source, |record| hold(record, other), true)?;
        assert!(
            matches!(
                replaced,
                Err(RestoreError::Cell(CellError::EffectiveValues(_)))
            ),
            "{form:?} {held:?} {replaced:?}"
        );
    }
    Ok(())
}

fn check_restores(form: Form, held: Held) -> TestResult {
    let folder = tempfile::tempdir()?;
    let source = folder.path().join("source.sqlite");
    let store = form.store(&source, &[("bin", held), ("other", Held::Text(SHORT))])?;
    let mut original = cell(store)?;
    let action = saving(Held::Missing, false)?;
    let [asked, saved] = save(&mut original, form, &action, ("bin", 1))?;
    assert!(asked.is_ok() && saved.is_ok(), "{asked:?} {saved:?}");
    let store = original.owner();
    let record = store.export_record(4)?.ok_or("no record of the save")?;
    let raised = record.storage_version.effective() == KEPT_VALUES_VERSION;
    assert_eq!(raised, !form.accepts(held), "{form:?} {held:?}");
    let before = image(store)?;
    let model = store.model().clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut exporter = Exporter::local(&folder.path().join("export"))?;
    runtime.block_on(export_all(store, &mut exporter));
    drop(original);
    let [from_export, from_cell] =
        ["from-export.sqlite", "from-cell.sqlite"].map(|name| folder.path().join(name));
    runtime.block_on(restore_with_source_identity(
        &mut exporter,
        &from_export,
        model.clone(),
        SCOPE,
    ))?;
    let restored = restore_cell(&source, &from_cell)??;
    assert!(restored.diagnosis.is_proven());
    for target in [&from_export, &from_cell] {
        let restored = HostStore::open(target, model.clone(), StoreOptions::default())?;
        assert_eq!(image(&restored)?, before, "{form:?} {held:?}");
        assert_eq!(restored.export_record(4)?.as_ref(), Some(&record));
        let mut restored = cell(restored)?;
        let [asked, saved] = save(&mut restored, form, &action, ("bin", 2))?;
        assert!(asked.is_ok() && saved.is_ok(), "{asked:?} {saved:?}");
        assert_eq!(kept(&restored, "bin")?, form.expected(Some(2), held)?);
    }
    if raised {
        assert_changes_refused(&source, form, held)?;
    }
    Ok(())
}

#[hegel::test(cases(24))]
fn a_restore_repeats_a_save_that_left_a_field_unchanged(tc: TestCase) {
    let form = Form::drawn(&tc).map_err(|error| error.to_string());
    let held = HELD.get(draw(&tc, 0..HELD.len())).copied();
    let checked = form.clone().and_then(|form| {
        check_restores(form, held.ok_or("no value")?).map_err(|error| error.to_string())
    });
    assert_eq!(checked, Ok(()), "{form:?} {held:?}");
}

fn check_creations(form: Form, held: [Held; 2]) -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let [first, second] = held;
    let store = form.store(&path, &[("first", first), ("second", second)])?;
    let reader = store.read();
    let proven = |events: &[RuntimeValue]| {
        let each = events
            .iter()
            .try_for_each(|event| reader.verify_durable_event("main", 2, event));
        let checked = each.and_then(|()| reader.verify_fact_event_multiset("main", 2, events));
        assert!(
            matches!(checked, Ok(()) | Err(CellError::HistoricalValueUnproven(_))),
            "{checked:?}"
        );
        checked.is_ok()
    };
    let made = [
        form.created("first", first)?,
        form.created("second", second)?,
    ];
    assert!(proven(&made), "{form:?} {held:?}");
    let filled = |held: Held| {
        if held == Held::Missing {
            Held::Empty
        } else {
            held
        }
    };
    for told in HELD {
        let events = [
            form.created("first", told)?,
            form.created("second", second)?,
        ];
        assert_eq!(
            proven(&events),
            filled(told) == filled(first),
            "{form:?} {held:?} {told:?}"
        );
    }
    let swapped = [
        form.created("first", second)?,
        form.created("second", first)?,
    ];
    assert_eq!(
        proven(&swapped),
        filled(first) == filled(second),
        "{form:?} {held:?}"
    );
    Ok(())
}

#[test]
fn a_creation_is_proven_only_by_the_values_it_saved() {
    for (place, tightened) in PLACES {
        for (inherited, noted) in [(false, false), (false, true), (true, false), (true, true)] {
            let form = Form {
                place,
                tightened,
                inherited,
                evidence: false,
                noted,
            };
            for held in [
                [Held::Text(LONG), Held::Text(OTHER)],
                [Held::Missing, Held::Text(LONG)],
                [Held::Text(SHORT), Held::Empty],
            ] {
                let checked = check_creations(form, held).map_err(|error| error.to_string());
                assert_eq!(checked, Ok(()), "{form:?} {held:?}");
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Crates {
    Open,
    Held(Tightened),
    MarkUpTo(u8),
}

fn with_crates(crates: Crates) -> Vec<Value> {
    let limits = match crates {
        Crates::Open | Crates::MarkUpTo(_) => json!({"nullable": true}),
        Crates::Held(Tightened::Length) => json!({"nullable": true, "maxLength": LONGEST}),
        Crates::Held(Tightened::Required) => json!({"nullable": false}),
    };
    let highest = match crates {
        Crates::Open | Crates::Held(_) => json!({}),
        Crates::MarkUpTo(highest) => json!({"max": highest.to_string()}),
    };
    let mark = json!({"kind": "ref", "name": MARK});
    let whole = json!({"kind": "integer"});
    let text = json!({"kind": "text"});
    documents(vec![
        json!({"entityVersion": "2.0", "propertyTypes": [
            {"name": MARK, "type": whole, "constraints": highest}
        ]}),
        object(&json!({"name": CRATE, "properties": [
            {"id": "row_id", "type": text}, {"id": "position", "type": whole},
            {"id": "mark", "type": mark}, {"id": "held", "type": text, "constraints": limits}
        ]})),
        object(&json!({"name": BIN,
            "properties": [{"id": "note", "type": whole, "constraints": {"nullable": true}}],
            "links": [{"id": "crates", "target": CRATE,
                "cardinality": {"from": "one", "to": "many"}}],
            "ownedCollections": [{"id": "crates", "childType": CRATE, "rowIdProperty": "row_id",
                "orderingKey": "position", "cascadeOnParentDelete": true, "maxRows": 3}]
        })),
    ])
}

fn saving_crates(given: Held) -> TestResult<(Value, Value)> {
    let text = json!({"kind": "text", "maxBytes": 64});
    let mut members = json!({"mark": {"kind": "int", "lo": 0, "hi": 9}});
    let mut row = json!({"mark": 1});
    match given {
        Held::Missing => {}
        Held::Empty => {
            members["held"] = json!({"kind": "option", "inner": text});
            row["held"] = Value::Null;
        }
        Held::Text(given) => {
            members["held"] = text;
            row["held"] = json!(given);
        }
    }
    let mut action = saving(Held::Missing, false)?;
    let stated = &mut action["extensions"][V2_EXTENSION_SLOT]["action"];
    stated["inputSchema"]["crates"] = json!({"kind": "list", "maxLen": 3,
        "elem": {"kind": "record", "members": members}});
    stated["ownedRows"] = json!([{"binding": "bin", "collection": "crates",
        "childType": CRATE, "input": "crates"}]);
    Ok((action, row))
}

fn check_crates(crates: Crates, given: Held, again: bool) -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let (action, row) = saving_crates(given)?;
    let input = |qty: u64| ("bin", json!({"qty": qty, "crates": [row]}));
    let (first, install) = installing(&with_crates(Crates::Open), 1)?;
    let mut store = HostStore::open(&path, first.clone(), StoreOptions::default())?;
    store.bind("scope", SCOPE)?;
    store.install_definitions(first, install, Some(0), SCOPE)?;
    let bin = BTreeMap::from([("note".to_owned(), RuntimeValue::from(0_i64))]);
    store.commit(&writes_batch(SCOPE, 2, vec![put_row(BIN, "bin", bin)]))?;
    if again {
        let mut before = cell(store)?;
        let [asked, saved] = ask(&mut before, with_crates(Crates::Open), &action, input(1))?;
        assert!(asked.is_ok() && saved.is_ok(), "{asked:?} {saved:?}");
        drop(before);
        let (first, _) = installing(&with_crates(Crates::Open), 1)?;
        store = HostStore::open(&path, first, StoreOptions::default())?;
    }
    let tight = with_crates(crates);
    let (second, install) = installing(&tight, NOW_MS.saturating_add(2))?;
    with_earlier_install_checks(|| {
        store.install_definitions(second.clone(), install, Some(1), SCOPE)
    })?;
    drop(store);
    let mut cell = cell(HostStore::open(&path, second, StoreOptions::default())?)?;
    let before = image(cell.owner())?;
    let [asked, saved] = ask(&mut cell, tight, &action, input(3))?;
    let accepted = match crates {
        Crates::Open => true,
        Crates::Held(Tightened::Length) => given != Held::Text(LONG),
        Crates::Held(Tightened::Required) => given == Held::Text(LONG),
        Crates::MarkUpTo(highest) => highest > 0,
    };
    assert_eq!(asked.is_ok(), accepted, "{asked:?}");
    assert_eq!(saved.is_ok(), accepted, "{saved:?}");
    assert_eq!(asked.err(), saved.err());
    assert_eq!(image(cell.owner())? != before, accepted);
    Ok(())
}

#[test]
fn an_action_gives_every_row_it_owns_values_within_their_limits() {
    for crates in [
        Crates::Held(Tightened::Length),
        Crates::Held(Tightened::Required),
        Crates::MarkUpTo(0),
        Crates::MarkUpTo(1),
    ] {
        for given in [Held::Missing, Held::Empty, Held::Text(LONG)] {
            for again in [false, true] {
                let checked = check_crates(crates, given, again).map_err(|error| error.to_string());
                assert_eq!(checked, Ok(()), "{crates:?} {given:?} {again}");
            }
        }
    }
}
