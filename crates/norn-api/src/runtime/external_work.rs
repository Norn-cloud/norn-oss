use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::CellError;
use norn_cell::engine::SqlEngine;
use norn_cell::external_work::{
    ClaimAnswer, ClaimRequest, ExternalClaim, ExternalEntry, ExternalList, ReportAnswer,
    ReportedOutcome, SettleAnswer, Settlement, Settling,
};
use norn_ir::RuntimeValue;
use norn_ir::access::ConnectorDuty;
use serde::{Deserialize, Serialize};

use super::{CellRuntime, HttpRequest, HttpResponse, encode_json_result, percent_decode_path};
#[cfg(not(target_arch = "wasm32"))]
use crate::actions::v2::entropy;
use crate::authz::read_denied;
use crate::clock::{Clock as _, ManualClock};
use crate::host::{CellGuard, DevHost};
use crate::policy::{LocalActor, with_actor};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(crate) const CONNECTORS_PREFIX: &str = "/v1/connectors/";

const LISTED: u64 = 100;
const MOST_LISTED: u64 = 500;
const MAX_REQUEST_KEY_BYTES: usize = 200;

macro_rules! bodies {
    ($( struct $name:ident { $( $field:ident : $type:ty ),* $(,)? } )*) => {$(
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct $name { $( $field: $type ),* }
    )*};
}

bodies! {
    struct Claim { request_key: String, lease_millis: u64 }
    struct Report { token: String, outcome: ReportedOutcome, value: RuntimeValue }
    struct Settle {
        operation_key: String, generation: u64, revision: String, decision: Settlement, note: String,
    }
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Turn {
    Claimed { work: Box<ExternalClaim> },
    Empty,
    Busy { until: u64 },
    NeedsSettlement,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Recorded {
    recorded_at: u64,
    repeated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Settled {
    settled_at: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    work: Vec<ExternalEntry>,
    compensating: Vec<ExternalEntry>,
    earlier: Vec<ExternalEntry>,
    partial: bool,
}

struct Desk<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    connector: &'a str,
    caller: &'a LocalActor,
    clock: &'a ManualClock,
}

#[cfg(target_arch = "wasm32")]
fn entropy(_bytes: &mut [u8]) -> Result<(), CellError> {
    Err(CellError::ComputeRefused("external.no_randomness"))
}

fn conflict(code: &str, message: &str, explanation: &str) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, code, message, explanation)
}

fn refused(error: CellError) -> Refusal {
    if let CellError::ComputeRefused(code) = &error
        && code.starts_with("external.")
    {
        return match *code {
            "external.report_too_large" => Refusal::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                code,
                "the report is too large",
                "a report holds at most 64 KiB; send a reference to larger results",
            ),
            "external.work_changed" => conflict(
                code,
                "the work has changed since it was listed",
                "list the work again, look at its reports and evidence, and decide with the new revision",
            ),
            "external.settlement_note" => {
                Refusal::invalid("say why in a note of at most 512 bytes")
            }
            "external.settled_by_its_service" => Refusal::new(
                StatusCode::FORBIDDEN,
                code,
                "whoever did the work, or answers for the service that did it, cannot settle it",
                "another person with the settle permission has to decide",
            ),
            _ => Refusal::invalid("the request does not fit this work"),
        };
    }
    if matches!(
        error,
        CellError::OutboxLedgerRefused { .. } | CellError::PerformClaimNotPending { .. }
    ) {
        return conflict(
            "external.decision_does_not_fit",
            "the work is not in a state that allows this",
            "list the work again and decide on its current state",
        );
    }
    Refusal::from_compute(error)
}

fn body<'a, T: Deserialize<'a>>(text: &'a str, needs: &str) -> Result<T, Refusal> {
    serde_json::from_str(text).map_err(|_error| Refusal::invalid(needs))
}

