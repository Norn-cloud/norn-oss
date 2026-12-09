//! The additive `norn.v2/1.0.0` clauses of a v2 action beyond its writes and
//! guards, each defaulting to empty so a declaration without them commits
//! exactly as before:
//!
//! - `action.systemParams`: the verified caller (`__norn_actor_id`), the
//!   turn's logical time (`__norn_now`) and its UTC date (`__norn_today`),
//!   bound as program parameters. Caller input naming any `__norn_` key is
//!   refused, so none of them can be spoofed.
//! - Reviewed, effective-dated settings: every admitted `setting` artifact
//!   answers `ReadSetting` with the one version active on the read date.
//! - `action.linkWrites`: set a link of a bound object to another binding or
//!   to an evaluated target id, replacing its previous targets.
//! - `action.transfers`, `action.commands` and `action.timers` refuse the
//!   call until this host executes them, never committing without them.
//! - `quantityEffects`: an entry naming a `template` posts one transfer whose
//!   amounts the core evaluates; the host's quantity ledger prepares it and
//!   enforces conservation and unit balance in the same commit.
//! - `unique` and `noOverlap`: the post-state of a binding may not repeat a
//!   live row's key, nor overlap a live row's half-open `[start, end)` within
//!   its partition. The rows read are predicate reads the commit re-checks.
//! - `makerChecker`: the caller may not be the requester recorded on the
//!   bound object.
//! - `commands` and `timers`: outbox commands and timers enqueued atomically.
//!
//! Every program these clauses evaluate joins the action's IFC summary as a
//! decision input, and every field a constraint reads joins `commit_pc`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use norn_checker::ifc::v2::admission::ActionFlows;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::DeclassifyGuard;
use norn_core::{AdmittedCore, CoreEnv, Date, Dec, SettingVersion, Settings, Value};
use norn_ir::quantity_ledger::{
    LedgerParameterValue, QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest,
};
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::v2::label::{IfcSummary, LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{RefusalReason, RuntimeValue, SettingRoot, SettingValue};
use serde::Deserialize;

use crate::cell_host::{CellHost, FactKey, JsonObject, LinkKey, LinkMutation, LinkWrite};
use crate::effect::{
    Command, CommandId, Effect, FreshnessPolicy, Generation, IdempotencyKey, Timer, TimerId,
};
use crate::predicate_read::{MAX_PREDICATE_MEMBERS, PredicateQuery, PredicateReadExpectation};
use crate::refusal::{Refusal, RefusalCategory};

use super::rules::{Rule, V2Policy, V2Setting, View, admit};
use super::values::{core, decode, runtime};
use super::{Bound, Refused, invalid, unwired};

const SYSTEM_PREFIX: &str = "__norn_";
const ACTOR_ID: &str = "__norn_actor_id";
const NOW: &str = "__norn_now";
const TODAY: &str = "__norn_today";
const MILLIS_PER_DAY: u64 = 86_400_000;
const NANOS_PER_MILLI: i128 = 1_000_000;
const MAX_LINK_TARGETS: usize = 64;
const MAX_LINK_KEY_BYTES: u64 = 4_096;
const MAX_PREDICATE_BYTES: u64 = 1 << 20;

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
    system_params: BTreeMap<String, CoreType>,
    #[serde(default)]
    link_writes: Vec<LinkWriteDecl>,
    #[serde(default)]
    transfers: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    commands: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    timers: Vec<serde::de::IgnoredAny>,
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
    links: Vec<Option<Rule>>,
    transfer: Option<(&'c QuantityDecl, Amounts)>,
    commands: Vec<Fields>,
    timers: Vec<Fields>,
}

/// What the clauses add to the commit.
#[derive(Default)]
pub(super) struct Staged {
    pub(super) links: Vec<LinkWrite>,
    pub(super) quantity: Option<(QuantityRequest, String)>,
    pub(super) effects: Vec<Effect<JsonObject, JsonObject>>,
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
        let unexecuted = [
            ("transfers", self.action.transfers.len()),
            ("commands", self.action.commands.len()),
            ("timers", self.action.timers.len()),
        ];
        if let Some((clause, _)) = unexecuted.iter().find(|(_, count)| *count > 0) {
            return Err(unwired(&format!("this host does not execute v2 {clause}")));
        }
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
                TODAY => Value::Date(today(call.turn.now.as_millis())?),
                other => return Err(unwired(&format!("unknown system parameter {other}"))),
            };
            inputs.insert(name.clone(), value);
        }
        Ok(())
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
        let mut transfers = self
            .quantity_effects
            .iter()
            .filter(|decl| decl.template.is_some());
        let transfer = match (transfers.next(), transfers.next()) {
            (None, _) => None,
            (Some(decl), None) => {
                let amounts = decl
                    .parameters
                    .iter()
                    .map(|(id, p)| admit(&p.amount, env).map(|rule| (id.clone(), p.scale, rule)))
                    .collect::<Result<_, _>>()?;
                Some((decl, amounts))
            }
            (Some(_), Some(_)) => return Err(unwired("an action posts at most one transfer")),
        };
        Ok(Admitted {
            clauses: self,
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

    /// Check `unique` and `noOverlap` against the live rows of each binding's
    /// type, returning the predicate reads the commit re-checks.
    pub(super) fn check_constraints<H: CellHost + ?Sized>(
        &self,
        host: &H,
        bound: &[Bound],
        pending: &BTreeMap<FactKey, JsonObject>,
    ) -> Result<Vec<PredicateReadExpectation>, Refused<H::Error>> {
        let mut reads: Vec<PredicateReadExpectation> = Vec::new();
        let after = |row: &Bound| pending.get(&row.key).or(row.state.values.as_ref()).cloned();
        for decl in &self.unique {
            let row = binding(bound, &decl.binding)?;
            let values = after(row).unwrap_or_default();
            let Some(filter) = filter(&values, &decl.fields) else {
                continue;
            };
            let others = live(host, row, filter, &mut reads)?;
            if let Some(other) = others.first() {
                let code = decl.refusal.as_deref().unwrap_or("v2.unique");
                return Err(conflict(code, &other.key, &values, &decl.fields));
            }
        }
        for decl in &self.no_overlap {
            let row = binding(bound, &decl.binding)?;
            let values = after(row).unwrap_or_default();
            let own =
                interval(&values, &decl.start, &decl.end).ok_or_else(|| invalid(&decl.start))?;
            if own
                .1
                .is_some_and(|end| order(own.0, end) != Some(Ordering::Less))
            {
                return Err(invalid(&decl.end));
            }
            let Some(filter) = filter(&values, &decl.partition) else {
                continue;
            };
            for other in live(host, row, filter, &mut reads)? {
                let theirs = interval(&other.values, &decl.start, &decl.end);
                if theirs.is_none_or(|theirs| overlaps(own, theirs)) {
                    let code = decl.refusal.as_deref().unwrap_or("v2.no_overlap");
                    return Err(conflict(code, &other.key, &values, &decl.partition));
                }
            }
        }
        Ok(reads)
    }

    /// The labels of every field a constraint or maker-checker reads.
    fn constraint_labels(
        &self,
        catalog: &LabelCatalog,
        policy: &V2Policy,
        types: &BTreeMap<&str, &norn_ir::ObjectTypeName>,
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
        unique
            .chain(overlap)
            .chain(makers)
            .filter_map(|(name, fields)| Some((*types.get(name.as_str())?, fields)))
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
                    .flat_map(|(_, a)| a.iter().map(|(.., r)| r)),
            )
            .chain(self.commands.iter().flat_map(|fields| field_rules(fields)))
            .chain(self.timers.iter().flat_map(|fields| field_rules(fields)))
    }

    /// Join every evaluated program, as a decision input, and every field a
    /// constraint reads into `summary`.
    pub(super) fn summarize_into<H: CellHost + ?Sized>(
        &self,
        summary: &mut IfcSummary,
        catalog: &LabelCatalog,
        view: &View<'_, H>,
    ) {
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
            let part = rule.facts.summarize(catalog, &flows).summary;
            commit.push(part.commit_pc);
            write_set.push(part.write_set_pc);
            summary.implicit_reads.extend(part.implicit_reads);
            summary.declassify.extend(part.declassify);
        }
        let constraints = self
            .clauses
            .constraint_labels(catalog, view.policy, &view.types);
        commit.extend(constraints.iter().cloned());
        write_set.extend(constraints);
        summary.commit_pc = LabelExpr::Join { parts: commit };
        summary.write_set_pc = LabelExpr::Join { parts: write_set };
    }

    /// Evaluate the clauses into link writes, one transfer, and effects.
    pub(super) fn stage<H: CellHost + ?Sized>(
        &self,
        call: &super::ActionCall<'_>,
        view: &View<'_, H>,
        bound: &[Bound],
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
            set_link(view, bound, decl, &target, &mut staged.links)?;
        }
        if let Some((decl, amounts)) = &self.transfer {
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
                    template_id: decl.template.clone().unwrap_or_default(),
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
            let id = decl
                .id
                .clone()
                .unwrap_or_else(|| format!("{}/v2/timer/{index}", turn.id));
            staged.effects.push(Effect::Schedule(Timer {
                id: TimerId(id),
                due,
                payload: payload(fields)?,
            }));
        }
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

