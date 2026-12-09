//! The effect clauses of a v2 `action` beyond its writes and link writes:
//!
//! - `transfers`: each moves a non-negative evaluated `amount` of one ledger
//!   between two distinct bound rows of one object type. The debit and the
//!   credit are the action's own derived writes of the balance; the commit is
//!   refused unless the written post-state is exactly the pre-state minus
//!   (`from`) and plus (`to`) the amount, and the ledger law governs both rows
//!   as a write law. The amount program and both balances join `commit_pc`.
//! - `commands`: connector commands enqueued atomically with the commit. Each
//!   member is `input.<declared field>` or `ids.<binding>`, both already known
//!   to the caller, and its identity derives from the action call, so a
//!   retried call can never enqueue a second copy.
//! - `timers`: each schedules the named action after an ISO 8601 duration of
//!   weeks, days, hours, minutes and seconds, carrying the call's bound ids.
//!   Its id derives from the action call, so a retry replaces it.
//! - `acceptReceipt`: the host authenticates the receipt `referenceField`
//!   names against the admitted Function manifest and the bound object; its
//!   digest and result members are written onto the binding and its delivery
//!   is consumed by the same commit, so it is accepted at most once.
//! - `ownedRows`: refused, since the v2 commit carries no owned-row proof.

use std::collections::BTreeMap;

use norn_core::{CoreEnv, Value};
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{FactChange, PropertyId, ReceiptAcceptance, RuntimeValue};
use serde::Deserialize;

use crate::cell_host::{CellHost, FactKey, JsonObject};
use crate::effect::{
    Command, CommandId, Effect, FreshnessPolicy, Generation, IdempotencyKey, Timer, TimerId,
};
use crate::refusal::RefusalCategory;
use crate::result_reconciliation::Acceptance;

use super::super::super::receipt::resolve_receipt_effect;
use super::super::rules::{Rule, View, admit};
use super::super::values::{core, present};
use super::super::{ActionCall, BindingMode, Bound, Refused, invalid, typed, unwired};
use super::{SYSTEM_PREFIX, SystemDecl, binding};

const COMMAND_TYPE: &str = "norn.connector.command/v1";
const TIMER_TYPE: &str = "norn.action.timer/v1";
const DATE_UNITS: [(char, u64); 2] = [('W', 604_800_000), ('D', 86_400_000)];
const TIME_UNITS: [(char, u64); 3] = [('H', 3_600_000), ('M', 60_000), ('S', 1_000)];

/// One conserved move of `amount` between two bindings of a ledger's type.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transfer {
    ledger: String,
    from: String,
    to: String,
    property: String,
    amount: RulePayloadV3,
}

/// One outbound connector command.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActionCommand {
    connector: String,
    operation: String,
    doctype: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    fields: BTreeMap<String, String>,
}

/// One follow-up action scheduled `after` an ISO 8601 duration.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActionTimer {
    id: String,
    after: String,
    action: String,
}

/// One owned row collection a call replaces.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OwnedRows {
    binding: String,
    collection: String,
    child_type: String,
    input: String,
}

/// The host-authenticated Function receipt an action accepts.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Receipt {
    binding: String,
    reference_field: String,
    manifest_digest: String,
    digest_property: String,
    #[serde(default)]
    result_bindings: BTreeMap<String, String>,
}