impl<'a, E: SqlEngine> Desk<'a, E> {
    fn cell(&self, duty: ConnectorDuty) -> Result<CellGuard<'a, E>, Refusal> {
        if !self
            .host
            .authorizer
            .has_connector_duty(&self.caller.user_id, duty, self.connector)
        {
            return Err(read_denied());
        }
        let mut cell = self.host.cell()?;
        cell.advance_to(self.clock.now());
        Ok(cell)
    }

    fn serve_cell(&self) -> Result<(CellGuard<'a, E>, &'a str), Refusal> {
        let cell = self.cell(ConnectorDuty::Serve)?;
        let responsible = self.caller.responsible.as_deref().ok_or_else(|| {
            Refusal::new(
                StatusCode::FORBIDDEN,
                "external.no_responsible_person",
                "nobody answers for this service account",
                "name its responsible person where the account is issued, then sign in again",
            )
        })?;
        Ok((cell, responsible))
    }

    fn claim(&self, text: &str) -> Result<Turn, Refusal> {
        let (mut cell, responsible) = self.serve_cell()?;
        let asked: Claim = body(
            text,
            "a claim needs a JSON object with requestKey and leaseMillis",
        )?;
        if asked.request_key.is_empty()
            || asked.request_key.len() > MAX_REQUEST_KEY_BYTES
            || asked.lease_millis == 0
        {
            return Err(Refusal::invalid(
                "requestKey holds 1 to 200 bytes and leaseMillis is at least 1",
            ));
        }
        let key = cell
            .owner()
            .receipt_handle_key(|bytes| entropy(bytes))
            .map_err(Refusal::host)?;
        let mut nonce = [0_u8; 16];
        entropy(&mut nonce).map_err(Refusal::host)?;
        let answer = cell
            .claim_external(
                &key,
                &ClaimRequest {
                    connector: self.connector,
                    service: &self.caller.user_id,
                    responsible,
                    nonce,
                    request_key: &asked.request_key,
                    lease_millis: asked.lease_millis,
                },
            )
            .map_err(refused)?;
        Ok(match answer {
            ClaimAnswer::Claimed(work) => Turn::Claimed { work },
            ClaimAnswer::Empty => Turn::Empty,
            ClaimAnswer::Busy { until } => Turn::Busy { until },
            ClaimAnswer::NeedsSettlement => Turn::NeedsSettlement,
            ClaimAnswer::Ended => {
                return Err(conflict(
                    "external.claim_ended",
                    "the claim made with this request key has ended",
                    "ask for the next work with a new request key",
                ));
            }
        })
    }

    fn report(&self, text: &str) -> Result<Recorded, Refusal> {
        let (mut cell, _responsible) = self.serve_cell()?;
        let told: Report = body(
            text,
            "a report needs a JSON object with token, outcome and value; outcome is succeeded, failed, timed_out or unknown",
        )?;
        let answer = cell
            .report_external(
                (self.connector, &self.caller.user_id),
                &told.token,
                (told.outcome, &told.value),
            )
            .map_err(refused)?;
        match answer {
            ReportAnswer::Recorded { at, repeated } => Ok(Recorded {
                recorded_at: at,
                repeated,
            }),
            ReportAnswer::Differs => Err(conflict(
                "external.report_differs",
                "this work already has another report",
                "the first report stands",
            )),
            ReportAnswer::Refused => Err(conflict(
                "external.no_live_claim",
                "no live claim has this token",
                "do not repeat the work; someone with the settle permission decides what happens next",
            )),
        }
    }

    fn settle(&self, text: &str) -> Result<Settled, Refusal> {
        let mut cell = self.cell(ConnectorDuty::Settle)?;
        let asked: Settle = body(
            text,
            "settling needs a JSON object with operationKey, generation, revision, decision and note; decision is reissue, require_compensation, not_dispatched, {\"confirm\":{\"ok\":true,\"value\":null}} or {\"compensated\":{\"ok\":true}}",
        )?;
        let answer = cell
            .settle_external(&Settling {
                connector: self.connector,
                operation_key: &asked.operation_key,
                generation: asked.generation,
                revision: &asked.revision,
                actor: &self.caller.user_id,
                decision: &asked.decision,
                note: &asked.note,
            })
            .map_err(refused)?;
        match answer {
            SettleAnswer::Settled { at } => Ok(Settled { settled_at: at }),
            SettleAnswer::Unknown => Err(Refusal::new(
                StatusCode::NOT_FOUND,
                "external.unknown_work",
                "this connector has no such work",
                "list the work of the connector and use its operationKey",
            )),
        }
    }

    fn list(&self, limit: Option<&str>) -> Result<Listed, Refusal> {
        let cell = self.cell(ConnectorDuty::Settle)?;
        let limit = limit.map_or(Ok(LISTED), |text| {
            text.parse()
                .ok()
                .filter(|limit| (1..=MOST_LISTED).contains(limit))
                .ok_or_else(|| Refusal::invalid("limit is a number from 1 to 500"))
        })?;
        let most = usize::try_from(limit).map_err(Refusal::host)?;
        let reader = cell.owner().read();
        let (now, one_more) = (cell.now().as_millis(), limit.saturating_add(1));
        let ExternalList {
            mut work,
            mut compensating,
            mut earlier,
        } = reader
            .external_list(self.connector, now, one_more)
            .map_err(refused)?;
        let partial = [&work, &compensating, &earlier]
            .iter()
            .any(|listed| listed.len() > most);
        work.truncate(most);
        compensating.truncate(most);
        earlier.truncate(most);
        Ok(Listed {
            work,
            compensating,
            earlier,
            partial,
        })
    }
}

