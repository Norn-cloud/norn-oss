#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    reason = "integration-test fixture helpers use concise assertions"
)]

//! Shared commit admission for object and interface invariants, including the
//! command refusal ledger and the authorized observed-data path.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{EvaluationBudget, TurnFuel};
use norn_ir::provenance::{
    FactRef, InstanceProvenance, MappingVersion, SourceRecordRef, UtcTimestamp,
};
use norn_ir::{
    ActionRoot, DataQualityFinding, DataQualityFindingStatus, DataQualityLineage,
    DataQualityOutcome, DataQualityRuleRef, DataQualitySeverity, DataQualitySubject,
    DecisionOutput, InterfaceDef, InvariantId, InvariantOwner, ObjectTypeDef, ObjectTypeName,
    PropertyTypeDef, RuntimeValue,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::snapshot_observe::{
    ObservationAuthorization, ObservationEvent, ObservationRefusal, ObservedSnapshot,
    commit_observed_snapshot, prepare_observed_snapshot,
};
use norn_kernel::{
    ActionCall, ActionRefusal, CellCommit, CellHost, CommitError, CommitView, Consumed,
    DecisionRefusal, DecisionTurn, FactEvent, FactExpectation, FactKey, FactMutation, FactVersion,
    FactWrite, LinkKey, LinkWrite, LogicalTime, ObservationId, Observed, Provenance, TypeCatalog,
    commit_action, commit_decision, load_slice,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};

use crate::support::{
    AllowAction, Cell as CommandCell, closed_schema, commit_links, commit_writes,
    commit_writes_and_links, create_commit, delete_fact, main_turn, new_cell, observed_snapshot,
    put_commit, put_fact, remove_link,
};

const ITEM: &str = "invariant.Item";

#[test]
fn obs_evidence_unbound_law_pin_cannot_claim_verified_classification() {
    let catalog = TypeCatalog::new(&[]);
    let pin = DataQualityRuleRef::Law {
        artifact_id: "demo.purity.law".into(),
        law_id: "purity_in_range".into(),
        version: "sha256:definition-v1".into(),
    };
    assert_eq!(
        catalog
            .classify_data_quality_rule(&pin)
            .expect("classification"),
        norn_kernel::DataQualityRuleClassification::Unverified,
    );
}
const SUBTYPE: &str = "invariant.SpecialItem";
const INTERFACE: &str = "invariant.Named";
const FUEL_ITEM: &str = "invariant.FuelItem";
const NUMERIC_STRING_BASE: &str = "invariant.NumericStringBase";
const NUMERIC_STRING_ITEM: &str = "invariant.NumericStringItem";
const TEMPORAL_ITEM: &str = "invariant.TemporalItem";
const SEASON_ITEM: &str = "invariant.SeasonWindow";

fn link_domain_type(scale: u32, nested: bool, default: Option<Value>) -> ObjectTypeDef {
    let decimal = json!({"kind":"decimal", "scale":scale});
    let domain = if nested {
        json!({"kind":"record", "members":[{"id":"amount", "type":decimal}]})
    } else {
        decimal
    };
    let mut property = json!({"id":"reading", "type":domain});
    if let Some(default) = default {
        property["default"] = default;
    }
    serde_json::from_value(json!({"name":"demo.LinkDomain", "links":[{
        "id":"related", "target":"demo.LinkDomain",
        "cardinality":{"to":"many", "from":"many"}, "properties":[property]
    }]}))
    .unwrap()
}

fn assert_link_admission(
    definition: ObjectTypeDef,
    values: JsonObject,
    expected: Option<&JsonObject>,
) {
    let source = FactKey::new(definition.name.as_str(), "source");
    let target = FactKey::new(definition.name.as_str(), "target");
    let side = FactKey::new(definition.name.as_str(), "side-effect");
    let link = LinkKey::new(source.clone(), "related", target.clone());
    let mut cell = new_cell().with_types(vec![definition]);
    cell.commit(create_empty_commit([source.clone(), target.clone()]))
        .unwrap();
    let endpoint_state = |cell: &CommandCell| [&source, &target].map(|key| cell.load(key).unwrap());
    let before = endpoint_state(&cell);
    let result = cell.commit(commit_writes_and_links(
        vec![put_fact(
            side.clone(),
            FactVersion::ABSENT,
            JsonObject::new(),
        )],
        vec![crate::support::add_link(
            link.clone(),
            FactVersion::ABSENT,
            values,
        )],
    ));
    if expected.is_some() {
        assert_eq!(result.unwrap().written.len(), 1);
        assert!(cell.load(&side).unwrap().exists());
        assert_eq!(cell.ledger().len(), 2);
    } else {
        assert_eq!(result.unwrap_err().code(), "commit.effective_values");
        assert!(!cell.load(&side).unwrap().exists());
        assert_eq!(cell.ledger().len(), 1);
    }
    assert_eq!(cell.load_link(&link).unwrap().values.as_ref(), expected);
    assert_eq!(endpoint_state(&cell), before);
    assert_eq!(cell.outbox(), []);
}

fn assert_decimal_link_domain(scale: u32, mantissa: i64, nested: bool, use_default: bool) {
    for places in [scale, scale + 1] {
        let places = usize::try_from(places).unwrap();
        let digits = format!("{mantissa:0>width$}", width = places + 1);
        let (whole, fraction) = digits.split_at(digits.len() - places);
        let text = if places == 0 {
            whole.to_owned()
        } else {
            format!("{whole}.{fraction}")
        };
        let wrap = |value| {
            if nested {
                json!({"amount":value})
            } else {
                value
            }
        };
        let number = wrap(serde_json::from_str(&text).unwrap());
        let definition = link_domain_type(scale, nested, use_default.then(|| wrap(json!(text))));
        let expected =
            (places == usize::try_from(scale).unwrap()).then(|| object(json!({"reading":number})));
        let submitted = if use_default {
            JsonObject::new()
        } else {
            object(json!({"reading":number}))
        };
        assert_link_admission(definition, submitted, expected.as_ref());
    }
}

#[test]
fn decimal_link_domains_admit_exact_scale_and_refuse_excess_scale_atomically() {
    for nested in [false, true] {
        for use_default in [false, true] {
            assert_decimal_link_domain(3, 12341, nested, use_default);
        }
    }
    hegel::Hegel::new(|tc| {
        assert_decimal_link_domain(
            tc.draw(gs::integers::<u32>().max_value(8)),
            tc.draw(gs::integers::<i64>().min_value(1).max_value(9999)) * 10 + 1,
            tc.draw(gs::booleans()),
            tc.draw(gs::booleans()),
        );
    })
    .run();
}

type ObservationCell = MemoryCell<ObservationEvent, JsonObject, JsonObject>;

fn definitions() -> (Vec<ObjectTypeDef>, Vec<InterfaceDef>) {
    let item = serde_json::from_value(json!({
        "name": ITEM,
        "implements": [INTERFACE],
        "properties": [
            {"id": "item_id", "type": {"kind": "text"}},
            {"id": "amount", "type": {"kind": "integer"}},
            {"id": "status", "type": {"kind": "enum", "values": [
                {"value": "draft"}, {"value": "approved"}
            ]}, "default": "draft"}
        ],
        "lifecycles": [{
            "property": "status", "initial": ["draft"], "terminal": ["approved"],
            "transitions": [{"id": "approve", "from": ["draft"], "to": "approved"}]
        }],
        "invariants": [
            {"id": "positive_amount", "expression": "self.amount > 0",
             "message": "amount must be positive"},
            {"id": "not_approved", "expression": r#"self.status != "approved""#,
             "message": "approval requires a separate review"}
        ]
    }))
    .expect("object type");
    let subtype = serde_json::from_value(json!({
        "name": SUBTYPE,
        "extends": ITEM,
        "invariants": [{"id": "below_limit", "expression": "self.amount < 100",
                        "message": "amount must be below one hundred"}]
    }))
    .expect("subtype");
    let named = serde_json::from_value(json!({
        "name": INTERFACE,
        "properties": [{"id": "item_id", "type": {"kind": "text"}}],
        "invariants": [{"id": "named_item", "classification": "integrity",
                        "expression": r#"self.item_id != """#,
                        "message": "item id is required"}]
    }))
    .expect("interface");
    (vec![item, subtype], vec![named])
}

fn negative_default_type() -> ObjectTypeDef {
    serde_json::from_value(json!({
        "name": ITEM,
        "properties": [{
            "id": "amount",
            "type": {"kind": "integer"},
            "constraints": {"nullable": true},
            "default": "-1"
        }],
        "invariants": [{
            "id": "nonnegative_amount",
            "expression": "(self.amount ?? 0) >= 0",
            "message": "amount must be nonnegative"
        }]
    }))
    .expect("negative default object type")
}

fn quality_item_type() -> ObjectTypeDef {
    serde_json::from_value(json!({
        "name": ITEM,
        "properties": [
            {"id": "item_id", "type": {"kind": "text"}},
            {"id": "amount", "type": {"kind": "integer"}}
        ],
        "invariants": [{
            "id": "positive_amount",
            "classification": "quality",
            "expression": "self.amount > 0",
            "message": "amount must be positive"
        }]
    }))
    .expect("quality-class invariant object type")
}

fn temporal_type() -> ObjectTypeDef {
    serde_json::from_value(json!({
        "name": TEMPORAL_ITEM,
        "properties": [
            {"id": "service_date", "type": {"kind": "date"}},
            {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}}
        ]
    }))
    .expect("temporal object type")
}

fn season_type() -> ObjectTypeDef {
    serde_json::from_value(json!({
        "name": SEASON_ITEM,
        "properties": [
            {"id": "season_start", "type": {"kind": "date"}},
            {"id": "season_end", "type": {"kind": "date"}}
        ],
        "invariants": [{
            "id": "season_window",
            "expression": "date(self.season_end) >= date(self.season_start)",
            "message": "season end must not be before season start"
        }]
    }))
    .expect("season window object type")
}

#[test]
fn raw_reference_host_validates_and_normalizes_temporal_link_defaults() {
    for (date, date_ok) in [("2025-02-29", false), ("2024-02-29", true)] {
        for (timestamp, time_ok) in [
            ("2025-02-29T12:30:00+02:30", false),
            ("2024-02-29T12:30:00+02:30", true),
        ] {
            let definition = serde_json::from_value(json!({
                "name": TEMPORAL_ITEM,
                "links": [{
                    "id": "related", "target": TEMPORAL_ITEM,
                    "cardinality": {"to": "many", "from": "many"},
                    "properties": [
                        {"id": "day", "type": {"kind": "date"}, "default": date},
                        {"id": "at", "type": {"kind": "timestamp", "timezone": "offset"}, "default": timestamp}
                    ]
                }]
            })).unwrap();
            let expected = (date_ok && time_ok).then(|| {
                object(json!({
                    "at":"2024-02-29T10:00:00Z", "day":"2024-02-29",
                }))
            });
            assert_link_admission(definition, JsonObject::new(), expected.as_ref());
        }
    }
}

fn catalog<'a>(types: &'a [ObjectTypeDef], interfaces: &'a [InterfaceDef]) -> TypeCatalog<'a> {
    TypeCatalog::new(types).with_interfaces(interfaces)
}

fn object(value: Value) -> JsonObject {
    serde_json::from_value(value).expect("runtime object")
}

/// A commit whose only changes create each of `keys` with no values.
fn create_empty_commit<E, C, T>(keys: impl IntoIterator<Item = FactKey>) -> CellCommit<E, C, T> {
    commit_writes(
        keys.into_iter()
            .map(|key| put_fact(key, FactVersion::ABSENT, JsonObject::new()))
            .collect(),
    )
}

fn slice_with_values(
    slice: &norn_kernel::FactSlice,
    key: &FactKey,
    values: &JsonObject,
) -> norn_kernel::FactSlice {
    let mut updated = slice.clone();
    updated
        .get_mut(key)
        .expect("snapshot key was loaded")
        .values = Some(values.clone());
    updated
}

fn cell() -> CommandCell {
    let (types, interfaces) = definitions();
    new_cell().with_types(types).with_interfaces(interfaces)
}

fn observation_cell() -> ObservationCell {
    let (types, interfaces) = definitions();
    MemoryCell::new(|_| JsonObject::new())
        .with_types(types)
        .with_interfaces(interfaces)
}

fn turn(id: &str) -> DecisionTurn {
    main_turn(id.to_owned(), 1_000)
}

fn seed(cell: &mut CommandCell, object_type: &str, key: &str, amount: i64) -> FactKey {
    let key = FactKey::new(object_type, key);
    cell.commit(create_commit(
        key.clone(),
        object(json!({
            "item_id": key.key,
            "amount": amount,
            "status": "draft"
        })),
    ))
    .expect("valid seed");
    key
}

fn output(facts: &Value, effects: bool) -> DecisionOutput {
    let (commands, timers) = if effects {
        (
            json!([{"kind": "notify", "message": "invariant test"}]),
            json!([{"afterMillis": 50, "timerId": "follow-up"}]),
        )
    } else {
        (json!([]), json!([]))
    };
    serde_json::from_value(json!({"facts": facts, "commands": commands, "timers": timers}))
        .expect("decision output")
}

fn assert_refusal_record(
    cell: &CommandCell,
    prior_entries: usize,
    key: &FactKey,
    owner: &InvariantOwner,
    invariant_id: &str,
    attempt_id: &str,
) {
    assert_eq!(
        cell.ledger().len(),
        prior_entries + 1,
        "one refusal record is appended"
    );
    let entry = cell.ledger().last().expect("refusal entry");
    assert_eq!(entry.written, [], "refusal entry wrote a business fact");
    assert_eq!(entry.linked, []);
    assert_eq!(entry.events.len(), 1);
    assert!(matches!(
        &entry.events[0],
        FactEvent::InvariantRefused {
            key: refused_key,
            owner: refused_owner,
            id,
            message,
            outcome: DataQualityOutcome::NotSatisfied,
            attempt_id: refused_attempt,
        } if refused_key == key
            && refused_owner == owner
            && id.as_str() == invariant_id
            && !message.is_empty()
            && refused_attempt == attempt_id
    ));
}

fn action_call<'a>(
    action: &'a ActionRoot,
    input: Value,
    idempotency_key: &str,
    turn_id: &str,
) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "invariant.test.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "test".to_owned()),
        ]),
        actor: "agent:test".to_owned(),
        approved_intent: None,
        input: object(input),
        idempotency_key: idempotency_key.to_owned(),
        object_type: Some(ObjectTypeName(ITEM.to_owned())),
        turn: turn(turn_id),
        trace: None,
    }
}

fn invariant_test_action(
    action_id: &str,
    object_type: &str,
    id_field: &str,
    properties: Value,
    required: &[&str],
    transition: bool,
) -> ActionRoot {
    let kind = if transition {
        "fire_transition"
    } else {
        "upsert_input_object"
    };
    let mut effect = json!({
        "kind":kind, "objectIdField":id_field, "objectKind":object_type,
        "entityArtifactId":format!("{object_type}.entity"), "entityArtifactVersion":"1.0.0"
    });
    let changes: &[&str] = if transition {
        effect["lifecycle"] = json!("status");
        effect["transition"] = json!("approve");
        &["modified"]
    } else {
        &["created", "modified"]
    };
    let writes = changes
        .iter()
        .map(|change| json!({"entityKind":object_type, "change":change}))
        .collect::<Vec<_>>();
    let doctype = object_type.rsplit('.').next().expect("fixture type");
    serde_json::from_value(json!({
        "actionId":action_id, "scopeRequired":["orgId","environmentId"],
        "idempotent":false, "ledgered":true, "ledgerCategory":"invariant.test",
        "inputSchema":closed_schema(properties, required),
        "outputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "writes":writes, "effectProgram":effect,
        "commands":[{"connector":"test","operation":"submit","doctype":doctype,
                     "name":format!("input.{id_field}"),"fields":{}}],
    }))
    .expect("invariant action fixture")
}

fn action(effect_kind: &str) -> ActionRoot {
    let transition = effect_kind == "fire_transition";
    let properties = if transition {
        json!({"item_id":{"type":"string"}})
    } else {
        json!({"item_id":{"type":"string"},"amount":{"type":"integer"},"status":{"type":"string"}})
    };
    invariant_test_action(
        &format!("invariant.{effect_kind}"),
        ITEM,
        "item_id",
        properties,
        &["item_id"],
        transition,
    )
}

fn numeric_string_action() -> ActionRoot {
    invariant_test_action(
        "invariant.upsert_numeric_string",
        NUMERIC_STRING_ITEM,
        "item_id",
        json!({"item_id":{"type":"string"},"amount":{"type":"string"},"rate":{"type":"string"}}),
        &["item_id", "amount", "rate"],
        false,
    )
}

fn numeric_string_action_call<'a>(
    action: &'a ActionRoot,
    input: Value,
    idempotency_key: &str,
    turn_id: &str,
) -> ActionCall<'a> {
    ActionCall {
        action_artifact_id: "invariant.NumericStringItem.action",
        object_type: Some(ObjectTypeName(NUMERIC_STRING_ITEM.into())),
        ..action_call(action, input, idempotency_key, turn_id)
    }
}

#[test]
fn raw_shared_commit_refuses_invalid_final_state_before_events_or_effects() {
    let mut cell = observation_cell();
    let key = FactKey::new(ITEM, "raw-invalid");
    let provenance = source_provenance();
    let finding = DataQualityFinding::v2(
        DataQualityRuleRef::Invariant {
            owner: InvariantOwner::Object(ObjectTypeName(ITEM.to_owned())),
            invariant_id: InvariantId("positive_amount".to_owned()),
            version: "sha256:test-owner-version".to_owned(),
        },
        vec![DataQualitySubject::new(
            ObjectTypeName(ITEM.to_owned()),
            key.key.clone(),
        )],
        DataQualitySeverity::Error,
        "amount must be positive",
        DataQualityOutcome::NotSatisfied,
        vec![DataQualityLineage::new(
            provenance.clone(),
            vec!["raw-turn".to_owned()],
        )],
        provenance.recorded_at.clone(),
        provenance.recorded_at,
        DataQualityFindingStatus::Open,
    )
    .expect("unified finding encodes canonically");
    let error = cell
        .commit(CellCommit {
            writes: vec![put_fact(
                key.clone(),
                FactVersion::ABSENT,
                object(json!({"item_id": "raw-invalid", "amount": 0, "status": "draft"})),
            )],
            events: vec![ObservationEvent::DataQualityFinding { fact: finding }],
            ..CellCommit::empty()
        })
        .unwrap_err();
    assert_eq!(error.code(), "commit.invariant_violation");
    let reason = norn_kernel::Refusable::refusal(&error)
        .reason
        .expect("invariant reason");
    let (types, interfaces) = definitions();
    let owner = InvariantOwner::Object(ObjectTypeName(ITEM.to_owned()));
    let expected_version = catalog(&types, &interfaces)
        .invariant_owner_version(&owner)
        .unwrap()
        .unwrap();
    assert_eq!(
        reason.pin,
        Some(DataQualityRuleRef::Invariant {
            owner,
            invariant_id: InvariantId("positive_amount".into()),
            version: expected_version,
        })
    );
    assert!(matches!(
        error,
        CommitError::InvariantViolation {
            owner: InvariantOwner::Object(ref owner),
            ref id,
            outcome,
            ..
        } if owner.as_str() == ITEM
            && id.as_str() == "positive_amount"
            && outcome.as_ref() == &DataQualityOutcome::NotSatisfied
    ));
    assert!(cell.load(&key).unwrap().values.is_none());
    assert_eq!(cell.ledger(), []);
    assert_eq!(cell.outbox(), []);
    assert_eq!(cell.timers().len(), 0);
}

