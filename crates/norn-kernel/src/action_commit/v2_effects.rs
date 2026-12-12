//! The additive `norn.v2/1.0.0` clauses of a v2 action beyond its writes and
//! guards, each defaulting to empty so a declaration without them commits
//! exactly as before:
//!
//! - `action.systemParams`: the verified caller (`__norn_actor_id`), the
//!   turn's logical time (`__norn_now`) and its calendar date in the domain's
//!   declared IANA timezone (UTC by default, `__norn_today`),
//!   bound as program parameters. Caller input naming any `__norn_` key is
//!   refused, so none of them can be spoofed.
//! - Reviewed, effective-dated settings: every admitted `setting` artifact
//!   answers `ReadSetting` with the one version active on the read date.
//! - `action.linkWrites`: set a link of a bound object to another binding or
//!   to an evaluated target id, replacing its previous targets. An evaluated
//!   target is authorized and cleared before its existence can answer, and
//!   the target row and the link set it replaces are fenced in the commit.
//! - `action.transfers`, `action.commands`, `action.timers` and
//!   `action.acceptReceipt` ([`clauses`]): conserved ledger moves, outbox
//!   commands, timers and an authenticated receipt, all in the one commit.
//!   `action.ownedRows` replaces owned child rows in the same commit
//!   (`v2_owned_rows`).
//! - `quantityEffects`: an entry naming a `template` posts one transfer whose
//!   amounts the core evaluates; the host's quantity ledger prepares it and
//!   enforces conservation and unit balance in the same commit. An entry
//!   naming a written ledger property, or an `action.transfers` move of its
//!   ledger, is governed by its ledger law; any other entry refuses the call.
//! - `unique` and `noOverlap` ([`constraints`]): the post-state of a binding
//!   may not repeat another row's key, nor overlap another row's interval.
//! - `makerChecker`: the caller may not be the requester recorded on the
//!   bound object.
//! - `commands` and `timers`: outbox commands and timers enqueued atomically.
//!
//! Every program these clauses evaluate joins the action's IFC summary as a
//! decision input, and every field a constraint reads joins `commit_pc`.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::admission::ActionFlows;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::DeclassifyGuard;
use norn_checker::v2_ext::law_flow::{Writes, Written};
use norn_core::{AdmittedCore, CoreEnv, Date, SettingVersion, Settings, Value};
use norn_ir::quantity_ledger::{
    LedgerParameterValue, QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest,
};
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, LabelExpr, LabelSet, WriteSite};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ObjectTypeName, PropertyId, RuntimeValue, SettingRoot, SettingValue, SliceDeclaration,
};
use serde::Deserialize;

use crate::cell_host::{
    CellHost, FactExpectation, FactKey, FactWrite, JsonObject, LinkKey, LinkMutation, LinkWrite,
};
use crate::effect::{
    Command, CommandId, Effect, FreshnessPolicy, Generation, IdempotencyKey, Timer, TimerId,
};
use crate::refusal::RefusalCategory;

use super::super::v2_commit::V2Stop;
use super::super::v2_labels::{HostSnapshot, LabelRefusal, instantiate};
use super::bind::{Clearance, Gate};
use super::rules::{Rule, Snapshot, V2Policy, V2Setting, View, admit, liveness_path};
use super::values::{decode, runtime};
use norn_core::persisted::{core, parse_instant_nanos};

#[path = "v2_effects_clauses.rs"]
mod clauses;
#[path = "v2_constraints.rs"]
mod constraints;
use super::{Bound, Refused, invalid, stopped, typed, unwired};

use clauses::Transfer;

const SYSTEM_PREFIX: &str = "__norn_";
const ACTOR_ID: &str = "__norn_actor_id";
const NOW: &str = "__norn_now";
const TODAY: &str = "__norn_today";
const MILLIS_PER_DAY: u64 = 86_400_000;
const NANOS_PER_MILLI: i128 = 1_000_000;
const NANOS_PER_DAY: i128 = 86_400_000_000_000;
const MAX_LINK_TARGETS: usize = 64;
const MAX_LINK_KEY_BYTES: u64 = 4_096;
pub(super) const MAX_PREDICATE_BYTES: u64 = 1 << 20;

/// The additive clauses of one v2 action extension.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Clauses {
    #[serde(default)]
    action: SystemDecl,
    #[serde(default)]
    quantity_effects: Vec<QuantityDecl>,
    #[serde(default)]
    unique: Vec<UniqueDecl>,
    #[serde(default)]
    no_overlap: Vec<NoOverlapDecl>,
    #[serde(default)]
    maker_checker: Vec<MakerCheckerDecl>,
    #[serde(default)]
    commands: Vec<CommandDecl>,
    #[serde(default)]
    timers: Vec<TimerDecl>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SystemDecl {
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    system_params: BTreeMap<String, CoreType>,
    #[serde(default)]
    link_writes: Vec<LinkWriteDecl>,
    #[serde(default)]
    transfers: Vec<clauses::Transfer>,
    #[serde(default)]
    commands: Vec<clauses::ActionCommand>,
    #[serde(default)]
    timers: Vec<clauses::ActionTimer>,
    #[serde(default)]
    accept_receipt: Option<clauses::Receipt>,
}

#[derive(Debug, Deserialize)]
struct LinkWriteDecl {
    #[serde(rename = "alias")]
    from: String,
    link: String,
    #[serde(default, rename = "targetBinding")]
    to: Option<String>,
    #[serde(default, rename = "rule")]
    target: Option<RulePayloadV3>,
}

