#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    reason = "integration-test crate: fixture helpers unwrap and index"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! The runtime refusal taxonomy: every kernel refusal has a
//! stable code, a `category()`, and a safe `{code, category, message}` form.
//! Visibility and internal messages are fixed, wrapper refusals preserve the
//! domain code, classification, and redaction, and the existence-never-leaks
//! matrix holds through the action path.

use crate::support::{commit_writes, demo_scope, main_turn, put_fact};

use std::convert::Infallible;
use std::path::Path;

use norn_ir::{ActionRoot, ObjectTypeDef};
use norn_kernel::action::AuthorizedRejection;
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionRefusal, CellHost,
    Command, CommitError, DecisionRefusal, FactEvent, FactKey, FactVersion, INTERNAL_MESSAGE,
    NOT_FOUND_MESSAGE, Refusable, Refusal, RefusalCategory, StepError, TypeCatalog, commit_action,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};

type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;

fn fixture(path: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[derive(Debug)]
struct HostDown;

impl std::fmt::Display for HostDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("disk /var/lib/cell/tenant-42.sqlite is corrupt")
    }
}

impl std::error::Error for HostDown {}

#[test]
fn internal_refusals_never_carry_details() {
    for refusal in [
        DecisionRefusal::Host(HostDown).refusal(),
        CommitError::Host(HostDown).refusal(),
        ActionRefusal::Decision(DecisionRefusal::Host(HostDown)).refusal(),
    ] {
        assert_eq!(refusal.category, RefusalCategory::Internal);
        assert_eq!(refusal.message, INTERNAL_MESSAGE);
        assert!(refusal.reason.is_none());
        assert!(!refusal.message.contains("tenant-42"));
    }
}

#[test]
fn nested_wrappers_preserve_internal_redaction() {
    let host = CommitError::Host("private tenant database path");
    let expected = host.refusal();
    assert!(expected.reason.is_none());
    let step = StepError::Rejected(host);
    assert!(step.refusal().reason.is_none());
    assert_eq!(step.refusal(), expected);
    assert_eq!(step.refusal().message, INTERNAL_MESSAGE);
    let shell = AuthorizedRejection::Shell(step);
    assert_eq!(shell.refusal(), expected);
    assert!(shell.refusal().reason.is_none());
    assert_eq!(shell.category(), RefusalCategory::Internal);
    assert_eq!(shell.code(), expected.code);
}

struct Policy(Option<ActionDenial>);

impl ActionAuthorizer for Policy {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.0.clone().map_or(Ok(()), Err)
    }
}

/// The matrix: an invisible existing object and an absent object give the
/// identical refusal; a forbidden call on an absent object is not-found too;
/// permission is reported only for a visible target.
#[test]
fn existence_never_leaks_matrix() {
    let entity = fixture("ir/entity-v2/artifact-set/commerce-sales-order.entity.json");
    let types: Vec<ObjectTypeDef> =
        vec![serde_json::from_value(entity["payload"]["objectType"].clone()).unwrap()];
    let catalog = TypeCatalog::new(&types);
    let action: ActionRoot = serde_json::from_value(
        fixture("ir/commerce-sales-order-submit-invoice.action.json")["payload"].clone(),
    )
    .unwrap();
    let mut cell = Cell::new(|command: &Command<JsonObject>| command.payload.clone());
    cell.commit(commit_writes(vec![put_fact(
        FactKey::new("commerce.SalesOrder", "SO-HIDDEN"),
        FactVersion::ABSENT,
        serde_json::from_value(json!({ "so_number": "SO-HIDDEN", "status": "approved" })).unwrap(),
    )]))
    .unwrap();
    let call = |so_number: &str| ActionCall {
        action: &action,
        action_artifact_id: "fixture.action",
        action_version: "0.1.0",
        scope: demo_scope(),
        actor: "agent:outsider".to_owned(),
        approved_intent: None,
        input: JsonObject::from([(
            "so_number".to_owned(),
            JsonValue::String(so_number.to_owned()),
        )]),
        idempotency_key: "k".to_owned(),
        object_type: None,
        turn: main_turn("t".to_owned(), 0),
        trace: None,
    };
    let invisible = Policy(Some(ActionDenial::Invisible));
    let forbidden = Policy(Some(ActionDenial::Forbidden {
        reason: "cedar_deny".to_owned(),
    }));
    let allow = Policy(None);
    let mut refuse = |so_number: &str, policy: &Policy| {
        commit_action(&mut cell, &catalog, &call(so_number), policy)
            .unwrap_err()
            .refusal()
    };
    let hidden = refuse("SO-HIDDEN", &invisible);
    let absent = refuse("SO-MISSING", &allow);
    let absent_forbidden = refuse("SO-MISSING", &forbidden);
    assert_eq!(
        hidden, absent,
        "an invisible object must read exactly like an absent one"
    );
    assert_eq!(absent, absent_forbidden);
    for refusal in [&hidden, &absent, &absent_forbidden] {
        assert!(refusal.reason.is_none());
    }
    assert_eq!(hidden.code, "action.target_not_found");
    assert_eq!(hidden.category, RefusalCategory::Visibility);
    assert_eq!(hidden.message, NOT_FOUND_MESSAGE);
    let denied = refuse("SO-HIDDEN", &forbidden);
    assert_eq!(denied.category, RefusalCategory::Permission);
    assert_eq!(denied.code, "action.permission_denied");
    assert_eq!(cell.ledger().len(), 1, "no refusal committed anything");
}

#[test]
fn only_engine_defined_stale_paths_are_retryable() {
    let key = FactKey::new("demo.Item", "one");
    let stale = ActionRefusal::<Infallible>::StalePreconditionRead {
        key: key.clone(),
        link: None,
    }
    .refusal();
    assert!(stale.retryable);
    assert!(
        !ActionRefusal::<Infallible>::IdempotencyConflict { key: "used".into() }
            .refusal()
            .retryable
    );
    assert!(!Refusal::new("unknown", RefusalCategory::Conflict, "conflict").retryable);
    assert!(
        CommitError::<Infallible>::Conflict {
            key,
            expected: FactVersion(1),
            current: FactVersion(2)
        }
        .refusal()
        .retryable
    );
}