#[test]
fn temporal_properties_are_checked_on_raw_and_decision_writes_and_observations() {
    let types = [temporal_type()];
    let catalog = TypeCatalog::new(&types);
    let row = FactKey::new(TEMPORAL_ITEM, "row");
    let dates = ["2024-02-29", "2025-02-29"];
    let times = ["2024-02-29T12:30:00+02:30", "2025-02-29T10:00:00+00:00"];
    let canonical = "2024-02-29T10:00:00Z";
    let good = object(json!({"service_date":dates[0], "occurred_at":canonical}));

    let mut findings = Vec::new();
    for (field, invalid, id) in [
        ("service_date", dates[1], "$property.service_date"),
        ("occurred_at", times[1], "$property.occurred_at"),
    ] {
        let mut values = object(json!({"service_date":dates[0], "occurred_at":times[0]}));
        values.insert(field.into(), RuntimeValue::from(invalid));
        let mut native = new_cell().with_types(types.to_vec());
        let error = native
            .commit(create_commit(row.clone(), values.clone()))
            .unwrap_err();
        assert!(matches!(error, CommitError::InvariantViolation {
            owner: InvariantOwner::Object(ref owner), id: ref failed, outcome, ..
        } if owner.as_str() == TEMPORAL_ITEM && failed.as_str() == id
            && *outcome == DataQualityOutcome::NotSatisfied));
        assert_eq!(native.ledger(), []);
        assert!(!native.load(&row).unwrap().exists());

        let valid = object(json!({"service_date":dates[0], "occurred_at":times[0]}));
        native.commit(create_commit(row.clone(), valid)).unwrap();
        let before = native.load(&row).unwrap();
        assert_eq!(before.values.as_ref(), Some(&good));
        let slice = load_slice(&native, [row.clone()]).unwrap();
        let proposal = output(
            &json!([{
                "op":"set", "objectType":TEMPORAL_ITEM, "key":row.key, "property":field, "value":invalid,
            }]),
            false,
        );
        let error =
            commit_decision(&mut native, &catalog, &slice, &turn("patch"), &proposal).unwrap_err();
        assert!(matches!(error, DecisionRefusal::InvariantViolation {
            owner: InvariantOwner::Object(ref owner), id: ref failed, outcome, ..
        } if owner.as_str() == TEMPORAL_ITEM && failed.as_str() == id
            && *outcome == DataQualityOutcome::NotSatisfied));
        assert_eq!(native.load(&row).unwrap(), before);

        let mut observed: ObservationCell =
            MemoryCell::new(|_| JsonObject::new()).with_types(types.to_vec());
        let slice = load_slice(&observed, [row.clone()]).unwrap();
        let provenance = source_provenance();
        commit_observed_snapshot(
            &mut observed,
            &catalog,
            &slice,
            &turn("observation"),
            observed_snapshot(&row, &values, &[], &provenance),
        )
        .unwrap();
        let mut expected = good.clone();
        expected.insert(field.into(), RuntimeValue::from(invalid));
        assert_eq!(observed.load(&row).unwrap().values, Some(expected));
        let retained = last_entry_findings(&observed);
        let [finding] = retained.as_slice() else {
            panic!("one temporal validity finding")
        };
        assert_eq!(
            finding.provenance,
            [DataQualityLineage::new(
                provenance,
                vec!["observation".into()]
            )]
        );
        assert_eq!(
            finding.subjects,
            [DataQualitySubject::new(
                row.object_type.clone(),
                row.key.clone()
            )]
        );
        findings.push(
            json!({
                "schema":finding.schema_version, "rule":finding.rule_ref, "outcome":finding.outcome,
            })
            .to_string(),
        );
    }
    expect![[r#"
        {"schema":2,"rule":{"kind":"builtin","id":"norn.temporal.property_validity","version":"1"},"outcome":{"kind":"invalid_temporal_observation","property":"service_date","value":"2025-02-29","reason":"must be a valid calendar date in YYYY-MM-DD form"}}
        {"schema":2,"rule":{"kind":"builtin","id":"norn.temporal.property_validity","version":"1"},"outcome":{"kind":"invalid_temporal_observation","property":"occurred_at","value":"2025-02-29T10:00:00+00:00","reason":"must be an RFC 3339 date-time with an admitted explicit offset"}}"#]].assert_eq(&findings.join("\n"));
}

#[test]
fn unchanged_quality_findings_refresh_evidence_without_rewriting_the_object() {
    let types = [quality_item_type()];
    let catalog = TypeCatalog::new(&types);
    let key = FactKey::new(ITEM, "quality-invalid");
    let values = |amount| object(json!({"item_id":key.key, "amount":amount}));
    // Quality-invalid values are allowed by the raw command path.
    let mut observed = seed_observed_cell(types.to_vec(), &[(&key, &values(0))]);
    assert_eq!(observed.load(&key).unwrap().values, Some(values(0)));
    let mut previous: Option<DataQualityFinding> = None;
    for (id, when, amount) in [
        ("first", "2026-10-05T00:00:00Z", 0),
        ("refresh", "2026-10-05T00:01:00Z", 0),
        ("changed", "2026-10-05T00:01:00Z", -1),
    ] {
        let mut provenance = source_provenance();
        provenance.recorded_at = UtcTimestamp(when.to_owned());
        let turn = turn(id);
        let before = observed.load(&key).unwrap();
        let slice = load_slice(&observed, [key.clone()]).unwrap();
        let current = values(amount);
        let snapshot = observed_snapshot(&key, &current, &[], &provenance);
        let prepared = prepare_observed_snapshot(&catalog, &slice, &turn, snapshot).unwrap();
        if amount == 0 {
            assert_eq!(prepared.writes, []);
            assert_eq!(prepared.events, []);
            let (mut commit, authority) = prepared.into_parts();
            commit.reads.clear();
            let ledger_before = observed.ledger().len();
            let refusal = observed.commit_observed(commit, authority).unwrap_err();
            assert_eq!(refusal.code(), "commit.observation_authorization");
            assert_eq!(observed.ledger().len(), ledger_before);
        }
        commit_observed_snapshot(&mut observed, &catalog, &slice, &turn, snapshot).unwrap();
        let findings = last_entry_findings(&observed);
        let [finding] = findings.as_slice() else {
            panic!("expected one finding, got {findings:?}")
        };
        assert_eq!(finding.severity, DataQualitySeverity::Warning);
        assert_eq!(finding.first_seen, provenance.recorded_at);
        assert_eq!(finding.last_seen, provenance.recorded_at);
        assert_eq!(finding.provenance[0].observation_ids, [turn.id]);
        let state = observed.load(&key).unwrap();
        assert_eq!(state.values, Some(current));
        if let Some(old) = &previous {
            assert_eq!(finding.id == old.id, amount == 0);
            assert_eq!(finding.dedupe_key == old.dedupe_key, amount == 0);
        }
        assert_eq!(
            state.version,
            if amount == 0 {
                before.version
            } else {
                before.version.checked_next().unwrap()
            }
        );
        previous = Some((*finding).clone());
    }
}

fn seed_observed_cell(
    types: Vec<ObjectTypeDef>,
    entries: &[(&FactKey, &JsonObject)],
) -> ObservationCell {
    let mut observed: ObservationCell = MemoryCell::new(|_| JsonObject::new()).with_types(types);
    observed
        .commit(commit_writes(
            entries
                .iter()
                .map(|(key, values)| {
                    put_fact((*key).clone(), FactVersion::ABSENT, (*values).clone())
                })
                .collect(),
        ))
        .expect("fixture retains seeded observed state");
    observed
}

fn last_entry_findings(observed: &ObservationCell) -> Vec<&DataQualityFinding> {
    observed
        .ledger()
        .last()
        .expect("finding ledger entry")
        .events
        .iter()
        .filter_map(|event| {
            if let ObservationEvent::DataQualityFinding { fact } = event {
                Some(fact)
            } else {
                None
            }
        })
        .collect()
}

fn prepare_observed_parts(
    catalog: &TypeCatalog<'_>,
    slice: &norn_kernel::FactSlice,
    key: &FactKey,
    values: &JsonObject,
    turn_id: &str,
    provenance: &InstanceProvenance,
) -> (
    CellCommit<ObservationEvent, JsonObject, JsonObject>,
    ObservationAuthorization,
) {
    prepare_observed_snapshot(
        catalog,
        slice,
        &turn(turn_id),
        observed_snapshot(key, values, &[], provenance),
    )
    .expect("observed snapshot prepares")
    .into_parts()
}

#[test]
fn aggregated_read_findings_coalesce_only_exact_authorities() {
    let quality_type = quality_item_type();
    let catalog_types = vec![quality_type.clone()];
    let catalog = TypeCatalog::new(&catalog_types);
    let key = FactKey::new(ITEM, "aggregated-quality-read");
    let values = object(json!({"item_id": "aggregated-quality-read", "amount": 0}));
    let mut observed = seed_observed_cell(vec![quality_type], &[(&key, &values)]);
    let version = observed.load(&key).expect("seeded fact").version;
    let slice = load_slice(&observed, [key.clone()]).expect("one-key shared slice");

    let mut source_a = source_provenance();
    source_a.mapping_version = MappingVersion("map_a@1".to_owned());
    source_a.transform = Some("map_a.header".to_owned());
    let mut source_b = source_a.clone();
    source_b.mapping_version = MappingVersion("map_b@1".to_owned());
    source_b.transform = Some("map_b.header".to_owned());

    let prepare = |id, source| prepare_observed_parts(&catalog, &slice, &key, &values, id, source);
    let (commit, mut authorization) = prepare("aggregate-map-a", &source_a);
    for (id, source) in [
        ("aggregate-map-a", &source_a),
        ("aggregate-map-b", &source_b),
    ] {
        let (_, sealed) = prepare(id, source);
        authorization.merge(sealed);
    }
    authorization.retain_read_findings(&commit.reads, &commit.writes, &slice);
    assert!(authorization.validates(&commit));

    observed
        .commit_observed(commit, authorization)
        .expect("shared CAS read admits each distinct sealed proof once");
    assert_eq!(observed.load(&key).expect("fact remains").version, version);
    let findings = last_entry_findings(&observed);
    assert_eq!(findings.len(), 2, "exact duplicate was folded only once");
    let mapping_versions: BTreeSet<_> = findings
        .iter()
        .filter_map(|finding| finding.provenance.first())
        .map(|lineage| lineage.provenance.mapping_version.0.as_str())
        .collect();
    assert_eq!(mapping_versions, BTreeSet::from(["map_a@1", "map_b@1"]));
    for (mapping, expected_turn) in [
        ("map_a@1", "aggregate-map-a"),
        ("map_b@1", "aggregate-map-b"),
    ] {
        assert_eq!(
            findings
                .iter()
                .find(|finding| finding.provenance[0].provenance.mapping_version.0 == mapping)
                .expect("mapping finding")
                .provenance[0]
                .observation_ids,
            vec![expected_turn.to_owned()]
        );
    }
}

#[test]
fn retained_observation_authority_matches_only_the_final_read_or_write() {
    let types = vec![quality_item_type()];
    let catalog = TypeCatalog::new(&types);
    for final_write in [false, true] {
        let key = FactKey::new(ITEM, "retained-authority");
        let valid = object(json!({"item_id": key.key, "amount": 1}));
        let invalid = object(json!({"item_id": key.key, "amount": 0}));
        let mut cell = seed_observed_cell(types.clone(), &[(&key, &valid)]);
        let initial_slice = load_slice(&cell, [key.clone()]).unwrap();
        let mut working = initial_slice.clone();
        let mut authority = ObservationAuthorization::empty();
        let mut final_commit = CellCommit::empty();
        for (next, id, mapping) in [
            (&invalid, "first", "map_b_first@1"),
            (
                if final_write { &valid } else { &invalid },
                "middle",
                "map_a@1",
            ),
            (
                if final_write { &invalid } else { &valid },
                "last",
                "map_b_final@1",
            ),
        ] {
            let mut provenance = source_provenance();
            if final_write {
                provenance.mapping_version = MappingVersion(mapping.into());
            }
            let (proposal, sealed) =
                prepare_observed_parts(&catalog, &working, &key, next, id, &provenance);
            if id == "middle" && !final_write {
                assert_eq!(
                    proposal.writes,
                    [],
                    "unchanged invalid values record a read finding"
                );
            }
            final_commit = proposal;
            authority.merge(sealed);
            working = slice_with_values(&working, &key, next);
        }
        let commit = if final_write {
            final_commit
        } else {
            CellCommit {
                reads: vec![FactExpectation {
                    key: key.clone(),
                    expected: initial_slice[&key].version,
                }],
                ..CellCommit::empty()
            }
        };
        authority.retain_writes(&commit.writes);
        authority.retain_read_findings(&commit.reads, &commit.writes, &working);
        assert!(authority.validates(&commit));
        assert_eq!(authority.finding_count(), usize::from(final_write));
        cell.commit_observed(commit, authority).unwrap();
        let findings = last_entry_findings(&cell);
        assert_eq!(findings.len(), usize::from(final_write));
        if final_write {
            assert_eq!(
                findings[0].provenance[0].provenance.mapping_version.0,
                "map_b_final@1"
            );
        } else {
            assert!(
                cell.ledger()
                    .iter()
                    .flat_map(|entry| &entry.events)
                    .all(|event| !matches!(event, ObservationEvent::DataQualityFinding { .. }))
            );
        }
    }
}

#[test]
fn guarded_read_states_share_commit_fuel_per_distinct_state() {
    const AUTHORITY_COUNT: usize = 6;
    let fuel_limit = EvaluationBudget::default().units();
    let text_bytes = usize::try_from(fuel_limit / 10).expect("fuel fixture fits platform");
    let (quality_type, values) =
        fuel_fixture_with_class(false, norn_ir::ConstraintClass::Quality, text_bytes);
    let types = vec![quality_type];
    let catalog = TypeCatalog::new(&types);

    for distinct_keys in [false, true] {
        let keys: Vec<_> = if distinct_keys {
            (0..AUTHORITY_COUNT)
                .map(|index| FactKey::new(FUEL_ITEM, format!("independent-read-{index}")))
                .collect()
        } else {
            vec![FactKey::new(FUEL_ITEM, "shared-quality-read")]
        };
        let entries: Vec<_> = keys.iter().map(|key| (key, &values)).collect();
        let mut observed = seed_observed_cell(types.clone(), &entries);
        let slice = load_slice(&observed, keys.clone()).expect("shared slice");
        let mut aggregate_commit = None;
        let mut authorization = ObservationAuthorization::empty();

        for index in 0..AUTHORITY_COUNT {
            let key = if distinct_keys {
                &keys[index]
            } else {
                &keys[0]
            };
            let mut provenance = source_provenance();
            provenance.mapping_version = MappingVersion(format!("map_{index}@1"));
            provenance.transform = Some(format!("map_{index}.payload"));
            let (part_commit, part_auth) = prepare_observed_parts(
                &catalog,
                &slice,
                key,
                &values,
                &format!("guarded-read-{index}"),
                &provenance,
            );
            assert_eq!(part_commit.writes, []);
            if aggregate_commit.is_none() {
                aggregate_commit = Some(part_commit);
            }
            authorization.merge(part_auth);
        }

        let commit = aggregate_commit.expect("at least one prepared authority");
        authorization.retain_read_findings(&commit.reads, &commit.writes, &slice);
        assert!(authorization.validates(&commit));

        if distinct_keys {
            let prior_entries = observed.ledger().len();
            let error = observed.commit_observed(commit, authorization).unwrap_err();
            assert_eq!(error.code(), "commit.invariant_budget_exceeded");
            assert!(matches!(
                error,
                CommitError::InvariantBudgetExceeded { limit, .. } if limit == fuel_limit
            ));
            assert_eq!(observed.ledger().len(), prior_entries);
            for key in keys {
                assert_eq!(observed.load(&key).unwrap().values, Some(values.clone()));
            }
        } else {
            observed
                .commit_observed(commit, authorization)
                .expect("one guarded state is evaluated once for all source authorities");
            let findings = last_entry_findings(&observed);
            assert_eq!(findings.len(), AUTHORITY_COUNT);
            let mapping_versions: BTreeSet<_> = findings
                .iter()
                .filter_map(|finding| finding.provenance.first())
                .map(|lineage| lineage.provenance.mapping_version.0.as_str())
                .collect();
            assert_eq!(mapping_versions.len(), AUTHORITY_COUNT);
        }
    }
}

#[test]
fn read_only_findings_refuse_on_catalog_change_or_stale_cas() {
    for (case_id, mutate_catalog, expected_code) in [
        ("catalog-changed", true, "commit.observation_authorization"),
        ("stale-finding-cas", false, "commit.conflict"),
    ] {
        let quality_type = quality_item_type();
        let catalog_types = vec![quality_type.clone()];
        let catalog = TypeCatalog::new(&catalog_types);
        let key = FactKey::new(ITEM, case_id);
        let values = object(json!({"item_id": case_id, "amount": 0}));
        let mut cell = seed_observed_cell(Vec::new(), &[(&key, &values)]);
        if !mutate_catalog {
            cell = cell.with_types(vec![quality_type.clone()]);
        }

        let slice = load_slice(&cell, [key.clone()]).expect("one-key slice");
        let (commit, authorization) = prepare_observed_parts(
            &catalog,
            &slice,
            &key,
            &values,
            case_id,
            &source_provenance(),
        );
        assert_eq!(commit.writes, []);

        if mutate_catalog {
            let mut integrity_type = quality_type;
            integrity_type.invariants[0].classification = norn_ir::ConstraintClass::Integrity;
            cell = cell.with_types(vec![integrity_type]);
        } else {
            let current_version = cell.load(&key).unwrap().version;
            cell.commit(put_commit(
                key,
                current_version,
                object(json!({"item_id": case_id, "amount": -1})),
            ))
            .expect("quality violations remain admissible on commands");
        }

        let prior_entries = cell.ledger().len();
        let error = cell.commit_observed(commit, authorization).unwrap_err();
        assert_eq!(error.code(), expected_code, "{case_id}");
        assert_eq!(cell.ledger().len(), prior_entries, "{case_id}");
    }
}

#[test]
fn season_window_invariant_admits_leap_and_equal_dates_and_refuses_reversed_dates() {
    let types = vec![season_type()];
    let mut cell: CommandCell = MemoryCell::new(|_| JsonObject::new()).with_types(types);

    let mut accepted = Vec::new();
    for (key_name, start, end) in [
        ("leap-crossing", "2024-02-29", "2024-03-01"),
        ("equal-dates", "2024-02-29", "2024-02-29"),
    ] {
        let key = FactKey::new(SEASON_ITEM, key_name);
        cell.commit(create_commit(
            key.clone(),
            object(json!({
                "season_start": start,
                "season_end": end
            })),
        ))
        .expect("ordered and equal season dates satisfy the invariant");
        accepted.push((key.clone(), cell.load(&key).unwrap()));
    }

    let reversed = FactKey::new(SEASON_ITEM, "reversed-dates");
    let ledger_len = cell.ledger().len();
    let error = cell
        .commit(create_commit(
            reversed.clone(),
            object(json!({
                "season_start": "2024-03-01",
                "season_end": "2024-02-29"
            })),
        ))
        .expect_err("a season end before its start must be refused");

    assert!(matches!(
        error,
        CommitError::InvariantViolation {
            owner: InvariantOwner::Object(ref owner),
            ref id,
            outcome,
            ..
        } if owner.as_str() == SEASON_ITEM
            && id.as_str() == "season_window"
            && outcome.as_ref() == &DataQualityOutcome::NotSatisfied
    ));
    assert!(cell.load(&reversed).unwrap().values.is_none());
    assert_eq!(cell.ledger().len(), ledger_len);
    assert_eq!(cell.outbox(), []);
    assert_eq!(cell.timers().len(), 0);
    for (key, before) in accepted {
        assert_eq!(cell.load(&key).unwrap(), before);
    }
}

#[test]
fn omitted_nullable_default_is_evaluated_and_observed_value_is_retained() {
    let object_type = negative_default_type();
    let catalog = TypeCatalog::new(std::slice::from_ref(&object_type));
    let key = FactKey::new(ITEM, "negative-default");
    let mut command_cell = new_cell().with_types(vec![object_type.clone()]);
    let error = command_cell
        .commit(create_commit(key.clone(), JsonObject::new()))
        .expect_err("the effective -1 default violates the invariant");
    assert_eq!(error.code(), "commit.invariant_violation");
    assert!(matches!(
        error,
        CommitError::InvariantViolation {
            ref id,
            outcome,
            ..
        } if id.as_str() == "nonnegative_amount"
            && outcome.as_ref() == &DataQualityOutcome::NotSatisfied
    ));
    assert!(command_cell.load(&key).unwrap().values.is_none());
    assert_eq!(command_cell.ledger(), []);

    // Seed a legacy/incomplete host value before attaching the model. The
    // observation path must materialize the same default, report the finding,
    // and retain exactly that value.
    let mut observation_cell: ObservationCell = MemoryCell::new(|_| JsonObject::new());
    observation_cell
        .commit(create_commit(key.clone(), JsonObject::new()))
        .expect("seed incomplete pre-model value");
    observation_cell = observation_cell.with_types(vec![object_type.clone()]);
    let slice = load_slice(&observation_cell, [key.clone()]).expect("loads existing value");
    let provenance = source_provenance();
    let empty_observed = JsonObject::new();
    let snapshot = observed_snapshot(&key, &empty_observed, &[], &provenance);
    commit_observed_snapshot(
        &mut observation_cell,
        &catalog,
        &slice,
        &turn("turn-negative-default-observation"),
        snapshot,
    )
    .expect("observed data is retained with a quality finding");
    assert_eq!(
        observation_cell.load(&key).unwrap().values,
        Some(object(json!({"amount": -1})))
    );
    let entry = observation_cell
        .ledger()
        .last()
        .expect("observation ledger entry");
    assert!(matches!(
        entry.events.iter().find(|event| matches!(event, ObservationEvent::DataQualityFinding { .. })),
        Some(ObservationEvent::DataQualityFinding { fact })
            if matches!(
                    &fact.rule_ref,
                    DataQualityRuleRef::Invariant {
                        owner: InvariantOwner::Object(owner),
                        invariant_id,
                        ..
                    } if owner.as_str() == ITEM && invariant_id.as_str() == "nonnegative_amount"
                )
                && fact.subjects == vec![DataQualitySubject::new(
                    ObjectTypeName(ITEM.to_owned()),
                    key.key.clone(),
                )]
                && fact.severity == DataQualitySeverity::Error
                && fact.outcome == DataQualityOutcome::NotSatisfied
    ));
}

fn assert_numeric_defaults(amount: u32, cents: u32, referenced: bool) {
    let count = json!({"kind":"integer"});
    let decimal = json!({"kind":"decimal", "scale":2});
    let property_types: Vec<PropertyTypeDef> = serde_json::from_value(json!([
        {"name":"shared.count", "type":count}, {"name":"shared.rate", "type":decimal},
    ]))
    .unwrap();
    let rate = format!("{}.{:02}", cents / 100, cents % 100);
    let [amount_type, rate_type] = if referenced {
        [
            json!({"kind":"ref", "name":"shared.count"}),
            json!({"kind":"ref", "name":"shared.rate"}),
        ]
    } else {
        [count, decimal]
    };
    let definition: ObjectTypeDef = serde_json::from_value(json!({
        "name":"test.NumericDefaults",
        "properties":[
            {"id":"amount", "type":amount_type, "default":amount.to_string()},
            {"id":"rate", "type":rate_type, "default":rate},
        ],
        "invariants":[
            {"id":"exact_amount", "expression":format!("self.amount == {amount}"), "message":"amount mismatch"},
            {"id":"exact_rate", "expression":format!("self.rate == {rate}"), "message":"rate mismatch"},
        ],
    })).unwrap();
    let key = FactKey::new(definition.name.as_str(), "row");
    let catalog = TypeCatalog::new([&definition]).with_property_types(&property_types);
    let expected = JsonObject::from([
        ("amount".into(), RuntimeValue::from(i64::from(amount))),
        (
            "rate".into(),
            RuntimeValue::Number(norn_ir::Decimal::parse(&rate).unwrap()),
        ),
    ]);
    assert_eq!(
        norn_checker::check_property_type_defs(&property_types, &BTreeSet::new()),
        []
    );
    assert_eq!(
        catalog
            .effective_object_values(&key.object_type, &JsonObject::new())
            .unwrap(),
        expected
    );
    let mut budget = TurnFuel::new(norn_kernel::invariant_evaluation_budget());
    assert_eq!(
        norn_kernel::evaluate_invariants(&catalog, &key, &JsonObject::new(), &mut budget).unwrap(),
        []
    );
    let mut cell = new_cell()
        .with_types(vec![definition])
        .with_property_types(property_types);
    cell.commit(create_commit(key.clone(), JsonObject::new()))
        .unwrap();
    assert_eq!(cell.load(&key).unwrap().values, Some(expected));
}

#[test]
fn numeric_defaults_are_exact_and_missing_or_cyclic_references_fail_closed() {
    for referenced in [false, true] {
        assert_numeric_defaults(1, 1250, referenced);
    }
    hegel::Hegel::new(|tc| {
        assert_numeric_defaults(
            tc.draw(gs::integers::<u32>().max_value(10_000)),
            tc.draw(gs::integers::<u32>().max_value(1_000_099)),
            tc.draw(gs::booleans()),
        );
    })
    .run();

    let cyclic: Vec<PropertyTypeDef> = serde_json::from_value(json!([
        {"name":"shared.first", "type":{"kind":"ref", "name":"shared.second"}},
        {"name":"shared.second", "type":{"kind":"ref", "name":"shared.first"}},
    ]))
    .unwrap();
    for (name, property_types) in [
        ("shared.missing", &[][..]),
        ("shared.first", cyclic.as_slice()),
    ] {
        let definition: ObjectTypeDef = serde_json::from_value(json!({
            "name":"test.BrokenNumericDefault",
            "properties":[{"id":"amount", "type":{"kind":"ref", "name":name}, "default":"1"}],
        }))
        .unwrap();
        let catalog = TypeCatalog::new([&definition]).with_property_types(property_types);
        assert!(
            catalog
                .effective_object_values(&definition.name, &JsonObject::new())
                .is_err(),
            "{name}"
        );
    }
}

#[test]
fn missing_runtime_interface_metadata_fails_closed() {
    let (types, _) = definitions();
    let mut cell = new_cell().with_types(types);
    let error = cell
        .commit(create_commit(
            FactKey::new(ITEM, "missing-interface"),
            object(json!({"item_id": "present", "amount": 1, "status": "draft"})),
        ))
        .unwrap_err();
    assert_eq!(error.code(), "commit.invariant_model");
    assert_eq!(cell.ledger(), []);
}

#[derive(Clone, Copy, Debug)]
enum InvariantWrite {
    Action(i64),
    Decision(i64),
    Fold(i64),
    Approve(bool),
    Unnamed,
}

fn assert_invariant_history(writes: &[(bool, InvariantWrite)]) {
    use InvariantWrite::{Action, Approve, Decision, Fold, Unnamed};

    let (types, interfaces) = definitions();
    let catalog = catalog(&types, &interfaces);
    let mut cell = cell();
    let upsert = action("upsert_input_object");
    let approve = action("fire_transition");
    let keys = [FactKey::new(ITEM, "base"), FactKey::new(SUBTYPE, "special")];
    let mut amounts = [None, None];
    let mut renamed = [false, false];
    let mut versions = [FactVersion::ABSENT; 2];
    let mut commands = 0;
    let mut timers = 0;

    for (index, &(subtype, write)) in writes.iter().enumerate() {
        let slot = usize::from(subtype);
        let target = &keys[slot];
        let id = &target.key;
        let ty = target.object_type.as_str();
        let current = amounts[slot];
        let attempt = format!("write-{index}");
        let mut action_record = None;
        let command = matches!(write, Action(_) | Approve(true));
        let next = match write {
            Action(value) | Decision(value) | Fold(value) => value,
            Approve(_) | Unnamed => current.unwrap_or(5),
        };
        let object_owner = |name: &str| InvariantOwner::Object(ObjectTypeName(name.into()));
        let issue = match write {
            Approve(_) => Some((object_owner(ITEM), "not_approved")),
            Unnamed => Some((
                InvariantOwner::Interface(norn_ir::InterfaceName(INTERFACE.into())),
                "named_item",
            )),
            _ if next <= 0 => Some((object_owner(ITEM), "positive_amount")),
            _ if subtype && next >= 100 => Some((object_owner(SUBTYPE), "below_limit")),
            Action(_) | Decision(_) | Fold(_) => None,
        };
        let before = cell.ledger().len();
        let (result, attempt_id) = if command {
            let (action, input) = if matches!(write, Approve(_)) {
                (&approve, json!({"item_id":id}))
            } else {
                (&upsert, json!({"item_id":id, "amount":next}))
            };
            let mut request = action_call(action, input, &attempt, &attempt);
            request.object_type = Some(ObjectTypeName(ty.into()));
            let attempt_id = format!("{}/{attempt}", action.action_id);
            action_record = Some(FactKey::new(norn_kernel::ACTION_CALL_TYPE, &attempt_id));
            let result = match commit_action(&mut cell, &catalog, &request, &AllowAction) {
                Ok(norn_kernel::ActionOutcome::Committed { receipt, .. }) => Ok(receipt),
                Err(ActionRefusal::Decision(refusal)) => Err(refusal),
                other => panic!("unexpected action outcome for {write:?}: {other:?}"),
            };
            (result, attempt_id)
        } else {
            let set = |property: &str, value: Value| json!({"op":"set", "objectType":ty, "key":id, "property":property, "value":value});
            let facts = match write {
                Approve(_) => json!([{"op":"transition", "objectType":ty, "key":id,
                                     "lifecycle":"status", "transition":"approve"}]),
                Unnamed => json!([{"op":"create", "objectType":ty, "key":id,
                                     "values":{"item_id":"", "amount":next}}]),
                Fold(_) => json!([
                    set("amount", json!(0)),
                    set("item_id", json!("renamed")),
                    set("amount", json!(next)),
                ]),
                Decision(_) if current.is_some() => json!([set("amount", json!(next))]),
                Decision(_) => json!([{"op":"create", "objectType":ty, "key":id,
                                      "values":{"item_id":id, "amount":next}}]),
                Action(_) => unreachable!(),
            };
            let slice = load_slice(&cell, current.map(|_| target.clone())).unwrap();
            let mut proposal = output(&facts, true);
            proposal.timers[0].insert("timerId".to_owned(), RuntimeValue::from(attempt.as_str()));
            let result = commit_decision(&mut cell, &catalog, &slice, &turn(&attempt), &proposal);
            (result, attempt)
        };
        if let Some((ref owner, invariant)) = issue {
            let refusal = result.expect_err("the invalid final state must refuse");
            assert_eq!(refusal.code(), "decision.invariant_violation");
            assert!(
                matches!(
                    refusal,
                    DecisionRefusal::InvariantViolation { key, owner: refused_owner, id, outcome, .. }
                        if key.as_ref() == target && &refused_owner == owner
                            && id.as_str() == invariant && *outcome == DataQualityOutcome::NotSatisfied
                ),
                "{attempt_id}: {write:?}"
            );
            assert_refusal_record(&cell, before, target, owner, invariant, &attempt_id);
        } else {
            let receipt = result.expect("the valid final state must commit");
            assert_eq!(cell.ledger().len(), before + 1);
            assert_eq!(receipt.written.len(), 1 + usize::from(command));
            assert!(
                !cell
                    .ledger()
                    .last()
                    .unwrap()
                    .events
                    .iter()
                    .any(|event| matches!(event, FactEvent::InvariantRefused { .. }))
            );
            amounts[slot] = Some(next);
            if matches!(write, Fold(_) | Action(_)) {
                renamed[slot] = matches!(write, Fold(_));
            }
            versions[slot] = versions[slot].checked_next().unwrap();
            commands += 1;
            timers += usize::from(!command);
        }
        if let Some(record) = action_record {
            assert_eq!(cell.load(&record).unwrap().exists(), issue.is_none());
        }
        assert_eq!(cell.outbox().len(), commands, "{write:?}");
        assert_eq!(cell.timers().len(), timers, "{write:?}");
        for (index, key) in keys.iter().enumerate() {
            let expected = amounts[index].map(|amount| {
                object(json!({
                    "item_id": if renamed[index] { "renamed" } else { key.key.as_str() },
                    "amount": amount,
                    "status": "draft",
                }))
            });
            let state = cell.load(key).unwrap();
            assert_eq!(state.version, versions[index], "{key:?}");
            assert_eq!(state.values, expected, "{key:?}");
        }
    }
}

#[test]
fn invariant_history_admits_only_the_final_valid_state_and_journals_one_refusal() {
    use InvariantWrite::{Action, Approve, Decision, Fold, Unnamed};

    assert_invariant_history(&[
        (false, Decision(0)),
        (false, Action(0)),
        (true, Unnamed),
        (true, Decision(100)),
        (false, Decision(12)),
        (false, Decision(0)),
        (false, Action(0)),
        (false, Approve(false)),
        (false, Approve(true)),
        (false, Fold(5)),
    ]);
    hegel::Hegel::new(|tc| {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(18));
        let mut writes = vec![(false, Decision(7)), (true, Decision(8))];
        for _ in 0..count {
            let subtype = tc.draw(gs::booleans());
            let amount = tc.draw(gs::integers::<i64>().min_value(-10_000).max_value(10_000));
            let write = tc.draw(gs::sampled_from(vec![
                Action(amount),
                Decision(amount),
                Fold(amount),
                Approve(true),
                Approve(false),
            ]));
            writes.push((subtype, write));
        }
        assert_invariant_history(&writes);
    })
    .run();
}

#[test]
fn action_numeric_strings_are_canonical_before_invariants_and_storage() {
    let base_type: ObjectTypeDef = serde_json::from_value(json!({
        "name": NUMERIC_STRING_BASE,
        "properties": [
            {"id": "item_id", "type": {"kind": "text"}},
            {"id": "amount", "type": {"kind": "integer"}},
            {"id": "rate", "type": {"kind": "decimal", "scale": 2}},
            {
                "id": "status",
                "type": {"kind": "enum", "values": [
                    {"value": "draft"}, {"value": "submitted"}
                ]},
                "default": "draft"
            }
        ],
        "lifecycles": [{
            "property": "status",
            "initial": ["draft"],
            "transitions": [{"id": "submit", "from": ["draft"], "to": "submitted"}]
        }]
    }))
    .expect("numeric string base type");
    let numeric_string_type: ObjectTypeDef = serde_json::from_value(json!({
        "name": NUMERIC_STRING_ITEM,
        "extends": NUMERIC_STRING_BASE,
        "properties": [{
            "id": "status",
            "type": {"kind": "enum", "values": [{"value": "draft"}]}
        }],
        "invariants": [
            {
                "id": "amount_not_negative_one",
                "expression": "self.amount != -1",
                "message": "amount cannot be negative one"
            },
            {
                "id": "rate_not_negative_one_point_two_five",
                "expression": "self.rate != -1.25",
                "message": "rate cannot be negative one point two five"
            }
        ]
    }))
    .expect("numeric string object type");
    let types = [base_type, numeric_string_type];
    let catalog = TypeCatalog::new(&types);
    let mut cell = new_cell().with_types(types.to_vec());
    let action = numeric_string_action();

    for (key, input, invariant_id) in [
        (
            "negative-integer-string",
            json!({"item_id": "negative-integer-string", "amount": "-1", "rate": "1.25"}),
            "amount_not_negative_one",
        ),
        (
            "negative-decimal-string",
            json!({"item_id": "negative-decimal-string", "amount": "4", "rate": "-1.25"}),
            "rate_not_negative_one_point_two_five",
        ),
    ] {
        let key = FactKey::new(NUMERIC_STRING_ITEM, key);
        let before = cell.ledger().len();
        let refusal = commit_action(
            &mut cell,
            &catalog,
            &numeric_string_action_call(&action, input, &key.key, &key.key),
            &AllowAction,
        )
        .expect_err("a forbidden numeric string must be checked as its persisted number");
        assert_eq!(refusal.code(), "decision.invariant_violation");
        assert!(matches!(
            &refusal,
            ActionRefusal::Decision(DecisionRefusal::InvariantViolation {
                owner: InvariantOwner::Object(owner),
                id,
                outcome,
                ..
            }) if owner.as_str() == NUMERIC_STRING_ITEM
                && id.as_str() == invariant_id
                && outcome.as_ref() == &DataQualityOutcome::NotSatisfied
        ));
        assert!(cell.load(&key).unwrap().values.is_none());
        assert_eq!(cell.outbox(), []);
        assert!(cell.timers().is_empty());
        assert_refusal_record(
            &cell,
            before,
            &key,
            &InvariantOwner::Object(ObjectTypeName(NUMERIC_STRING_ITEM.to_owned())),
            invariant_id,
            &format!("invariant.upsert_numeric_string/{}", key.key),
        );
    }

    let accepted_key = FactKey::new(NUMERIC_STRING_ITEM, "positive-numeric-strings");
    commit_action(
        &mut cell,
        &catalog,
        &numeric_string_action_call(
            &action,
            json!({"item_id": accepted_key.key, "amount": "7", "rate": "12.50"}),
            "positive-numeric-strings",
            "positive-numeric-strings",
        ),
        &AllowAction,
    )
    .expect("valid numeric strings are accepted");
    assert_eq!(
        cell.load(&accepted_key).unwrap().values,
        Some(JsonObject::from([
            (
                "item_id".to_owned(),
                RuntimeValue::String("positive-numeric-strings".to_owned()),
            ),
            (
                "amount".to_owned(),
                RuntimeValue::Number(norn_ir::Decimal::parse("7").unwrap()),
            ),
            (
                "rate".to_owned(),
                RuntimeValue::Number(norn_ir::Decimal::parse("12.50").unwrap()),
            ),
            (
                "status".to_owned(),
                RuntimeValue::String("draft".to_owned()),
            ),
        ]))
    );
}

fn source_provenance() -> InstanceProvenance {
    InstanceProvenance {
        source_fields: Vec::new(),
        markings: Vec::new(),
        source: SourceRecordRef::new("ERPNext", "Item/ITEM-42"),
        mapping_version: MappingVersion("erpnext.item@4".to_owned()),
        transform: Some("item.attributes".to_owned()),
        observed_at: Some(UtcTimestamp("2026-10-04T12:00:00Z".to_owned())),
        recorded_at: UtcTimestamp("2026-10-05T00:00:00Z".to_owned()),
        upstream: vec![FactRef::new("erp.SourceRecord", "source-head", 42)],
    }
}

fn delivery_provenance() -> Provenance {
    Provenance {
        source: "ERPNext".to_owned(),
        source_id: "Item/ITEM-42".to_owned(),
        observed_at: LogicalTime::from_millis(1_000),
        mapping_version: "erpnext.item@4".to_owned(),
    }
}

fn fuel_fixture(should_satisfy: bool) -> (ObjectTypeDef, JsonObject) {
    let fuel_limit = EvaluationBudget::default().units();
    let text_bytes = usize::try_from(fuel_limit / 10).expect("fuel fixture fits platform");
    fuel_fixture_with_class(
        should_satisfy,
        norn_ir::ConstraintClass::Integrity,
        text_bytes,
    )
}

fn fuel_fixture_with_class(
    should_satisfy: bool,
    classification: norn_ir::ConstraintClass,
    text_bytes: usize,
) -> (ObjectTypeDef, JsonObject) {
    let expected_length = text_bytes
        .checked_mul(2)
        .expect("two fuel strings fit in usize");
    let comparison_length = if should_satisfy {
        expected_length
    } else {
        expected_length + 1
    };
    let expression = format!("len(self.payload) + len(self.auxiliary) == {comparison_length}");
    let mut object_type: ObjectTypeDef = serde_json::from_value(json!({
        "name": FUEL_ITEM,
        "properties": [
            {"id": "record_id", "type": {"kind": "text"}},
            {"id": "payload", "type": {"kind": "text"}},
            {"id": "auxiliary", "type": {"kind": "text"}}
        ],
        "invariants": [{
            "id": "payload_lengths",
            "expression": expression,
            "message": "both payloads must have the expected length"
        }]
    }))
    .expect("fuel object type");
    object_type.invariants[0].classification = classification;
    let values = object(json!({
        "record_id": "fuel-fixture",
        "payload": "p".repeat(text_bytes),
        "auxiliary": "a".repeat(text_bytes)
    }));
    (object_type, values)
}

const FUEL_BATCH_SIZE: usize = 6;

fn fuel_keys(prefix: &str) -> [FactKey; FUEL_BATCH_SIZE] {
    std::array::from_fn(|index| FactKey::new(FUEL_ITEM, format!("{prefix}-{index}")))
}

fn fuel_writes(keys: &[FactKey], values: &JsonObject) -> Vec<FactWrite> {
    keys.iter()
        .cloned()
        .map(|key| put_fact(key, FactVersion::ABSENT, values.clone()))
        .collect()
}

fn assert_fuel_refusal<E: 'static>(
    cell: &MemoryCell<E, JsonObject, JsonObject>,
    error: &CommitError<std::convert::Infallible>,
    keys: &[FactKey],
    prior_entries: usize,
) {
    assert_eq!(error.code(), "commit.invariant_budget_exceeded");
    assert!(
        matches!(error, CommitError::InvariantBudgetExceeded { limit, .. }
        if *limit == EvaluationBudget::default().units())
    );
    assert_eq!(cell.ledger().len(), prior_entries);
    for key in keys {
        assert!(!cell.load(key).unwrap().exists());
    }
    assert_eq!(cell.outbox(), []);
    assert!(cell.timers().is_empty());
}