/// Set `decl.link` of its source to `target`, removing its other targets.
fn set_link<H: CellHost + ?Sized>(
    view: &View<'_, H>,
    bound: &[Bound],
    decl: &LinkWriteDecl,
    target: &Target<'_>,
    links: &mut Vec<LinkWrite>,
) -> Result<(), Refused<H::Error>> {
    let host = view.host;
    let source = &binding(bound, &decl.from)?.key;
    let declared = view
        .policy
        .links
        .get(&(source.object_type.clone(), decl.link.clone()))
        .ok_or_else(|| unwired(&format!("undeclared link {}", decl.link)))?;
    let target = match target {
        Target::Id(id) => FactKey::new(declared.as_str(), id.clone()),
        Target::Bound(key) if key.object_type == *declared => (*key).clone(),
        Target::Bound(_) => {
            return Err(unwired(&format!("link {} targets another type", decl.link)));
        }
    };
    let produced = bound.iter().any(|row| row.key == target);
    if !produced
        && !host
            .load(&target)
            .map_err(super::super::host_failure)?
            .exists()
    {
        return Err(super::ActionRefusal::TargetNotFound);
    }
    let current = host
        .read_link_targets(source, &decl.link, MAX_LINK_TARGETS, MAX_LINK_KEY_BYTES)
        .map_err(super::super::host_failure)?
        .unwrap_or_default();
    if current.len() >= MAX_LINK_TARGETS {
        return Err(unwired(&format!("link {} has too many targets", decl.link)));
    }
    for old in current.iter().filter(|old| old.key.target != target) {
        let key = LinkKey::new(source.clone(), decl.link.clone(), old.key.target.clone());
        let expected = host
            .load_link(&key)
            .map_err(super::super::host_failure)?
            .version;
        links.push(LinkWrite {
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
    links.push(LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    });
    Ok(())
}

fn binding<'b, X>(bound: &'b [Bound], name: &str) -> Result<&'b Bound, Refused<X>> {
    bound
        .iter()
        .find(|row| row.name == name)
        .ok_or_else(|| unwired(&format!("undeclared binding {name}")))
}

