use std::collections::BTreeSet;

use crate::hegel_support::{TestCase, VecOf, cases, draw};
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, Model, SqliteCell};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::{Value, from_value, json};

use crate::builders::{install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;

#[hegel::test(cases(6))]
fn an_install_adding_a_v2_law_a_live_row_breaks_is_refused(tc: TestCase) {
    let bin_id = draw(&tc, "bin-[a-z]{1,16}");
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
        let mut entities: Vec<Value> = serde_json::from_str(text)?;
        entities.retain(|doc| doc["kind"] == "entity");
        for doc in &mut entities {
            doc["scope"] = json!({});
        }
        let [bin, location] = entities.as_mut_slice() else {
            return Err("expected stock.Bin and inventory.Location".into());
        };
        let mut rule = bin["payload"]["objectType"]["invariants"][0]["rule"].take();
        bin["payload"]["objectType"]["invariants"] = json!([]);
        rule["ruleId"] = json!("stock.bin.reserved_within_on_hand");
        let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
        defs.push(from_value(bin["payload"]["objectType"].clone())?);
        let interface = from_value(location["payload"]["interface"].clone())?;
        let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        let laws = json!([rule]);
        let mut set = |rules: &Value, at: u64| {
            bin["payload"]["extensions"]["norn.v2/1.0.0"]["laws"] = rules.clone();
            let canonical = String::from_utf8(
                RuntimeValue::from_json(json!([bin, location]))?.canonical_json()?,
            )?;
            Ok::<_, Box<dyn std::error::Error>>(install_input(
                canonical,
                format!("v2-laws-{at}"),
                json!({}),
                at,
            ))
        };
        store.install_definitions(model.clone(), set(&json!([]), 1)?, Some(0), "example/dev")?;
        for (at, on_hand, reserved, refused) in [(2, 1, 5, Some(bin_id.as_str())), (4, 5, 1, None)]
        {
            let row =
                from_value(json!({"on_hand": on_hand, "reserved": reserved, "blocked": false}))?;
            store.commit(&writes_batch(
                "example/dev",
                at,
                vec![put_row("stock.Bin", bin_id.as_str(), row)],
            ))?;
            let outcome = store.install_definitions(
                model.clone(),
                set(&laws, at.saturating_add(1))?,
                Some(1),
                "example/dev",
            );
            match (outcome, refused) {
                (
                    Err(CellError::DefinitionLawRefused {
                        findings,
                        checked: 1,
                    }),
                    Some(id),
                ) => {
                    let named: Vec<_> = findings
                        .iter()
                        .map(|f| (f.id.as_str(), f.law.as_deref(), f.unchecked))
                        .collect();
                    assert_eq!(
                        named,
                        [(id, Some("stock.bin.reserved_within_on_hand"), false)]
                    );
                }
                (Ok(_), None) => {}
                (outcome, _) => {
                    return Err(format!("row ({on_hand}, {reserved}): {outcome:?}").into());
                }
            }
        }
        assert_review_fence(store, model, &set(&laws, 7)?, &bin_id)
    };
    let result = run();
    result.unwrap_or_else(|error| panic!("{error}"));
}

fn assert_review_fence(
    mut store: HostStore,
    model: Model,
    change: &InstalledDefinitionInput,
    id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "example/dev";
    let expected = Some(2);
    store.receipt_handle_key(|bytes| {
        bytes.fill(1);
        Ok(())
    })?;
    let pin = store.definition_snapshot("review")?;
    store.check_definitions_in_scope(&model, change, expected, scope)?;
    assert_eq!(store.definition_snapshot("review")?, pin);
    let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": true}))?;
    store.commit(&writes_batch(scope, 6, vec![put_row("stock.Bin", id, row)]))?;
    let mut cell = SqliteCell::<(), (), ()>::new(store, scope, |_| ())?;
    let current = cell.owner().definition_snapshot("review")?;
    assert_ne!(current, pin);
    assert!(matches!(
        cell.install_reviewed_definitions(model.clone(), change, expected, &pin),
        Err(CellError::DefinitionSnapshotConflict)
    ));
    assert_eq!(cell.owner().definition_snapshot("review")?, current);
    let installed = cell.install_reviewed_definitions(model, change, expected, &current)?;
    assert_eq!(installed.version, 3);
    Ok(())
}

type Checked<T> = Result<T, Box<dyn std::error::Error>>;