#[derive(Debug, Deserialize)]
struct QuantityDecl {
    ledger: String,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    parameters: BTreeMap<String, AmountDecl>,
    /// Every other member: `binding` and `property` of a written ledger
    /// property, or the declaration of an effect this host does not execute.
    #[serde(flatten)]
    shape: BTreeMap<String, norn_ir::JsonValue>,
}

impl QuantityDecl {
    /// The template this entry posts; `None` for a written ledger property,
    /// which its ledger law governs as a write law.
    ///
    /// # Errors
    /// An entry that is none of these, nor an `action.transfers` move.
    fn posting<X>(&self) -> Result<Option<&str>, Refused<X>> {
        let shape: Vec<&str> = self.shape.keys().map(String::as_str).collect();
        if let (Some(template), []) = (&self.template, shape.as_slice()) {
            return Ok(Some(template));
        }
        let written = shape == ["binding", "property"] || shape == ["transfer"];
        if self.template.is_none() && self.parameters.is_empty() && written {
            return Ok(None);
        }
        Err(unwired(&format!(
            "this host does not execute the v2 quantity effect on {}",
            self.ledger
        )))
    }
}

#[derive(Debug, Deserialize)]
struct AmountDecl {
    scale: u8,
    amount: RulePayloadV3,
}

#[derive(Debug, Deserialize)]
struct UniqueDecl {
    binding: String,
    fields: Vec<String>,
    #[serde(default)]
    refusal: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NoOverlapDecl {
    binding: String,
    #[serde(default)]
    partition: Vec<String>,
    start: String,
    end: String,
    #[serde(default)]
    refusal: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MakerCheckerDecl {
    binding: String,
    requester_field: String,
}

#[derive(Debug, Deserialize)]
struct CommandDecl {
    name: String,
    #[serde(default)]
    payload: BTreeMap<String, RulePayloadV3>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimerDecl {
    #[serde(default)]
    id: Option<String>,
    after_millis: u64,
    #[serde(default)]
    payload: BTreeMap<String, RulePayloadV3>,
}

type Fields = Vec<(String, Rule)>;
type Amounts = Vec<(String, u8, Rule)>;

/// The clauses with every program they evaluate admitted.
pub(super) struct Admitted<'c> {
    clauses: &'c Clauses,
    effects: clauses::Planned<'c>,
    links: Vec<Option<Rule>>,
    transfer: Option<(&'c QuantityDecl, &'c str, Amounts)>,
    commands: Vec<Fields>,
    timers: Vec<Fields>,
}

/// What the clauses add to the commit.
#[derive(Default)]
pub(super) struct Staged {
    pub(super) links: Vec<LinkWrite>,
    pub(super) quantity: Option<(QuantityRequest, String)>,
    pub(super) effects: Vec<Effect<JsonObject, JsonObject>>,
    pub(super) function_commands: Vec<FactWrite>,
    /// Link targets the commit reads but does not write, fenced at the
    /// version their authorization and existence were decided on.
    pub(super) reads: Vec<FactExpectation>,
}

impl Clauses {
    /// Refuse caller input that names a system parameter.
    pub(super) fn refuse_spoofed<X>(input: &JsonObject) -> Result<(), Refused<X>> {
        match input.keys().find(|name| name.starts_with(SYSTEM_PREFIX)) {
            Some(name) => Err(invalid(name)),
            None => Ok(()),
        }
    }

    /// Bind every declared system parameter from the verified call.
    pub(super) fn bind_system<X>(
        &self,
        call: &super::ActionCall<'_>,
        schema: &BTreeMap<String, CoreType>,
        inputs: &mut BTreeMap<String, Value>,
    ) -> Result<(), Refused<X>> {
        for name in self.action.system_params.keys() {
            if schema.contains_key(name) {
                return Err(unwired(&format!(
                    "{name} is both input and system parameter"
                )));
            }
            let value = match name.as_str() {
                ACTOR_ID => Value::Text(call.actor.clone()),
                NOW => i128::from(call.turn.now.as_millis())
                    .checked_mul(NANOS_PER_MILLI)
                    .map(Value::Instant)
                    .ok_or_else(|| unwired("the turn time is out of range"))?,
                TODAY => Value::Date(self.today(call.turn.now.as_millis())?),
                other => return Err(unwired(&format!("unknown system parameter {other}"))),
            };
            inputs.insert(name.clone(), value);
        }
        Ok(())
    }

    /// The calendar date of `millis` in this action's declared IANA timezone
    /// (UTC when omitted), used for `__norn_today` and effective-dated settings.
    pub(super) fn today<X>(&self, millis: u64) -> Result<Date, Refused<X>> {
        today_in(millis, self.action.timezone.as_deref())
    }

    /// Admit every program the clauses evaluate under the action's `env`.
    pub(super) fn admit<X>(&self, env: &CoreEnv) -> Result<Admitted<'_>, Refused<X>> {
        let fields = |payload: &BTreeMap<String, RulePayloadV3>| {
            payload
                .iter()
                .map(|(name, rule)| admit(rule, env).map(|rule| (name.clone(), rule)))
                .collect::<Result<Fields, _>>()
        };
        let links = self
            .action
            .link_writes
            .iter()
            .map(|decl| {
                decl.target
                    .as_ref()
                    .map(|rule| admit(rule, env))
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        let moved: BTreeSet<&str> = self.action.transfers.iter().map(Transfer::ledger).collect();
        let unmoved = self.quantity_effects.iter().find(|decl| {
            decl.shape.contains_key("transfer") && !moved.contains(decl.ledger.as_str())
        });
        if let Some(decl) = unmoved {
            return Err(unwired(&format!(
                "{} moves no declared transfer",
                decl.ledger
            )));
        }
        let mut transfers = Vec::new();
        for decl in &self.quantity_effects {
            if let Some(template) = decl.posting()? {
                transfers.push((decl, template));
            }
        }
        let transfer = match transfers.as_slice() {
            [] => None,
            [(decl, template)] => {
                let amounts = decl
                    .parameters
                    .iter()
                    .map(|(id, p)| admit(&p.amount, env).map(|rule| (id.clone(), p.scale, rule)))
                    .collect::<Result<_, _>>()?;
                Some((*decl, *template, amounts))
            }
            [_, _, ..] => return Err(unwired("an action posts at most one transfer")),
        };
        Ok(Admitted {
            clauses: self,
            effects: clauses::plan(&self.action, env)?,
            links,
            transfer,
            commands: self
                .commands
                .iter()
                .map(|command| fields(&command.payload))
                .collect::<Result<_, _>>()?,
            timers: self
                .timers
                .iter()
                .map(|timer| fields(&timer.payload))
                .collect::<Result<_, _>>()?,
        })
    }

    /// The caller may not check what they requested.
    pub(super) fn check_makers<X>(&self, actor: &str, bound: &[Bound]) -> Result<(), Refused<X>> {
        for decl in &self.maker_checker {
            let row = binding(bound, &decl.binding)?;
            let requester = row
                .state
                .values
                .as_ref()
                .and_then(|values| values.get(&decl.requester_field))
                .and_then(RuntimeValue::as_str);
            let reason = match requester {
                None => format!("{} records no requester", decl.binding),
                Some(requester) if requester == actor => {
                    format!("the requester of {} cannot also check it", decl.binding)
                }
                Some(_) => continue,
            };
            return Err(super::ActionRefusal::PermissionDenied { reason });
        }
        Ok(())
    }

    /// The labels of every field a constraint or maker-checker reads.
    fn constraint_labels(
        &self,
        catalog: &LabelCatalog,
        policy: &V2Policy,
        types: &BTreeMap<&str, &norn_ir::ObjectTypeName>,
        written: &[&Bound],
    ) -> Vec<LabelExpr> {
        let unique = self.unique.iter().map(|d| (&d.binding, d.fields.clone()));
        let overlap = self.no_overlap.iter().map(|d| {
            let mut fields = d.partition.clone();
            fields.extend([d.start.clone(), d.end.clone()]);
            (&d.binding, fields)
        });
        let makers = self
            .maker_checker
            .iter()
            .map(|d| (&d.binding, vec![d.requester_field.clone()]));
        let balances = self.action.transfers.iter().flat_map(|transfer| {
            transfer
                .sides()
                .map(|(binding, property)| (binding, vec![property.clone()]))
        });
        let entity_overlap = written.iter().flat_map(|row| {
            policy
                .no_overlap
                .get(&row.key.object_type)
                .into_iter()
                .flatten()
                .map(|law| {
                    let mut fields = law.partition_by.clone();
                    fields.extend([law.start.clone(), law.end.clone()]);
                    (&row.key.object_type, fields)
                })
        });
        unique
            .chain(overlap)
            .chain(makers)
            .chain(balances)
            .filter_map(|(name, fields)| Some((*types.get(name.as_str())?, fields)))
            .chain(entity_overlap)
            .flat_map(|(object_type, fields)| {
                fields.into_iter().map(move |field| LabelExpr::Static {
                    label: policy.label(catalog, object_type, &field),
                })
            })
            .collect()
    }
}

impl Admitted<'_> {
    /// Every program the clauses evaluate.
    pub(super) fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.links
            .iter()
            .flatten()
            .chain(
                self.transfer
                    .iter()
                    .flat_map(|(.., a)| a.iter().map(|(.., r)| r)),
            )
            .chain(self.commands.iter().flat_map(|fields| field_rules(fields)))
            .chain(self.timers.iter().flat_map(|fields| field_rules(fields)))
            .chain(self.effects.rules())
    }

    /// Sources are governed even when no scalar property changes.
    pub(super) fn link_sources(&self) -> std::collections::BTreeSet<&str> {
        self.clauses
            .action
            .link_writes
            .iter()
            .map(|decl| decl.from.as_str())
            .collect()
    }

    /// The binding an accepted receipt writes onto, if any.
    pub(super) fn receipt_binding(&self) -> Option<&str> {
        self.effects.receipt_binding()
    }

    /// Authenticate the accepted receipt, if any, into writes onto its binding.
    pub(super) fn accept<H: CellHost + ?Sized>(
        &self,
        host: &H,
        action_id: &str,
        input: &JsonObject,
        bound: &[Bound],
    ) -> Result<Option<clauses::Accepted>, Refused<H::Error>> {
        self.effects.accept(host, action_id, input, bound)
    }

    /// Register receipt-written properties so law framing never skips them.
    pub(super) fn register_receipt_writes(&self, action_writes: &mut Writes) {
        for (binding, prop) in self.effects.receipt_writes() {
            action_writes
                .entry((binding.to_owned(), prop.to_owned()))
                .and_modify(|slot| {
                    slot.program = None;
                    slot.output = None;
                })
                .or_insert_with(|| Written {
                    label: LabelSet::default(),
                    program: None,
                    output: None,
                });
        }
    }

    /// Extra paths (`action.transfers` balances and link-derived egress ids)
    /// to include in the pre-commit IFC snapshot.
    pub(super) fn snapshot_paths(
        &self,
        slice: &[SliceDeclaration],
        bound: &[Bound],
    ) -> Vec<ReadPath> {
        let mut paths: Vec<ReadPath> = self
            .clauses
            .action
            .transfers
            .iter()
            .flat_map(|transfer| {
                transfer
                    .sides()
                    .into_iter()
                    .map(|(binding, prop)| ReadPath {
                        alias: binding.clone(),
                        hops: Vec::new(),
                        property: PropertyId(prop.clone()),
                    })
            })
            .collect();
        paths.extend(self.effects.egress_paths(slice, bound));
        paths
    }

    /// Join every evaluated program, transfer balance markings, receipt write
    /// sites/sinks, and constraint fields into `summary`.
    pub(super) fn summarize_into<H: CellHost + ?Sized>(
        &self,
        summary: &mut IfcSummary,
        sinks: &mut BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
        catalog: &LabelCatalog,
        (view, snapshot): (&View<'_, H>, &Snapshot),
        written: &[&Bound],
    ) -> Result<(), Refused<H::Error>> {
        let mut commit = vec![std::mem::replace(&mut summary.commit_pc, public())];
        let mut write_set = vec![std::mem::replace(&mut summary.write_set_pc, public())];
        for rule in self.rules() {
            let schema: BTreeMap<ReadPath, LabelSet> = rule
                .reads
                .keys()
                .filter_map(|path| Some((path.clone(), view.path_label(catalog, path)?)))
                .collect();
            let result = [rule.facts.admitted().program().body.result];
            let flows = ActionFlows {
                preconditions: &result,
                identity: &[],
                writes: &[],
                governing: &[],
                declassify: DeclassifyGuard::default(),
                schema: &schema,
            };
            let report = rule.facts.summarize(catalog, &flows);
            if !report.findings.is_empty() {
                return Err(typed(
                    "ifc.v2.flow",
                    RefusalCategory::Permission,
                    &format!(
                        "{} lets marked data reach a sink its markings do not allow",
                        rule.id
                    ),
                ));
            }
            let part = report.summary;
            commit.push(part.commit_pc);
            write_set.push(part.write_set_pc);
            summary.implicit_reads.extend(part.implicit_reads);
            summary.declassify.extend(part.declassify);
        }
        let mut constraints =
            self.clauses
                .constraint_labels(catalog, view.policy, &view.types, written);
        for transfer in &self.clauses.action.transfers {
            for (binding, prop) in transfer.sides() {
                let path = ReadPath {
                    alias: binding.clone(),
                    hops: Vec::new(),
                    property: PropertyId(prop.clone()),
                };
                if snapshot.0.contains_key(&path) {
                    constraints.push(LabelExpr::RowMarkings { path });
                }
            }
        }
        commit.extend(constraints.iter().cloned());
        write_set.extend(constraints);
        summary.commit_pc = LabelExpr::Join { parts: commit };
        summary.write_set_pc = LabelExpr::Join { parts: write_set };
        for (binding, prop) in self.effects.receipt_writes() {
            let Some(object_type) = view.types.get(binding) else {
                return Err(unwired(&format!("undeclared receipt binding {binding}")));
            };
            let property = PropertyId(prop.to_owned());
            let sink = view.policy.label(catalog, object_type, prop);
            sinks.insert(((*object_type).clone(), property.clone()), sink);
            summary.writes.push(WriteSite {
                object_type: (*object_type).clone(),
                property,
                value: ValueId::from_raw(0),
                label: public(),
            });
        }
        Ok(())
    }

    /// Enforce public/egress IFC on outbound commands and timers.
    pub(super) fn check_egress<H: CellHost + ?Sized>(
        &self,
        (slice, bound): (&[SliceDeclaration], &[Bound]),
        main: &IfcSummary,
        (view, at, snapshot): (&View<'_, H>, &HostSnapshot<'_, H>, &Snapshot),
        (catalog, clearance, declassify_clearance): (&LabelCatalog, &LabelSet, &LabelSet),
    ) -> Result<(), Refused<H::Error>> {
        let top = !self.clauses.commands.is_empty() || !self.clauses.timers.is_empty();
        self.effects.check_egress(
            top,
            (slice, bound),
            main,
            (view, at, snapshot),
            (catalog, clearance, declassify_clearance),
        )
    }

    /// Evaluate the clauses into link writes, one transfer, and effects,
    /// checking every `action.transfers` move against the `pending` post-state.
    pub(super) fn stage<H: CellHost + ?Sized>(
        &self,
        call: &super::ActionCall<'_>,
        (view, access): (&View<'_, H>, &TargetGate<'_>),
        (bound, pending): (&[Bound], &BTreeMap<FactKey, JsonObject>),
        inputs: &BTreeMap<String, Value>,
    ) -> Result<Staged, Refused<H::Error>> {
        let mut staged = Staged::default();
        for (decl, rule) in self.clauses.action.link_writes.iter().zip(&self.links) {
            let target = match (rule, &decl.to) {
                (Some(rule), None) => {
                    let Value::Text(id) = view.evaluate(rule, inputs)? else {
                        return Err(unwired(&format!("{} yields no target id", rule.id)));
                    };
                    Target::Id(id)
                }
                (None, Some(name)) => Target::Bound(&binding(bound, name)?.key),
                (Some(_), Some(_)) | (None, None) => {
                    return Err(unwired(&format!("link {} needs one target", decl.link)));
                }
            };
            set_link((view, access), bound, decl, &target, &mut staged)?;
        }
        if let Some((decl, template, amounts)) = &self.transfer {
            let mut parameters = Vec::new();
            for (id, scale, rule) in amounts {
                let value = view.evaluate(rule, inputs)?;
                let unscaled = unscaled(&value, *scale).ok_or_else(|| invalid(id))?;
                parameters.push(LedgerParameterValue {
                    parameter_id: id.clone(),
                    scale: *scale,
                    unscaled,
                });
            }
            let identity = norn_ir::canonical::canonical_json_of(&(
                "action.v2.quantity/1",
                &call.action.action_id,
                &call.idempotency_key,
            ))
            .map_err(|_encoding| invalid("idempotencyKey"))?;
            let key = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&identity);
            let request = QuantityRequest {
                version: QUANTITY_CELL_VERSION.into(),
                ledger_id: decl.ledger.clone(),
                balance_versions: Vec::new(),
                operation: QuantityOperation::Post {
                    posting_id: key.clone(),
                    template_id: (*template).to_owned(),
                    parameters,
                },
            };
            staged.quantity = Some((request, key));
        }
        let payload = |fields: &Fields| -> Result<JsonObject, Refused<H::Error>> {
            let mut out = JsonObject::new();
            for (name, rule) in fields {
                let value = runtime(&view.evaluate(rule, inputs)?, &rule.output)?;
                out.insert(name.clone(), value);
            }
            Ok(out)
        };
        let turn = &call.turn;
        for (index, (decl, fields)) in self.clauses.commands.iter().zip(&self.commands).enumerate()
        {
            let mut body = payload(fields)?;
            if body.contains_key("command") {
                return Err(unwired("a command payload may not name `command`"));
            }
            body.insert(
                "command".to_owned(),
                RuntimeValue::String(decl.name.clone()),
            );
            let id = format!("{}/v2/command/{index}", turn.id);
            staged.effects.push(Effect::Perform(Command {
                id: CommandId(id.clone()),
                generation: Generation::default(),
                idempotency_key: IdempotencyKey(id),
                freshness: FreshnessPolicy::AppendOnly,
                deadline: None,
                payload: body,
            }));
        }
        for (index, (decl, fields)) in self.clauses.timers.iter().zip(&self.timers).enumerate() {
            let due = turn
                .now
                .checked_add_millis(decl.after_millis)
                .ok_or_else(|| invalid("afterMillis"))?;
            if decl.id.as_deref().is_some_and(|id| id.contains("/timer/")) {
                return Err(unwired("timer clause id may not reserve /timer/"));
            }
            let id = decl
                .id
                .clone()
                .unwrap_or_else(|| format!("{}/v2/timer/{index}", turn.id));
            let body = payload(fields)?;
            if body.get("type").and_then(RuntimeValue::as_str) == Some("norn.action.timer/v1") {
                return Err(unwired("timer clause may not emit norn.action.timer/v1"));
            }
            staged.effects.push(Effect::Schedule(Timer {
                id: TimerId(id),
                due,
                payload: body,
            }));
        }
        self.effects.stage(
            call,
            view,
            (bound, pending),
            inputs,
            &mut staged.effects,
            &mut staged.function_commands,
        )?;
        Ok(staged)
    }
}

fn field_rules(fields: &[(String, Rule)]) -> impl Iterator<Item = &Rule> {
    fields.iter().map(|(_, rule)| rule)
}

enum Target<'a> {
    Id(String),
    Bound(&'a FactKey),
}

/// The caller's authority over a link write's evaluated target: its read
/// grant and clearance, checked before the target's existence answers.
pub(super) struct TargetGate<'a> {
    pub(super) gate: &'a Gate<'a>,
    pub(super) clearance: Clearance<'a>,
}