#[test]
fn raw_commit_uses_one_cumulative_invariant_fuel_budget() {
    let (definition, values) = fuel_fixture(true);
    let mut cell = new_cell().with_types(vec![definition]);
    let keys = fuel_keys("raw");
    cell.commit(create_commit(
        FactKey::new(FUEL_ITEM, "single"),
        values.clone(),
    ))
    .unwrap();
    let error = cell
        .commit(CellCommit {
            writes: fuel_writes(&keys, &values),
            events: vec![FactEvent::Created {
                key: keys[0].clone(),
                values,
            }],
            effects: vec![norn_kernel::Effect::Schedule(norn_kernel::Timer {
                id: norn_kernel::TimerId("fuel-refusal-timer".into()),
                due: LogicalTime::from_millis(1),
                payload: JsonObject::new(),
            })],
            ..CellCommit::empty()
        })
        .unwrap_err();
    assert_fuel_refusal(&cell, &error, &keys, 1);
}

#[test]
fn quality_invariants_consume_no_command_fuel_across_raw_decision_and_action_writes() {
    let bytes = usize::try_from(EvaluationBudget::default().units() / 10).unwrap();
    let (definition, values) =
        fuel_fixture_with_class(false, norn_ir::ConstraintClass::Quality, bytes);
    let definitions = [definition];
    let catalog = TypeCatalog::new(&definitions);
    let mut cell = new_cell().with_types(definitions.to_vec());

    for through_decision in [false, true] {
        let keys = fuel_keys(if through_decision { "decision" } else { "raw" });
        if through_decision {
            let facts = keys.iter().map(|key| {
                json!({"op":"create", "objectType":FUEL_ITEM, "key":key.key, "values":values})
            }).collect::<Vec<_>>();
            let slice = load_slice(&cell, []).unwrap();
            let proposal = output(&json!(facts), false);
            commit_decision(
                &mut cell,
                &catalog,
                &slice,
                &turn("quality-decision"),
                &proposal,
            )
            .unwrap();
        } else {
            cell.commit(commit_writes(fuel_writes(&keys, &values)))
                .unwrap();
        }
        for key in keys {
            assert_eq!(cell.load(&key).unwrap().values.as_ref(), Some(&values));
        }
    }

    let action = invariant_test_action(
        "invariant.upsert_fuel_item",
        FUEL_ITEM,
        "record_id",
        json!({"record_id":{"type":"string"},"payload":{"type":"string"},"auxiliary":{"type":"string"}}),
        &["record_id"],
        false,
    );
    let mut input = serde_json::to_value(&values).unwrap();
    input["record_id"] = json!("quality-action");
    let invocation = ActionCall {
        action_artifact_id: "invariant.test.fuel_action",
        object_type: Some(ObjectTypeName(FUEL_ITEM.into())),
        ..action_call(&action, input, "quality-action", "turn-quality-action-fuel")
    };
    commit_action(&mut cell, &catalog, &invocation, &AllowAction).unwrap();
    assert!(
        cell.load(&FactKey::new(FUEL_ITEM, "quality-action"))
            .unwrap()
            .exists()
    );
}