/// Equality terms over `fields`; `None` when one is absent or null.
fn filter(values: &JsonObject, fields: &[String]) -> Option<JsonObject> {
    fields
        .iter()
        .map(|field| {
            let value = values.get(field).filter(|value| !value.is_null())?;
            Some((field.clone(), value.clone()))
        })
        .collect()
}

/// The live rows of `row`'s type matching `filter`, other than `row`,
/// recording the read for the commit to re-check.
fn live<H: CellHost + ?Sized>(
    host: &H,
    row: &Bound,
    filter: JsonObject,
    reads: &mut Vec<PredicateReadExpectation>,
) -> Result<Vec<crate::predicate_read::PredicateObject>, Refused<H::Error>> {
    let predicate = PredicateQuery {
        object_type: row.key.object_type.clone(),
        filter,
        window: None,
    };
    let objects = host
        .read_predicate(&predicate, MAX_PREDICATE_MEMBERS, MAX_PREDICATE_BYTES)
        .map_err(super::super::host_failure)?
        .filter(|objects| objects.len() <= MAX_PREDICATE_MEMBERS)
        .ok_or_else(|| unwired("the host cannot read the constrained rows"))?;
    if !reads.iter().any(|read| read.predicate == predicate) {
        reads.push(PredicateReadExpectation {
            predicate,
            members: objects
                .iter()
                .map(crate::predicate_read::PredicateObject::member)
                .collect(),
        });
    }
    Ok(objects
        .into_iter()
        .filter(|object| object.key.key != row.key.key)
        .collect())
}

type Interval<'v> = (&'v RuntimeValue, Option<&'v RuntimeValue>);

