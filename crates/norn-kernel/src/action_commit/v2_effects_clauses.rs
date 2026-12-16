#![doc = " The effect clauses of a v2 `action` beyond its writes and link writes:"]
#![doc = ""]
#![doc = " - `transfers`: each moves a non-negative evaluated `amount` of one ledger"]
#![doc = "   between two distinct bound rows of one object type. The debit and the"]
#![doc = "   credit are the action's own derived writes of the balance; the commit is"]
#![doc = "   refused unless the written post-state is exactly the pre-state minus"]
#![doc = "   (`from`) and plus (`to`) the amount, and the ledger law governs both rows"]
#![doc = "   as a write law. The amount program and both balances join `commit_pc`."]
#![doc = " - `commands`: connector commands enqueued atomically with the commit. Each"]
#![doc = "   member is `input.<declared field>` or `ids.<binding>`, both already known"]
#![doc = "   to the caller, and its identity derives from the action call, so a"]
#![doc = "   retried call can never enqueue a second copy."]
#![doc = " - `timers`: each schedules the named action either `after` an ISO 8601"]
#![doc = "   duration of weeks, days, hours, minutes and seconds, or `at` a typed"]
#![doc = "   deadline derived from a bound record (such as `nextLocalDayStart`,"]
#![doc = "   resolved atomically against the pinned offline IANA timezone database and"]
#![doc = "   pinned to that bound instance), carrying the call's bound ids. Its id"]
#![doc = "   derives from the action call, so a retry replaces it."]
#![doc = " - `acceptReceipt`: the host authenticates the receipt `referenceField`"]
#![doc = "   names against the admitted Function manifest and the bound object; its"]
#![doc = "   digest and result members are written onto the binding and its delivery"]
#![doc = "   is consumed by the same commit, so it is accepted at most once."]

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
use norn_ir::v2::timer::{
    ACTION_TIMER_PAYLOAD_TYPE as TIMER_TYPE, ActionTimerDeadline, ActionTimerSchedule,
    ActionTimerScheduleError, ActionTimerSpec,
};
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

#[doc = " One conserved move of `amount` between two bindings of a ledger's type."]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transfer {
    ledger: String,
    from: String,
    to: String,
    property: String,
    amount: RulePayloadV3,
}

#[doc = " One outbound connector command."]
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

#[doc = " One follow-up action scheduled either `after` an ISO 8601 duration or `at`"]
#[doc = " a typed deadline derived from a bound record."]
pub(super) type ActionTimer = ActionTimerSpec;

enum PlannedTimerSchedule<'c> {
    After(u64),
    NextLocalDayStart {
        binding: &'c str,
        property: &'c str,
        timezone: &'c str,
    },
}

#[doc = " The host-authenticated Function receipt an action accepts."]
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