#[test]
fn observed_aggregate_shares_one_invariant_fuel_budget_and_commits_nothing_on_exhaustion() {
    let bytes = usize::try_from(EvaluationBudget::default().units() / 10).unwrap();
    let (definition, values) =
        fuel_fixture_with_class(false, norn_ir::ConstraintClass::Quality, bytes);
    let definitions = [definition];
    let catalog = TypeCatalog::new(&definitions);
    let mut cell: ObservationCell =
        MemoryCell::new(|_| JsonObject::new()).with_types(definitions.to_vec());
    let keys = fuel_keys("observed");
    let mut aggregate = CellCommit::empty();
    let mut authorization = ObservationAuthorization::empty();
    let provenance = source_provenance();
    for key in &keys {
        let slice = load_slice(&cell, [key.clone()]).unwrap();
        let snapshot = observed_snapshot(key, &values, &[], &provenance);
        let prepared =
            prepare_observed_snapshot(&catalog, &slice, &turn("observed-fuel"), snapshot).unwrap();
        let (part, authority) = prepared.into_parts();
        assert_eq!(part.writes.len(), 1);
        aggregate.writes.extend(part.writes);
        aggregate.events.extend(part.events);
        authorization.merge(authority);
    }
    let error = cell.commit_observed(aggregate, authorization).unwrap_err();
    assert_fuel_refusal(&cell, &error, &keys, 0);
}

#[test]
fn observed_findings_count_toward_the_existing_event_budget() {
    let limit = norn_kernel::EnvelopeLimits::V1.max_events;
    assert_eq!(limit, 32);
    // Leave room for the aggregate modification and observation receipt so
    // preparation reaches the two invariant findings before exceeding the cap.
    let changed_fields = usize::try_from(limit).unwrap() - 2;
    let extra_fields = changed_fields - 2;
    let mut properties = vec![
        json!({"id": "item_id", "type": {"kind": "text"}}),
        json!({"id": "amount", "type": {"kind": "integer"}}),
    ];
    let mut before = json!({"item_id": "source-id", "amount": 1});
    let mut after = json!({"item_id": "", "amount": 0});
    for index in 0..extra_fields {
        let id = format!("extra_{index}");
        properties.push(json!({"id": id, "type": {"kind": "text"}}));
        before[&id] = json!(format!("before_{index}"));
        after[&id] = json!(format!("after_{index}"));
    }
    let object_type: ObjectTypeDef = serde_json::from_value(json!({
        "name": ITEM,
        "properties": properties,
        "invariants": [
            {"id": "positive_amount", "expression": "self.amount > 0",
             "message": "amount must be positive"},
            {"id": "required_item_id", "expression": r#"self.item_id != """#,
             "message": "item id is required"}
        ]
    }))
    .unwrap();
    let types = vec![object_type];
    let catalog = TypeCatalog::new(&types);
    let key = FactKey::new(ITEM, "event-budget");
    let mut cell: CommandCell = MemoryCell::new(|_| JsonObject::new()).with_types(types.clone());
    cell.commit(create_commit(key.clone(), object(before)))
        .unwrap();
    let prior = cell.load(&key).unwrap();
    let slice = load_slice(&cell, [key.clone()]).unwrap();
    let after = object(after);
    let provenance = source_provenance();
    let refusal = prepare_observed_snapshot(
        &catalog,
        &slice,
        &turn("turn-event-budget"),
        observed_snapshot(&key, &after, &[], &provenance),
    )
    .unwrap_err();
    assert!(matches!(
        refusal,
        ObservationRefusal::EventLimit {
            limit: cap,
            actual
        } if cap == limit && actual == changed_fields + 4
    ));
    assert_eq!(cell.load(&key).unwrap(), prior);
    assert_eq!(cell.ledger().len(), 1);
    assert_eq!(cell.outbox(), []);
    assert_eq!(cell.timers().len(), 0);
}

#[test]
fn observed_snapshot_commits_versioned_finding_with_deterministic_provenance() {
    let (types, interfaces) = definitions();
    let catalog = catalog(&types, &interfaces);
    let mut cell = observation_cell();
    let delivery = Observed {
        id: ObservationId("item-observation-42".to_owned()),
        provenance: delivery_provenance(),
        input: JsonObject::new(),
    };
    assert!(cell.inject(delivery.clone()));
    let consumed = delivery.consumed();
    let mut turn = turn("turn-observed");
    turn.consumes = Some(consumed.clone());
    let key = FactKey::new(ITEM, "observed-invalid");
    let slice = load_slice(&cell, [key.clone()]).unwrap();
    let values = object(json!({"item_id": "", "amount": 9}));
    let provenance = source_provenance();
    let snapshot = observed_snapshot(&key, &values, &[], &provenance);
    let prepared = prepare_observed_snapshot(&catalog, &slice, &turn, snapshot)
        .expect("source data is retained for quality review");
    let replay = prepare_observed_snapshot(&catalog, &slice, &turn, snapshot)
        .expect("same observed head prepares deterministically");
    assert_eq!(prepared, replay);

    commit_observed_snapshot(&mut cell, &catalog, &slice, &turn, snapshot)
        .expect("authorized observation is committed with its finding");
    assert_eq!(
        cell.observe().unwrap(),
        None,
        "the source delivery was consumed"
    );
    let entry = cell.ledger().last().expect("observation ledger entry");
    assert_eq!(entry.consumed, Some(consumed));
    assert_eq!(entry.written.len(), 1);
    assert_eq!(cell.outbox(), []);
    assert_eq!(cell.timers().len(), 0);
    let Some(ObservationEvent::DataQualityFinding { fact }) = entry
        .events
        .iter()
        .find(|event| matches!(event, ObservationEvent::DataQualityFinding { .. }))
    else {
        panic!("observation emits its invariant finding");
    };
    assert_eq!(fact.schema_version, 2);
    assert_eq!(
        fact.subjects,
        vec![DataQualitySubject::new(
            ObjectTypeName(ITEM.to_owned()),
            "observed-invalid",
        )]
    );
    assert!(matches!(
        &fact.rule_ref,
        DataQualityRuleRef::Invariant {
            owner: InvariantOwner::Interface(owner),
            invariant_id,
            version,
            ..
        } if owner.as_str() == INTERFACE
            && invariant_id.as_str() == "named_item"
            && version.starts_with("sha256:")
    ));
    assert_eq!(fact.message, "item id is required");
    assert_eq!(fact.outcome, DataQualityOutcome::NotSatisfied);
    assert_eq!(
        fact.provenance,
        vec![DataQualityLineage::new(
            provenance.clone(),
            vec![turn.id.clone()],
        )]
    );
    assert_eq!(fact.provenance[0].provenance.upstream[0].version, 42);

    assert_eq!(
        catalog
            .classify_data_quality_rule(&fact.rule_ref)
            .expect("the emitted typed digest resolves"),
        norn_kernel::DataQualityRuleClassification::Integrity,
        "the kernel's explicitly stated default uses the same typed digest"
    );
    let mut changed_interfaces = interfaces.clone();
    changed_interfaces[0].invariants[0].classification = norn_ir::ConstraintClass::Quality;
    let changed_catalog = TypeCatalog::new(&types).with_interfaces(&changed_interfaces);
    assert_eq!(
        changed_catalog
            .classify_data_quality_rule(&fact.rule_ref)
            .expect("changed owner digest resolves as unverified"),
        norn_kernel::DataQualityRuleClassification::Unverified,
        "a classification change changes the typed owner digest"
    );
    let DataQualityRuleRef::Invariant { version, .. } = &fact.rule_ref else {
        panic!("invariant finding must retain a typed pin");
    };
    for (owner, invariant_id) in [
        (
            InvariantOwner::Object(ObjectTypeName(INTERFACE.into())),
            "named_item",
        ),
        (
            InvariantOwner::Interface(norn_ir::InterfaceName(INTERFACE.into())),
            "other_invariant",
        ),
    ] {
        let pin = DataQualityRuleRef::Invariant {
            owner,
            invariant_id: InvariantId(invariant_id.into()),
            version: version.clone(),
        };
        assert_eq!(
            catalog.classify_data_quality_rule(&pin).unwrap(),
            norn_kernel::DataQualityRuleClassification::Unverified
        );
    }
    for (version, expected) in [
        ("1", norn_kernel::DataQualityRuleClassification::Builtin),
        ("2", norn_kernel::DataQualityRuleClassification::Unverified),
    ] {
        let pin = DataQualityRuleRef::Builtin {
            id: "norn.temporal.property_validity".into(),
            version: version.into(),
        };
        assert_eq!(catalog.classify_data_quality_rule(&pin).unwrap(), expected);
    }
}

#[test]
fn observation_authorization_binds_its_write_and_does_not_exempt_other_writes() {
    for mutation in ["key", "version", "values", "extra_write", "provenance"] {
        let (types, interfaces) = definitions();
        let catalog = catalog(&types, &interfaces);
        let mut cell = observation_cell();
        let key = FactKey::new(ITEM, format!("tampered-{mutation}"));
        let slice = load_slice(&cell, [key.clone()]).unwrap();
        let values = object(json!({"item_id": "", "amount": 2}));
        let provenance = source_provenance();
        let prepared = prepare_observed_snapshot(
            &catalog,
            &slice,
            &turn("turn-tamper"),
            observed_snapshot(&key, &values, &[], &provenance),
        )
        .expect("prepare invalid source values for quality review");
        let (mut commit, authorization) = prepared.into_parts();
        match mutation {
            "key" => commit
                .writes
                .first_mut()
                .expect("prepared write")
                .key
                .key
                .push_str("-altered"),
            "version" => {
                commit.writes.first_mut().expect("prepared write").expected = FactVersion(1);
            }
            "values" => {
                let write = commit.writes.first_mut().expect("prepared write");
                let FactMutation::Put { values } = &mut write.mutation else {
                    panic!("observed write is a put")
                };
                values.insert(
                    "item_id".to_owned(),
                    RuntimeValue::String("made-valid".to_owned()),
                );
            }
            "extra_write" => commit.writes.push(put_fact(
                FactKey::new(ITEM, "unauthorized-extra"),
                FactVersion::ABSENT,
                object(json!({
                    "item_id": "unauthorized-extra", "amount": 0, "status": "draft"
                })),
            )),
            "provenance" => {
                let Some(ObservationEvent::ObservedFact { provenance, .. }) =
                    commit.events.first_mut()
                else {
                    panic!("prepared property write has a provenance event")
                };
                provenance.recorded_at = UtcTimestamp("2026-10-05T00:00:01Z".to_owned());
            }
            _ => unreachable!(),
        }
        let result = cell.commit_observed(commit, authorization);
        if mutation == "provenance" {
            result.expect("finding provenance comes from the opaque authorization");
            let entry = cell.ledger().last().expect("authorized observation entry");
            assert!(matches!(
                entry.events.iter().find(|event| matches!(event, ObservationEvent::DataQualityFinding { .. })),
                Some(ObservationEvent::DataQualityFinding { fact })
                    if fact.provenance[0].provenance == provenance
                        && fact.provenance[0].provenance.upstream[0].version == 42
            ));
            continue;
        }
        let error = result.unwrap_err();
        if mutation == "extra_write" {
            assert_eq!(error.code(), "commit.invariant_violation");
            assert!(matches!(
                error,
                CommitError::InvariantViolation {
                    key: ref refused,
                    owner: InvariantOwner::Object(ref owner),
                    ref id,
                    outcome,
                    ..
                } if refused.as_ref() == &FactKey::new(ITEM, "unauthorized-extra")
                    && owner.as_str() == ITEM
                    && id.as_str() == "positive_amount"
                    && outcome.as_ref() == &DataQualityOutcome::NotSatisfied
            ));
        } else {
            assert_eq!(
                error.code(),
                "commit.observation_authorization",
                "tampered {mutation}"
            );
        }
        assert!(cell.load(&key).unwrap().values.is_none());
        assert_eq!(cell.ledger(), []);
        assert_eq!(cell.outbox(), []);
        assert_eq!(cell.timers().len(), 0);
    }
}