/// `[start, end)` of a row; an absent or null end is open.
fn interval<'v>(values: &'v JsonObject, start: &str, end: &str) -> Option<Interval<'v>> {
    let start = values.get(start).filter(|value| !value.is_null())?;
    Some((start, values.get(end).filter(|value| !value.is_null())))
}

/// Whether two half-open intervals share a point; incomparable edges overlap.
fn overlaps(a: Interval<'_>, b: Interval<'_>) -> bool {
    let ends_before = |end: Option<&RuntimeValue>, start: &RuntimeValue| {
        end.is_some_and(|end| matches!(order(end, start), Some(Ordering::Less | Ordering::Equal)))
    };
    !ends_before(a.1, b.0) && !ends_before(b.1, a.0)
}

/// The order of two interval edges: numbers by value, ISO dates as dates,
/// other text lexically; `None` across kinds.
fn order(a: &RuntimeValue, b: &RuntimeValue) -> Option<Ordering> {
    let number = |value: &RuntimeValue| match value {
        RuntimeValue::Number(number) => Dec::parse(&number.to_string()).map(Value::Dec),
        RuntimeValue::String(text) => Date::parse(text).map(Value::Date),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    };
    if let (Some(a), Some(b)) = (number(a), number(b)) {
        return a.compare(&b);
    }
    if let (RuntimeValue::String(a), RuntimeValue::String(b)) = (a, b) {
        return Some(a.cmp(b));
    }
    None
}

fn conflict<X>(code: &str, other: &FactKey, values: &JsonObject, fields: &[String]) -> Refused<X> {
    let category = RefusalCategory::Conflict;
    let mut refusal = Refusal::new(code, category, format!("{code} refused the action"));
    refusal.reason = Some(RefusalReason {
        law: code.to_owned(),
        subject: format!("{}/{}", other.object_type.as_str(), other.key),
        values: fields
            .iter()
            .filter_map(|field| Some((field.clone(), values.get(field)?.clone())))
            .collect(),
        pin: None,
    });
    super::ActionRefusal::V2Domain {
        category,
        refusal: Box::new(refusal),
    }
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

/// The UTC calendar date of `millis` since the epoch.
pub(super) fn today<X>(millis: u64) -> Result<Date, Refused<X>> {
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

/// The UTC date of an RFC 3339 instant or an ISO date.
fn utc_date(text: &str) -> Option<Date> {
    Date::parse(text.get(..10)?)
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
pub(super) fn settings(policy: &V2Policy, core: &AdmittedCore, today: Date) -> Option<Settings> {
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
    use super::{Clauses, Date, Dec, RuntimeValue, Value, interval, overlaps, today, unscaled};

    #[test]
    #[rustfmt::skip]
    fn intervals_amounts_dates_and_spoofs_fail_closed() {
        let row = |text: &str| { let RuntimeValue::Object(row) = RuntimeValue::from_json_text(text).unwrap() else { panic!() }; row };
        let spans = [(r#"{"s":"2026-01-01","e":"2026-02-01"}"#, r#"{"s":"2026-02-01"}"#, false), (r#"{"s":1,"e":5}"#, r#"{"s":4}"#, true),
            (r#"{"s":"2026-01-01","e":"2026-03-01"}"#, r#"{"s":"2026-02-01","e":"2026-02-02"}"#, true), (r#"{"s":1,"e":2}"#, r#"{"s":"x","e":"y"}"#, true)];
        for (a, b, want) in spans { let (a, b) = (row(a), row(b)); assert_eq!(overlaps(interval(&a, "s", "e").unwrap(), interval(&b, "s", "e").unwrap()), want, "{a:?} {b:?}"); }
        let dec = |m, s| Value::Dec(Dec::new(m, s).unwrap());
        for (value, scale, want) in [(Value::Int(5), 2, Some("500")), (dec(125, 2), 2, Some("125")), (dec(1255, 3), 2, None), (Value::Text("1".into()), 0, None)] { assert_eq!(unscaled(&value, scale).as_deref(), want); }
        for (millis, want) in [(0, "1970-01-01"), (31_536_000_000, "1971-01-01"), (1_796_083_200_000, "2026-12-01")] { assert_eq!(today::<()>(millis).ok(), Date::parse(want)); }
        for (input, spoofed) in [(r#"{"__norn_actor_id":"boss"}"#, true), (r#"{"qty":1}"#, false)] { assert_eq!(Clauses::refuse_spoofed::<()>(&row(input)).is_err(), spoofed); }
    }
}