/// Set `decl.link` of its source to `target`, removing its other targets.
/// An evaluated target answers not found whether it is absent, ungranted or
/// labelled above the caller's clearance; the complete link set replaced is
/// recorded so the commit fences it.
fn set_link<H: CellHost + ?Sized>(
    (view, access): (&View<'_, H>, &TargetGate<'_>),
    bound: &[Bound],
    decl: &LinkWriteDecl,
    target: &Target<'_>,
    staged: &mut Staged,
) -> Result<(), Refused<H::Error>> {
    let host = view.host;
    let source = &binding(bound, &decl.from)?.key;
    let declared = view
        .policy
        .links
        .get(&(source.object_type.clone(), decl.link.clone()))
        .ok_or_else(|| unwired(&format!("undeclared link {}", decl.link)))?;
    let target = match target {
        Target::Id(id) => {
            let key = FactKey::new(declared.as_str(), id.clone());
            if !bound.iter().any(|row| row.key == key) {
                let state = host.load(&key).map_err(super::super::host_failure)?;
                let name = format!("{}.{}", decl.from, decl.link);
                access.gate.check(&name, &key, state.values.as_ref())?;
                target_cleared(host, &key, &state, access.clearance)?;
                staged.reads.push(FactExpectation {
                    key: key.clone(),
                    expected: state.version,
                });
            }
            key
        }
        Target::Bound(key) if key.object_type == *declared => (*key).clone(),
        Target::Bound(_) => {
            return Err(unwired(&format!("link {} targets another type", decl.link)));
        }
    };
    let current = host
        .read_link_targets(source, &decl.link, MAX_LINK_TARGETS, MAX_LINK_KEY_BYTES)
        .map_err(super::super::host_failure)?
        .ok_or_else(|| unwired(&format!("the host cannot read link {}", decl.link)))?;
    if current.len() >= MAX_LINK_TARGETS {
        return Err(unwired(&format!("link {} has too many targets", decl.link)));
    }
    view.log
        .borrow_mut()
        .insert((source.clone(), decl.link.clone()), current.clone());
    for old in current.iter().filter(|old| old.key.target != target) {
        let key = LinkKey::new(source.clone(), decl.link.clone(), old.key.target.clone());
        let expected = host
            .load_link(&key)
            .map_err(super::super::host_failure)?
            .version;
        staged.links.push(LinkWrite {
            key,
            expected,
            mutation: LinkMutation::Remove,
        });
    }
    let key = LinkKey::new(source.clone(), decl.link.clone(), target);
    let expected = host
        .load_link(&key)
        .map_err(super::super::host_failure)?
        .version;
    staged.links.push(LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    });
    Ok(())
}