#[test]
fn interface_diamond_retains_the_original_invariant_owner_at_commit() {
    let (mut types, mut interfaces) = definitions();
    for (name, parents) in [
        ("invariant.Left", vec![INTERFACE]),
        ("invariant.Right", vec![INTERFACE]),
        (
            "invariant.Diamond",
            vec!["invariant.Left", "invariant.Right"],
        ),
    ] {
        interfaces.push(serde_json::from_value(json!({"name":name,"extends":parents})).unwrap());
    }
    types[0].implements = vec![norn_ir::InterfaceName("invariant.Diamond".to_owned())];
    let catalog = catalog(&types, &interfaces);
    let mut cell = cell();
    let slice = load_slice(&cell, []).unwrap();
    let refusal = commit_decision(&mut cell, &catalog, &slice, &turn("diamond-invariant"),
        &output(&json!([{"op":"create","objectType":ITEM,"key":"empty","values":{"item_id":"","amount":5}}]), false))
        .unwrap_err();
    assert!(matches!(refusal, DecisionRefusal::InvariantViolation {
        owner: InvariantOwner::Interface(ref owner), ref id, ..
    } if owner.as_str() == INTERFACE && id.as_str() == "named_item"));
}

#[test]
fn concrete_implementers_of_child_interfaces_are_valid_parent_link_targets() {
    let source: ObjectTypeDef = serde_json::from_value(json!({"name":"invariant.Source","links":[{
        "id":"owner","target":"invariant.Parent","cardinality":{"to":"one","from":"many"}
    }]}))
    .unwrap();
    let target: ObjectTypeDef =
        serde_json::from_value(json!({"name":"invariant.Target","implements":["invariant.Child"]}))
            .unwrap();
    let interfaces: Vec<InterfaceDef> = serde_json::from_value(json!([
        {"name":"invariant.Parent"},{"name":"invariant.Child","extends":["invariant.Parent"]}
    ]))
    .unwrap();
    let mut cell = cell()
        .with_types(vec![source, target])
        .with_interfaces(interfaces);
    let source = FactKey::new("invariant.Source", "s");
    let target = FactKey::new("invariant.Target", "t");
    cell.commit(create_empty_commit([source.clone(), target.clone()]))
        .expect("objects commit");
    let key = LinkKey::new(source, "owner", target);
    cell.commit(commit_links(vec![crate::support::add_link(
        key.clone(),
        FactVersion::ABSENT,
        JsonObject::new(),
    )]))
    .expect("inherited parent membership admits link");
    assert!(cell.load_link(&key).unwrap().values.is_some());
}

fn property_domain_fixture(
    scale: u64,
    minimum: &str,
) -> (ObjectTypeDef, InterfaceDef, Vec<PropertyTypeDef>) {
    let value_type = json!({"kind":"ref","name":"test.amount"});
    (
        serde_json::from_value(json!({"name":"test.Quantity","implements":["test.Bounded"],"properties":[
            {"id":"amount","type":value_type},
            {"id":"reading","type":{"kind":"record","members":[{"id":"amount","type":value_type}]}}
        ]})).unwrap(),
        serde_json::from_value(json!({"name":"test.Bounded","properties":[
            {"id":"amount","type":value_type,"constraints":{"max":"10"}}
        ]})).unwrap(),
        vec![serde_json::from_value(json!({"name":"test.amount","type":{"kind":"decimal","scale":scale},"constraints":{"min":minimum}})).unwrap()],
    )
}

norn_testkit::proptest::proptest! {
    #[test]
    fn property_rule_pin_catalog_permutations_are_equivalent(reverse_types: bool, reverse_extensions: bool) {
        let (definition, interface, mut property_types) = property_domain_fixture(3,"0");
        let mut extra = property_types[0].clone();
        extra.name = norn_ir::PropertyTypeName("test.other".into());
        property_types.push(extra);
        let mut extensions: Vec<norn_ir::ObjectTypeExtension> = [("alpha", "first"), ("alpha", "second"), ("beta", "third")].into_iter().map(|(namespace, member)| {
            serde_json::from_value(json!({"namespace":namespace,"target":"test.Quantity",
                "properties":[{"id":format!("{namespace}__{member}"),"type":{"kind":"decimal","scale":3}}]})).unwrap()
        }).collect();
        let rule = TypeCatalog::new([&definition]).with_interfaces([&interface]).with_property_types(&property_types)
            .with_extensions(&extensions).property_domain_rule_ref(&definition.name,&norn_ir::PropertyId("reading".into())).unwrap();
        if reverse_types { property_types.reverse(); }
        if reverse_extensions { extensions.reverse(); }
        let permuted = TypeCatalog::new([&definition]).with_interfaces([&interface]).with_property_types(&property_types)
            .with_extensions(&extensions).property_domain_rule_ref(&definition.name,&norn_ir::PropertyId("reading".into())).unwrap();
        norn_testkit::proptest::prop_assert_eq!(rule,permuted);
    }

    #[test]
    fn property_rule_pin_generated_declaration_changes_invalidate_references(scale in 0_u64..9, changed in 0_u64..9) {
        norn_testkit::proptest::prop_assume!(scale != changed);
        let (definition, interface, property_types) = property_domain_fixture(scale,"0");
        let catalog = TypeCatalog::new([&definition]).with_interfaces([&interface]).with_property_types(&property_types);
        let rule = catalog.property_domain_rule_ref(&definition.name,&norn_ir::PropertyId("reading".into())).unwrap().unwrap();
        norn_testkit::proptest::prop_assert_eq!(catalog.classify_data_quality_rule(&rule).unwrap(), norn_kernel::DataQualityRuleClassification::Builtin);
        let (_,_,changed_types) = property_domain_fixture(changed,"0");
        let changed_catalog = TypeCatalog::new([&definition]).with_interfaces([&interface]).with_property_types(&changed_types);
        norn_testkit::proptest::prop_assert_eq!(changed_catalog.classify_data_quality_rule(&rule).unwrap(), norn_kernel::DataQualityRuleClassification::Unverified);
        let (_,_,changed_bounds) = property_domain_fixture(scale,"1");
        let changed_catalog = TypeCatalog::new([&definition]).with_interfaces([&interface]).with_property_types(&changed_bounds);
        norn_testkit::proptest::prop_assert_eq!(changed_catalog.classify_data_quality_rule(&rule).unwrap(), norn_kernel::DataQualityRuleClassification::Unverified);
        let mut changed_interface = interface.clone();
        changed_interface.properties[0].constraints.max = Some(norn_ir::DecimalLiteral("9".into()));
        let changed_catalog = TypeCatalog::new([&definition]).with_interfaces([&changed_interface]).with_property_types(&property_types);
        norn_testkit::proptest::prop_assert_eq!(changed_catalog.classify_data_quality_rule(&rule).unwrap(), norn_kernel::DataQualityRuleClassification::Unverified);
        let forged = DataQualityRuleRef::Builtin {id:norn_kernel::decision_commit::PROPERTY_DOMAIN_RULE_ID.into(),version:"free-text-is-not-a-pin".into()};
        norn_testkit::proptest::prop_assert_eq!(catalog.classify_data_quality_rule(&forged).unwrap(), norn_kernel::DataQualityRuleClassification::Unverified);
    }
}

#[test]
fn property_rule_pin_empty_catalog_forms_are_equivalent() {
    let definition: ObjectTypeDef =
        serde_json::from_value(json!({"name":"test.Simple","properties":[
            {"id":"amount","type":{"kind":"decimal","scale":3}}
        ]}))
        .unwrap();
    let catalog = TypeCatalog::new([&definition]);
    let rule = catalog
        .property_domain_rule_ref(&definition.name, &norn_ir::PropertyId("amount".into()))
        .unwrap()
        .unwrap();
    assert_eq!(
        TypeCatalog::new([&definition])
            .with_property_types(&[])
            .classify_data_quality_rule(&rule)
            .unwrap(),
        norn_kernel::DataQualityRuleClassification::Builtin
    );
}