impl<E: SqlEngine> CellRuntime<E> {
    pub fn fence_external_work(&self, operator: &str) -> Result<u64, Refusal> {
        self.with_definitions(|host, _asked_at| {
            let mut cell = host.cell()?;
            cell.advance_to(self.clock.now());
            cell.fence_external(operator).map_err(refused)
        })
    }

    pub(super) fn dispatch_external_work(
        &self,
        req: &HttpRequest,
        rest: &str,
        scope: &ScopeQuery,
        params: &BTreeMap<String, String>,
        actor: Option<&LocalActor>,
    ) -> HttpResponse {
        let Some((connector, order)) = rest.split_once("/work") else {
            return HttpResponse::refusal(&unknown_route(&req.path));
        };
        let wanted = if order.is_empty() { "GET" } else { "POST" };
        if !matches!(order, "" | ":claim" | ":report" | ":settle") {
            return HttpResponse::refusal(&unknown_route(&req.path));
        }
        if req.method != wanted {
            return HttpResponse::method_not_allowed(wanted);
        }
        if params.keys().any(|name| {
            !(matches!(name.as_str(), "orgId" | "environmentId")
                || order.is_empty() && name == "limit")
        }) {
            return HttpResponse::refusal(&Refusal::invalid("unexpected connector work parameter"));
        }
        let connector = match percent_decode_path(connector) {
            Ok(connector) => connector,
            Err(error) => return HttpResponse::refusal(&Refusal::invalid(error)),
        };
        self.with_definitions(|host, _asked_at| {
            with_actor(actor, || {
                let _epoch = host.definition_read()?;
                host.scope()
                    .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
                    .map_err(|_refusal| read_denied())?;
                let desk = Desk {
                    host,
                    connector: &connector,
                    caller: actor.ok_or_else(read_denied)?,
                    clock: &self.clock,
                };
                Ok(match order {
                    ":claim" => encode_json_result(desk.claim(&req.body)),
                    ":report" => encode_json_result(desk.report(&req.body)),
                    ":settle" => encode_json_result(desk.settle(&req.body)),
                    _ => encode_json_result(desk.list(params.get("limit").map(String::as_str))),
                })
            })
        })
        .unwrap_or_else(|refusal| HttpResponse::refusal(&refusal))
    }
}