#[doc = " The effect clauses with every program admitted and every static shape"]
#[doc = " checked before any row is read."]
pub(super) struct Planned<'c> {
    transfers: Vec<(&'c Transfer, Rule)>,
    commands: &'c [ActionCommand],
    timers: Vec<(&'c ActionTimer, PlannedTimerSchedule<'c>)>,
    receipt: Option<(&'c Receipt, ReceiptAcceptance)>,
}

#[doc = " The writes an accepted receipt makes onto its binding, and its delivery."]
pub(in super::super) struct Accepted {
    pub(in super::super) binding: String,
    pub(in super::super) values: JsonObject,
    pub(in super::super) acceptance: Acceptance,
}

#[doc = " Admit every effect clause of `action` under `env`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A malformed transfer, command, timer or receipt."]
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
        .map(|timer| plan_timer(timer, action.timezone.as_deref(), &mut timer_ids))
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

fn plan_timer<'c, X>(
    timer: &'c ActionTimer,
    action_tz: Option<&'c str>,
    timer_ids: &mut BTreeSet<&'c str>,
) -> Result<(&'c ActionTimer, PlannedTimerSchedule<'c>), Refused<X>> {
    if timer.id.trim().is_empty() || !timer_ids.insert(timer.id.as_str()) {
        return Err(unwired(&format!(
            "timer id {:?} must be non-empty and unique",
            timer.id
        )));
    }
    if timer.action.trim().is_empty() {
        return Err(unwired(&format!(
            "timer {} must name a target action",
            timer.id
        )));
    }
    let schedule = match timer.schedule() {
        Err(ActionTimerScheduleError::MissingSchedule) => {
            return Err(unwired(&format!(
                "timer {} requires either after or at",
                timer.id
            )));
        }
        Err(ActionTimerScheduleError::AmbiguousSchedule) => {
            return Err(unwired(&format!(
                "timer {} declares both after and at",
                timer.id
            )));
        }
        Ok(ActionTimerSchedule::After(after)) => duration_millis(after)
            .map(PlannedTimerSchedule::After)
            .ok_or_else(|| unwired(&format!("timer {} waits {after}", timer.id)))?,
        Ok(ActionTimerSchedule::At(ActionTimerDeadline::NextLocalDayStart {
            binding,
            property,
            timezone,
        })) => {
            if binding.trim().is_empty() || property.as_str().trim().is_empty() {
                return Err(unwired(&format!(
                    "timer {} nextLocalDayStart requires binding and property",
                    timer.id
                )));
            }
            let tz = timezone.as_deref().or(action_tz).unwrap_or("UTC");
            norn_expr::temporal::validate_timezone(tz).map_err(|_error| {
                unwired(&format!(
                    "timer {} timezone {tz:?} is not in the pinned IANA timezone database",
                    timer.id
                ))
            })?;
            PlannedTimerSchedule::NextLocalDayStart {
                binding: binding.as_str(),
                property: property.as_str(),
                timezone: tz,
            }
        }
    };
    Ok((timer, schedule))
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
    #[doc = " Every program the effect clauses evaluate."]
    pub(super) fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.transfers.iter().map(|(_, rule)| rule)
    }

    #[doc = " The binding an accepted receipt writes onto, if any."]
    pub(super) fn receipt_binding(&self) -> Option<&str> {
        self.receipt
            .as_ref()
            .map(|(receipt, _)| receipt.binding.as_str())
    }

    #[doc = " Every `(binding, property)` an accepted receipt writes onto."]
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

    #[doc = " Whether any outbound command or timer clause is present."]
    pub(super) const fn has_egress(&self) -> bool {
        !self.commands.is_empty() || !self.timers.is_empty()
    }

    #[doc = " Every binding name whose id is emitted into an outbound command or timer."]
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

    #[doc = " Link-derivation paths for every emitted binding and deadline property"]
    #[doc = " reads for day-boundary timers, to snapshot before IFC."]
    pub(super) fn egress_paths(
        &self,
        slice: &[SliceDeclaration],
        bound: &[Bound],
    ) -> Vec<ReadPath> {
        let mut paths: Vec<ReadPath> = self
            .emitted_bindings(bound)
            .into_iter()
            .filter_map(|name| {
                let (root, hops, _) = link_chain(slice, name);
                (!hops.is_empty()).then(|| ReadPath {
                    alias: root.to_owned(),
                    hops,
                    property: PropertyId(String::new()),
                })
            })
            .collect();
        for (_, schedule) in &self.timers {
            if let PlannedTimerSchedule::NextLocalDayStart {
                binding, property, ..
            } = schedule
            {
                paths.push(ReadPath {
                    alias: (*binding).to_owned(),
                    hops: Vec::new(),
                    property: PropertyId((*property).to_owned()),
                });
            }
        }
        paths
    }

    #[doc = " Verify outbound `commands`/`timers` flow only public, non-`local_only`"]
    #[doc = " control-flow and emitted binding identities."]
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
        self.append_timer_egress(
            (view, snapshot, catalog),
            &egress_ty,
            &mut writes,
            &mut sinks,
        )?;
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

    fn append_timer_egress<H: CellHost + ?Sized>(
        &self,
        (view, snapshot, catalog): (&View<'_, H>, &Snapshot, &LabelCatalog),
        egress_ty: &ObjectTypeName,
        writes: &mut Vec<WriteSite>,
        sinks: &mut BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
    ) -> Result<(), Refused<H::Error>> {
        for (timer, schedule) in &self.timers {
            if let PlannedTimerSchedule::NextLocalDayStart {
                binding: binding_name,
                property,
                ..
            } = schedule
            {
                let Some(object_type) = view.types.get(binding_name) else {
                    return Err(unwired(&format!(
                        "timer {} binding {binding_name} is not a bound object",
                        timer.id
                    )));
                };
                let mut parts = vec![LabelExpr::Static {
                    label: view.policy.label(catalog, object_type, property),
                }];
                let prop_path = ReadPath {
                    alias: (*binding_name).to_owned(),
                    hops: Vec::new(),
                    property: PropertyId((*property).to_owned()),
                };
                if snapshot.0.contains_key(&prop_path) {
                    parts.push(LabelExpr::RowMarkings { path: prop_path });
                }
                let prop = PropertyId(format!("timer.{}.deadline", timer.id));
                sinks.insert((egress_ty.clone(), prop.clone()), LabelSet::default());
                writes.push(WriteSite {
                    object_type: egress_ty.clone(),
                    property: prop,
                    value: ValueId::from_raw(0),
                    label: LabelExpr::Join { parts },
                });
            }
        }
        Ok(())
    }

    #[doc = " Authenticate the receipt through `host` and turn it into writes onto"]
    #[doc = " its binding."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " An unknown binding; a receipt the host refuses or does not resolve."]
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

    #[doc = " Check every transfer against the pending post-state and stage every"]
    #[doc = " command and timer."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A negative amount; a post-state that does not conserve the amount; a"]
    #[doc = " member that names no declared input or binding."]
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
        for (timer, schedule) in &self.timers {
            effects.push(stage_timer(
                timer,
                schedule,
                call,
                &action_call,
                (bound, pending),
                &ids,
            )?);
        }
        Ok(())
    }
}