const STOCK_SCOPE: &str = "example/dev";
const LAW: &str = "stock.bin.reserved_within_on_hand";
const ON_HAND: i64 = 2;
const LOW: i64 = 1;
const HIGH: i64 = 3;

fn place<'a>(value: &'a mut Value, path: &str) -> Checked<&'a mut Value> {
    value
        .pointer_mut(path)
        .ok_or_else(|| format!("nothing is stated at {path}").into())
}

fn put(value: &mut Value, key: &str, stated: Value) -> Checked<()> {
    let fields = value
        .as_object_mut()
        .ok_or_else(|| format!("{key} has no place"))?;
    fields.insert(key.to_owned(), stated);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Beside {
    Nothing,
    Reworded,
    Reordered,
    AnotherLaw,
    OtherLimit,
    OtherZone,
}

#[derive(Debug, Clone, Copy)]
struct Stated {
    on_the_type: bool,
    on_a_field: bool,
    beside: Beside,
}

impl Stated {
    const FIRST: Self = Self {
        on_the_type: false,
        on_a_field: false,
        beside: Beside::Nothing,
    };

    fn drawn(tc: &TestCase) -> Checked<Self> {
        let places = [(true, false), (false, true), (true, true)];
        let sides = [
            Beside::Nothing,
            Beside::Reworded,
            Beside::Reordered,
            Beside::AnotherLaw,
            Beside::OtherLimit,
            Beside::OtherZone,
        ];
        let (on_the_type, on_a_field) = *places
            .get(draw(tc, 0..places.len()))
            .ok_or("no such place")?;
        let beside = *sides.get(draw(tc, 0..sides.len())).ok_or("no such side")?;
        Ok(Self {
            on_the_type,
            on_a_field,
            beside,
        })
    }

    fn limits(self) -> [(i64, &'static str, Option<&'static str>); 2] {
        let now = if self.beside == Beside::OtherLimit {
            LOW
        } else {
            HIGH
        };
        [
            (LOW, "1960-01-01", Some("1970-01-01")),
            (now, "1970-01-01", None),
        ]
    }

    fn most_reserved(self) -> i64 {
        match self.beside {
            Beside::OtherLimit | Beside::OtherZone => LOW,
            Beside::Nothing | Beside::Reworded | Beside::Reordered | Beside::AnotherLaw => HIGH,
        }
    }

    fn definitions(self, at: u64) -> Checked<(Model, InstalledDefinitionInput)> {
        let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
        let mut entities: Vec<Value> = serde_json::from_str(text)?;
        entities.retain(|doc| doc.get("kind") == Some(&json!("entity")));
        for doc in &mut entities {
            put(doc, "scope", json!({}))?;
        }
        let [bin, location] = entities.as_mut_slice() else {
            return Err("expected stock.Bin and inventory.Location".into());
        };
        let object = place(bin, "/payload/objectType")?;
        let mut law = place(object, "/invariants/0/rule")?.take();
        put(&mut law, "ruleId", json!(LAW))?;
        put(object, "invariants", json!([]))?;
        if self.on_the_type {
            put(object, "markings", json!(["stock.restricted"]))?;
        }
        if self.on_a_field {
            let field = place(object, "/properties/2")?;
            put(field, "markings", json!(["stock.restricted"]))?;
        }
        let mut limited = law.clone();
        let limit_id = json!("stock.bin.reserved_within_limit");
        put(&mut limited, "ruleId", limit_id)?;
        *place(&mut limited, "/program/body/lets/1/op")? =
            json!({"kind": "read-setting", "key": "stock.pick_limit"});
        let mut laws = vec![law, limited];
        match self.beside {
            Beside::Nothing | Beside::OtherLimit | Beside::OtherZone => {}
            Beside::Reworded => put(object, "description", json!("Where stock lies."))?,
            Beside::Reordered => place(object, "/properties")?
                .as_array_mut()
                .ok_or("a type states its properties as a list")?
                .reverse(),
            Beside::AnotherLaw => {
                let mut second = laws.first().ok_or("one law is stated")?.clone();
                let second_id = json!("stock.bin.reserved_is_covered");
                put(&mut second, "ruleId", second_id)?;
                laws.push(second);
            }
        }
        let mut object_types = norn_cell::kernel_record_types_recording_claim_deltas();
        object_types.push(from_value(object.clone())?);
        let form = place(bin, "/payload/extensions/norn.v2~11.0.0")?;
        put(form, "laws", json!(laws))?;
        if self.beside == Beside::OtherZone {
            let zone = json!("America/New_York");
            put(place(form, "/object")?, "timezone", zone)?;
        }
        let mut markings = location.clone();
        let marking = json!({"entityVersion": "2.0", "markings": [{
            "id": "stock.restricted", "label": "Restricted", "severity": "high",
            "category": "restricted", "mask": {"kind": "redacted"}}]});
        put(&mut markings, "artifactId", json!("stock.markings.entity"))?;
        put(&mut markings, "name", json!("Markings"))?;
        put(&mut markings, "payload", marking)?;
        let mut settings = Vec::new();
        for (index, (value, from, to)) in self.limits().into_iter().enumerate() {
            let mut setting = location.clone();
            let setting_id = json!(format!("stock.pick_limit_{index}.setting"));
            let name = json!(format!("pick_limit_{index}"));
            put(&mut setting, "artifactId", setting_id)?;
            put(&mut setting, "kind", json!("setting"))?;
            put(&mut setting, "name", name)?;
            let mut stated = json!({
                "settingVersion": "0.1", "settingKey": "stock.pick_limit",
                "valueType": "number", "value": value.to_string(), "effectiveFrom": from,
                "review": {"state": "active"}, "scopeRequired": []});
            if let Some(to) = to {
                put(&mut stated, "effectiveTo", json!(to))?;
            }
            put(&mut setting, "payload", stated)?;
            settings.push(setting);
        }
        let interface = place(location, "/payload/interface")?.clone();
        let mut set = vec![bin.clone(), location.clone(), markings];
        set.extend(settings.iter().cloned());
        let artifacts: Vec<ArtifactEnvelope> = from_value(json!(set))?;
        let model = Model::from_snapshot(
            &ModelDefinitionSnapshot {
                object_types,
                property_types: Vec::new(),
                interfaces: vec![from_value(interface)?],
                binding_indexes: Vec::new(),
                law_artifacts: Vec::new(),
                setting_artifacts: from_value(json!(settings))?,
                membership: None,
                derived_aggregates: Vec::new(),
                reversals: Vec::new(),
            },
            &StatedMarkings::of_artifacts(&artifacts)?,
        )?;
        let set = RuntimeValue::from_json(json!(set))?.canonical_json()?;
        let input = install_input(String::from_utf8(set)?, format!("{at:064x}"), json!({}), at);
        Ok((model, input))
    }
}

fn law_answer(store: &HostStore, stated: Stated) -> Checked<(BTreeSet<String>, u64)> {
    let (model, input) = stated.definitions(1_000)?;
    match store.check_definitions_in_scope(&model, &input, Some(1), STOCK_SCOPE) {
        Ok(_) => Ok((BTreeSet::new(), store.live_law_checked())),
        Err(CellError::DefinitionLawRefused { findings, .. })
            if findings.iter().any(|found| found.unchecked) =>
        {
            Err(format!("{stated:?}: a rule was not decided: {findings:?}").into())
        }
        Err(CellError::DefinitionLawRefused { findings, checked }) => Ok((
            findings.into_iter().map(|found| found.id).collect(),
            checked,
        )),
        Err(other) => Err(format!("{stated:?}: {other:?}").into()),
    }
}

#[hegel::test(cases(36))]
fn a_change_of_markings_reads_saved_records_only_for_what_else_changes(tc: TestCase) {
    let rows = draw(&tc, VecOf(0..4_i64, 1_usize..=4));
    let run = || -> Checked<()> {
        let stated = Stated::drawn(&tc)?;
        let (model, input) = Stated::FIRST.definitions(1)?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        store.install_definitions(model, input, Some(0), STOCK_SCOPE)?;
        let mut breaking = BTreeSet::new();
        let mut writes = Vec::new();
        for (at, reserved) in rows.iter().enumerate() {
            let id = format!("bin-{at}");
            let row = json!({"on_hand": ON_HAND, "reserved": reserved, "blocked": false});
            writes.push(put_row("stock.Bin", id.as_str(), from_value(row)?));
            if *reserved > ON_HAND.min(stated.most_reserved()) {
                breaking.insert(id);
            }
        }
        store.commit(&writes_batch(STOCK_SCOPE, 2, writes))?;
        let without = Stated {
            beside: stated.beside,
            ..Stated::FIRST
        };
        let expected = if stated.beside == Beside::Nothing {
            (BTreeSet::new(), 0)
        } else {
            (breaking, u64::try_from(rows.len())?)
        };
        assert_eq!(law_answer(&store, without)?, expected, "{without:?}");
        assert_eq!(law_answer(&store, stated)?, expected, "{stated:?}");
        Ok(())
    };
    let result = run();
    result.unwrap_or_else(|error| panic!("{error}"));
}

#[cfg(feature = "native")]
#[test]
fn failed_install_commit_leaves_law_checked_and_in_memory_state_unchanged()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
    use norn_kernel::{
        CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    };

    let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let mut entities: Vec<Value> = serde_json::from_str(text)?;
    entities.retain(|doc| doc["kind"] == "entity");
    for doc in &mut entities {
        doc["scope"] = json!({});
    }
    let [bin, location] = entities.as_mut_slice() else {
        return Err("expected stock.Bin and inventory.Location".into());
    };
    let mut rule = bin["payload"]["objectType"]["invariants"][0]["rule"].take();
    bin["payload"]["objectType"]["invariants"] = json!([]);
    rule["ruleId"] = json!("stock.bin.reserved_within_on_hand");
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.push(from_value(bin["payload"]["objectType"].clone())?);
    let interface = from_value(location["payload"]["interface"].clone())?;
    let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
    let laws = json!([rule]);
    let mut set = |rules: &Value, at: u64| {
        bin["payload"]["extensions"]["norn.v2/1.0.0"]["laws"] = rules.clone();
        let canonical =
            String::from_utf8(RuntimeValue::from_json(json!([bin, location]))?.canonical_json()?)?;
        Ok::<_, Box<dyn std::error::Error>>(install_input(
            canonical,
            format!("v2-laws-rb-{at}"),
            json!({}),
            at,
        ))
    };
    let switch = FaultSwitch::default();
    let engine = FaultEngine::new(NativeEngine::open_in_memory()?, switch.clone());
    let mut store = HostStore::from_engine(engine, model.clone())?;
    store.install_definitions(model.clone(), set(&json!([]), 1)?, Some(0), "example/dev")?;
    let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": false}))?;
    let mut cell = SqliteCell::<Value, (), (), _>::new(store, "example/dev", |_| ())?;
    cell.advance_to(LogicalTime::from_millis(5));
    let attached_event = RuntimeValue::from_json(json!({"type": "test.attached"}))?;
    let stale_write = FactWrite {
        key: FactKey::new("stock.Bin", "bin-rb"),
        expected: FactVersion(1),
        mutation: FactMutation::Put { values: row },
    };
    let fresh_write = FactWrite {
        expected: FactVersion::ABSENT,
        ..stale_write.clone()
    };
    cell.attributed(vec![attached_event], |c| {
        assert!(
            c.commit(CellCommit {
                writes: vec![stale_write],
                ..CellCommit::empty()
            })
            .is_err()
        );
        c.commit(CellCommit {
            writes: vec![fresh_write],
            ..CellCommit::empty()
        })
    })?;
    let mut store = cell.into_store();
    let ledger = store.read().ledger(0)?;
    assert!(ledger.iter().any(
        |entry| entry.event.get("type").and_then(RuntimeValue::as_str) == Some("test.attached")
    ));
    let before_head = store.verified_head()?;
    assert_eq!(store.live_law_checked(), 0);

    let clock_regressed =
        store.install_definitions(model.clone(), set(&laws, 2)?, Some(1), "example/dev");
    assert!(matches!(clock_regressed, Err(CellError::Quantity(_))));
    assert_eq!(store.live_law_checked(), 0);
    assert_eq!(store.verified_head()?, before_head);
    assert_eq!(
        store.read().installed_definitions(None)?.map(|d| d.version),
        Some(1)
    );

    switch.arm(EngineFault {
        kind: EngineFaultKind::Io,
        transaction: 0,
        at_statement: u32::MAX,
    });
    let faulted = store.install_definitions(model.clone(), set(&laws, 6)?, Some(1), "example/dev");
    assert!(faulted.is_err());
    assert!(switch.disarm());
    assert_eq!(store.live_law_checked(), 0);
    assert_eq!(store.verified_head()?, before_head);
    assert_eq!(
        store.read().installed_definitions(None)?.map(|d| d.version),
        Some(1)
    );

    let installed = store.install_definitions(model, set(&laws, 6)?, Some(1), "example/dev")?;
    assert_eq!(installed.version, 2);
    assert_eq!(store.live_law_checked(), 1);
    Ok(())
}