/// The effect clauses with every program admitted and every static shape
/// checked before any row is read.
pub(super) struct Planned<'c> {
    transfers: Vec<(&'c Transfer, Rule)>,
    commands: &'c [ActionCommand],
    timers: Vec<(&'c ActionTimer, u64)>,
    receipt: Option<(&'c Receipt, ReceiptAcceptance)>,
}

/// The writes an accepted receipt makes onto its binding, and its delivery.
pub(in super::super) struct Accepted {
    pub(in super::super) binding: String,
    pub(in super::super) values: JsonObject,
    pub(in super::super) acceptance: Acceptance,
}

/// Admit every effect clause of `action` under `env`.
///
/// # Errors
/// Owned rows; a malformed transfer, command, timer or receipt.
pub(super) fn plan<'c, X>(
    action: &'c SystemDecl,
    env: &CoreEnv,
) -> Result<Planned<'c>, Refused<X>> {
    if let Some(rows) = action.owned_rows.first() {
        return Err(unwired(&format!(
            "this host does not execute v2 ownedRows {}.{} of {} from input {}",
            rows.binding, rows.collection, rows.child_type, rows.input
        )));
    }
    let mut transfers = Vec::with_capacity(action.transfers.len());
    for transfer in &action.transfers {
        if transfer.from == transfer.to {
            return Err(unwired(&format!(
                "transfer on {} moves {} to itself",
                transfer.ledger, transfer.from
            )));
        }
        transfers.push((transfer, admit(&transfer.amount, env)?));
    }
    for command in &action.commands {
        let named = command.name.is_some() || command.operation == "create";
        let known = matches!(
            command.operation.as_str(),
            "create" | "submit" | "update" | "cancel"
        );
        if !known || !named {
            return Err(unwired(&format!(
                "command {} {} needs a known operation and a name",
                command.connector, command.doctype
            )));
        }
    }
    let timers = action
        .timers
        .iter()
        .map(|timer| {
            duration_millis(&timer.after)
                .map(|after| (timer, after))
                .ok_or_else(|| unwired(&format!("timer {} waits {}", timer.id, timer.after)))
        })
        .collect::<Result<_, _>>()?;
    let receipt = action
        .accept_receipt
        .as_ref()
        .map(|receipt| receipt.acceptance().map(|accept| (receipt, accept)))
        .transpose()?;
    Ok(Planned {
        transfers,
        commands: &action.commands,
        timers,
        receipt,
    })
}

impl Receipt {
    pub(super) fn acceptance<X>(&self) -> Result<ReceiptAcceptance, Refused<X>> {
        let digest = norn_ir::function::Digest(self.manifest_digest.clone());
        if !digest.is_well_formed() || self.reference_field.starts_with(SYSTEM_PREFIX) {
            return Err(unwired(&format!(
                "acceptReceipt on {} names no admitted manifest",
                self.binding
            )));
        }
        Ok(ReceiptAcceptance {
            reference_field: self.reference_field.clone(),
            manifest_digest: digest,
            digest_property: PropertyId(self.digest_property.clone()),
            result_bindings: self
                .result_bindings
                .iter()
                .map(|(property, member)| {
                    (PropertyId(property.clone()), PropertyId(member.clone()))
                })
                .collect(),
        })
    }
}

impl Planned<'_> {
    /// Every program the effect clauses evaluate.
    pub(super) fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.transfers.iter().map(|(_, rule)| rule)
    }

    /// The binding an accepted receipt writes onto, if any.
    pub(super) fn receipt_binding(&self) -> Option<&str> {
        self.receipt
            .as_ref()
            .map(|(receipt, _)| receipt.binding.as_str())
    }

    /// Authenticate the receipt through `host` and turn it into writes onto
    /// its binding.
    ///
    /// # Errors
    /// An unknown binding; a receipt the host refuses or does not resolve.
    pub(super) fn accept<H: CellHost + ?Sized>(
        &self,
        host: &H,
        input: &JsonObject,
        bound: &[Bound],
    ) -> Result<Option<Accepted>, Refused<H::Error>> {
        let Some((receipt, acceptance)) = &self.receipt else {
            return Ok(None);
        };
        let row = binding(bound, &receipt.binding)?;
        let effect = resolve_receipt_effect(host, input, acceptance, &row.key)?;
        let mut values = JsonObject::new();
        for change in effect.changes {
            let FactChange::Set {
                property, value, ..
            } = change
            else {
                return Err(unwired("a receipt yields only property values"));
            };
            values.insert(property.0, value);
        }
        Ok(Some(Accepted {
            binding: receipt.binding.clone(),
            values,
            acceptance: effect.acceptance,
        }))
    }

    /// Check every transfer against the pending post-state and stage every
    /// command and timer.
    ///
    /// # Errors
    /// A negative amount; a post-state that does not conserve the amount; a
    /// member that names no declared input or binding.
    pub(super) fn stage<H: CellHost + ?Sized>(
        &self,
        call: &ActionCall<'_>,
        view: &View<'_, H>,
        (bound, pending): (&[Bound], &BTreeMap<FactKey, JsonObject>),
        inputs: &BTreeMap<String, Value>,
        effects: &mut Vec<Effect<JsonObject, JsonObject>>,
    ) -> Result<(), Refused<H::Error>> {
        for (transfer, rule) in &self.transfers {
            let amount = view.evaluate(rule, inputs)?;
            transfer.conserve(rule, &amount, bound, pending)?;
        }
        let action_call = format!("{}/{}", call.action.action_id, call.idempotency_key);
        let (_, input) = super::super::split_input(call)?;
        for (index, command) in self.commands.iter().enumerate() {
            let payload = command.payload(call, &action_call, (bound, &input), inputs)?;
            let id = format!("{action_call}/command/{index}");
            effects.push(Effect::Perform(Command {
                id: CommandId(id.clone()),
                generation: Generation::default(),
                idempotency_key: IdempotencyKey(id),
                freshness: FreshnessPolicy::AppendOnly,
                deadline: None,
                payload,
            }));
        }
        let ids: JsonObject = bound
            .iter()
            .map(|row| (row.name.clone(), RuntimeValue::String(row.key.key.clone())))
            .collect();
        for (timer, after) in &self.timers {
            let due = call
                .turn
                .now
                .checked_add_millis(*after)
                .ok_or_else(|| invalid("after"))?;
            effects.push(Effect::Schedule(Timer {
                id: TimerId(format!("{action_call}/timer/{}", timer.id)),
                due,
                payload: timer.payload(call, &action_call, &ids),
            }));
        }
        Ok(())
    }
}