fn stage_timer<X>(
    timer: &ActionTimer,
    schedule: &PlannedTimerSchedule<'_>,
    call: &ActionCall<'_>,
    action_call: &str,
    (bound, pending): (&[Bound], &BTreeMap<FactKey, JsonObject>),
    ids: &JsonObject,
) -> Result<Effect<JsonObject, JsonObject>, Refused<X>> {
    let (due, instance_pin) = match schedule {
        PlannedTimerSchedule::After(after) => {
            let due = call
                .turn
                .now
                .checked_add_millis(*after)
                .ok_or_else(|| invalid("after"))?;
            (due, None)
        }
        PlannedTimerSchedule::NextLocalDayStart {
            binding: binding_name,
            property,
            timezone,
        } => {
            let row = binding(bound, binding_name)?;
            if row.mode == BindingMode::Consume {
                return Err(unwired(&format!(
                    "timer {} cannot bind consumed resource {binding_name}",
                    timer.id
                )));
            }
            let values = pending
                .get(&row.key)
                .or(row.state.values.as_ref())
                .ok_or_else(|| {
                    unwired(&format!(
                        "timer {} binding {binding_name} has no post-state",
                        timer.id
                    ))
                })?;
            let date = values
                .get(*property)
                .and_then(RuntimeValue::as_str)
                .ok_or_else(|| invalid(property))?;
            let due_millis =
                norn_expr::temporal::resolve_next_local_day_start_millis(date, timezone)
                    .map_err(|_error| invalid(property))?;
            let post_version = if pending.contains_key(&row.key) {
                row.state
                    .version
                    .0
                    .checked_add(1)
                    .ok_or_else(|| invalid(property))?
            } else {
                row.state.version.0
            };
            let pin = JsonObject::from([
                (
                    "binding".to_owned(),
                    RuntimeValue::String((*binding_name).to_owned()),
                ),
                (
                    "objectType".to_owned(),
                    RuntimeValue::String(row.key.object_type.0.clone()),
                ),
                (
                    "objectId".to_owned(),
                    RuntimeValue::String(row.key.key.clone()),
                ),
                (
                    "property".to_owned(),
                    RuntimeValue::String((*property).to_owned()),
                ),
                ("date".to_owned(), RuntimeValue::String(date.to_owned())),
                (
                    "timezone".to_owned(),
                    RuntimeValue::String((*timezone).to_owned()),
                ),
                (
                    "objectVersion".to_owned(),
                    RuntimeValue::Number(norn_ir::Decimal::from(post_version)),
                ),
            ]);
            (LogicalTime::from_millis(due_millis), Some(pin))
        }
    };
    Ok(Effect::Schedule(Timer {
        id: TimerId(format!("{action_call}/timer/{}", timer.id)),
        due,
        payload: timer_payload(timer, call, action_call, ids, instance_pin),
    }))
}

impl Transfer {
    #[doc = " The ledger the transfer moves."]
    pub(super) fn ledger(&self) -> &str {
        &self.ledger
    }