fn unknown_route(path: &str) -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "route.not_found",
        "unknown route",
        format!("no route matches {path}"),
    )
}

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use norn_cell::engine::{NativeEngine, SqlEngine as _};
    use norn_cell::{ClaimOutcome, StoreOptions};
    use norn_ir::RuntimeValue;
    use norn_kernel::authz::ActorKind;
    use norn_kernel::world::outbox::Queue;
    use norn_kernel::world::outbox_ledger::{
        OutboxDigest, OutboxRecord, OutboxRecordKind, ProviderDedupContract,
    };
    use norn_kernel::{
        CellCommit, CellHost as _, Command, CommandId, Effect, FactKey, FactMutation, FactVersion,
        FactWrite, FreshnessPolicy, Generation, IdempotencyKey, LogicalTime,
    };
    use serde_json::{Value, json, value::RawValue};

    use super::{CellRuntime, HttpRequest};
    use crate::policy::LocalActor;
    use crate::runtime::{DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
    use crate::scope::CellScope;

    type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const CONNECTOR: &str = "sample.mail";
    const COMMANDS: &str = "/payload/extensions/norn.v2~11.0.0/action";
    const OUTCOMES: [&str; 4] = ["succeeded", "failed", "timed_out", "unknown"];

    fn service_actor(responsible: Option<&str>) -> LocalActor {
        LocalActor {
            actor_kind: ActorKind::Service,
            responsible: responsible.map(ToOwned::to_owned),
            ..LocalActor::new("service:mail".to_owned(), vec!["mail_worker".to_owned()])
                .with_auth_method("api_key")
                .attested()
        }
    }

    fn owner_actor() -> LocalActor {
        LocalActor::new(
            "user:owner".to_owned(),
            vec!["owner".to_owned(), "admin".to_owned()],
        )
        .attested()
    }

    fn keeper_actor() -> LocalActor {
        LocalActor::new("user:keeper".to_owned(), vec!["keeper".to_owned()]).attested()
    }

    fn documents() -> Test<Vec<Value>> {
        let mut documents: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/members.json"))?;
        for document in &mut documents {
            if document.get("artifactId").and_then(Value::as_str) == Some("sample.relabel.action") {
                let action = document
                    .pointer_mut(COMMANDS)
                    .and_then(Value::as_object_mut)
                    .ok_or("no action")?;
                action.insert(
                    "commands".to_owned(),
                    json!([{
                        "connector": CONNECTOR,
                        "operation": "update",
                        "doctype": "Note",
                        "name": "ids.card",
                        "fields": {"text": "input.label"}
                    }]),
                );
            }
            if document.get("kind").and_then(Value::as_str) == Some("policy") {
                let rules = document
                    .pointer_mut("/payload/rules")
                    .and_then(Value::as_array_mut)
                    .ok_or("no rules")?;
                rules.push(json!({
                    "ruleId": "norn_serve_sample_mail",
                    "actions": [format!("norn.serve:{CONNECTOR}")],
                    "resourceType": "norn.Connector",
                    "allOf": [{"role": {"anyOf": ["mail_worker"]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                }));
                rules.push(json!({
                    "ruleId": "norn_settle_sample_mail",
                    "actions": [format!("norn.settle:{CONNECTOR}")],
                    "resourceType": "norn.Connector",
                    "allOf": [{"role": {"anyOf": ["keeper"]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                }));
            }
        }
        Ok(documents)
    }

    fn send(
        runtime: &CellRuntime<NativeEngine>,
        actor: &LocalActor,
        path: &str,
        body: &str,
    ) -> Test<(u16, Value)> {
        let request = HttpRequest {
            method: if body.is_empty() { "GET" } else { "POST" }.to_owned(),
            path: path.to_owned(),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            headers: BTreeMap::new(),
            body: body.to_owned(),
        };
        let answer = runtime.dispatch(&request, Some(actor));
        Ok((answer.status, serde_json::from_str(&answer.body)?))
    }

    fn open_runtime() -> Test<(tempfile::TempDir, CellRuntime<NativeEngine>)> {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("report_guard.sqlite");
        let docs = documents()?;
        let app_artifacts: Vec<Box<RawValue>> =
            serde_json::from_str(&serde_json::to_string(&docs)?)?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let engine = NativeEngine::open_unsynced(&stored, StoreOptions::default())?;
        let runtime = CellRuntime::open_engine(engine, scope, DEFAULT_LOCAL_CLOCK_MS, &packs, None)
            .map_err(|refusal| format!("{}: {}", refusal.code, refusal.explanation))?;
        let now = runtime.advance_clock_to(DEFAULT_LOCAL_CLOCK_MS.saturating_add(10));
        let values = BTreeMap::from([("label".to_owned(), RuntimeValue::from("one"))]);
        runtime
            .with_definitions(|host, _| {
                let mut cell = host.cell()?;
                cell.advance_to(LogicalTime::from_millis(now));
                cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: FactKey::new("sample.Card", "c1"),
                        expected: FactVersion(0),
                        mutation: FactMutation::Put { values },
                    }],
                    ..CellCommit::empty()
                })
                .map_err(crate::refusal::Refusal::host)?;
                Ok(())
            })
            .map_err(|refusal| format!("{}: {}", refusal.code, refusal.explanation))?;
        Ok((directory, runtime))
    }

    #[test]
    fn report_refuses_service_without_responsible_person_and_allows_accountable_owner() -> Test {
        let mut cases = Vec::new();
        for outcome in OUTCOMES {
            for expired in [false, true] {
                cases.push((outcome, expired));
            }
        }
        norn_testkit::finite::check_oracle(cases, |(outcome, expired)| -> Test {
            let (_directory, runtime) = open_runtime()?;
            let enqueue_body = json!({
                "ids": {"card": "c1"},
                "input": {"label": format!("l-{outcome}-{expired}")},
                "idempotencyKey": format!("k-{outcome}-{expired}")
            });
            let (status, body) = send(
                &runtime,
                &owner_actor(),
                "/v2/actions/sample.relabel",
                &enqueue_body.to_string(),
            )?;
            assert_eq!(status, 200, "{body}");

            let unkept = service_actor(None);
            let accountable = service_actor(Some("user:issuer"));
            let claim_path = format!("/v1/connectors/{CONNECTOR}/work:claim");
            let report_path = format!("/v1/connectors/{CONNECTOR}/work:report");

            let before_claim = runtime.head_commit_seq();
            let (claim_denied, claim_denied_body) = send(
                &runtime,
                &unkept,
                &claim_path,
                &json!({"requestKey": "req-0", "leaseMillis": 40}).to_string(),
            )?;
            assert_eq!(
                (claim_denied, claim_denied_body.get("code")),
                (403, Some(&json!("external.no_responsible_person"))),
                "{claim_denied_body}"
            );
            assert_eq!(runtime.head_commit_seq(), before_claim);

            let (claim_status, claim_body) = send(
                &runtime,
                &accountable,
                &claim_path,
                &json!({"requestKey": "req-1", "leaseMillis": 40}).to_string(),
            )?;
            assert_eq!(claim_status, 200, "{claim_body}");
            let token = claim_body
                .pointer("/work/token")
                .and_then(Value::as_str)
                .ok_or("missing claim token")?
                .to_owned();

            if expired {
                let target = runtime.clock_ms().saturating_add(100);
                assert_eq!(runtime.advance_clock_to(target), target);
            }

            let report_body = json!({
                "token": token,
                "outcome": outcome,
                "value": {"ok": true}
            })
            .to_string();

            let before_refused_report = runtime.head_commit_seq();
            let (refused_status, refused_body) =
                send(&runtime, &unkept, &report_path, &report_body)?;
            assert_eq!(
                (refused_status, refused_body.get("code")),
                (403, Some(&json!("external.no_responsible_person"))),
                "{refused_body}"
            );
            assert_eq!(runtime.head_commit_seq(), before_refused_report);

            let (allowed_status, allowed_body) =
                send(&runtime, &accountable, &report_path, &report_body)?;
            if expired {
                assert_eq!(
                    (allowed_status, allowed_body.get("code")),
                    (409, Some(&json!("external.no_live_claim"))),
                    "{allowed_body}"
                );
            } else {
                assert_eq!(allowed_status, 200, "{allowed_body}");
                assert_eq!(allowed_body.get("repeated"), Some(&json!(false)));
            }
            Ok(())
        })
    }

    fn seed_fifo_command(runtime: &CellRuntime<NativeEngine>, command_id: &str) -> Test {
        let now = runtime.clock_ms();
        let payload = BTreeMap::from([
            ("kind".to_owned(), RuntimeValue::from("perform")),
            ("function".to_owned(), RuntimeValue::from("pay.charge")),
            ("functionVersion".to_owned(), RuntimeValue::from("1")),
        ]);
        runtime
            .with_definitions(|host, _| {
                let mut cell = host.cell()?;
                cell.advance_to(LogicalTime::from_millis(now));
                cell.commit(CellCommit {
                    effects: vec![Effect::Perform(Command {
                        id: CommandId(command_id.to_owned()),
                        generation: Generation(0),
                        idempotency_key: IdempotencyKey(command_id.to_owned()),
                        freshness: FreshnessPolicy::AppendOnly,
                        deadline: None,
                        payload,
                    })],
                    ..CellCommit::empty()
                })
                .map_err(crate::refusal::Refusal::host)?;
                Ok(())
            })
            .map_err(|refusal| format!("{}: {}", refusal.code, refusal.explanation))?;
        Ok(())
    }

    fn seed_legacy_earlier_connector_command(stored: &std::path::Path, command_id: &str) -> Test {
        let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
        let raw_cell_id = engine
            .query_optional(
                r#"SELECT "value" FROM "_norn_meta" WHERE "key" = 'binding:cell_id'"#,
                &[],
                |row| row.get::<String>(0),
            )?
            .unwrap_or_else(|| "00000000000000000000000000000000".to_owned());
        let cell_id = norn_cell::cell_identity::CellId::try_from(raw_cell_id)?;
        let operation = norn_kernel::world::outbox::OperationKey::derive(
            &cell_id,
            &CommandId(command_id.to_owned()),
        )?;
        let command = Command {
            id: CommandId(command_id.to_owned()),
            generation: Generation(0),
            idempotency_key: IdempotencyKey(command_id.to_owned()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload: json!({
                "type": "norn.connector.command/v1",
                "connector": CONNECTOR,
                "operation": "update",
                "doctype": "Note",
                "name": "c1",
                "actionId": "sample.relabel",
                "actionCall": "c-legacy",
                "fields": {"text": "legacy"}
            }),
        };
        let record = OutboxRecord {
            operation,
            generation: 0,
            kind: OutboxRecordKind::Requested {
                queue: Queue::Fifo,
                payload_digest: OutboxDigest::from_bytes([3_u8; 32]),
                dedup_contract: ProviderDedupContract::None,
                commit_seq: 1,
            },
        };
        engine.execute(
            r#"INSERT INTO "_norn_outbox" ("command_id","position","generation","commit_seq","idempotency_key","deadline","command","result","consumed_commit_seq","queue") VALUES (?1, (SELECT COALESCE(MAX("position"),0)+1 FROM "_norn_outbox"), 0, 1, ?1, NULL, ?2, NULL, NULL, 'fifo')"#,
            &[command_id.into(), serde_json::to_string(&command)?.into()],
        )?;
        engine.execute(
            r#"INSERT INTO "_norn_outbox_record" ("command_id","epoch","seq","generation","record") VALUES (?1, 0, 1, 0, ?2)"#,
            &[command_id.into(), serde_json::to_string(&record)?.into()],
        )?;
        Ok(())
    }

    type FifoClaim = ClaimOutcome<BTreeMap<String, RuntimeValue>, BTreeMap<String, RuntimeValue>>;

    fn claim_fifo(runtime: &CellRuntime<NativeEngine>) -> Result<FifoClaim, String> {
        let now = runtime.clock_ms();
        runtime
            .with_definitions(|host, _| {
                let mut cell = host.cell()?;
                cell.advance_to(LogicalTime::from_millis(now));
                cell.claim_perform()
                    .map_err(crate::refusal::Refusal::from_compute)
            })
            .map_err(|refusal| refusal.code)
    }

    #[derive(Debug, Clone, Copy)]
    enum EndToEndCase {
        ExpiryBlocksStaleClaimSettleDirect,
        ExpiryBlocksStaleClaimSettleViaClaim,
        FenceCoversExternalAndFifoAndEnablesConfirm,
        FifoLedgerChangesRevision,
    }

    fn check_expiry_blocks_stale_claim_settle(
        runtime: &CellRuntime<NativeEngine>,
        via_claim: bool,
    ) -> Test {
        let list_path = format!("/v1/connectors/{CONNECTOR}/work");
        let claim_path = format!("/v1/connectors/{CONNECTOR}/work:claim");
        let settle_path = format!("/v1/connectors/{CONNECTOR}/work:settle");
        let keeper = keeper_actor();
        let worker = service_actor(Some("user:issuer"));
        let (status, body) = send(
            runtime,
            &owner_actor(),
            "/v2/actions/sample.relabel",
            &json!({"ids": {"card": "c1"}, "input": {"label": "exp"}, "idempotencyKey": "exp"})
                .to_string(),
        )?;
        assert_eq!(status, 200, "{body}");
        let (status, body) = send(
            runtime,
            &worker,
            &claim_path,
            &json!({"requestKey": "r-1", "leaseMillis": 40}).to_string(),
        )?;
        assert_eq!(status, 200, "{body}");
        let (status, listed_claimed) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{listed_claimed}");
        let op = listed_claimed
            .pointer("/work/0/operationKey")
            .and_then(Value::as_str)
            .ok_or("missing op")?
            .to_owned();
        let rev_claimed = listed_claimed
            .pointer("/work/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing rev")?
            .to_owned();
        assert_eq!(
            listed_claimed.pointer("/work/0/stage"),
            Some(&json!("claimed"))
        );
        let mid_time = runtime.clock_ms().saturating_add(15);
        assert_eq!(runtime.advance_clock_to(mid_time), mid_time);
        let (status, listed_still_live) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{listed_still_live}");
        assert_eq!(
            listed_still_live.pointer("/work/0/revision"),
            Some(&json!(rev_claimed))
        );
        let expired_time = mid_time.saturating_add(50);
        assert_eq!(runtime.advance_clock_to(expired_time), expired_time);
        if via_claim {
            let (status, probe) = send(
                runtime,
                &worker,
                &claim_path,
                &json!({"requestKey": "r-2", "leaseMillis": 40}).to_string(),
            )?;
            assert_eq!((status, probe), (200, json!({"state": "needs_settlement"})));
        }
        let (stale_status, stale_body) = send(
            runtime,
            &keeper,
            &settle_path,
            &json!({
                "operationKey": op,
                "generation": 0,
                "revision": rev_claimed,
                "decision": "reissue",
                "note": "stale claim listing"
            })
            .to_string(),
        )?;
        assert_eq!(
            (stale_status, stale_body.get("code")),
            (409, Some(&json!("external.work_changed"))),
            "{stale_body}"
        );
        let (status, listed_expired) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{listed_expired}");
        assert_eq!(
            listed_expired.pointer("/work/0/stage"),
            Some(&json!("needs_settlement"))
        );
        let rev_expired = listed_expired
            .pointer("/work/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing expired rev")?
            .to_owned();
        assert_ne!(rev_expired, rev_claimed);
        let (fresh_status, fresh_body) = send(
            runtime,
            &keeper,
            &settle_path,
            &json!({
                "operationKey": op,
                "generation": 0,
                "revision": rev_expired,
                "decision": "reissue",
                "note": "fresh post-expiry listing"
            })
            .to_string(),
        )?;
        assert_eq!(fresh_status, 200, "{fresh_body}");
        Ok(())
    }

    fn check_fence_covers_all_queues(
        stored: &std::path::Path,
        runtime: &CellRuntime<NativeEngine>,
    ) -> Test {
        let list_path = format!("/v1/connectors/{CONNECTOR}/work");
        let settle_path = format!("/v1/connectors/{CONNECTOR}/work:settle");
        let keeper = keeper_actor();
        let (status, body) = send(
            runtime,
            &owner_actor(),
            "/v2/actions/sample.relabel",
            &json!({"ids": {"card": "c1"}, "input": {"label": "ext"}, "idempotencyKey": "ext"})
                .to_string(),
        )?;
        assert_eq!(status, 200, "{body}");
        seed_fifo_command(runtime, "fifo-pay")?;
        seed_legacy_earlier_connector_command(stored, "earlier-mail")?;
        let (status, before_list) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{before_list}");
        let earlier_op = before_list
            .pointer("/earlier/0/operationKey")
            .and_then(Value::as_str)
            .ok_or("missing earlier op")?
            .to_owned();
        let earlier_rev = before_list
            .pointer("/earlier/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing earlier rev")?
            .to_owned();
        let (refused_confirm, _) = send(
            runtime,
            &keeper,
            &settle_path,
            &json!({
                "operationKey": earlier_op,
                "generation": 0,
                "revision": earlier_rev,
                "decision": {"confirm": {"ok": true, "value": null}},
                "note": "before fence"
            })
            .to_string(),
        )?;
        assert_eq!(refused_confirm, 409);
        let fenced_first = runtime
            .fence_external_work("operator: ops")
            .map_err(|refusal| refusal.code)?;
        let fenced_second = runtime
            .fence_external_work("operator: ops")
            .map_err(|refusal| refusal.code)?;
        assert_eq!(fenced_first, 3);
        assert_eq!(fenced_second, 3);
        assert!(matches!(
            claim_fifo(runtime),
            Ok(ClaimOutcome::HeadFenced { .. })
        ));
        let (status, after_list) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{after_list}");
        assert_eq!(
            after_list.pointer("/work/0/stage"),
            Some(&json!("needs_settlement"))
        );
        let fenced_earlier_rev = after_list
            .pointer("/earlier/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing fenced earlier rev")?
            .to_owned();
        assert_ne!(fenced_earlier_rev, earlier_rev);
        let (wd_status, _) = send(
            runtime,
            &keeper,
            &settle_path,
            &json!({
                "operationKey": earlier_op,
                "generation": 0,
                "revision": fenced_earlier_rev,
                "decision": "not_dispatched",
                "note": "fenced cannot withdraw"
            })
            .to_string(),
        )?;
        assert_eq!(wd_status, 409);
        let (confirm_status, confirm_body) = send(
            runtime,
            &keeper,
            &settle_path,
            &json!({
                "operationKey": earlier_op,
                "generation": 0,
                "revision": fenced_earlier_rev,
                "decision": {"confirm": {"ok": true, "value": null}},
                "note": "confirmed after fence"
            })
            .to_string(),
        )?;
        assert_eq!(confirm_status, 200, "{confirm_body}");
        Ok(())
    }

    fn check_fifo_ledger_changes_revision(
        stored: &std::path::Path,
        runtime: &CellRuntime<NativeEngine>,
    ) -> Test {
        let list_path = format!("/v1/connectors/{CONNECTOR}/work");
        let settle_path = format!("/v1/connectors/{CONNECTOR}/work:settle");
        let keeper = keeper_actor();
        seed_legacy_earlier_connector_command(stored, "earlier-ledger")?;
        let (status, initial_list) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{initial_list}");
        let op = initial_list
            .pointer("/earlier/0/operationKey")
            .and_then(Value::as_str)
            .ok_or("missing earlier op")?
            .to_owned();
        let initial_rev = initial_list
            .pointer("/earlier/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing initial rev")?
            .to_owned();
        let (status, repeated_list) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{repeated_list}");
        assert_eq!(
            repeated_list.pointer("/earlier/0/revision"),
            Some(&json!(initial_rev))
        );
        let claimed = match claim_fifo(runtime) {
            Ok(ClaimOutcome::Fresh(command)) => command,
            other => return Err(format!("expected fresh claim, got {other:?}").into()),
        };
        let (status, dispatched_list) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{dispatched_list}");
        let dispatched_rev = dispatched_list
            .pointer("/earlier/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing dispatched rev")?
            .to_owned();
        assert_ne!(dispatched_rev, initial_rev);
        let (stale_status, stale_body) = send(
            runtime,
            &keeper,
            &settle_path,
            &json!({
                "operationKey": op,
                "generation": 0,
                "revision": initial_rev,
                "decision": "not_dispatched",
                "note": "stale before dispatch"
            })
            .to_string(),
        )?;
        assert_eq!(
            (stale_status, stale_body.get("code")),
            (409, Some(&json!("external.work_changed"))),
            "{stale_body}"
        );
        let recorded = runtime
            .with_definitions(|host, _| {
                let mut cell = host.cell()?;
                cell.complete_perform(
                    &claimed,
                    BTreeMap::from([("ok".to_owned(), RuntimeValue::from(true))]),
                )
                .map_err(crate::refusal::Refusal::from_compute)
            })
            .map_err(|refusal| refusal.code)?;
        assert!(recorded.is_some());
        let (status, resolved_list) = send(runtime, &keeper, &list_path, "")?;
        assert_eq!(status, 200, "{resolved_list}");
        let resolved_rev = resolved_list
            .pointer("/earlier/0/revision")
            .and_then(Value::as_str)
            .ok_or("missing resolved rev")?
            .to_owned();
        assert_ne!(resolved_rev, dispatched_rev);
        assert_ne!(resolved_rev, initial_rev);
        Ok(())
    }

    #[test]
    fn fence_and_revision_enforce_all_queues_and_expiry() -> Test {
        let cases = [
            EndToEndCase::ExpiryBlocksStaleClaimSettleDirect,
            EndToEndCase::ExpiryBlocksStaleClaimSettleViaClaim,
            EndToEndCase::FenceCoversExternalAndFifoAndEnablesConfirm,
            EndToEndCase::FifoLedgerChangesRevision,
        ];
        norn_testkit::finite::check_oracle(cases, |case| -> Test {
            let (directory, runtime) = open_runtime()?;
            let stored = directory.path().join("report_guard.sqlite");
            match case {
                EndToEndCase::ExpiryBlocksStaleClaimSettleDirect => {
                    check_expiry_blocks_stale_claim_settle(&runtime, false)
                }
                EndToEndCase::ExpiryBlocksStaleClaimSettleViaClaim => {
                    check_expiry_blocks_stale_claim_settle(&runtime, true)
                }
                EndToEndCase::FenceCoversExternalAndFifoAndEnablesConfirm => {
                    check_fence_covers_all_queues(&stored, &runtime)
                }
                EndToEndCase::FifoLedgerChangesRevision => {
                    check_fifo_ledger_changes_revision(&stored, &runtime)
                }
            }
        })
    }
}
