use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::CellError;
use norn_cell::engine::SqlEngine;
use norn_cell::external_work::{
    ClaimAnswer, ClaimRequest, ExternalClaim, ExternalEntry, ReportAnswer, ReportedOutcome,
    SettleAnswer, Settlement, Settling,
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

    fn claim(&self, text: &str) -> Result<Turn, Refusal> {
        let mut cell = self.cell(ConnectorDuty::Serve)?;
        let responsible = self.caller.responsible.as_deref().ok_or_else(|| {
            Refusal::new(
                StatusCode::FORBIDDEN,
                "external.no_responsible_person",
                "nobody answers for this service account",
                "name its responsible person where the account is issued, then sign in again",
            )
        })?;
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
        let mut cell = self.cell(ConnectorDuty::Serve)?;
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
        let mut work = reader
            .open_external_entries(self.connector, now, one_more)
            .map_err(refused)?;
        let mut compensating = reader
            .compensating_external_entries(self.connector, now, one_more)
            .map_err(refused)?;
        let mut earlier = reader
            .earlier_external_entries(self.connector)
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