#[test]
fn property_rule_pin_observations_are_classifiable_and_native_writes_refuse() {
    let (definition, interface, property_types) = property_domain_fixture(3, "0");
    let catalog = TypeCatalog::new([&definition])
        .with_interfaces([&interface])
        .with_property_types(&property_types);
    let mut cell: ObservationCell = MemoryCell::new(|_| JsonObject::new())
        .with_types(vec![definition.clone()])
        .with_interfaces(vec![interface.clone()])
        .with_property_types(property_types.clone());
    let key = FactKey::new("test.Quantity", "observed");
    let values = object(json!({"amount":1.2345,"reading":{"amount":1.2345}}));
    assert!(matches!(
        cell.commit(create_commit(key.clone(), values.clone())),
        Err(CommitError::InvariantViolation { .. })
    ));
    assert_eq!(cell.ledger(), []);
    let slice = load_slice(&cell, [key.clone()]).unwrap();
    let provenance = source_provenance();
    let snapshot = observed_snapshot(&key, &values, &[], &provenance);
    commit_observed_snapshot(
        &mut cell,
        &catalog,
        &slice,
        &turn("property-domain"),
        snapshot,
    )
    .unwrap();
    let findings: Vec<_> = cell
        .ledger()
        .last()
        .unwrap()
        .events
        .iter()
        .filter_map(|event| {
            if let ObservationEvent::DataQualityFinding { fact } = event {
                Some(fact)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(findings.len(), 2);
    for finding in findings {
        assert!(
            matches!(&finding.rule_ref, DataQualityRuleRef::Builtin {id,version} if id==norn_kernel::decision_commit::PROPERTY_DOMAIN_RULE_ID && version.starts_with("sha256:"))
        );
        assert_eq!(
            catalog
                .classify_data_quality_rule(&finding.rule_ref)
                .unwrap(),
            norn_kernel::DataQualityRuleClassification::Builtin
        );
    }
    assert!(cell.load(&key).unwrap().exists());
    assert_eq!(cell.outbox(), []);
}

#[test]
fn val_exact_invariants_admit_products_and_refuse_unqualified_division() {
    for (source, refused) in [
        ("self.amount * 0.1 > 0", false),
        ("self.amount / 3 > 0", true),
        ("self.amount * 0.000000000000000001 > 0", true),
    ] {
        let definition: ObjectTypeDef = serde_json::from_value(json!({
            "name": ITEM,
            "properties": [{"id":"amount", "type":{"kind":"decimal","scale":3}}],
            "invariants":[{"id":"exact_value", "expression":source, "message":"exact arithmetic required"}]
        })).expect("definition");
        let catalog = TypeCatalog::new([&definition]);
        let values = object(json!({"amount": "1.005"}));
        let mut remaining = TurnFuel::new(10000);
        let failures = norn_kernel::evaluate_invariants(
            &catalog,
            &FactKey::new(ITEM, "exact"),
            &values,
            &mut remaining,
        )
        .expect("evaluation");
        assert_eq!(!failures.is_empty(), refused, "{source}");
        assert!(remaining.remaining() < 10000);
    }
}

fn direct_amount_law() -> norn_ir::ArtifactEnvelope {
    let mut laws: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/laws.json")).expect("laws");
    let law = &mut laws[0];
    law["artifactId"] = json!("invariant.amount.law");
    law["dependencies"][0]["artifactId"] = json!("invariant.Item.entity");
    law["payload"]["id"] = json!("amount_bounded");
    law["payload"]["subject"] = json!(ITEM);
    law["payload"]["scope"] = json!({"root":{"kind":"entity", "id":ITEM}, "objectTypes":[ITEM]});
    law["payload"]["response"] = json!({"kind":"predicate", "expression":"self.amount > 100"});
    serde_json::from_value(law.clone()).expect("direct law")
}

fn invariant_amount_law() -> norn_ir::ArtifactEnvelope {
    let mut law = serde_json::to_value(direct_amount_law()).expect("law");
    law["payload"]["modality"] = json!({"kind":"always"});
    law["payload"].as_object_mut().unwrap().remove("condition");
    law["payload"]["response"] = json!({
        "kind":"invariant", "objectType":ITEM, "invariantId":"positive_amount"
    });
    serde_json::from_value(law).expect("retained invariant law")
}

#[test]
fn retained_law_controls_admission_and_preserves_its_pin_across_a_batch_refusal() {
    use norn_kernel::governing_laws::{LawEvaluationError, evaluate};

    for (integrity, amount) in [(false, 1), (true, 0), (true, 1)] {
        let laws = [invariant_amount_law()];
        let mut definition = quality_item_type();
        if integrity {
            definition.invariants[0].classification = norn_ir::ConstraintClass::Integrity;
        }
        let catalog = TypeCatalog::new([&definition]).with_governing_laws(&laws);
        let target = FactKey::new(ITEM, "target");
        let other = FactKey::new(ITEM, "also-written");
        let values = object(json!({"item_id":"target", "amount":amount}));
        let failures = evaluate(&catalog, &target, &values, &mut TurnFuel::default()).unwrap();
        let mut native = cell()
            .with_types(vec![definition.clone()])
            .with_governing_laws(laws.to_vec());
        let outcome = native.commit(commit_writes(vec![
            put_fact(
                other.clone(),
                FactVersion::ABSENT,
                object(json!({"item_id":"other", "amount":1})),
            ),
            put_fact(target.clone(), FactVersion::ABSENT, values.clone()),
        ]));
        if amount > 0 {
            assert_eq!(failures, []);
            assert_eq!(outcome.unwrap().written.len(), 2);
            assert_eq!(native.load(&target).unwrap().values, Some(values));
        } else {
            let [failure] = failures.as_slice() else {
                panic!("expected the retained invariant to fail")
            };
            assert_eq!(failure.outcome, DataQualityOutcome::NotSatisfied);
            assert!(
                matches!(&failure.rule_ref, DataQualityRuleRef::Law {artifact_id, law_id, version}
                if artifact_id == "invariant.amount.law" && law_id == "amount_bounded" && version.starts_with("sha256:"))
            );
            assert_eq!(
                catalog
                    .classify_data_quality_rule(&failure.rule_ref)
                    .unwrap(),
                norn_kernel::DataQualityRuleClassification::Integrity
            );
            assert!(
                matches!(outcome, Err(CommitError::Law {reason: LawEvaluationError::Violated(retained), ..})
                if retained.rule_ref == failure.rule_ref)
            );
            for key in [&target, &other] {
                assert!(!native.load(key).unwrap().exists());
            }
            assert_eq!(native.ledger(), []);
            assert_eq!(native.outbox(), []);
        }
    }
}

#[test]
fn retained_law_requires_a_bound_supported_invariant_before_evaluating_conditions() {
    let unresolved = "core.laws.unresolved_scope";
    let unsupported = "core.laws.unsupported_semantics";
    let types = [quality_item_type()];
    for (field, value, code) in [
        (
            "/payload/response/objectType",
            json!("invariant.Other"),
            unresolved,
        ),
        (
            "/payload/response/invariantId",
            json!("missing"),
            unresolved,
        ),
        ("/payload/modality", json!({"kind":"never"}), unsupported),
        ("/payload/condition", json!("false"), unsupported),
        (
            "/payload/response",
            json!({"kind":"action", "artifactId":"invariant.approve.action"}),
            unsupported,
        ),
        (
            "/payload/response",
            json!({"kind":"transition", "objectType":ITEM, "property":"status", "transitionId":"approve"}),
            unsupported,
        ),
    ] {
        let mut law = serde_json::to_value(invariant_amount_law()).unwrap();
        if matches!(field, "/payload/response" | "/payload/condition") {
            law["payload"]["condition"] = json!("false");
        }
        *law.pointer_mut(field).unwrap() = value;
        let laws = [serde_json::from_value(law).unwrap()];
        let catalog = TypeCatalog::new(&types).with_governing_laws(&laws);
        let key = FactKey::new(ITEM, "valid-item");
        let values = object(json!({"item_id":"valid", "amount":1}));
        let error = norn_kernel::governing_laws::evaluate(
            &catalog,
            &key,
            &values,
            &mut TurnFuel::default(),
        )
        .unwrap_err();
        assert_eq!(error.code(), code, "{field}");
        let mut native = cell()
            .with_types(types.to_vec())
            .with_governing_laws(laws.to_vec());
        let error = native
            .commit(create_commit(key.clone(), values))
            .unwrap_err();
        assert_eq!(error.code(), code, "{field}");
        assert_eq!(native.ledger(), []);
        assert!(!native.load(&key).unwrap().exists());
    }
}

#[test]
fn law_invariant_runtime_resolves_the_retained_subjects_interface_member() {
    let (mut types, mut interfaces) = definitions();
    types[0].invariants.clear();
    interfaces[0].invariants[0].classification = norn_ir::ConstraintClass::Quality;
    let mut law = serde_json::to_value(invariant_amount_law()).unwrap();
    law["payload"]["response"]["invariantId"] = json!("named_item");
    let mut native = cell()
        .with_types(types)
        .with_interfaces(interfaces)
        .with_governing_laws(vec![serde_json::from_value(law).unwrap()]);
    let result = native.commit(create_commit(
        FactKey::new(ITEM, "interface-member"),
        object(json!({"item_id":"", "amount":1})),
    ));
    assert!(matches!(
        result,
        Err(CommitError::Law {
            reason: norn_kernel::governing_laws::LawEvaluationError::Violated(_),
            ..
        })
    ));
    assert_eq!(native.ledger(), []);
}

#[test]
fn law_invariant_runtime_exhausted_budget_refuses() {
    let laws = [invariant_amount_law()];
    let types = [quality_item_type()];
    let catalog = TypeCatalog::new(&types).with_governing_laws(&laws);
    let mut budget = TurnFuel::new(0);
    assert_eq!(
        norn_kernel::governing_laws::evaluate(
            &catalog,
            &FactKey::new(ITEM, "no-fuel"),
            &object(json!({"item_id":"valid", "amount":1})),
            &mut budget
        ),
        Err(norn_kernel::governing_laws::LawEvaluationError::BudgetExceeded)
    );
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn law_invariant_runtime_decision_and_action_refusals_journal_and_consume() {
    for through_action in [false, true] {
        let laws = vec![invariant_amount_law()];
        let (types, interfaces) = definitions();
        let catalog = catalog(&types, &interfaces).with_governing_laws(&laws);
        let mut native = cell().with_governing_laws(laws.clone());
        let delivery = Observed {
            id: ObservationId("invariant-law-delivery".into()),
            provenance: delivery_provenance(),
            input: JsonObject::new(),
        };
        assert!(native.inject(delivery.clone()));
        let consumed = delivery.consumed();
        let key = FactKey::new(ITEM, "invariant-law-journal");
        let attempt = "invariant-law-attempt";
        let expected_attempt;
        let refusal = if through_action {
            let action = action("upsert_input_object");
            expected_attempt = format!("{}/{attempt}", action.action_id);
            let mut call = action_call(
                &action,
                json!({"item_id":key.key, "amount":0, "status":"draft"}),
                attempt,
                attempt,
            );
            call.turn.consumes = Some(consumed.clone());
            match commit_action(&mut native, &catalog, &call, &AllowAction) {
                Err(ActionRefusal::Decision(refusal)) => refusal,
                other => panic!("expected a journaled action refusal: {other:?}"),
            }
        } else {
            expected_attempt = attempt.into();
            let mut turn = turn(attempt);
            turn.consumes = Some(consumed.clone());
            let slice = load_slice(&native, []).unwrap();
            commit_decision(
                &mut native,
                &catalog,
                &slice,
                &turn,
                &output(
                    &json!([{"op":"create", "objectType":ITEM, "key":key.key,
                    "values":{"item_id":key.key, "amount":0, "status":"draft"}}]),
                    true,
                ),
            )
            .expect_err("law refuses the decision")
        };
        assert!(matches!(refusal, DecisionRefusal::Law {
            reason: norn_kernel::governing_laws::LawEvaluationError::Violated(ref failure), ..
        } if matches!(&failure.rule_ref, DataQualityRuleRef::Law {law_id, ..} if law_id == "amount_bounded")
            && failure.invariant.as_ref().unwrap().version == catalog.invariant_owner_version(
                &InvariantOwner::Object(ObjectTypeName(ITEM.into()))).unwrap().unwrap()));
        assert_eq!(native.outbox(), []);
        assert!(native.timers().is_empty());
        assert_refusal_record(
            &native,
            0,
            &key,
            &InvariantOwner::Object(ObjectTypeName(ITEM.into())),
            "positive_amount",
            &expected_attempt,
        );
        assert_eq!(native.ledger().last().unwrap().consumed, Some(consumed));
        assert!(native.observe().unwrap().is_none());
        assert!(native.load(&key).unwrap().values.is_none());
    }
}

#[test]
fn law_invariant_runtime_missing_or_ambiguous_members_do_not_verify_a_pin() {
    let laws = [invariant_amount_law()];
    let mut types = [quality_item_type()];
    let catalog = TypeCatalog::new(&types).with_governing_laws(&laws);
    let pin = norn_kernel::governing_laws::evaluate(
        &catalog,
        &FactKey::new(ITEM, "pin"),
        &object(json!({"item_id":"pin", "amount":0})),
        &mut TurnFuel::default(),
    )
    .unwrap()
    .pop()
    .unwrap()
    .rule_ref;
    types[0].invariants.clear();
    assert_eq!(
        TypeCatalog::new(&types)
            .with_governing_laws(&laws)
            .classify_data_quality_rule(&pin)
            .unwrap(),
        norn_kernel::DataQualityRuleClassification::Unverified
    );
    types[0] = quality_item_type();
    types[0].implements = vec![norn_ir::InterfaceName(INTERFACE.into())];
    let interface: InterfaceDef = serde_json::from_value(json!({"name":INTERFACE,
        "invariants":[{"id":"positive_amount", "classification":"quality", "expression":"true", "message":"duplicate id"}]})).unwrap();
    assert_eq!(
        TypeCatalog::new(&types)
            .with_interfaces([&interface])
            .with_governing_laws(&laws)
            .classify_data_quality_rule(&pin)
            .unwrap(),
        norn_kernel::DataQualityRuleClassification::Unverified
    );
}

fn interface_invariant_law(scope: &[&str], invariant: &str) -> norn_ir::ArtifactEnvelope {
    let mut law = serde_json::to_value(invariant_amount_law()).expect("law");
    law["artifactId"] = json!("invariant.named.law");
    law["payload"]["id"] = json!("named_item_required");
    law["payload"]["subject"] = json!(INTERFACE);
    law["payload"]["scope"] =
        json!({"root":{"kind":"entity", "id":INTERFACE}, "objectTypes":scope});
    law["payload"]["response"] =
        json!({"kind":"invariant", "objectType":INTERFACE, "invariantId":invariant});
    serde_json::from_value(law).expect("interface law")
}

fn named_values(item_id: &str) -> JsonObject {
    object(json!({"item_id":item_id, "amount":1, "status":"draft"}))
}

#[test]
fn law_interface_transitive_and_diamond_implementors_govern_once_with_the_interface_pin() {
    let (mut types, mut interfaces) = definitions();
    interfaces.push(
        serde_json::from_value(json!({"name":"invariant.Labelled", "extends":[INTERFACE]}))
            .expect("diamond interface"),
    );
    types[0]
        .implements
        .push(norn_ir::InterfaceName("invariant.Labelled".into()));
    let laws = [interface_invariant_law(&[INTERFACE], "named_item")];
    let retained = catalog(&types, &interfaces).with_governing_laws(&laws);
    for ty in [ITEM, SUBTYPE] {
        let governed = retained.governing_laws(&ObjectTypeName(ty.into())).unwrap();
        assert_eq!(governed.len(), 1, "{ty}");
        let key = FactKey::new(ty, "unnamed");
        let mut budget = TurnFuel::default();
        let failure =
            norn_kernel::governing_laws::evaluate(&retained, &key, &named_values(""), &mut budget)
                .unwrap()
                .pop()
                .expect("violation");
        assert!(
            matches!(&failure.rule_ref, DataQualityRuleRef::Law { artifact_id, law_id, .. }
            if artifact_id == "invariant.named.law" && law_id == "named_item_required")
        );
        assert!(matches!(failure.invariant.as_deref(), Some(bound)
            if bound.failure.owner == InvariantOwner::Interface(norn_ir::InterfaceName(INTERFACE.into()))));
        assert_eq!(
            retained
                .classify_data_quality_rule(&failure.rule_ref)
                .unwrap(),
            norn_kernel::DataQualityRuleClassification::Integrity
        );
        let mut budget = TurnFuel::default();
        assert_eq!(
            norn_kernel::governing_laws::evaluate(
                &retained,
                &key,
                &named_values("named"),
                &mut budget
            )
            .unwrap(),
            []
        );
    }
    let mut native = cell()
        .with_types(types)
        .with_interfaces(interfaces)
        .with_governing_laws(laws.to_vec());
    let write =
        |ty: &str, item_id: &str| create_commit(FactKey::new(ty, item_id), named_values(item_id));
    native
        .commit(write(ITEM, "named"))
        .expect("implementor admits");
    let before = native.ledger().len();
    assert!(matches!(
        native.commit(write(SUBTYPE, "")),
        Err(CommitError::Law {
            reason: norn_kernel::governing_laws::LawEvaluationError::Violated(_),
            ..
        })
    ));
    assert_eq!(native.ledger().len(), before);
    assert!(
        native
            .load(&FactKey::new(SUBTYPE, ""))
            .unwrap()
            .values
            .is_none()
    );
}

norn_testkit::proptest::proptest! {
    #[test]
    fn law_interface_missing_ancestors_refuse_before_law_filtering(missing in "missing.[A-Z][a-z]{0,12}") {
        use norn_testkit::proptest::prelude::*;
        use norn_kernel::governing_laws::LawEvaluationError;
        let (types, mut interfaces) = definitions();
        interfaces[0].extends.push(norn_ir::InterfaceName(missing.clone()));
        let mut law = serde_json::to_value(interface_invariant_law(&[INTERFACE], "named_item")).unwrap();
        law["payload"]["subject"] = json!(missing);
        law["payload"]["scope"] = json!({"root":{"kind":"entity", "id":missing}, "objectTypes":[missing]});
        law["payload"]["response"]["objectType"] = json!(missing);
        let laws = [serde_json::from_value(law).unwrap()];
        let retained = catalog(&types, &interfaces).with_governing_laws(&laws);
        let key = FactKey::new(ITEM, "missing-interface");
        prop_assert!(matches!(retained.governing_laws(&key.object_type), Err(LawEvaluationError::Invalid(name)) if name == missing));
        let mut budget = TurnFuel::default();
        prop_assert!(matches!(norn_kernel::governing_laws::evaluate(&retained, &key, &named_values("named"), &mut budget), Err(LawEvaluationError::Invalid(name)) if name == missing));
    }
}

#[test]
fn law_interface_mixed_scopes_and_misowned_invariants_refuse() {
    use norn_kernel::governing_laws::LawEvaluationError;
    let (types, interfaces) = definitions();
    let item = ObjectTypeName(ITEM.into());
    let mixed = [interface_invariant_law(&[INTERFACE, ITEM], "named_item")];
    assert!(matches!(
        catalog(&types, &interfaces)
            .with_governing_laws(&mixed)
            .governing_laws(&item),
        Err(LawEvaluationError::UnsupportedUntilB2(_))
    ));
    let mut concrete =
        serde_json::to_value(interface_invariant_law(&[INTERFACE], "named_item")).unwrap();
    concrete["payload"]["response"]["objectType"] = json!(ITEM);
    for law in [
        interface_invariant_law(&[INTERFACE], "positive_amount"),
        interface_invariant_law(&[INTERFACE], "missing"),
        serde_json::from_value(concrete).unwrap(),
    ] {
        let laws = [law];
        let retained = catalog(&types, &interfaces).with_governing_laws(&laws);
        let mut budget = TurnFuel::default();
        assert!(matches!(
            norn_kernel::governing_laws::evaluate(
                &retained,
                &FactKey::new(ITEM, "misowned"),
                &named_values(""),
                &mut budget
            ),
            Err(LawEvaluationError::Invalid(_))
        ));
    }
}

norn_testkit::proptest::proptest! {
    #[test]
    fn law_interface_runtime_matches_the_shared_evaluator_for_implementors(item_id in "[a-z]{0,3}", subtype in norn_testkit::proptest::bool::ANY) {
        use norn_testkit::proptest::prelude::*;
        let (types, interfaces) = definitions();
        let laws = [interface_invariant_law(&[INTERFACE], "named_item")];
        let retained = catalog(&types, &interfaces).with_governing_laws(&laws);
        let key = FactKey::new(if subtype { SUBTYPE } else { ITEM }, "generated");
        let values = named_values(&item_id);
        let shared = norn_kernel::evaluate_invariants(&retained, &key, &values, &mut TurnFuel::default()).unwrap();
        let governed = norn_kernel::governing_laws::evaluate(&retained, &key, &values, &mut TurnFuel::default()).unwrap();
        prop_assert_eq!(governed.is_empty(), !item_id.is_empty());
        prop_assert_eq!(
            shared.into_iter().map(|failure| (failure.owner, failure.outcome)).collect::<Vec<_>>(),
            governed.into_iter().map(|failure| (failure.invariant.expect("bound").failure.owner, failure.outcome)).collect::<Vec<_>>()
        );
    }
}

norn_testkit::proptest::proptest! {
    #[test]
    fn law_invariant_runtime_matches_the_existing_evaluator(amount in -1000i64..1000) {
        use norn_testkit::proptest::prelude::*;
        let laws = [invariant_amount_law()];
        let types = [quality_item_type()];
        let catalog = TypeCatalog::new(&types).with_governing_laws(&laws);
        let key = FactKey::new(ITEM, "generated-invariant-law");
        let values = object(json!({"item_id":"generated", "amount":amount}));
        let mut shared_budget = TurnFuel::default();
        let shared = norn_kernel::evaluate_invariants(&catalog, &key, &values, &mut shared_budget).unwrap();
        let mut law_budget = TurnFuel::default();
        let governed = norn_kernel::governing_laws::evaluate(&catalog, &key, &values, &mut law_budget).unwrap();
        prop_assert_eq!(governed.is_empty(), amount > 0);
        prop_assert_eq!(shared.into_iter().map(|failure| failure.outcome).collect::<Vec<_>>(),
            governed.into_iter().map(|failure| failure.outcome).collect::<Vec<_>>());
        prop_assert_eq!(law_budget, shared_budget);
    }
}

norn_testkit::proptest::proptest! {
    #[test]
    fn law_commit_direct_positive_and_refusal_cases_are_atomic(amount in 1i64..200) {
        use norn_testkit::proptest::prelude::*;
        for amount in [100, 101, amount] {
            let laws = [direct_amount_law()];
            let (types, interfaces) = definitions();
            let catalog = catalog(&types, &interfaces).with_governing_laws(&laws);
            let key = FactKey::new(ITEM, "bounded");
            let values = object(json!({"item_id":"bounded", "amount":amount, "status":"draft"}));
            for ty in ["norn.ActionCall", "norn.OwnedRows", "norn.ObservedTombstone", "norn.ObservedSource", norn_kernel::naming_series::NAMING_SERIES_COUNTER_TYPE, "norn.PendingLinks"] {
                prop_assert!(catalog.governing_laws(&ObjectTypeName(ty.into())).expect("kernel-owned record").is_empty());
            }
            prop_assert!(catalog.governing_laws(&ObjectTypeName("unknown.Application".into())).is_err());
            let mut budget = TurnFuel::default();
            let failures = norn_kernel::governing_laws::evaluate(
                &catalog, &key, &values, &mut budget,
            ).expect("evaluate");
            prop_assert_eq!(failures.is_empty(), amount <= 100);
            prop_assert!(budget.remaining() < EvaluationBudget::default().units());
            let mut native = cell().with_governing_laws(laws.into());
            let result = native.commit(create_commit(key, values));
            prop_assert_eq!(result.is_ok(), amount <= 100);
            if let Err(refusal) = result {
                prop_assert_eq!(refusal.code(), "core.laws.violated");
                prop_assert_eq!(native.ledger(), []);
            }
        }
    }
}

#[test]
fn obs_evidence_direct_law_violation_persists_its_governing_pin() {
    let laws = vec![direct_amount_law()];
    let (types, interfaces) = definitions();
    let catalog = catalog(&types, &interfaces).with_governing_laws(&laws);
    let key = FactKey::new(ITEM, "direct-law");
    let values = object(json!({"item_id":"direct-law", "amount":101}));
    let mut observed = observation_cell().with_governing_laws(laws.clone());
    let slice = load_slice(&observed, [key.clone()]).expect("slice");
    commit_observed_snapshot(
        &mut observed,
        &catalog,
        &slice,
        &turn("direct-law"),
        observed_snapshot(&key, &values, &[], &source_provenance()),
    )
    .expect("capture");
    let findings: Vec<_> = observed
        .ledger()
        .iter()
        .flat_map(|entry| &entry.events)
        .filter_map(|event| {
            if let ObservationEvent::DataQualityFinding { fact } = event {
                Some(fact)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(findings.len(), 1);
    assert!(
        matches!(&findings[0].rule_ref, DataQualityRuleRef::Law {law_id, ..} if law_id == "amount_bounded")
    );
    assert_eq!(findings[0].outcome, DataQualityOutcome::NotSatisfied);
}

norn_testkit::proptest::proptest! {
    #[test]
    fn obs_evidence_redelivery_keeps_the_law_finding_identity(amount in 101i64..200, delivery in "[a-z]{1,12}") {
        use norn_testkit::proptest::prelude::*;
        let laws = [direct_amount_law()];
        let (types, interfaces) = definitions();
        let catalog = catalog(&types, &interfaces).with_governing_laws(&laws);
        let cell = observation_cell();
        let key = FactKey::new(ITEM, "law-replay");
        let slice = load_slice(&cell, [key.clone()]).expect("slice");
        let values = object(json!({"item_id":"law-replay", "amount":amount}));
        let provenance = source_provenance();
        let finding = |id: &str| {
            let (mut commit, authority) = prepare_observed_snapshot(&catalog, &slice, &turn(id), ObservedSnapshot {key:&key, values:&values, lifecycles:&[], provenance:&provenance}).expect("prepare").into_parts();
            authority.append_findings(&mut commit);
            commit.events.into_iter().find_map(|event| match event { ObservationEvent::DataQualityFinding {fact} => Some(fact), ObservationEvent::ObservedFact { .. } | ObservationEvent::ObservedTransition { .. } | ObservationEvent::ObservedDeleted { .. } | ObservationEvent::ObservedDeleteSuperseded { .. } | ObservationEvent::ObservedRecreated { .. } | ObservationEvent::DisputeResolved { .. } => None }).expect("law finding")
        };
        let first = finding("first-delivery");
        let again = finding(&delivery);
        prop_assert_eq!(&first.id, &again.id);
        prop_assert_eq!(&first.dedupe_key, &again.dedupe_key);
        prop_assert!(norn_kernel::snapshot_observe::verify_finding_values(&catalog, &key, &catalog.effective_object_values(&key.object_type, &values).expect("effective defaults"), &first, &mut norn_kernel::governing_laws::NoLinkTargets).expect("verify"));
        prop_assert_eq!(catalog.classify_data_quality_rule(&first.rule_ref).expect("classification"), norn_kernel::DataQualityRuleClassification::Integrity);
    }
}

#[test]
fn law_supported_temporal_semantics_refuse_even_when_activation_is_false() {
    let mut law = serde_json::to_value(direct_amount_law()).expect("law");
    law["payload"]["condition"] = json!("false");
    law["payload"]["modality"] = json!({"kind":"eventually"});
    let laws = [serde_json::from_value(law).expect("temporal law")];
    let (types, interfaces) = definitions();
    let catalog = catalog(&types, &interfaces).with_governing_laws(&laws);
    let key = FactKey::new(ITEM, "unsupported-law");
    let slice = load_slice(&observation_cell(), [key.clone()]).expect("slice");
    let refusal = prepare_observed_snapshot(
        &catalog,
        &slice,
        &turn("unsupported"),
        ObservedSnapshot {
            key: &key,
            values: &object(json!({"item_id":"unsupported-law", "amount":5})),
            lifecycles: &[],
            provenance: &source_provenance(),
        },
    )
    .expect_err("unsupported semantics");
    assert!(
        matches!(refusal, ObservationRefusal::Law(ref error) if error.code() == "core.laws.unsupported_semantics")
    );
}

#[test]
fn property_domain_unsupported_record_member_is_not_a_validity_finding() {
    let definition: ObjectTypeDef = serde_json::from_value(json!({
        "name":"test.UnsupportedRecord",
        "properties":[{"id":"reading","type":{"kind":"record","members":[
            {"id":"elapsed","type":{"kind":"duration"}}
        ]}}]
    }))
    .unwrap();
    let key = FactKey::new("test.UnsupportedRecord", "unsupported");
    let values = object(json!({"reading":{"elapsed":"PT1S"}}));
    let catalog = TypeCatalog::new([&definition]);
    assert!(matches!(
        norn_kernel::evaluate_invariants(&catalog, &key, &values, &mut TurnFuel::default()),
        Err(norn_kernel::InvariantEvaluationError::InvalidEffectiveValues(_))
    ));
    let mut native = new_cell().with_types(vec![definition]);
    let refusal = native
        .commit(create_commit(key.clone(), values))
        .expect_err("unsupported members cannot become validity findings");
    let CommitError::EffectiveValues { reason, .. } = refusal else {
        panic!("expected unsupported effective values");
    };
    assert!(reason.contains("unsupported"));
    assert!(reason.contains("duration"));
    assert!(native.load(&key).unwrap().values.is_none());
    assert_eq!(native.ledger(), []);
    assert_eq!(native.outbox(), []);
}

fn law_exception(id: &str, overrides: &str, condition: &str) -> Value {
    json!({
        "id": id,
        "overrides": overrides,
        "condition": condition,
        "rationale": format!("{id} exception"),
        "source": {"artifactId": "invariant.amount.law", "pointer": "/payload"}
    })
}

fn amount_law_with_exceptions(exceptions: &[Value]) -> norn_ir::ArtifactEnvelope {
    let mut law = serde_json::to_value(direct_amount_law()).unwrap();
    law["payload"]["exceptions"] = json!(exceptions);
    serde_json::from_value(law).unwrap()
}

fn amount_values(item_id: &str, amount: i64) -> JsonObject {
    object(json!({"item_id":item_id, "amount":amount}))
}

#[test]
fn law_overrides_form_a_truth_table_across_exception_levels_and_declaration_orders() {
    use norn_kernel::DataQualityRuleClassification::Integrity;
    use norn_kernel::governing_laws::LawEvaluationError::Violated;

    let types = [quality_item_type()];
    let exceptions = [
        law_exception("vip", "amount_bounded", "self.item_id == 'vip'"),
        law_exception("too_big", "vip", "self.amount > 1000"),
        law_exception("board_cap", "too_big", "self.amount == 2000"),
        law_exception("exact_150", "amount_bounded", "self.amount == 150"),
    ];
    let check = |order: [usize; 4], item: &str, amount| {
        let exceptions = order.map(|index| exceptions[index].clone());
        let laws = [amount_law_with_exceptions(&exceptions)];
        let catalog = TypeCatalog::new(&types).with_governing_laws(&laws);
        let mut cell = new_cell()
            .with_types(types.to_vec())
            .with_governing_laws(laws.to_vec());
        let key = FactKey::new(ITEM, "row");
        let values = amount_values(item, amount);
        let result = cell.commit(create_commit(key.clone(), values));
        let lifted = amount == 150 || (item == "vip" && (amount <= 1000 || amount == 2000));
        if amount <= 100 || lifted {
            assert_eq!(result.unwrap().written.len(), 1);
            assert!(cell.load(&key).unwrap().exists());
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.code(), "core.laws.violated");
            let CommitError::Law {
                reason: Violated(failure),
                ..
            } = error
            else {
                panic!("expected law violation")
            };
            assert_eq!(failure.outcome, DataQualityOutcome::NotSatisfied);
            for (field, expected) in amount_values(item, amount) {
                assert_eq!(failure.values.get(&field), Some(&expected));
            }
            assert_eq!(
                catalog
                    .classify_data_quality_rule(&failure.rule_ref)
                    .unwrap(),
                Integrity
            );
            assert!(!cell.load(&key).unwrap().exists());
            assert_eq!(cell.ledger(), []);
        }
    };
    for order in [[0, 1, 2, 3], [3, 2, 1, 0]] {
        for item in ["regular", "vip"] {
            for amount in [50, 100, 101, 150, 500, 1000, 1001, 1500, 2000, 2001] {
                check(order, item, amount);
            }
        }
    }
    hegel::Hegel::new(|tc| {
        let order = tc.draw(gs::sampled_from(vec![
            [0, 1, 2, 3],
            [1, 3, 2, 0],
            [3, 2, 1, 0],
        ]));
        let item = tc.draw(gs::sampled_from(vec!["regular", "vip"]));
        check(
            order,
            item,
            tc.draw(gs::integers::<i64>().min_value(1).max_value(3000)),
        );
    })
    .run();

    let mut always = serde_json::to_value(amount_law_with_exceptions(&exceptions[..1])).unwrap();
    always["payload"]["modality"] = json!({"kind":"always"});
    always["payload"]["condition"] = json!("self.amount >= 0");
    always["payload"]["response"]["expression"] = json!("self.amount <= 100");
    let mut cell = new_cell()
        .with_types(types.to_vec())
        .with_governing_laws(vec![serde_json::from_value(always).unwrap()]);
    for (id, item, amount, ok) in [
        ("inapplicable", "regular", -5, true),
        ("lifted", "vip", 500, true),
        ("violated", "regular", 500, false),
    ] {
        assert_eq!(
            cell.commit(create_commit(
                FactKey::new(ITEM, id),
                amount_values(item, amount)
            ))
            .is_ok(),
            ok
        );
    }
}

#[test]
fn malformed_exceptions_refuse_native_commits_and_dataset_admission() {
    use norn_kernel::governing_laws::{LawEvaluationError, evaluate, law_rule};

    let unresolved = "core.laws.unresolved_scope";
    let unsupported = "core.laws.unsupported_semantics";
    let mut cyclic = serde_json::to_value(amount_law_with_exceptions(&[
        law_exception("a", "b", "true"),
        law_exception("b", "a", "true"),
    ]))
    .unwrap();
    cyclic["payload"]["condition"] = json!("false");
    let decoded: norn_ir::LawIR = serde_json::from_value(cyclic["payload"].clone()).unwrap();
    let bytes = norn_ir::canonical::canonical_json_of(&decoded).unwrap();
    let cyclic: norn_ir::ArtifactEnvelope = serde_json::from_value(cyclic).unwrap();
    let mut invariant = serde_json::to_value(invariant_amount_law()).unwrap();
    invariant["payload"]["exceptions"] = json!([law_exception("small", "amount_bounded", "true")]);
    let invariant = serde_json::from_value(invariant).unwrap();

    let types = [quality_item_type()];
    let key = FactKey::new(ITEM, "row");
    for (artifact, expected) in [(&cyclic, unresolved), (&invariant, unsupported)] {
        let laws = std::slice::from_ref(artifact);
        let catalog = TypeCatalog::new(&types).with_governing_laws(laws);
        let mut cell = new_cell()
            .with_types(types.to_vec())
            .with_governing_laws(laws.to_vec());
        assert_eq!(
            cell.commit(create_commit(key.clone(), amount_values("row", 5)))
                .unwrap_err()
                .code(),
            expected
        );
        assert_eq!(cell.ledger(), []);
        assert!(!cell.load(&key).unwrap().exists());
        assert_eq!(
            law_rule(&catalog, &key.object_type, artifact)
                .unwrap_err()
                .code(),
            expected
        );
    }
    let catalog = TypeCatalog::new(&types).with_governing_laws(std::slice::from_ref(&cyclic));
    let pin = DataQualityRuleRef::Law {
        artifact_id: cyclic.artifact_id.clone(),
        law_id: "amount_bounded".into(),
        version: format!(
            "sha256:{}",
            norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes)
        ),
    };
    assert_eq!(
        catalog.classify_data_quality_rule(&pin).unwrap(),
        norn_kernel::DataQualityRuleClassification::Unverified
    );

    let exception = |condition| law_exception("bad", "amount_bounded", condition);
    for (exceptions, non_boolean) in [
        (vec![exception("self.amount")], true),
        (vec![exception("upper(5) == '5'")], false),
        (
            vec![
                exception("self.item_id == 'vip'"),
                law_exception("child", "bad", "upper(5) == '5'"),
            ],
            false,
        ),
    ] {
        let law = amount_law_with_exceptions(&exceptions);
        let mut cell = new_cell()
            .with_types(types.to_vec())
            .with_governing_laws(vec![law]);
        let error = cell
            .commit(create_commit(key.clone(), amount_values("row", 5)))
            .unwrap_err();
        assert_eq!(error.code(), "core.laws.violated");
        let CommitError::Law {
            reason: LawEvaluationError::Violated(failure),
            ..
        } = error
        else {
            panic!("expected the exception to report its failure")
        };
        assert!(matches!(
            (non_boolean, failure.outcome),
            (true, DataQualityOutcome::NonBoolean { .. })
                | (false, DataQualityOutcome::EvaluationFailed { .. })
        ));
        assert_eq!(cell.ledger(), []);
    }

    let valid = amount_law_with_exceptions(&[exception("self.item_id == 'vip'")]);
    let catalog = TypeCatalog::new(&types).with_governing_laws(std::slice::from_ref(&valid));
    assert_eq!(
        law_rule(&catalog, &key.object_type, &valid)
            .unwrap()
            .0
            .exceptions
            .len(),
        1
    );
    assert_eq!(
        evaluate(
            &catalog,
            &key,
            &amount_values("vip", 500),
            &mut TurnFuel::new(0)
        ),
        Err(LawEvaluationError::BudgetExceeded)
    );

    let doc_types = document_types().unwrap();
    let mut linked = serde_json::to_value(
        link_law("line_cap_dataset", SPECIAL_LINE, "self.amount > 100").unwrap(),
    )
    .unwrap();
    linked["payload"]["exceptions"] = json!([law_exception(
        "doc_ex",
        "line_cap_dataset",
        "self.doc.limit >= 1000"
    )]);
    let linked = serde_json::from_value(linked).unwrap();
    let catalog = TypeCatalog::new(&doc_types).with_governing_laws(std::slice::from_ref(&linked));
    assert_eq!(
        law_rule(&catalog, &ObjectTypeName(SPECIAL_LINE.into()), &linked)
            .unwrap_err()
            .code(),
        unsupported
    );
}

struct EmptyCommitView;

impl CommitView for EmptyCommitView {
    type Error = std::convert::Infallible;
    fn version(&self, _: &FactKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion::ABSENT)
    }
    fn concrete(&self, _: &FactKey) -> Result<Option<ObjectTypeName>, Self::Error> {
        Ok(None)
    }
    fn link_version(&self, _: &LinkKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion::ABSENT)
    }
    fn links_of(&self, _: &FactKey) -> Result<Vec<LinkKey>, Self::Error> {
        Ok(Vec::new())
    }
    fn object_values(&self, _: &FactKey) -> Result<Option<JsonObject>, Self::Error> {
        Ok(None)
    }
    fn pending(&self, _: &Consumed) -> Result<bool, Self::Error> {
        Ok(false)
    }
}

#[test]
fn law_exception_audit_attribution_records_applied_exception_ids() {
    use norn_kernel::governing_laws::evaluate_with_audit;

    let types = [quality_item_type()];
    let exceptions = [
        law_exception("vip", "amount_bounded", "self.item_id == 'vip'"),
        law_exception("huge_cap", "vip", "self.amount > 1000"),
        law_exception("board_override", "amount_bounded", "self.amount >= 400"),
    ];
    for (with_board, item, amount, expected) in [
        (true, "vip", 500, &["board_override", "vip"][..]),
        (true, "vip", 2000, &["board_override", "huge_cap"][..]),
        (false, "vip", 2000, &[][..]),
        (true, "std", 200, &[][..]),
    ] {
        let law = amount_law_with_exceptions(&exceptions[..2 + usize::from(with_board)]);
        let catalog = TypeCatalog::new(&types).with_governing_laws(std::slice::from_ref(&law));
        let key = FactKey::new(ITEM, item);
        let values = amount_values(item, amount);
        let report =
            evaluate_with_audit(&catalog, &key, &values, &mut TurnFuel::default()).unwrap();
        assert_eq!(report.failures.len(), usize::from(expected.is_empty()));
        assert_eq!(
            report.applied_exceptions.len(),
            usize::from(!expected.is_empty())
        );
        if let [applied] = report.applied_exceptions.as_slice() {
            assert_eq!(applied.applied_exception_ids, expected);
            assert!(
                matches!(&applied.rule_ref, DataQualityRuleRef::Law { law_id, .. } if law_id == "amount_bounded")
            );
            let model = norn_kernel::CommitModel::new(&catalog);
            let commit: CellCommit<FactEvent, JsonObject, JsonObject> =
                create_commit(key.clone(), values);
            let audit =
                norn_kernel::check_commit_with_audit(&commit, &model, &EmptyCommitView).unwrap();
            let [entry] = audit.applied_exceptions.as_slice() else {
                panic!("one subject in the audit")
            };
            assert_eq!(entry.subject, key);
            assert_eq!(entry.applied_exceptions[0].applied_exception_ids, expected);
        }
    }
}

#[test]
fn law_exception_reading_links_rechecks_on_target_mutation_and_supports_observations() -> Checked {
    let types = document_types()?;
    let mut law = serde_json::to_value(link_law(
        "line_within_default_cap",
        SPECIAL_LINE,
        "self.amount > 100",
    )?)?;
    law["payload"]["condition"] = json!("self.doc != null");
    law["payload"]["exceptions"] = json!([{
        "id": "high_limit_doc",
        "overrides": "line_within_default_cap",
        "condition": "self.doc.limit >= 1000",
        "rationale": "High-limit documents allow larger lines.",
        "source": {"artifactId": "line_within_default_cap.law", "pointer": "/payload"}
    }]);
    let artifact: norn_ir::ArtifactEnvelope = serde_json::from_value(law)?;
    let mut cell = new_cell()
        .with_types(types)
        .with_governing_laws(vec![artifact]);
    let doc = FactKey::new(DOC, "d");
    let line = FactKey::new(SPECIAL_LINE, "l");

    // Unlinked line: `when: self.doc != null` is false, so exception link read is skipped.
    cell.commit(commit_writes(vec![put_new(
        SPECIAL_LINE,
        "unlinked",
        json!({"amount": 500}),
    )?]))?;

    // Linked line: `doc.limit == 1000` satisfies `high_limit_doc` exception, lifting the cap.
    cell.commit(commit_writes_and_links(
        vec![
            put_new(DOC, "d", json!({"limit": 1000}))?,
            put_new(SPECIAL_LINE, "l", json!({"amount": 500}))?,
        ],
        vec![add_link(&line, "doc", &doc)],
    ))?;

    // Lowering `doc.limit` revokes the exception and refuses the target mutation with link + operand evidence.
    let lowered = cell.commit(put_commit(
        doc,
        FactVersion(1),
        object(json!({"limit": 50})),
    ));
    let Err(CommitError::Law {
        reason: norn_kernel::governing_laws::LawEvaluationError::Violated(failure),
        ..
    }) = lowered
    else {
        panic!("mutating a target that revokes a linked exception must refuse");
    };
    let pin = failure.links.get("doc").expect("pinned target version");
    assert_eq!(
        (pin.object_type.as_str(), pin.key.as_str(), pin.version),
        (DOC, "d", 2)
    );
    assert_eq!(
        failure.values.get("doc.limit"),
        Some(&RuntimeValue::Number(norn_ir::Decimal::parse("50")?))
    );

    // Observed snapshot path: lifted write records zero findings; unexcepted write records a finding.
    let mut obs_law = serde_json::to_value(direct_amount_law())?;
    obs_law["payload"]["exceptions"] = json!([law_exception(
        "vip",
        "amount_bounded",
        "self.item_id == 'vip'"
    )]);
    let obs_artifact: norn_ir::ArtifactEnvelope = serde_json::from_value(obs_law)?;
    let obs_types = vec![quality_item_type()];
    let obs_catalog =
        TypeCatalog::new(&obs_types).with_governing_laws(std::slice::from_ref(&obs_artifact));
    let mut obs_cell: ObservationCell = MemoryCell::new(|_| JsonObject::new())
        .with_types(obs_types.clone())
        .with_governing_laws(vec![obs_artifact.clone()]);
    let provenance = source_provenance();
    for (id, item_id, expected_findings) in [("obs-vip", "vip", 0), ("obs-reg", "regular", 1)] {
        let key = FactKey::new(ITEM, id);
        let slice = load_slice(&obs_cell, [key.clone()])?;
        let vals = object(json!({"item_id": item_id, "amount": 500}));
        let prepared = prepare_observed_snapshot(
            &obs_catalog,
            &slice,
            &turn(id),
            observed_snapshot(&key, &vals, &[], &provenance),
        )?;
        let (commit, auth) = prepared.into_parts();
        obs_cell.commit_observed(commit, auth)?;
        let count = obs_cell.ledger().last().map_or(0, |entry| {
            entry
                .events
                .iter()
                .filter(|event| matches!(event, ObservationEvent::DataQualityFinding { .. }))
                .count()
        });
        assert_eq!(count, expected_findings, "id={id}");
    }
    Ok(())
}

#[test]
fn val_exact_invariants_admit_and_evaluate_temporal_functions_with_decimals()
-> Result<(), Box<dyn std::error::Error>> {
    let definition: ObjectTypeDef = serde_json::from_value(json!({
        "name": ITEM,
        "properties": [
            {"id": "count", "type": {"kind": "integer"}},
            {"id": "hours", "type": {"kind": "decimal", "scale": 2}},
            {"id": "start_date", "type": {"kind": "date"}},
            {"id": "end_date", "type": {"kind": "date"}}
        ],
        "invariants": [
            {
                "id": "valid_shift_window",
                "expression": "((self.count >= 0) and ((self.hours >= 0.00) and (self.hours <= 24.00))) and (date(self.start_date) < date(self.end_date))",
                "message": "shift hours and date range must be valid"
            }
        ]
    }))?;
    let catalog = TypeCatalog::new([&definition]);

    for (id, hours, start, end, satisfied) in [
        ("ok", "8.50", "2026-01-01", "2026-01-05", true),
        ("bad-dates", "8.50", "2026-01-05", "2026-01-01", false),
        ("bad-hours", "25.00", "2026-01-01", "2026-01-05", false),
        ("cap", "24.00", "2026-01-01", "2026-01-05", true),
        ("equal-dates", "8.50", "2026-01-01", "2026-01-01", false),
    ] {
        let values = object(json!({"count":1, "hours":hours, "start_date":start, "end_date":end}));
        let mut fuel = TurnFuel::new(10_000);
        let failures =
            norn_kernel::evaluate_invariants(&catalog, &FactKey::new(ITEM, id), &values, &mut fuel)
                .map_err(|error| format!("{id}: {error:?}"))?;
        if satisfied {
            assert!(failures.is_empty(), "{id}: {failures:?}");
            assert!(fuel.remaining() < 10_000);
        } else {
            assert_eq!(failures.len(), 1, "{id}");
            assert_eq!(
                failures[0].outcome,
                DataQualityOutcome::NotSatisfied,
                "{id}"
            );
        }
    }

    // Negative control: bare division alongside temporal/decimal still refuses at admission.
    let bad_def: ObjectTypeDef = serde_json::from_value(json!({
        "name": ITEM,
        "properties": [
            {"id": "hours", "type": {"kind": "decimal", "scale": 2}},
            {"id": "start_date", "type": {"kind": "date"}},
            {"id": "end_date", "type": {"kind": "date"}}
        ],
        "invariants": [
            {
                "id": "bare_division",
                "expression": "(self.hours / 2 >= 0) and (date(self.start_date) < date(self.end_date))",
                "message": "bare division must refuse"
            }
        ]
    }))?;
    let bad_catalog = TypeCatalog::new([&bad_def]);
    let div_values = object(json!({
        "hours": "8.50",
        "start_date": "2026-01-01",
        "end_date": "2026-01-05"
    }));
    let mut remaining = TurnFuel::new(10_000);
    let div_failures = norn_kernel::evaluate_invariants(
        &bad_catalog,
        &FactKey::new(ITEM, "shift-div"),
        &div_values,
        &mut remaining,
    )
    .map_err(|err| format!("evaluate_invariants shift-div: {err:?}"))?;
    let first_div_failure = div_failures
        .first()
        .ok_or("expected admission failure for bare division")?;
    assert!(matches!(
        first_div_failure.outcome,
        DataQualityOutcome::EvaluationFailed { .. }
    ));

    Ok(())
}

const DOC: &str = "linklaw.Doc";
const SPECIAL_DOC: &str = "linklaw.SpecialDoc";
const LINE: &str = "linklaw.Line";
const SPECIAL_LINE: &str = "linklaw.SpecialLine";
const OWNER: &str = "linklaw.Owner";
const TASK: &str = "linklaw.Task";

type Checked = Result<(), Box<dyn std::error::Error>>;

/// A retained predicate law `never <expression>` on `subject`.
fn link_law(
    id: &str,
    subject: &str,
    expression: &str,
) -> Result<norn_ir::ArtifactEnvelope, serde_json::Error> {
    let provenance = json!({"source": "authoring_sdk", "sourcePath": "invariant_commit.rs"});
    serde_json::from_value(json!({
        "artifactId": format!("{id}.law"),
        "dependencies": [{"artifactId": format!("{subject}.entity"), "kind": "entity",
                          "required": true, "version": "0.1.0"}],
        "irVersion": "0.1", "kind": "law", "lifecycle": "draft", "name": id,
        "namespace": "linklaw",
        "payload": {
            "id": id, "lawVersion": "0.1", "modality": {"kind": "never"},
            "owner": "linklaw.controls", "provenance": provenance, "rationale": id,
            "response": {"kind": "predicate", "expression": expression},
            "scope": {"root": {"kind": "entity", "id": subject}, "objectTypes": [subject]},
            "severity": "error", "subject": subject
        },
        "provenance": provenance,
        "scope": {"environmentId": "dev", "orgId": "org_demo"},
        "version": "0.1.0"
    }))
}

fn put_new(object_type: &str, key: &str, values: Value) -> Result<FactWrite, serde_json::Error> {
    Ok(put_fact(
        FactKey::new(object_type, key),
        FactVersion::ABSENT,
        serde_json::from_value(values)?,
    ))
}

fn add_link(source: &FactKey, link: &str, target: &FactKey) -> LinkWrite {
    crate::support::add_link(
        LinkKey::new(source.clone(), link, target.clone()),
        FactVersion::ABSENT,
        JsonObject::new(),
    )
}

/// The refusal code of `result`, if it refused.
fn refusal<T>(result: &Result<T, CommitError<std::convert::Infallible>>) -> Option<&'static str> {
    result.as_ref().err().map(CommitError::code)
}

/// A document whose law bounds its lines; only the `SpecialLine` subtype
/// (not its root `Line`) declares the link whose inverse role is `lines`.
fn document_cell() -> Result<CommandCell, serde_json::Error> {
    let law = link_law("lines_within_limit", DOC, "len(self.lines) > self.limit")?;
    Ok(new_cell()
        .with_types(document_types()?)
        .with_governing_laws(vec![law]))
}

fn document_types() -> Result<Vec<ObjectTypeDef>, serde_json::Error> {
    serde_json::from_value(json!([
        {"name": DOC, "properties": [{"id": "limit", "type": {"kind": "integer"}}]},
        {"name": SPECIAL_DOC, "extends": DOC},
        {"name": LINE, "properties": [{"id": "amount", "type": {"kind": "integer"}}]},
        {"name": SPECIAL_LINE, "extends": LINE, "links": [{
            "id": "doc", "target": DOC, "cardinality": {"to": "one", "from": "many"},
            "inverse": "lines"
        }]}
    ]))
}

/// a document (new, stored base, or stored subtype) governed by an
/// inverse-role law counts a subtype line created and linked to it.
#[test]
fn inverse_role_law_counts_subtype_lines_for_new_and_stored_documents() -> Checked {
    for (doc_type, preseed_doc) in [(DOC, false), (DOC, true), (SPECIAL_DOC, true)] {
        for (limit, admitted) in [(0, false), (1, true)] {
            let mut cell = document_cell()?;
            let doc = FactKey::new(doc_type, "d");
            let line = FactKey::new(SPECIAL_LINE, "l");
            let mut writes = vec![put_new(SPECIAL_LINE, "l", json!({"amount": 1}))?];
            if preseed_doc {
                cell.commit(commit_writes(vec![put_new(
                    doc_type,
                    "d",
                    json!({"limit": limit}),
                )?]))?;
            } else {
                writes.insert(0, put_new(doc_type, "d", json!({"limit": limit}))?);
            }
            let result = cell.commit(commit_writes_and_links(
                writes,
                vec![add_link(&line, "doc", &doc)],
            ));
            let expected = (!admitted).then_some("core.laws.violated");
            assert_eq!(
                refusal(&result),
                expected,
                "{doc_type} preseed={preseed_doc} limit={limit}"
            );
            assert_eq!(cell.load(&doc)?.exists(), preseed_doc || admitted);
            assert_eq!(cell.load(&line)?.exists(), admitted);
        }
    }
    Ok(())
}

/// A task's law reads its owner (a forward link); an owner's law reads its
/// tasks (the inverse role).
fn owner_cell() -> Result<CommandCell, serde_json::Error> {
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name": OWNER, "properties": [
            {"id": "capacity", "type": {"kind": "integer"}},
            {"id": "minimum", "type": {"kind": "integer"}}
        ]},
        {"name": TASK, "properties": [{"id": "size", "type": {"kind": "integer"}}],
         "links": [{
            "id": "owner", "target": OWNER, "cardinality": {"to": "one", "from": "many"},
            "inverse": "tasks"
        }]}
    ]))?;
    let laws = vec![
        link_law("task_fits_owner", TASK, "self.size > self.owner.capacity")?,
        link_law("owner_keeps_tasks", OWNER, "len(self.tasks) < self.minimum")?,
    ];
    Ok(new_cell().with_types(types).with_governing_laws(laws))
}

