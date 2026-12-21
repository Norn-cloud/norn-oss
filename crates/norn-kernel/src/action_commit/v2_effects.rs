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
use norn_ir::v2::decision::DecisionBasis;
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
use norn_checker::v2_ext::HOST_ACTOR_PARAM as ACTOR_ID;
const NOW: &str = "__norn_now";
const TODAY: &str = "__norn_today";
const MILLIS_PER_DAY: u64 = 86_400_000;
const NANOS_PER_MILLI: i128 = 1_000_000;
const NANOS_PER_DAY: i128 = 86_400_000_000_000;
const MAX_LINK_TARGETS: usize = 64;
const MAX_LINK_KEY_BYTES: u64 = 4_096;
pub(super) const MAX_PREDICATE_BYTES: u64 = 1 << 20;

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
    #[serde(flatten)]
    shape: BTreeMap<String, norn_ir::JsonValue>,
}

impl QuantityDecl {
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

pub(super) struct Admitted<'c> {
    clauses: &'c Clauses,
    effects: clauses::Planned<'c>,
    links: Vec<Option<Rule>>,
    transfer: Option<(&'c QuantityDecl, &'c str, Amounts)>,
    commands: Vec<Fields>,
    timers: Vec<Fields>,
}

#[derive(Default)]
pub(super) struct Staged {
    pub(super) links: Vec<LinkWrite>,
    pub(super) quantity: Option<(QuantityRequest, String)>,
    pub(super) effects: Vec<Effect<JsonObject, JsonObject>>,
    pub(super) function_commands: Vec<FactWrite>,
    pub(super) reads: Vec<FactExpectation>,
}

impl Clauses {
    pub(super) fn count_effects_are_bounded(
        &self,
        basis: DecisionBasis,
        decl: &super::rules::ActionDecl,
    ) -> bool {
        let Some(binding) = decl.count_binding.as_ref() else {
            return false;
        };
        let producer = decl
            .contract
            .bindings
            .iter()
            .find(|row| row.mode == norn_ir::v2::claims::BindingMode::Produce);
        let links_are_bounded = match basis {
            DecisionBasis::BeginCount => {
                binding.source.is_none() && self.action.link_writes.is_empty()
            }
            DecisionBasis::RecordCount => {
                let Some(producer) = producer else {
                    return false;
                };
                binding.source.is_some()
                    && self.action.link_writes.len() == 1
                    && self.action.link_writes.first().is_some_and(|link| {
                        link.from == producer.name
                            && link.to.as_deref() == Some(binding.subject.as_str())
                            && link.target.is_none()
                    })
            }
            DecisionBasis::CompanyMandate
            | DecisionBasis::BranchMandate
            | DecisionBasis::RecordObservation => return false,
        };
        links_are_bounded
            && decl.review.is_none()
            && decl.confidential_outcome.is_none()
            && self.action.transfers.is_empty()
            && self.action.commands.is_empty()
            && self.action.timers.is_empty()
            && self.action.accept_receipt.is_none()
            && self.quantity_effects.is_empty()
            && self.commands.is_empty()
            && self.timers.is_empty()
            && self.maker_checker.is_empty()
            && self.action.system_params.keys().all(|name| {
                matches!(
                    name.as_str(),
                    ACTOR_ID | NOW | TODAY | norn_ir::v2::decision::DECISION_CAPABILITY
                )
            })
    }

    pub(super) fn has_confidential_disallowed_effects(&self) -> bool {
        !self.commands.is_empty()
            || !self.timers.is_empty()
            || !self.action.commands.is_empty()
            || !self.action.timers.is_empty()
            || self.action.accept_receipt.is_some()
            || !self.action.link_writes.is_empty()
            || self.quantity_effects.iter().any(|q| q.template.is_some())
    }

    pub(super) fn transfer_sides(&self) -> impl Iterator<Item = (&str, &str)> {
        self.action.transfers.iter().flat_map(|t| {
            t.sides()
                .into_iter()
                .map(|(binding, prop)| (binding.as_str(), prop.as_str()))
        })
    }

    pub(super) fn stamps_actor(&self, rule: &norn_ir::v2::core::RulePayloadV3) -> bool {
        let Some(ty) = self.action.system_params.get(ACTOR_ID) else {
            return false;
        };
        let program = &rule.program;
        rule.params.get(ACTOR_ID) == Some(ty)
            && program
                .body
                .lets
                .iter()
                .find(|entry| entry.id == program.body.result)
                .is_some_and(|entry| {
                    norn_checker::v2_ext::is_exact_host_actor_let(program, ty, entry)
                })
    }

    pub(super) fn refuse_spoofed<X>(input: &JsonObject) -> Result<(), Refused<X>> {
        match input.keys().find(|name| name.starts_with(SYSTEM_PREFIX)) {
            Some(name) => Err(invalid(name)),
            None => Ok(()),
        }
    }