impl Transfer {
    /// The ledger the transfer moves.
    pub(super) fn ledger(&self) -> &str {
        &self.ledger
    }

    /// The bindings and balance property a transfer reads and writes.
    pub(super) fn sides(&self) -> [(&String, &String); 2] {
        [(&self.from, &self.property), (&self.to, &self.property)]
    }

    fn conserve<X>(
        &self,
        rule: &Rule,
        amount: &Value,
        bound: &[Bound],
        pending: &BTreeMap<FactKey, JsonObject>,
    ) -> Result<(), Refused<X>> {
        let ty = present(&rule.output);
        let moved = exact(amount).ok_or_else(|| unwired(&format!("{} is not exact", rule.id)))?;
        if moved.0 < 0 {
            return Err(typed(
                "ledger.negative_transfer",
                RefusalCategory::Precondition,
                &format!("a transfer on {} moves a negative amount", self.ledger),
            ));
        }
        let (from, to) = (binding(bound, &self.from)?, binding(bound, &self.to)?);
        let unbalanced = || unwired(&format!("the transfer on {} is not conserved", self.ledger));
        if from.key.object_type != to.key.object_type
            || from.mode == BindingMode::Produce
            || to.mode == BindingMode::Produce
        {
            return Err(unbalanced());
        }
        for (row, sign) in [(from, -1_i128), (to, 1)] {
            let read = |values: Option<&JsonObject>| {
                values
                    .and_then(|values| values.get(&self.property))
                    .and_then(|raw| core(ty, raw))
                    .as_ref()
                    .and_then(exact)
            };
            let before = read(row.state.values.as_ref()).ok_or_else(unbalanced)?;
            let after = read(pending.get(&row.key)).ok_or_else(unbalanced)?;
            if conserved(before, moved, after, sign) != Some(true) {
                return Err(unbalanced());
            }
        }
        Ok(())
    }
}