/// (P2): deleting and unlinking a law-governed subject rechecks only its
/// surviving owner, and removing an absent law-read link from an absent subject
/// commits without rechecking a non-existent subject.
#[test]
fn deleting_and_unlinking_law_governed_subjects_and_absent_links() -> Checked {
    for (minimum, admitted) in [(0, true), (1, false)] {
        let mut cell = owner_cell()?;
        let owner = FactKey::new(OWNER, "o");
        let task = FactKey::new(TASK, "t");
        cell.commit(commit_writes_and_links(
            vec![
                put_new(OWNER, "o", json!({"capacity": 10, "minimum": minimum}))?,
                put_new(TASK, "t", json!({"size": 1}))?,
            ],
            vec![add_link(&task, "owner", &owner)],
        ))?;
        let link = LinkKey::new(task.clone(), "owner", owner);
        let task_version = cell.load(&task)?.version;
        let link_version = cell.load_link(&link)?.version;
        let result = cell.commit(commit_writes_and_links(
            vec![delete_fact(task.clone(), task_version)],
            vec![remove_link(link.clone(), link_version)],
        ));
        let expected = (!admitted).then_some("core.laws.violated");
        assert_eq!(refusal(&result), expected, "minimum {minimum}");
        assert_eq!(cell.load(&task)?.exists(), !admitted);
        assert_eq!(cell.load_link(&link)?.exists(), !admitted);
    }

    let mut cell = owner_cell()?;
    let owner = FactKey::new(OWNER, "o");
    cell.commit(commit_writes(vec![put_new(
        OWNER,
        "o",
        json!({"capacity": 10, "minimum": 0}),
    )?]))?;
    let ghost = FactKey::new(TASK, "ghost");
    let result = cell.commit(commit_links(vec![remove_link(
        LinkKey::new(ghost.clone(), "owner", owner.clone()),
        FactVersion::ABSENT,
    )]));
    assert_eq!(refusal(&result), None);
    assert!(!cell.load(&ghost)?.exists());
    assert!(cell.load(&owner)?.exists());
    Ok(())
}

