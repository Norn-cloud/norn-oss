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

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::{CoreEnv, Dec, Value};
use norn_ir::function::{FactPin, Fencing, FreshnessMode, RelevantStateToken};
use norn_ir::v2::connector_function::{
    CONNECTOR_COMMAND_PAYLOAD_TYPE, ConnectorFunctionSpec, PinnedConnectorFunctionBinding,
};
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, LabelExpr, LabelSet, WriteSite};
use norn_ir::{
    FactChange, LinkId, ObjectTypeName, PropertyId, ReceiptAcceptance, RuntimeValue,
    SliceDeclaration, SliceKey,
};
use serde::Deserialize;

use crate::cell_host::{CellHost, FactKey, FactMutation, FactWrite, JsonObject};
use crate::connector_function::derive_invocation;
use crate::effect::{
    Command, CommandId, Effect, FreshnessPolicy, Generation, IdempotencyKey, Timer, TimerId,
};
use crate::observations::LogicalTime;
use crate::refusal::RefusalCategory;
use crate::result_reconciliation::{Acceptance, CommandState, DispatchedCommand};

use super::super::super::receipt::resolve_receipt_effect;
use super::super::super::v2_commit::V2Stop;
use super::super::super::v2_labels::{HostSnapshot, clear_with_declassify, occurrences};
use super::super::rules::{Rule, Snapshot, View, admit, liveness_path};
use super::super::{ActionCall, BindingMode, Bound, Refused, invalid, stopped, typed, unwired};
use super::{SYSTEM_PREFIX, SystemDecl, binding};

const COMMAND_TYPE: &str = CONNECTOR_COMMAND_PAYLOAD_TYPE;
const TIMER_TYPE: &str = "norn.action.timer/v1";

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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ActionCommand {
    connector: String,
    operation: String,
    doctype: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    fields: BTreeMap<String, String>,
    #[serde(default)]
    function_binding: Option<ConnectorFunctionSpec>,
}