/// Refuse, as not found, a caller uncleared for `key`'s type or occurrence.
fn target_cleared<H: CellHost + ?Sized>(
    host: &H,
    key: &FactKey,
    state: &crate::cell_host::FactState,
    (policy, labels, clearance): Clearance<'_>,
) -> Result<(), Refused<H::Error>> {
    let mut label = policy.object_label(labels, &key.object_type);
    if state.exists() {
        let path = liveness_path("$link_target");
        let rows = BTreeMap::from([(path.clone(), (key.clone(), state.version))]);
        let links = BTreeMap::new();
        let snapshot = HostSnapshot {
            host,
            rows: &rows,
            links: &links,
        };
        let occurrence = instantiate(&LabelExpr::RowMarkings { path }, &snapshot, labels).map_err(
            |refusal: LabelRefusal<H::Error>| stopped(V2Stop::Labels(Box::new(refusal))),
        )?;
        label = labels.join(&label, &occurrence);
    }
    if labels.flows_to(&label, clearance) {
        Ok(())
    } else {
        Err(super::ActionRefusal::TargetNotFound)
    }
}

fn binding<'b, X>(bound: &'b [Bound], name: &str) -> Result<&'b Bound, Refused<X>> {
    bound
        .iter()
        .find(|row| row.name == name)
        .ok_or_else(|| unwired(&format!("undeclared binding {name}")))
}

