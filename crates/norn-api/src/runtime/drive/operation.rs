use norn_ir::{RuntimeValue, canonical::domain_hash_hex};
use serde::Deserialize;
use serde_json::json;

use super::source::{Item, Observation, WriteAccess, filename, path_id, strong_tag};
use super::{DriveHost, HttpResponse, denied, moved, unknown};
use crate::actions::{ActionAnswer, ActionCallOutcome, ActionQuery, ActionReceipt, v2};
use crate::policy::with_actor;
use crate::principal::enterprise::{Session, strict_json};
use crate::privacy::DisclosedQueriedObject;
use crate::refusal::Refusal;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Intent {
    idempotency_key: String,
    pub(super) revision: String,
    pub(super) requested: String,
}

pub(super) struct Action {
    id: &'static str,
    preview: bool,
    intent: Intent,
}

pub(super) fn field<'a>(record: &'a DisclosedQueriedObject, key: &str) -> Result<&'a str, Refusal> {
    record
        .values
        .as_ref()
        .and_then(|row| row.get(key))
        .and_then(RuntimeValue::as_str)
        .ok_or_else(denied)
}

impl Action {
    pub(super) fn parse(path: &str, body: &str) -> Result<Self, Refusal> {
        let endpoint = path.strip_prefix("/v2/actions/").ok_or_else(denied)?;
        let preview = endpoint.strip_suffix("/preflight");
        let id = match preview.unwrap_or(endpoint) {
            "drive.propose" => "drive.propose",
            "drive.approve" => "drive.approve",
            "drive.release" => "drive.release",
            _ => return Err(denied()),
        };
        let intent: Intent = strict_json(body.as_bytes())
            .and_then(|v| serde_json::from_value(v).ok())
            .ok_or_else(|| Refusal::invalid("expected idempotencyKey, revision and requested"))?;
        if intent.idempotency_key.len() > 128
            || !path_id(&intent.idempotency_key)
            || !strong_tag(&intent.revision)
            || !filename(&intent.requested)
        {
            return Err(Refusal::invalid(
                "invalid request key, item version or text filename",
            ));
        }
        Ok(Self {
            id,
            intent,
            preview: preview.is_some(),
        })
    }

    fn key(
        &self,
        session: &Session<'_>,
        host: &DriveHost,
        action: &str,
    ) -> Result<String, Refusal> {
        domain_hash_hex(
            b"drive.operation/1",
            &(
                host.cell.scope(),
                &session.actor().user_id,
                action,
                &self.intent.idempotency_key,
            ),
        )
        .map_err(Refusal::host)
    }

    fn body(
        &self,
        host: &DriveHost,
        session: &Session<'_>,
        item: &Item,
    ) -> Result<String, Refusal> {
        let (field, value) = if self.id == "drive.propose" {
            ("original", json!(item.name))
        } else {
            ("approval", json!(self.key(session, host, "drive.release")?))
        };
        let input = json!({
            "item":host.config.target.item,
            "revision":self.intent.revision,
            "requested":self.intent.requested,
            (field):value
        });
        Ok(json!({
            "idempotencyKey":self.key(session, host, self.id)?,
            "ids":{"change":"file"},
            "input":input
        })
        .to_string())
    }
}

impl DriveHost {
    pub(super) fn record(
        &self,
        observation: &Observation<'_>,
    ) -> Result<DisclosedQueriedObject, Refusal> {
        let session = observation.session(self)?;
        let record =
            self.cell
                .get_object(&self.scope(), Some(session.actor()), "drive.Rename", "file")?;
        if record.withheld
            || !record.withheld_properties.is_empty()
            || !record
                .masked
                .get("original")
                .is_some_and(|mask| mask.revealable && mask.markings == ["drive.restricted"])
            || field(&record, "item")? != self.config.target.item
        {
            return Err(denied());
        }
        Ok(record)
    }

    pub(super) fn check_snapshot(
        &self,
        row: &DisclosedQueriedObject,
        item: &Item,
    ) -> Result<(), Refusal> {
        if field(row, "status")? == "released" {
            let delivered = self.delivery(field(row, "approval")?, item)?;
            if delivered.is_some() {
                return if item.name == field(row, "requested")?
                    && item.revision != field(row, "revision")?
                {
                    Ok(())
                } else {
                    Err(moved())
                };
            }
        }
        if field(row, "revision")? != item.revision {
            return Err(moved());
        }
        Ok(())
    }