    pub(super) fn bind_system<X>(
        &self,
        call: &super::ActionCall<'_>,
        schema: &BTreeMap<String, CoreType>,
        inputs: &mut BTreeMap<String, Value>,
        decision: bool,
    ) -> Result<(), Refused<X>> {
        use norn_ir::v2::decision::DECISION_CAPABILITY;
        match (decision, self.action.system_params.get(DECISION_CAPABILITY)) {
            (true, Some(CoreType::Bool)) | (false, None) => {}
            _ => return Err(unwired("invalid decision capability")),
        }
        for name in self.action.system_params.keys() {
            if schema.contains_key(name) {
                return Err(unwired(&format!(
                    "{name} is both input and system parameter"
                )));
            }
            let value = match name.as_str() {
                DECISION_CAPABILITY => continue,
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

    pub(super) fn today<X>(&self, millis: u64) -> Result<Date, Refused<X>> {
        today_in(millis, self.action.timezone.as_deref())
    }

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

    pub(super) fn link_sources(&self) -> std::collections::BTreeSet<&str> {
        self.clauses
            .action
            .link_writes
            .iter()
            .map(|decl| decl.from.as_str())
            .collect()
    }

    pub(super) fn receipt_binding(&self) -> Option<&str> {
        self.effects.receipt_binding()
    }

    pub(super) fn accept<H: CellHost + ?Sized>(
        &self,
        host: &H,
        action_id: &str,
        input: &JsonObject,
        bound: &[Bound],
    ) -> Result<Option<clauses::Accepted>, Refused<H::Error>> {
        self.effects.accept(host, action_id, input, bound)
    }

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

pub(super) struct TargetGate<'a> {
    pub(super) model: crate::commit::CommitModel<'a, 'a>,
    pub(super) gate: &'a Gate<'a>,
    pub(super) clearance: Clearance<'a>,
}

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
                let name = format!("{}.{}", decl.from, decl.link);
                staged.reads.push(target_read(host, access, &name, &key)?);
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
    let canonical_target = access.model.canonical_key(&target);
    for old in current
        .iter()
        .filter(|old| access.model.canonical_key(&old.key.target) != canonical_target)
    {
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

fn target_read<H: CellHost + ?Sized>(
    host: &H,
    access: &TargetGate<'_>,
    name: &str,
    declared: &FactKey,
) -> Result<FactExpectation, Refused<H::Error>> {
    let state = host.load(declared).map_err(super::super::host_failure)?;
    access.gate.check(name, declared, state.values.as_ref())?;
    let mut key = declared.clone();
    if host.supports_reference_reads() {
        let limit = norn_ir::ResourceLimitProfile::norn_limits_v1()
            .slice
            .max_canonical_bytes;
        let identity = host
            .load_reference(declared, limit)
            .map_err(super::super::host_failure)?
            .filter(|fact| fact.state.version == state.version && fact.state.exists())
            .and_then(|fact| fact.concrete_type)
            .filter(|ty| access.model.is_a(ty, &declared.object_type))
            .ok_or(super::ActionRefusal::TargetNotFound)?;
        if identity != declared.object_type {
            key.object_type = identity;
            access.gate.check(name, &key, state.values.as_ref())?;
        }
    }
    let (policy, labels, clearance) = access.clearance;
    let label = labels.join(
        &policy.object_label(labels, &declared.object_type),
        &policy.object_label(labels, &key.object_type),
    );
    let path = liveness_path("$link_target");
    let rows = BTreeMap::from([(path.clone(), (key.clone(), state.version))]);
    let links = BTreeMap::new();
    let snapshot = HostSnapshot {
        host,
        rows: &rows,
        links: &links,
    };
    let occurrence = instantiate(&LabelExpr::RowMarkings { path }, &snapshot, labels)
        .map_err(|refusal: LabelRefusal<H::Error>| stopped(V2Stop::Labels(Box::new(refusal))))?;
    if !labels.flows_to(&labels.join(&label, &occurrence), clearance) {
        return Err(super::ActionRefusal::TargetNotFound);
    }
    Ok(FactExpectation {
        key,
        expected: state.version,
    })
}

fn binding<'b, X>(bound: &'b [Bound], name: &str) -> Result<&'b Bound, Refused<X>> {
    bound
        .iter()
        .find(|row| row.name == name)
        .ok_or_else(|| unwired(&format!("undeclared binding {name}")))
}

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
    use super::constraints::{interval, overlaps};
    use super::{Clauses, RuntimeValue, Value, unscaled};
    #[test]
    fn intervals_amounts_dates_clauses_and_spoofs_fail_closed() {
        let row = |a: i64, b: i64| {
            let RuntimeValue::Object(row) =
                RuntimeValue::from_json_text(format!(r#"{{"s":{a},"e":{b}}}"#)).unwrap()
            else {
                panic!()
            };
            row
        };
        norn_testkit::finite::check_property(-4_i64..=4, |start| {
            for end in start.saturating_add(1)..=5 {
                for other in -4_i64..=4 {
                    for stop in other.saturating_add(1)..=5 {
                        let (a, b) = (row(start, end), row(other, stop));
                        assert_eq!(
                            overlaps(
                                interval(&a, "s", "e").unwrap(),
                                interval(&b, "s", "e").unwrap()
                            ),
                            start < stop && other < end
                        );
                    }
                }
            }
            for scale in 0..=8_u8 {
                assert_eq!(
                    unscaled(&Value::Int(start), scale),
                    Some(
                        (start.saturating_mul(10_i64.saturating_pow(u32::from(scale)))).to_string()
                    )
                );
            }
            let RuntimeValue::Object(input) =
                RuntimeValue::from_json_text(format!(r#"{{"__norn_actor_id":{start}}}"#)).unwrap()
            else {
                panic!()
            };
            assert!(Clauses::refuse_spoofed::<()>(&input).is_err());
        });
    }
}