/// `value` as an exact unscaled integer at `scale`.
fn unscaled(value: &Value, scale: u8) -> Option<String> {
    let (mantissa, own) = if let Value::Int(n) = value {
        (i128::from(*n), 0)
    } else if let Value::Dec(dec) = value {
        (dec.mantissa(), dec.scale())
    } else {
        return None;
    };
    let factor = 10_i128.checked_pow(u32::from(scale.checked_sub(own)?))?;
    mantissa.checked_mul(factor).map(|n| n.to_string())
}

/// The calendar date of `millis` since the epoch in `timezone` (UTC when `None`),
/// using the pinned offline IANA timezone database.
pub(crate) fn today_in<X>(millis: u64, timezone: Option<&str>) -> Result<Date, Refused<X>> {
    let Some(tz) = timezone else {
        return today(millis);
    };
    let signed = i64::try_from(millis)
        .ok()
        .ok_or_else(|| unwired("the turn date is out of range"))?;
    let date = norn_expr::temporal::naming_series_date_at(signed, tz)
        .map_err(|e| unwired(&format!("timezone {tz:?}: {e}")))?;
    Date::new(date.year, date.month, date.day)
        .ok_or_else(|| unwired("the turn date is out of range"))
}

/// The UTC calendar date of `millis` since the epoch.
pub(crate) fn today<X>(millis: u64) -> Result<Date, Refused<X>> {
    let days = millis
        .checked_div(MILLIS_PER_DAY)
        .and_then(|days| i64::try_from(days).ok());
    days.and_then(norn_ir::calendar::civil_from_days)
        .and_then(|(year, month, day)| {
            Date::new(
                u16::try_from(year).ok()?,
                u8::try_from(month).ok()?,
                u8::try_from(day).ok()?,
            )
        })
        .ok_or_else(|| unwired("the turn date is out of range"))
}