impl ActionCommand {
    fn payload<X>(
        &self,
        call: &ActionCall<'_>,
        action_call: &str,
        (bound, input): (&[Bound], &JsonObject),
        inputs: &BTreeMap<String, Value>,
    ) -> Result<JsonObject, Refused<X>> {
        let member = |reference: &str| -> Result<RuntimeValue, Refused<X>> {
            match reference.split_once('.') {
                Some(("input", field))
                    if inputs.contains_key(field) && !field.starts_with(SYSTEM_PREFIX) =>
                {
                    Ok(input.get(field).cloned().unwrap_or(RuntimeValue::Null))
                }
                Some(("ids", name)) => {
                    Ok(RuntimeValue::String(binding(bound, name)?.key.key.clone()))
                }
                Some(_) | None => Err(unwired(&format!(
                    "{reference} is not input.<declared input> or ids.<binding>"
                ))),
            }
        };
        let text = |value: &str| RuntimeValue::String(value.to_owned());
        let mut record = JsonObject::from([
            ("type".to_owned(), text(COMMAND_TYPE)),
            ("connector".to_owned(), text(&self.connector)),
            ("operation".to_owned(), text(&self.operation)),
            ("doctype".to_owned(), text(&self.doctype)),
            ("actionId".to_owned(), text(&call.action.action_id)),
            ("actionCall".to_owned(), text(action_call)),
        ]);
        if let Some(name) = &self.name {
            let value = member(name)?;
            if !matches!(value, RuntimeValue::String(_)) {
                return Err(unwired(&format!("command name {name} is not text")));
            }
            record.insert("name".to_owned(), value);
        }
        let fields = self
            .fields
            .iter()
            .map(|(field, reference)| member(reference).map(|value| (field.clone(), value)))
            .collect::<Result<JsonObject, _>>()?;
        record.insert("fields".to_owned(), RuntimeValue::Object(fields));
        Ok(record)
    }
}

impl ActionTimer {
    fn payload(&self, call: &ActionCall<'_>, action_call: &str, ids: &JsonObject) -> JsonObject {
        let text = |value: &str| RuntimeValue::String(value.to_owned());
        JsonObject::from([
            ("type".to_owned(), text(TIMER_TYPE)),
            ("timer".to_owned(), text(&self.id)),
            ("action".to_owned(), text(&self.action)),
            ("sourceAction".to_owned(), text(&call.action.action_id)),
            ("actionCall".to_owned(), text(action_call)),
            ("ids".to_owned(), RuntimeValue::Object(ids.clone())),
        ])
    }
}

/// `P[nW][nD][T[nH][nM][nS]]` in milliseconds; calendar years and months,
/// fractions and an empty part are refused.
pub(super) fn duration_millis(text: &str) -> Option<u64> {
    let body = text.strip_prefix('P')?;
    let (date, time) = body
        .split_once('T')
        .map_or((body, None), |(date, time)| (date, Some(time)));
    let mut total: u64 = 0;
    let mut any = false;
    let parts = [
        (date, DATE_UNITS.as_slice()),
        (time.unwrap_or_default(), TIME_UNITS.as_slice()),
    ];
    for (part, units) in parts {
        let mut allowed = units.iter();
        let mut rest = part;
        while !rest.is_empty() {
            let end = rest.find(|ch: char| !ch.is_ascii_digit())?;
            let (digits, tail) = rest.split_at(end);
            let mut chars = tail.chars();
            let unit = chars.next()?;
            let (_, scale) = allowed.by_ref().find(|(name, _)| *name == unit)?;
            let count: u64 = digits.parse().ok()?;
            total = total.checked_add(count.checked_mul(*scale)?)?;
            any = true;
            rest = chars.as_str();
        }
    }
    (any && time.is_none_or(|time| !time.is_empty())).then_some(total)
}

/// `value` as an exact mantissa and scale.
fn exact(value: &Value) -> Option<(i128, u8)> {
    if let Value::Int(n) = value {
        Some((i128::from(*n), 0))
    } else if let Value::Dec(dec) = value {
        Some((dec.mantissa(), dec.scale()))
    } else {
        None
    }
}

/// Whether `before + sign * moved == after`, exactly.
pub(super) fn conserved(
    before: (i128, u8),
    moved: (i128, u8),
    after: (i128, u8),
    sign: i128,
) -> Option<bool> {
    let scale = before.1.max(moved.1).max(after.1);
    let at = |(mantissa, own): (i128, u8)| {
        mantissa.checked_mul(10_i128.checked_pow(u32::from(scale.checked_sub(own)?))?)
    };
    let delta = at(moved)?.checked_mul(sign)?;
    Some(at(before)?.checked_add(delta)? == at(after)?)
}