/// The stored graph of the observed-line regression: `SpecialDoc/d`
/// (`limit` 3) with one `SpecialLine/l` (`amount` 1), each at version 1,
/// and their incident edge at version `.0`.
struct StoredDocument(u64);

impl CommitView for StoredDocument {
    type Error = std::convert::Infallible;

    fn pending(&self, _: &Consumed) -> Result<bool, Self::Error> {
        Ok(true)
    }

    fn version(&self, key: &FactKey) -> Result<FactVersion, Self::Error> {
        Ok(match key.key.as_str() {
            "d" | "l" => FactVersion(1),
            _ => FactVersion::ABSENT,
        })
    }

    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, Self::Error> {
        Ok(match key.key.as_str() {
            "d" => Some(ObjectTypeName(SPECIAL_DOC.to_owned())),
            "l" => Some(ObjectTypeName(SPECIAL_LINE.to_owned())),
            _ => None,
        })
    }

    fn link_version(&self, _: &LinkKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion(self.0))
    }

    fn links_of(&self, key: &FactKey) -> Result<Vec<LinkKey>, Self::Error> {
        Ok(match key.key.as_str() {
            "d" | "l" => vec![LinkKey::new(
                FactKey::new(LINE, "l"),
                "doc",
                FactKey::new(DOC, "d"),
            )],
            _ => Vec::new(),
        })
    }

    fn object_values(&self, key: &FactKey) -> Result<Option<JsonObject>, Self::Error> {
        let values = match key.key.as_str() {
            "d" => json!({"limit": 3}),
            "l" => json!({"amount": 1}),
            _ => return Ok(None),
        };
        Ok(serde_json::from_value(values).ok())
    }
}

/// Documents whose `SpecialDoc` carries the inverse-role law itself, and is
/// a `Doc` only when `aliased`.
fn alias_types(aliased: bool) -> Result<Vec<ObjectTypeDef>, serde_json::Error> {
    let mut special = json!({
        "name": SPECIAL_DOC,
        "properties": [{"id": "limit", "type": {"kind": "integer"}}]
    });
    if aliased && let Some(definition) = special.as_object_mut() {
        definition.insert("extends".to_owned(), json!(DOC));
    }
    serde_json::from_value(json!([
        {"name": DOC},
        special,
        {"name": LINE, "properties": [{"id": "amount", "type": {"kind": "integer"}}]},
        {"name": SPECIAL_LINE, "extends": LINE, "links": [{
            "id": "doc", "target": SPECIAL_DOC, "cardinality": {"to": "one", "from": "many"},
            "inverse": "lines"
        }]}
    ]))
}

/// an observed line finding binds to the document's existing `Doc/d`
/// alias pin (single read, commits finding) when the host shares the alias,
/// and refuses with `commit.observation_authorization` when the host catalog
/// separates `Doc/d` and `SpecialDoc/d`.
#[test]
fn observed_line_finding_alias_pin_admission_and_mismatched_catalog_refusal() -> Checked {
    let pin = FactExpectation {
        key: FactKey::new(DOC, "d"),
        expected: FactVersion(1),
    };
    let doc = FactKey::new(SPECIAL_DOC, "d");
    let line = FactKey::new(SPECIAL_LINE, "l");
    let observed: JsonObject = serde_json::from_value(json!({"amount": 5}))?;

    for shared_alias in [true, false] {
        let (prep_types, host_types, laws, turn_id) = if shared_alias {
            let types = document_types()?;
            let laws = vec![link_law(
                "lines_sum_within_limit",
                DOC,
                "sum(map(self.lines, #.amount)) > self.limit",
            )?];
            (types.clone(), types, laws, "observed-line")
        } else {
            let laws = vec![link_law(
                "special_lines_within_limit",
                SPECIAL_DOC,
                "sum(map(self.lines, #.amount)) > self.limit",
            )?];
            (
                alias_types(true)?,
                alias_types(false)?,
                laws,
                "observed-line-alias",
            )
        };
        let catalog = TypeCatalog::new(&prep_types).with_governing_laws(&laws);
        let mut cell: ObservationCell = MemoryCell::new(|_| JsonObject::new())
            .with_types(host_types)
            .with_governing_laws(laws.clone());
        let mut writes = vec![
            put_new(SPECIAL_DOC, "d", json!({"limit": 3}))?,
            put_new(SPECIAL_LINE, "l", json!({"amount": 1}))?,
        ];
        if !shared_alias {
            writes.insert(0, put_new(DOC, "d", json!({}))?);
        }
        cell.commit(commit_writes_and_links(
            writes,
            vec![add_link(&line, "doc", &doc)],
        ))?;

        let slice = load_slice(&cell, [line.clone()])?;
        let (mut commit, mut authorization) = prepare_observed_parts(
            &catalog,
            &slice,
            &line,
            &observed,
            turn_id,
            &source_provenance(),
        );
        commit.reads.push(pin.clone());
        authorization.refresh_link_findings(&catalog, &mut commit, &StoredDocument(1))?;
        let document_reads: Vec<_> = commit
            .reads
            .iter()
            .filter(|read| read.key.key == "d")
            .collect();
        assert_eq!(document_reads, [&pin]);

        let before = cell.ledger().len();
        let receipt = cell.commit_observed(commit, authorization);
        if shared_alias {
            assert_eq!(refusal(&receipt), None);
            assert_ne!(
                last_entry_findings(&cell),
                Vec::<&norn_ir::DataQualityFinding>::new()
            );
            assert_eq!(cell.load(&line)?.values, Some(observed.clone()));
        } else {
            assert_eq!(refusal(&receipt), Some("commit.observation_authorization"));
            assert_eq!(cell.ledger().len(), before);
            assert_eq!(
                cell.load(&line)?.values,
                Some(serde_json::from_value(json!({"amount": 1}))?)
            );
        }
    }
    Ok(())
}

#[test]
fn exhausted_link_version_refuses_before_post_state_evaluation() -> Checked {
    let types = document_types()?;
    let laws = [link_law(
        "document_keeps_a_line",
        DOC,
        "len(self.lines) == 0",
    )?];
    let catalog = TypeCatalog::new(&types).with_governing_laws(&laws);
    let model = norn_kernel::CommitModel::new(&catalog);
    let mut write = put_new(SPECIAL_DOC, "d", json!({"limit":1}))?;
    write.expected = FactVersion(1);
    let mut other = put_new(SPECIAL_LINE, "l", json!({"amount":1}))?;
    other.expected = FactVersion(1);
    let edge = remove_link(
        LinkKey::new(other.key.clone(), "doc", write.key.clone()),
        FactVersion(u64::MAX),
    );
    let commit = CellCommit::<(), (), ()> {
        writes: vec![write, other],
        links: vec![edge],
        ..CellCommit::empty()
    };
    assert_eq!(
        norn_kernel::check_commit(&commit, &model, &StoredDocument(u64::MAX)),
        Err(CommitError::Overflow)
    );
    Ok(())
}

#[test]
fn forward_law_pins_the_created_targets_concrete_type_and_checked_version() -> Checked {
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name": LINE, "properties": [{"id": "amount", "type": {"kind": "integer"}}]},
        {"name": SPECIAL_LINE, "extends": LINE},
        {"name": DOC, "links": [{"id":"line","target":LINE,"cardinality":{"to":"one","from":"many"}}]}
    ]))?;
    let law = link_law("positive_line", DOC, "self.line.amount < 0")?;
    let mut cell = new_cell().with_types(types).with_governing_laws(vec![law]);
    let doc = FactKey::new(DOC, "d");
    let line = FactKey::new(LINE, "l");
    let result = cell.commit(commit_writes_and_links(
        vec![
            put_new(DOC, "d", json!({}))?,
            put_new(SPECIAL_LINE, "l", json!({"amount":-1}))?,
        ],
        vec![add_link(&doc, "line", &line)],
    ));
    let Err(CommitError::Law {
        reason: norn_kernel::governing_laws::LawEvaluationError::Violated(failure),
        ..
    }) = result
    else {
        panic!("the document must refuse the proposed line");
    };
    let pin = failure.links.get("line").expect("linked evidence");
    assert_eq!(
        (pin.object_type.as_str(), pin.key.as_str(), pin.version),
        (SPECIAL_LINE, "l", 1)
    );
    Ok(())
}

/// ADMIT-CACHE-2: catalogs over one definition work share a law plan by the
/// content of their laws, never by where the laws sit: an equal law set
/// decides the same, and no laws or another law over the same work decides
/// on its own.
#[test]
fn law_plan_follows_law_content_across_catalogs_of_one_definition_work() {
    let (types, interfaces) = definitions();
    let strict = vec![direct_amount_law()];
    let key = FactKey::new(ITEM, "planned");
    let values = object(json!({"item_id":"planned", "amount":101, "status":"draft"}));
    let violated = |catalog: &TypeCatalog<'_>| {
        norn_kernel::governing_laws::evaluate(catalog, &key, &values, &mut TurnFuel::default())
            .expect("law evaluates")
            .len()
    };
    let first = catalog(&types, &interfaces).with_governing_laws(&strict);
    let work = first.definition_work();
    assert_eq!(violated(&first), 1);
    assert_eq!(violated(&first.clone()), 1);
    // An equal law set at other addresses reuses the plan.
    let copied = strict.clone();
    let again = catalog(&types, &interfaces)
        .with_definition_work(std::sync::Arc::clone(&work))
        .with_governing_laws(&copied);
    assert_eq!(violated(&again), 1);
    assert_eq!(
        again
            .governing_laws(&ObjectTypeName(ITEM.into()))
            .expect("governing laws")
            .len(),
        1
    );
    // No laws, or another law, over the same work never inherits it.
    let unbound = catalog(&types, &interfaces).with_definition_work(std::sync::Arc::clone(&work));
    assert_eq!(violated(&unbound), 0);
    let mut relaxed = serde_json::to_value(direct_amount_law()).expect("law");
    relaxed["payload"]["response"] = json!({"kind":"predicate", "expression":"self.amount > 1000"});
    let relaxed: Vec<norn_ir::ArtifactEnvelope> =
        vec![serde_json::from_value(relaxed).expect("relaxed law")];
    let other = catalog(&types, &interfaces)
        .with_definition_work(work)
        .with_governing_laws(&relaxed);
    assert_eq!(violated(&other), 0);
    assert_eq!(violated(&first), 1);
    // Rebinding a clone's laws starts its own plan.
    assert_eq!(violated(&first.clone().with_governing_laws(&relaxed)), 0);
}

/// A law's link reads are bound into the subject's shared expression object
/// for that law alone: the laws retained before and after a link law still
/// decide on the subject's own values, and the first law broken is the one
/// refused.
#[test]
fn link_reads_bind_for_their_own_law_among_the_subjects_other_laws() -> Checked {
    let plain = |id: &str| link_law(id, DOC, "self.limit > 10");
    let linked = link_law("lines_within_limit", DOC, "len(self.lines) > self.limit")?;
    let doc = FactKey::new(DOC, "d");
    let line = FactKey::new(SPECIAL_LINE, "l");
    for (laws, over_limit) in [
        (
            vec![
                plain("limit_low_first")?,
                linked.clone(),
                plain("limit_low_last")?,
            ],
            "limit_low_first",
        ),
        (vec![linked, plain("limit_low_last")?], "limit_low_last"),
    ] {
        for (limit, broken) in [
            (0, Some("lines_within_limit")),
            (1, None),
            (11, Some(over_limit)),
        ] {
            let mut cell = CommandCell::new(|command| command.payload.clone())
                .with_types(document_types()?)
                .with_governing_laws(laws.clone());
            let result = cell.commit(commit_writes_and_links(
                vec![
                    put_new(DOC, "d", json!({"limit": limit}))?,
                    put_new(SPECIAL_LINE, "l", json!({"amount": 1}))?,
                ],
                vec![add_link(&line, "doc", &doc)],
            ));
            let refused = if let Err(CommitError::Law {
                reason: norn_kernel::governing_laws::LawEvaluationError::Violated(failure),
                ..
            }) = &result
                && let DataQualityRuleRef::Law { law_id, .. } = &failure.rule_ref
            {
                Some(law_id.clone())
            } else {
                None
            };
            assert_eq!(refused.as_deref(), broken, "limit {limit}");
            assert_eq!(result.is_ok(), broken.is_none(), "limit {limit}");
        }
    }
    Ok(())
}