/// The UTC date of an ISO date or of a full RFC 3339 instant.
fn utc_date(text: &str) -> Option<Date> {
    if let Some(date) = Date::parse(text) {
        return Some(date);
    }
    let days = i64::try_from(parse_instant_nanos(text)?.div_euclid(NANOS_PER_DAY)).ok()?;
    let (year, month, day) = norn_ir::calendar::civil_from_days(days)?;
    Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
}

/// One admitted `setting` artifact as an effective-dated version of its key.
///
/// # Errors
/// An effective date that is not an ISO date or RFC 3339 instant.
pub(super) fn setting_version(root: SettingRoot) -> Result<(String, V2Setting), String> {
    let date = |text: &str| utc_date(text).ok_or_else(|| format!("{text} is not a date"));
    let to = root.effective_to.as_deref().map(date).transpose()?;
    Ok((
        root.setting_key,
        V2Setting {
            from: date(&root.effective_from)?,
            to,
            value: root.value,
        },
    ))
}

/// The settings `core` reads, typed by its reads, as of `today`; `None`
/// when a version's value does not decode at its read's type.
pub(crate) fn settings(policy: &V2Policy, core: &AdmittedCore, today: Date) -> Option<Settings> {
    let mut versions = BTreeMap::new();
    for (key, ty) in core.settings() {
        let present = if let CoreType::Option { inner } = ty {
            inner
        } else {
            ty
        };
        let list = policy
            .settings
            .get(key)
            .into_iter()
            .flatten()
            .map(|setting| {
                Some(SettingVersion {
                    from: setting.from,
                    to: setting.to,
                    value: setting_value(present, &setting.value)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        versions.insert(key.clone(), list);
    }
    Some(Settings { today, versions })
}

fn setting_value(ty: &CoreType, value: &SettingValue) -> Option<Value> {
    let raw = match value {
        SettingValue::Text(text) => RuntimeValue::String(text.clone()),
        SettingValue::Boolean(flag) => RuntimeValue::Bool(*flag),
        SettingValue::Json(json) => decode(json.clone()).ok()?,
        SettingValue::Number(literal) => {
            if let CoreType::Int(_) = ty {
                return literal.as_str().parse().ok().map(Value::Int);
            }
            RuntimeValue::String(literal.as_str().to_owned())
        }
    };
    core(ty, &raw)
}

fn public() -> LabelExpr {
    LabelExpr::Static {
        label: LabelSet::default(),
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Greater, Less};

    use super::constraints::{interval, order, overlaps};
    use norn_core::Dec;

    use super::{
        Clauses, Date, QuantityDecl, RuntimeValue, Value, today, today_in, unscaled, utc_date,
    };

    #[test]
    #[rustfmt::skip]
    fn intervals_amounts_dates_clauses_and_spoofs_fail_closed() {
        use super::clauses as c; type Holds = fn(&str) -> bool; let row = |text: &str| { let RuntimeValue::Object(row) = RuntimeValue::from_json_text(text).unwrap() else { panic!() }; row };
        let spans = [(r#"{"s":"2026-01-01","e":"2026-02-01"}"#, r#"{"s":"2026-02-01"}"#, false), (r#"{"s":1,"e":5}"#, r#"{"s":4}"#, true), (r#"{"s":"2026-01-01","e":"2026-03-01"}"#, r#"{"s":"2026-02-01","e":"2026-02-02"}"#, true), (r#"{"s":1,"e":2}"#, r#"{"s":"x","e":"y"}"#, true)];
        for (a, b, want) in spans { let (a, b) = (row(a), row(b)); assert_eq!(overlaps(interval(&a, "s", "e").unwrap(), interval(&b, "s", "e").unwrap()), want, "{a:?} {b:?}"); }
        let text = |t: &str| RuntimeValue::String(t.into()); for (a, b, want) in [("2026-01-01T10:00:00Z", "2026-01-01T10:00:00.5Z", Some(Less)), ("2.00", "10.00", Some(Less)), ("2026-01-01", "2026-01-01T00:00:00Z", None), ("b", "a", Some(Greater))] { assert_eq!(order(&text(a), &text(b)), want, "{a} {b}"); }
        let dec = |m, s| Value::Dec(Dec::new(m, s).unwrap()); for (value, scale, want) in [(Value::Int(5), 2, Some("500")), (dec(125, 2), 2, Some("125")), (dec(1255, 3), 2, None), (Value::Text("1".into()), 0, None)] { assert_eq!(unscaled(&value, scale).as_deref(), want); }
        for (millis, want) in [(0, "1970-01-01"), (31_536_000_000, "1971-01-01"), (1_796_083_200_000, "2026-12-01")] { assert_eq!(today::<()>(millis).ok(), Date::parse(want)); }
        for (millis, tz, want) in [(1_768_514_399_000, Some("Africa/Cairo"), Some("2026-01-15")), (1_768_514_400_000, Some("Africa/Cairo"), Some("2026-01-16")), (1_768_514_400_000, None, Some("2026-01-15")), (1_776_981_599_000, Some("Africa/Cairo"), Some("2026-04-23")), (1_776_981_600_000, Some("Africa/Cairo"), Some("2026-04-24")), (1_782_939_599_000, Some("Africa/Cairo"), Some("2026-07-01")), (1_782_939_600_000, Some("Africa/Cairo"), Some("2026-07-02")), (1_782_939_600_000, None, Some("2026-07-01")), (1_793_307_599_000, Some("Africa/Cairo"), Some("2026-10-29")), (1_793_307_600_000, Some("Africa/Cairo"), Some("2026-10-29")), (1_793_311_200_000, Some("Africa/Cairo"), Some("2026-10-30")), (1_782_939_600_000, Some("Mars/Olympus"), None)] { assert_eq!(today_in::<()>(millis, tz).ok(), want.and_then(Date::parse), "{millis} {tz:?}"); }
        let (cairo, mut pol): (Clauses, super::V2Policy) = (serde_json::from_str(r#"{"action":{"timezone":"Africa/Cairo"}}"#).unwrap(), super::V2Policy::default());
        assert_eq!((cairo.today::<()>(1_782_939_599_000).ok(), cairo.today::<()>(1_782_939_600_000).ok()), (Date::parse("2026-07-01"), Date::parse("2026-07-02")));
        for (ty, tz, want) in [("a.Cairo", Some("Africa/Cairo"), Some("2026-07-02")), ("a.Utc", None, Some("2026-07-01")), ("a.Bad", Some("Mars/Olympus"), None)] { if let Some(tz) = tz { pol.timezones.insert(norn_ir::ObjectTypeName(ty.into()), tz.into()); } assert_eq!(super::super::super::v2_row_laws::RowSettings::for_type(&pol, &norn_ir::ObjectTypeName(ty.into()), 1_782_939_600_000).map(|s| s.today), want.and_then(Date::parse), "{ty}"); }
        for (instant, want) in [("2026-01-01T23:30:00-02:00", "2026-01-02"), ("2026-03-04", "2026-03-04"), ("2026-03-04T+1:00:00Z", ""), ("2026-01-01T01:02:03+-1:00", "")] { assert_eq!(utc_date(instant), Date::parse(want), "{instant}"); }
        for (input, spoofed) in [(r#"{"__norn_actor_id":"boss"}"#, true), (r#"{"qty":1}"#, false)] { assert_eq!(Clauses::refuse_spoofed::<()>(&row(input)).is_err(), spoofed); }
        for (decl, posts) in [(r#"{"ledger":"l","template":"t"}"#, Some(Some("t"))), (r#"{"ledger":"l","binding":"a","property":"p"}"#, Some(None)), (r#"{"ledger":"l","transfer":{}}"#, Some(None)), (r#"{"ledger":"l","transfer":{},"binding":"a"}"#, None), (r#"{"ledger":"l"}"#, None)] { assert_eq!(serde_json::from_str::<QuantityDecl>(decl).unwrap().posting::<()>().ok(), posts); }
        for (decl, decodes) in [(r#"{"action":{"timers":[{"id":"t","after":"PT1H","action":"a","x":1}]}}"#, false), (r#"{"action":{"timers":[{"id":"","after":"PT1H","action":"a"}]}}"#, true), (r#"{"action":{"timers":[{"id":"t","after":"PT1H","action":"a"},{"id":"t","after":"PT2H","action":"a"}]}}"#, true)] { let refused = serde_json::from_str::<Clauses>(decl).ok().map(|clauses| clauses.admit::<()>(&norn_core::CoreEnv::default()).is_err()); assert_eq!(refused, decodes.then_some(true), "{decl}"); }
        let (rule, digest) = (r#"{"ruleId":"r","ruleVersion":"3","params":{},"output":{"kind":"int","lo":1,"hi":1},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}}],"result":0}}}"#, format!("sha256:{}", "0123456789abcdef".repeat(4))); for (text, want) in [("PT24H", Some(86_400_000)), ("P1W2D", Some(777_600_000)), ("P1DT1M1S", Some(86_461_000)), ("PT90S", Some(90_000)), ("P1Y", None), ("P1M", None), ("PT", None), ("P1DT", None), ("P", None), ("PT1.5S", None), ("PT1M1H", None), ("24H", None), ("PTH", None), ("P1D1W", None)] { assert_eq!(c::duration_millis(text), want, "{text}"); }
        for (before, moved, after, sign, want) in [((10_000, 2), (2_550, 2), (7_450, 2), -1, Some(true)), ((10_000, 2), (2_550, 2), (12_550, 2), 1, Some(true)), ((100, 0), (2_550, 2), (7_450, 2), -1, Some(true)), ((10_000, 2), (2_550, 2), (7_451, 2), -1, Some(false)), ((i128::MAX, 0), (1, 0), (0, 0), 1, None)] { assert_eq!(c::conserved(before, moved, after, sign), want, "{before:?} {moved:?} {after:?}"); } assert_eq!(serde_json::from_str::<c::Transfer>(&format!(r#"{{"ledger":"l","from":"a","to":"b","property":"p","amount":{rule}}}"#)).unwrap().sides(), [(&"a".to_owned(), &"p".to_owned()), (&"b".to_owned(), &"p".to_owned())]);
        let receipt = |reference: &str, digest: &str, prop: &str| serde_json::from_str::<c::Receipt>(&format!(r#"{{"binding":"o","referenceField":"{reference}","manifestDigest":"{digest}","digestProperty":"d","resultBindings":{{"{prop}":"amount"}}}}"#)).unwrap().acceptance::<()>().map(|accepted| accepted.result_bindings.len()).ok(); assert_eq!([receipt("ref", &digest, "total"), receipt("ref", "sha256:x", "total"), receipt("__norn_now", &digest, "total"), receipt("ref", &digest, "d")], [Some(1), None, None, None]);
        let shapes: [(&str, Holds); 4] = [(r#"{"connector":"e","operation":"create","doctype":"D","fields":{"o":"ids.o"}}"#, |t| serde_json::from_str::<c::ActionCommand>(t).is_ok()), (r#"{"connector":"e","operation":"create","doctype":"D","extra":1}"#, |t| serde_json::from_str::<c::ActionCommand>(t).is_err()), (r#"{"id":"t","after":"PT24H","action":"a.b"}"#, |t| serde_json::from_str::<c::ActionTimer>(t).is_ok()), (r#"{"id":"t","after":"PT1H"}"#, |t| serde_json::from_str::<c::ActionTimer>(t).is_err())]; for (text, holds) in shapes { assert!(holds(text), "{text}"); }
        for (text, want) in [("PT-5H+3M", None), ("PT1H2M3.5S", Some(3_723_500_000_000)), ("-PT1S", Some(-1_000_000_000))] { assert_eq!(norn_core::persisted::parse_duration_nanos(text), want, "{text}"); }
        for (decl, clocked) in [(r#"{"systemParams":{"__norn_today":{}}}"#, true), (r#"{"lets":[{"op":{"kind":"read-setting","key":"k"}}]}"#, true), (r#"{"action":{"timers":[{"id":"t","after":"PT1H","action":"a"}]}}"#, true), (r#"{"systemParams":{"__norn_actor_id":{}}}"#, false)] { assert_eq!(super::super::super::post_slice::v2_reads_clock(&serde_json::from_str(decl).unwrap()), clocked); }
    }
}