    #[doc = " The bindings and balance property a transfer reads and writes."]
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

fn timer_payload(
    timer: &ActionTimer,
    call: &ActionCall<'_>,
    action_call: &str,
    ids: &JsonObject,
    instance_pin: Option<JsonObject>,
) -> JsonObject {
    let text = |value: &str| RuntimeValue::String(value.to_owned());
    let mut payload = JsonObject::from([
        ("type".to_owned(), text(TIMER_TYPE)),
        ("timer".to_owned(), text(&timer.id)),
        ("action".to_owned(), text(&timer.action)),
        ("sourceAction".to_owned(), text(&call.action.action_id)),
        ("actionCall".to_owned(), text(action_call)),
        ("ids".to_owned(), RuntimeValue::Object(ids.clone())),
    ]);
    if let Some(pin) = instance_pin {
        payload.insert("instancePin".to_owned(), RuntimeValue::Object(pin));
    }
    payload
}

#[doc = " `P[nW][nD][T[nH][nM][nS]]` in milliseconds; calendar years and months,"]
#[doc = " fractions and an empty part are refused."]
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

fn collect_fact_pins<X>(
    pin_bindings: &[String],
    bound: &[Bound],
    pending: &BTreeMap<FactKey, JsonObject>,
) -> Result<Vec<FactPin>, Refused<X>> {
    let mut facts = Vec::with_capacity(pin_bindings.len());
    for name in pin_bindings {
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
    Ok(facts)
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
    let facts = collect_fact_pins(&spec.pin_bindings, bound, pending)?;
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

#[doc = " `value` as an exact mantissa and scale."]
fn exact(value: &Value) -> Option<(i128, u8)> {
    if let Value::Int(n) = value {
        Some((i128::from(*n), 0))
    } else if let Value::Dec(dec) = value {
        Some((dec.mantissa(), dec.scale()))
    } else {
        None
    }
}

#[doc = " Stored numeric `RuntimeValue` as an exact mantissa and scale."]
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

#[doc = " Reconstruct the root alias, link hops, and binding chain of `name`."]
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

#[doc = " Whether `before + sign * moved == after`, exactly."]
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

#[cfg(test)]
mod tests {
    use norn_core::CoreEnv;
    use norn_ir::PropertyId;
    use norn_ir::v2::timer::{ActionTimerDeadline, ActionTimerSpec};

    use super::{PlannedTimerSchedule, SystemDecl, plan};

    fn decl_with(timers: Vec<ActionTimerSpec>, timezone: Option<&str>) -> SystemDecl {
        SystemDecl {
            timezone: timezone.map(str::to_owned),
            timers,
            ..SystemDecl::default()
        }
    }

    fn day_timer(id: &str, after: Option<&str>, timezone: Option<&str>) -> ActionTimerSpec {
        ActionTimerSpec {
            id: id.to_owned(),
            after: after.map(str::to_owned),
            at: Some(ActionTimerDeadline::NextLocalDayStart {
                binding: "pass".to_owned(),
                property: PropertyId("valid_through".to_owned()),
                timezone: timezone.map(str::to_owned),
            }),
            action: "passes.expire".to_owned(),
        }
    }

    #[test]
    fn plan_validates_fixed_delay_and_day_boundary_timer_schedules() {
        let env = CoreEnv::default();
        let ok = decl_with(
            vec![
                ActionTimerSpec {
                    id: "fixed".to_owned(),
                    after: Some("PT1H".to_owned()),
                    at: None,
                    action: "passes.expire".to_owned(),
                },
                day_timer("inherited_tz", None, None),
                day_timer("override_tz", None, Some("America/Havana")),
            ],
            Some("America/New_York"),
        );
        let planned = plan::<()>(&ok, &env).unwrap();
        assert_eq!(planned.timers.len(), 3);
        assert!(matches!(
            planned.timers[0].1,
            PlannedTimerSchedule::After(3_600_000)
        ));
        assert!(matches!(
            planned.timers[1].1,
            PlannedTimerSchedule::NextLocalDayStart {
                binding: "pass",
                property: "valid_through",
                timezone: "America/New_York",
            }
        ));
        assert!(matches!(
            planned.timers[2].1,
            PlannedTimerSchedule::NextLocalDayStart {
                binding: "pass",
                property: "valid_through",
                timezone: "America/Havana",
            }
        ));

        let bad_specs = [
            ActionTimerSpec {
                id: "   ".to_owned(),
                after: Some("PT1H".to_owned()),
                at: None,
                action: "passes.expire".to_owned(),
            },
            day_timer("both", Some("PT1H"), None),
            ActionTimerSpec {
                id: "neither".to_owned(),
                after: None,
                at: None,
                action: "passes.expire".to_owned(),
            },
            day_timer("bad_tz", None, Some("Mars/Olympus")),
            day_timer("factory_tz", None, Some("Factory")),
            ActionTimerSpec {
                id: "cal_year".to_owned(),
                after: Some("P1Y".to_owned()),
                at: None,
                action: "passes.expire".to_owned(),
            },
        ];
        for spec in bad_specs {
            let decl = decl_with(vec![spec], Some("UTC"));
            assert!(plan::<()>(&decl, &env).is_err());
        }
    }
}