    fn review(
        &self,
        access: &WriteAccess<'_>,
        request: &Intent,
        key: &str,
    ) -> Result<DisclosedQueriedObject, Refusal> {
        let observation = access.observation();
        let row = self.record(observation)?;
        let session = observation.session(self)?;
        let actor = &session.actor().user_id;
        if field(&row, "requester")? == actor
            || field(&row, "reviewer")? != actor
            || field(&row, "approval")? != key
            || field(&row, "requested")? != request.requested
            || field(&row, "revision")? != request.revision
            || !session.actor().roles.iter().any(|r| r == "drive_reviewer")
        {
            return Err(denied());
        }
        self.check_snapshot(&row, observation.item())?;
        match field(&row, "status")? {
            "approved" | "released" => Ok(row),
            _ => Err(denied()),
        }
    }

    fn commit(
        &self,
        access: &WriteAccess<'_>,
        id: &str,
        body: &str,
    ) -> Result<ActionReceipt, Refusal> {
        let scope = self.scope();
        let query = ActionQuery {
            org_id: scope.org_id,
            environment_id: scope.environment_id,
            version: Some(1),
        };
        let session = access.observation().session(self)?;
        let ActionAnswer::Receipt(receipt) =
            self.cell
                .call_action(&query, Some(session.actor()), id, body)?
        else {
            return Err(denied());
        };
        if receipt.outcome == ActionCallOutcome::Accepted || receipt.action_id != id {
            return Err(denied());
        }
        Ok(receipt)
    }

    fn dispatch_release(
        &self,
        session: &Session<'_>,
        token: &str,
        action: &Action,
        body: &str,
        receipt: &ActionReceipt,
    ) -> Result<super::delivery::Delivery, Refusal> {
        let key = action.key(session, self, "drive.release")?;
        let fresh = self.session(token)?;
        let current = self.write_access(&fresh)?;
        let released = self.review(&current, &action.intent, &key)?;
        if !crate::enterprise_effect::release_replay(
            &session.actor().user_id,
            &fresh.actor().user_id,
            &receipt.idempotency_key,
            &key,
            field(&released, "status")?,
        ) {
            return Err(denied());
        }
        let replayed = self.commit(&current, "drive.release", body)?;
        if replayed.outcome != ActionCallOutcome::Replayed || replayed.receipt != receipt.receipt {
            return Err(unknown());
        }
        let proof = self.deliver(&current, &action.intent, &key)?;
        let authorized = self.session(token)?;
        let updated = self.write_access(&authorized)?;
        if authorized.actor().user_id != session.actor().user_id
            || field(&self.review(&updated, &action.intent, &key)?, "status")? != "released"
        {
            return Err(denied());
        }
        authorized.require_current(self.current_time()?)?;
        Ok(proof)
    }

    pub(super) fn execute(
        &self,
        session: &Session<'_>,
        token: &str,
        action: &Action,
    ) -> Result<HttpResponse, Refusal> {
        let access = self.write_access(session)?;
        let item = access.observation().item();
        let key = action.key(session, self, action.id)?;
        if action.id == "drive.release" {
            let row = self.review(&access, &action.intent, &key)?;
            if field(&row, "status")? == "released" && action.preview {
                return Err(moved());
            }
        } else if action.intent.revision != item.revision || action.intent.requested == item.name {
            return Err(moved());
        }
        let body = action.body(self, session, item)?;
        if action.preview {
            session.require_current(self.current_time()?)?;
            let result = with_actor(Some(session.actor()), || {
                v2::native::run(
                    self.cell.host(),
                    Some(&session.actor().user_id),
                    action.id,
                    &body,
                    self.cell.clock_ms(),
                    true,
                    Some(1),
                )
            })?;
            if result.is_some() {
                return Err(moved());
            }
            session.require_current(self.current_time()?)?;
            return Ok(HttpResponse::json(
                200,
                json!({"admitted":true}).to_string(),
            ));
        }
        let id = session
            .actor()
            .roles
            .iter()
            .find_map(|role| crate::enterprise_guard::action_granted(action.id, role))
            .ok_or_else(denied)?;
        let receipt = self.commit(&access, id, &body)?;
        let delivery = if action.id == "drive.release" {
            Some(self.dispatch_release(session, token, action, &body, &receipt)?)
        } else {
            session.require_current(self.current_time()?)?;
            None
        };
        Ok(HttpResponse::json(
            200,
            json!({
                "actionId":receipt.action_id,"outcome":receipt.outcome,
                "receipt":receipt.receipt,"delivery":delivery
            })
            .to_string(),
        ))
    }
}