/// One follow-up action scheduled `after` an ISO 8601 duration.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActionTimer {
    id: String,
    after: String,
    action: String,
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
/// A malformed transfer, command, timer or receipt.
pub(super) fn plan<'c, X>(
    action: &'c SystemDecl,
    env: &CoreEnv,
) -> Result<Planned<'c>, Refused<X>> {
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
        if let Some(spec) = &command.function_binding {
            validate_function_spec(spec)?;
        }
    }
    let mut timer_ids = BTreeSet::new();
    let timers = action
        .timers
        .iter()
        .map(|timer| {
            if timer.id.is_empty() || !timer_ids.insert(timer.id.as_str()) {
                return Err(unwired(&format!(
                    "timer id {:?} must be non-empty and unique",
                    timer.id
                )));
            }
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
        if !digest.is_well_formed()
            || self.reference_field.starts_with(SYSTEM_PREFIX)
            || self.result_bindings.contains_key(&self.digest_property)
        {
            return Err(unwired(&format!(
                "acceptReceipt on {} names no admitted manifest or overwrites digest",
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

    /// Every `(binding, property)` an accepted receipt writes onto.
    pub(super) fn receipt_writes(&self) -> Vec<(&str, &str)> {
        let Some((receipt, _)) = &self.receipt else {
            return Vec::new();
        };
        std::iter::once((receipt.binding.as_str(), receipt.digest_property.as_str()))
            .chain(
                receipt
                    .result_bindings
                    .keys()
                    .map(|prop| (receipt.binding.as_str(), prop.as_str())),
            )
            .collect()
    }

    /// Whether any outbound command or timer clause is present.
    pub(super) const fn has_egress(&self) -> bool {
        !self.commands.is_empty() || !self.timers.is_empty()
    }

    /// Every binding name whose id is emitted into an outbound command or timer.
    pub(super) fn emitted_bindings<'a>(&'a self, bound: &'a [Bound]) -> BTreeSet<&'a str> {
        let mut names = BTreeSet::new();
        if !self.timers.is_empty() {
            names.extend(bound.iter().map(|row| row.name.as_str()));
        }
        for cmd in self.commands {
            for reference in cmd.name.iter().chain(cmd.fields.values()) {
                if let Some(("ids", name)) = reference.split_once('.') {
                    names.insert(name);
                }
            }
            if let Some(spec) = &cmd.function_binding {
                names.insert(spec.run_binding.as_str());
                names.extend(spec.pin_bindings.iter().map(String::as_str));
            }
        }
        names
    }

    /// Link-derivation paths for every emitted binding, to snapshot before IFC.
    pub(super) fn egress_paths(
        &self,
        slice: &[SliceDeclaration],
        bound: &[Bound],
    ) -> Vec<ReadPath> {
        self.emitted_bindings(bound)
            .into_iter()
            .filter_map(|name| {
                let (root, hops, _) = link_chain(slice, name);
                (!hops.is_empty()).then(|| ReadPath {
                    alias: root.to_owned(),
                    hops,
                    property: PropertyId(String::new()),
                })
            })
            .collect()
    }

    /// Verify outbound `commands`/`timers` flow only public, non-`local_only`
    /// control-flow and emitted binding identities.
    pub(super) fn check_egress<H: CellHost + ?Sized>(
        &self,
        has_top_egress: bool,
        (slice, bound): (&[SliceDeclaration], &[Bound]),
        main: &IfcSummary,
        (view, at, snapshot): (&View<'_, H>, &HostSnapshot<'_, H>, &Snapshot),
        (catalog, clearance, declassify_clearance): (&LabelCatalog, &LabelSet, &LabelSet),
    ) -> Result<(), Refused<H::Error>> {
        if !has_top_egress && !self.has_egress() {
            return Ok(());
        }
        let egress_ty = ObjectTypeName("$egress".to_owned());
        let commit_prop = PropertyId("commit".to_owned());
        let mut writes = vec![WriteSite {
            object_type: egress_ty.clone(),
            property: commit_prop.clone(),
            value: ValueId::from_raw(0),
            label: LabelExpr::Static {
                label: LabelSet::default(),
            },
        }];
        let mut sinks = BTreeMap::from([((egress_ty.clone(), commit_prop), LabelSet::default())]);
        for name in self.emitted_bindings(bound) {
            let (root, hops, chain) = link_chain(slice, name);
            let mut parts = Vec::new();
            for member in chain {
                let Some(object_type) = view.types.get(member) else {
                    return Err(unwired(&format!("ids.{member} is not a bound object")));
                };
                parts.push(LabelExpr::Static {
                    label: view.policy.object_label(catalog, object_type),
                });
                let live = liveness_path(member);
                if snapshot.0.contains_key(&live) {
                    parts.push(LabelExpr::RowMarkings { path: live });
                }
            }
            if !hops.is_empty() {
                let derived = ReadPath {
                    alias: root.to_owned(),
                    hops,
                    property: PropertyId(String::new()),
                };
                parts.push(occurrences(&derived, Vec::new(), &snapshot.0, &snapshot.1));
            }
            let prop = PropertyId(format!("ids.{name}"));
            sinks.insert((egress_ty.clone(), prop.clone()), LabelSet::default());
            writes.push(WriteSite {
                object_type: egress_ty.clone(),
                property: prop,
                value: ValueId::from_raw(0),
                label: LabelExpr::Join { parts },
            });
        }
        let summary = IfcSummary {
            commit_pc: main.commit_pc.clone(),
            write_set_pc: main.write_set_pc.clone(),
            writes,
            implicit_reads: main.implicit_reads.clone(),
            declassify: Vec::new(),
            endorse: Vec::new(),
        };
        clear_with_declassify(
            &summary,
            at,
            catalog,
            clearance,
            declassify_clearance,
            &sinks,
        )
        .map_err(|refused| stopped(V2Stop::Labels(Box::new(refused))))?;
        Ok(())
    }

    /// Authenticate the receipt through `host` and turn it into writes onto
    /// its binding.
    ///
    /// # Errors
    /// An unknown binding; a receipt the host refuses or does not resolve.
    pub(super) fn accept<H: CellHost + ?Sized>(
        &self,
        host: &H,
        action_id: &str,
        input: &JsonObject,
        bound: &[Bound],
    ) -> Result<Option<Accepted>, Refused<H::Error>> {
        let Some((receipt, acceptance)) = &self.receipt else {
            return Ok(None);
        };
        let row = binding(bound, &receipt.binding)?;
        let effect = resolve_receipt_effect(host, action_id, input, acceptance, &row.key)?;
        let mut values = JsonObject::new();
        for change in effect.changes {
            let FactChange::Set {
                property, value, ..
            } = change
            else {
                return Err(unwired("a receipt yields only property values"));
            };
            if values.insert(property.0, value).is_some() {
                return Err(unwired("a receipt may not write a property twice"));
            }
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
        function_commands: &mut Vec<FactWrite>,
    ) -> Result<(), Refused<H::Error>> {
        for (transfer, rule) in &self.transfers {
            let amount = view.evaluate(rule, inputs)?;
            transfer.conserve(rule, &amount, bound, pending)?;
        }
        let action_call = format!("{}/{}", call.action.action_id, call.idempotency_key);
        let (_, input) = super::super::split_input(call)?;
        for (index, command) in self.commands.iter().enumerate() {
            let mut payload = command.payload(call, &action_call, (bound, &input), inputs)?;
            let id = format!("{action_call}/command/{index}");
            let (freshness, deadline) = if let Some(spec) = &command.function_binding {
                let (freshness, deadline, state_write) =
                    bind_function(spec, call, &id, view, (bound, pending), &mut payload)?;
                function_commands.push(state_write);
                (freshness, Some(deadline))
            } else {
                (FreshnessPolicy::AppendOnly, None)
            };
            effects.push(Effect::Perform(Command {
                id: CommandId(id.clone()),
                generation: Generation::default(),
                idempotency_key: IdempotencyKey(id),
                freshness,
                deadline,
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
        if from.key == to.key
            || from.key.object_type != to.key.object_type
            || from.mode == BindingMode::Produce
            || to.mode == BindingMode::Produce
        {
            return Err(unbalanced());
        }
        for (row, sign) in [(from, -1_i128), (to, 1)] {
            let read = |values: Option<&JsonObject>| {
                values
                    .and_then(|values| values.get(&self.property))
                    .and_then(exact_runtime)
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
    norn_ir::v2::connector_function::duration_millis(text)
}

fn validate_function_spec<X>(spec: &ConnectorFunctionSpec) -> Result<(), Refused<X>> {
    let mut pins = BTreeSet::new();
    let pins_unique = spec
        .pin_bindings
        .iter()
        .all(|pin| pins.insert(pin.as_str()));
    if !spec.manifest_digest.is_well_formed()
        || !spec.execution_profile.is_well_formed()
        || spec.receiving_action.trim().is_empty()
        || spec.authority.id.trim().is_empty()
        || spec.run_binding.trim().is_empty()
        || spec.freshness == FreshnessMode::DestinationCas
        || (spec.freshness == FreshnessMode::RelevantState && spec.pin_bindings.is_empty())
        || duration_millis(&spec.deadline_after).is_none_or(|millis| millis == 0)
        || spec.retry.max_attempts == 0
        || spec.retry.max_cost_units == 0
        || !pins_unique
    {
        return Err(unwired(
            "connector functionBinding must pin valid manifest, executionProfile, authority, receiver, runBinding, deadline and freshness",
        ));
    }
    Ok(())
}

fn tenant_scope<X>(scope: &BTreeMap<String, String>) -> Result<String, Refused<X>> {
    let escape = |part: &str| part.replace('%', "%25").replace('/', "%2F");
    let org = scope
        .get("orgId")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty());
    let env = scope
        .get("environmentId")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty());
    match (org, env) {
        (Some(org), Some(env)) => Ok(format!("{}/{}", escape(org), escape(env))),
        (Some(_), None) | (None, Some(_) | None) => Err(unwired(
            "connector functionBinding requires non-blank orgId and environmentId scope",
        )),
    }
}

fn bind_function<H: CellHost + ?Sized>(
    spec: &ConnectorFunctionSpec,
    call: &ActionCall<'_>,
    id: &str,
    view: &View<'_, H>,
    (bound, pending): (&[Bound], &BTreeMap<FactKey, JsonObject>),
    payload: &mut JsonObject,
) -> Result<(FreshnessPolicy, LogicalTime, FactWrite), Refused<H::Error>> {
    let tenant = tenant_scope(&call.scope)?;
    let run_id = binding(bound, &spec.run_binding)?.key.key.clone();
    let deadline_offset = duration_millis(&spec.deadline_after)
        .filter(|millis| *millis > 0)
        .ok_or_else(|| unwired("connector functionBinding deadlineAfter must be positive"))?;
    let deadline_millis = call
        .turn
        .now
        .as_millis()
        .checked_add(deadline_offset)
        .ok_or_else(|| invalid("deadlineAfter"))?;
    let mut facts = Vec::with_capacity(spec.pin_bindings.len());
    for name in &spec.pin_bindings {
        let row = binding(bound, name)?;
        let version = if pending.contains_key(&row.key) {
            row.state
                .version
                .0
                .checked_add(1)
                .ok_or_else(|| unwired("pinned fact version overflow"))?
        } else {
            row.state.version.0
        };
        facts.push(FactPin {
            object_type: row.key.object_type.0.clone(),
            key: row.key.key.clone(),
            version,
        });
    }
    let pinned = PinnedConnectorFunctionBinding {
        tenant,
        world: crate::result_reconciliation::MAIN_WORLD.to_owned(),
        authority: spec.authority.clone(),
        receiving_action: spec.receiving_action.clone(),
        run_id,
        manifest: spec.manifest_digest.clone(),
        execution_profile: spec.execution_profile.clone(),
        dedup_contract: spec.dedup_contract,
        tool_binding: spec.tool_binding.clone(),
        dependency: RelevantStateToken {
            facts,
            predicates: Vec::new(),
            collections: Vec::new(),
        },
        freshness: spec.freshness,
        deadline_millis,
        retry: spec.retry.clone(),
        fencing: Fencing {
            token: format!("connector/{id}"),
            cancellation_generation: 0,
        },
    };
    payload.insert(
        "dedupContract".to_owned(),
        RuntimeValue::String(spec.dedup_contract.as_str().to_owned()),
    );
    let encoded_binding = norn_ir::runtime::encode(&pinned)
        .map_err(|error| unwired(&format!("connector functionBinding encode: {error}")))?;
    payload.insert("functionBinding".to_owned(), encoded_binding);
    let invocation = derive_invocation(id, 0, payload, &pinned).map_err(|error| unwired(&error))?;
    let dispatched = DispatchedCommand::pin(invocation, pinned.execution_profile)
        .map_err(|error| unwired(&format!("connector dispatch pin: {error}")))?;
    let freshness = dispatched
        .freshness()
        .ok_or_else(|| unwired("connector functionBinding has no freshness policy"))?;
    let state_key = FactKey::new(crate::FUNCTION_COMMAND_TYPE, id);
    let expected = view
        .host
        .load(&state_key)
        .map_err(super::super::super::host_failure)?
        .version;
    let encoded_state = norn_ir::runtime::encode(&CommandState::dispatched(&dispatched))
        .map_err(|error| unwired(&format!("connector command state encode: {error}")))?;
    let state_write = FactWrite {
        key: state_key,
        expected,
        mutation: FactMutation::Put {
            values: JsonObject::from([("state".to_owned(), encoded_state)]),
        },
    };
    Ok((
        freshness,
        LogicalTime::from_millis(deadline_millis),
        state_write,
    ))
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

/// Stored numeric `RuntimeValue` as an exact mantissa and scale.
fn exact_runtime(value: &RuntimeValue) -> Option<(i128, u8)> {
    match value {
        RuntimeValue::Number(number) => {
            let dec = Dec::parse(&number.to_string())?;
            Some((dec.mantissa(), dec.scale()))
        }
        RuntimeValue::String(text) => {
            let dec = Dec::parse(text)?;
            Some((dec.mantissa(), dec.scale()))
        }
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

/// Reconstruct the root alias, link hops, and binding chain of `name`.
fn link_chain<'a>(
    slice: &'a [SliceDeclaration],
    name: &'a str,
) -> (&'a str, Vec<LinkId>, Vec<&'a str>) {
    let mut cur = name;
    let mut hops = Vec::new();
    let mut chain = vec![name];
    let mut seen = BTreeSet::from([name]);
    while let Some((from, link)) = slice.iter().find_map(|entry| match &entry.key {
        SliceKey::Link { from, link } if entry.name == cur => Some((from.as_str(), link.as_str())),
        SliceKey::Parameter { .. }
        | SliceKey::Link { .. }
        | SliceKey::TriggerObject
        | SliceKey::TriggerBefore
        | SliceKey::TriggerAfter
        | SliceKey::TriggerChanges
        | SliceKey::Property { .. }
        | SliceKey::Predicate { .. } => None,
    }) {
        if !seen.insert(from) {
            break;
        }
        hops.push(LinkId(link.to_owned()));
        chain.push(from);
        cur = from;
    }
    hops.reverse();
    chain.reverse();
    (cur, hops, chain)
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
