use std::collections::{BTreeMap, BTreeSet};

use norn_core::Dec;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, ReadPath, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::Value as Json;

use super::conservation_core::{BalanceVerdict, EffectLeg, VerifiedBalance, verify_action_balance};
use super::prove::Violation;
use crate::v2_ext::{EXT, array, at, decode, law_flow, payload_json};
use crate::{Diagnostic, DiagnosticCode, RemediationHint, Span};

pub const VALUED_EVENT_INTERFACE: &str = "core.ValuedEvent";
pub const VALUED_LEDGER_EFFECT_INTERFACE: &str = "core.ValuedLedgerEffect";
pub const EFFECTS_BALANCE_LAW_ID: &str = "core.ValuedEvent.effects_balance";
pub const UNBALANCED_CODE: &str = "law.conservation.unbalanced";
pub const KEY_ALIAS_CODE: &str = "law.conservation.key_alias";

const ACTION_KEYS: [&str; 22] = [
    "acceptReceipt",
    "access",
    "authority",
    "commands",
    "confidentialOutcome",
    "contract",
    "countBinding",
    "decisionBasis",
    "distinctFrom",
    "inputSchema",
    "linkWrites",
    "ownedRows",
    "preconditions",
    "refusals",
    "review",
    "scope",
    "slice",
    "systemParams",
    "timers",
    "timezone",
    "transfers",
    "writes",
];

const EXTENSION_KEYS: [&str; 8] = [
    "action",
    "commands",
    "makerChecker",
    "noOverlap",
    "quantityEffects",
    "refusals",
    "timers",
    "unique",
];

const PARENT_ROWS_EFFECT: &str = "mutate_parent_with_rows";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceCertificate {
    law_artifact_id: String,
    law_id: String,
    assembly_digest: String,
    covered_actions: Vec<String>,
    total_legs: usize,
    witnesses: Vec<VerifiedBalance>,
}

impl BalanceCertificate {
    #[must_use]
    pub fn law_artifact_id(&self) -> &str {
        &self.law_artifact_id
    }

    #[must_use]
    pub fn law_id(&self) -> &str {
        &self.law_id
    }

    #[must_use]
    pub fn assembly_digest(&self) -> &str {
        &self.assembly_digest
    }

    #[must_use]
    pub fn covered_actions(&self) -> &[String] {
        &self.covered_actions
    }

    #[must_use]
    pub const fn total_legs(&self) -> usize {
        self.total_legs
    }

    #[must_use]
    pub fn total_vars(&self) -> usize {
        self.witnesses
            .iter()
            .fold(0_usize, |acc, w| acc.saturating_add(w.var_count()))
    }

    #[must_use]
    pub fn witness_count(&self) -> usize {
        self.witnesses.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConservationFinding {
    pub(crate) artifact_id: String,
    pub(crate) action_id: String,
    pub(crate) code: &'static str,
    pub(crate) detail: String,
    pub(crate) pointer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConservationOutcome {
    Certified(BalanceCertificate),
    Violated(Violation),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Atom {
    Param(String),
    Read(ReadPath),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Affine {
    terms: BTreeMap<Atom, i128>,
    constant: i128,
    scale: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum CurrencyKey {
    Literal(String),
    Param(String),
    Read(ReadPath),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PartitionKey {
    event_binding: String,
    currency: CurrencyKey,
}

struct ExtractedLeg {
    partition: PartitionKey,
    binding_name: String,
    is_produced: bool,
    alias_group: String,
    affine: Affine,
}

enum ActionEval {
    NotWriter,
    Balanced(VerifiedBalance),
    Unbalanced {
        partition: PartitionKey,
    },
    Aliased {
        left_binding: String,
        right_binding: String,
    },
    Unknown,
}

struct Assembly<'a> {
    items: Vec<(&'a ArtifactEnvelope, Json)>,
    effect_types: BTreeSet<String>,
    event_types: BTreeSet<String>,
    event_links: BTreeMap<String, String>,
    balance_laws: Vec<(String, String)>,
}

fn rescale(value: i128, from: u8, to: u8) -> Option<i128> {
    let shift = u32::from(to.checked_sub(from)?);
    let factor = 10_i128.checked_pow(shift)?;
    value.checked_mul(factor)
}

impl Affine {
    fn atom(atom: Atom) -> Self {
        Self {
            terms: BTreeMap::from([(atom, 1)]),
            constant: 0,
            scale: 0,
        }
    }

    fn constant(dec: Dec) -> Self {
        Self {
            terms: BTreeMap::new(),
            constant: dec.mantissa(),
            scale: dec.scale(),
        }
    }

    fn into_scale(mut self, target: u8) -> Option<Self> {
        if self.scale == target {
            return Some(self);
        }
        self.constant = rescale(self.constant, self.scale, target)?;
        for coeff in self.terms.values_mut() {
            *coeff = rescale(*coeff, self.scale, target)?;
        }
        self.scale = target;
        Some(self)
    }

    fn add_scaled(self, other: &Self, sign: i128) -> Option<Self> {
        let target = self.scale.max(other.scale);
        let mut lhs = self.into_scale(target)?;
        let rhs = other.clone().into_scale(target)?;
        lhs.constant = lhs.constant.checked_add(rhs.constant.checked_mul(sign)?)?;
        for (atom, coeff) in rhs.terms {
            let slot = lhs.terms.entry(atom).or_insert(0);
            *slot = slot.checked_add(coeff.checked_mul(sign)?)?;
        }
        lhs.terms.retain(|_, coeff| *coeff != 0);
        Some(lhs)
    }

    fn mul_const(mut self, factor: i128, factor_scale: u8) -> Option<Self> {
        let new_scale = self.scale.checked_add(factor_scale)?;
        if new_scale > 18 {
            return None;
        }
        self.constant = self.constant.checked_mul(factor)?;
        for coeff in self.terms.values_mut() {
            *coeff = coeff.checked_mul(factor)?;
        }
        self.terms.retain(|_, coeff| *coeff != 0);
        self.scale = new_scale;
        Some(self)
    }
}

fn op_of(block: &Block, id: ValueId) -> Option<&Op> {
    block
        .lets
        .iter()
        .find(|binding| binding.id == id)
        .map(|binding| &binding.op)
}

fn extract_affine(core: &CoreProgram, id: ValueId) -> Option<Affine> {
    match op_of(&core.body, id)? {
        Op::Const {
            value: Literal::Int(value),
        } => Dec::new(i128::from(*value), 0).map(Affine::constant),
        Op::Const {
            value: Literal::Decimal(value),
        } => Dec::parse(value.as_str()).map(Affine::constant),
        Op::Param { param } => Some(Affine::atom(Atom::Param(
            core.params.get(*param)?.name.clone(),
        ))),
        Op::Read { path } => Some(Affine::atom(Atom::Read(path.clone()))),
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => extract_affine(core, *value),
        Op::Un {
            fun: UnOp::Neg,
            arg,
        } => Affine::default().add_scaled(&extract_affine(core, *arg)?, -1),
        Op::Bin {
            fun: fun @ (BinOp::Add | BinOp::Sub),
            lhs,
            rhs,
        } => {
            let sign = if *fun == BinOp::Add { 1 } else { -1 };
            extract_affine(core, *lhs)?.add_scaled(&extract_affine(core, *rhs)?, sign)
        }
        Op::Bin {
            fun: BinOp::Mul,
            lhs,
            rhs,
        } => {
            let left = extract_affine(core, *lhs)?;
            let right = extract_affine(core, *rhs)?;
            if left.terms.is_empty() {
                right.mul_const(left.constant, left.scale)
            } else if right.terms.is_empty() {
                left.mul_const(right.constant, right.scale)
            } else {
                None
            }
        }
        Op::Const { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::ListQuery { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => None,
    }
}

fn extract_currency_key(
    core: &CoreProgram,
    id: ValueId,
    event_link: &str,
    event_binding: &str,
    effect_binding: &str,
) -> Option<CurrencyKey> {
    match op_of(&core.body, id)? {
        Op::Const {
            value: Literal::Text(s) | Literal::Enum(s),
        } => Some(CurrencyKey::Literal(s.clone())),
        Op::Param { param } => Some(CurrencyKey::Param(core.params.get(*param)?.name.clone())),
        Op::Read { path } => {
            if path.alias == effect_binding
                && path.hops.first().map(norn_ir::LinkId::as_str) == Some(event_link)
            {
                let rest = path.hops.get(1..).unwrap_or(&[]).to_vec();
                Some(CurrencyKey::Read(ReadPath {
                    alias: event_binding.to_owned(),
                    hops: rest,
                    property: path.property.clone(),
                }))
            } else {
                Some(CurrencyKey::Read(path.clone()))
            }
        }
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            extract_currency_key(core, *value, event_link, event_binding, effect_binding)
        }
        Op::Const { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::ListQuery { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => None,
    }
}

const fn is_passive(kind: &ArtifactKind) -> bool {
    matches!(
        kind,
        ArtifactKind::Relation
            | ArtifactKind::Policy
            | ArtifactKind::Law
            | ArtifactKind::Setting
            | ArtifactKind::Widget
            | ArtifactKind::Labels
            | ArtifactKind::Membership
            | ArtifactKind::DefinedConcept
    )
}

fn mentions_any(value: &Json, names: &BTreeSet<String>) -> bool {
    match value {
        Json::String(text) => names.contains(text),
        Json::Array(items) => items.iter().any(|item| mentions_any(item, names)),
        Json::Object(fields) => fields
            .iter()
            .any(|(key, item)| names.contains(key) || mentions_any(item, names)),
        Json::Null | Json::Bool(_) | Json::Number(_) => false,
    }
}

fn reaches(parents: &BTreeMap<String, Vec<String>>, start: &str, target: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(node) = stack.pop() {
        if node == target {
            return true;
        }
        if !seen.insert(node) {
            continue;
        }
        if let Some(next) = parents.get(node) {
            for parent in next {
                stack.push(parent.as_str());
            }
        }
    }
    false
}

type LinkList = Vec<(String, String, Option<String>)>;

fn collect_entity_metadata(
    payload: &Json,
    all_parents: &mut BTreeMap<String, Vec<String>>,
    object_names: &mut BTreeSet<String>,
    links_by_type: &mut BTreeMap<String, LinkList>,
) {
    let iface = at(payload, "/interface");
    if let Some(name) = at(iface, "/name").as_str() {
        let ext: Vec<String> = array(at(iface, "/extends"))
            .iter()
            .filter_map(Json::as_str)
            .map(str::to_owned)
            .collect();
        all_parents.entry(name.to_owned()).or_default().extend(ext);
    }
    if let Some((name, _)) = law_flow::entity_object_shape(payload) {
        object_names.insert(name);
    }
    let obj = at(payload, "/objectType");
    let Some(name) = at(obj, "/name").as_str() else {
        return;
    };
    let entry = all_parents.entry(name.to_owned()).or_default();
    if let Some(ext) = at(obj, "/extends").as_str() {
        entry.push(ext.to_owned());
    }
    for imp in array(at(obj, "/implements"))
        .iter()
        .chain(array(at(
            payload,
            "/extensions/norn.v2~11.0.0/object/implements",
        )))
        .filter_map(Json::as_str)
    {
        entry.push(imp.to_owned());
    }
    let type_links = links_by_type.entry(name.to_owned()).or_default();
    for link in array(at(obj, "/links")) {
        if let (Some(id), Some(target)) = (at(link, "/id").as_str(), at(link, "/target").as_str()) {
            let inv = at(link, "/inverse").as_str().map(str::to_owned);
            type_links.push((id.to_owned(), target.to_owned(), inv));
        }
    }
}

fn build_assembly<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
) -> Assembly<'a> {
    let mut local_ids = BTreeSet::new();
    let mut items = Vec::with_capacity(artifacts.len().saturating_add(base.len()));
    for artifact in artifacts {
        local_ids.insert(artifact.artifact_id.as_str());
        items.push((artifact, payload_json(artifact)));
    }
    for artifact in base {
        if !local_ids.contains(artifact.artifact_id.as_str()) {
            items.push((artifact, payload_json(artifact)));
        }
    }

    let mut all_parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut object_names = BTreeSet::new();
    let mut links_by_type: BTreeMap<String, LinkList> = BTreeMap::new();
    let mut balance_laws = Vec::new();

    for (artifact, payload) in &items {
        if artifact.kind() == ArtifactKind::Law
            && at(payload, "/id").as_str() == Some(EFFECTS_BALANCE_LAW_ID)
        {
            balance_laws.push((
                artifact.artifact_id.clone(),
                EFFECTS_BALANCE_LAW_ID.to_owned(),
            ));
        }
        if artifact.kind() == ArtifactKind::Entity {
            collect_entity_metadata(
                payload,
                &mut all_parents,
                &mut object_names,
                &mut links_by_type,
            );
        }
    }

    let mut event_types = BTreeSet::new();
    let mut effect_types = BTreeSet::new();
    for name in &object_names {
        if reaches(&all_parents, name, VALUED_EVENT_INTERFACE) {
            event_types.insert(name.clone());
        }
        if reaches(&all_parents, name, VALUED_LEDGER_EFFECT_INTERFACE) {
            effect_types.insert(name.clone());
        }
    }

    let mut event_links = BTreeMap::new();
    for eff in &effect_types {
        if let Some(links) = links_by_type.get(eff) {
            let mut found = links.iter().filter(|(id, target, inv)| {
                (inv.as_deref() == Some("effects") || id == "event")
                    && (event_types.contains(target) || target == VALUED_EVENT_INTERFACE)
            });
            if let (Some((id, _, _)), None) = (found.next(), found.next()) {
                event_links.insert(eff.clone(), id.clone());
            }
        }
    }

    Assembly {
        items,
        effect_types,
        event_types,
        event_links,
        balance_laws,
    }
}

fn check_action_surface(payload: &Json, action: &Json) -> bool {
    if !at(payload, "/synchronousRule").is_null() || !at(payload, "/effectProgram").is_null() {
        return false;
    }
    let ext = at(payload, EXT);
    if !ext
        .as_object()
        .is_some_and(|map| map.keys().all(|k| EXTENSION_KEYS.contains(&k.as_str())))
    {
        return false;
    }
    if !action
        .as_object()
        .is_some_and(|map| map.keys().all(|k| ACTION_KEYS.contains(&k.as_str())))
    {
        return false;
    }
    if !array(at(action, "/ownedRows")).is_empty()
        || !array(at(action, "/transfers")).is_empty()
        || !array(at(action, "/commands")).is_empty()
        || !at(action, "/acceptReceipt").is_null()
    {
        return false;
    }
    true
}

fn resolve_event_target(
    action: &Json,
    binding_name: &str,
    binding_type: &str,
    is_produced: bool,
    event_link: &str,
    bindings: &BTreeMap<&str, (&str, BindingMode)>,
    event_types: &BTreeSet<String>,
) -> Option<String> {
    let explicit: Vec<&str> = array(at(action, "/linkWrites"))
        .iter()
        .filter(|lw| {
            at(lw, "/alias").as_str() == Some(binding_name)
                && at(lw, "/link").as_str() == Some(event_link)
        })
        .filter_map(|lw| {
            at(lw, "/targetBinding")
                .as_str()
                .filter(|_| at(lw, "/rule").is_null())
        })
        .collect();
    if explicit.len() > 1 {
        return None;
    }
    if let Some(&target) = explicit.first() {
        let (target_ty, _) = bindings.get(target)?;
        return event_types.contains(*target_ty).then(|| target.to_owned());
    }
    if !is_produced {
        return Some(format!("{binding_name}.{event_link}"));
    }
    let _ = binding_type;
    let mut matching_events = bindings
        .iter()
        .filter(|(_, (ty, _))| event_types.contains(*ty))
        .map(|(name, _)| *name);
    match (matching_events.next(), matching_events.next()) {
        (Some(only), None) => Some(only.to_owned()),
        _ => None,
    }
}

struct ActionTables<'a> {
    bindings: BTreeMap<&'a str, (&'a str, BindingMode)>,
    writes: BTreeMap<(&'a str, &'a str), RulePayloadV3>,
    distinct_pairs: BTreeSet<(String, String)>,
}

enum PinnedLeg {
    Skip,
    Leg(Box<ExtractedLeg>),
    Unsupported,
}

fn extract_pinned_leg(
    assembly: &Assembly<'_>,
    action: &Json,
    name: &str,
    object_type: &str,
    event_link: &str,
    tables: &ActionTables<'_>,
) -> PinnedLeg {
    let relinks_event = array(at(action, "/linkWrites")).iter().any(|lw| {
        at(lw, "/alias").as_str() == Some(name) && at(lw, "/link").as_str() == Some(event_link)
    });
    if relinks_event || tables.writes.contains_key(&(name, "currency")) {
        return PinnedLeg::Unsupported;
    }
    let Some(amount_rule) = tables.writes.get(&(name, "amount")) else {
        return PinnedLeg::Skip;
    };
    let Some(event_binding) = resolve_event_target(
        action,
        name,
        object_type,
        false,
        event_link,
        &tables.bindings,
        &assembly.event_types,
    ) else {
        return PinnedLeg::Unsupported;
    };
    let Some(after) = extract_affine(&amount_rule.program, amount_rule.program.body.result) else {
        return PinnedLeg::Unsupported;
    };
    let before = Affine::atom(Atom::Read(ReadPath {
        alias: name.to_owned(),
        hops: Vec::new(),
        property: norn_ir::PropertyId("amount".to_owned()),
    }));
    let Some(delta) = after.add_scaled(&before, -1) else {
        return PinnedLeg::Unsupported;
    };
    let currency = CurrencyKey::Read(ReadPath {
        alias: name.to_owned(),
        hops: Vec::new(),
        property: norn_ir::PropertyId("currency".to_owned()),
    });
    let all_other_pinned_distinct =
        tables
            .bindings
            .iter()
            .all(|(other_name, (other_ty, other_mode))| {
                *other_name == name
                    || *other_mode == BindingMode::Produce
                    || *other_ty != object_type
                    || tables
                        .distinct_pairs
                        .contains(&(name.to_owned(), (*other_name).to_owned()))
            });
    let alias_group = if all_other_pinned_distinct {
        format!("{object_type}::{name}")
    } else {
        object_type.to_owned()
    };
    PinnedLeg::Leg(Box::new(ExtractedLeg {
        partition: PartitionKey {
            event_binding,
            currency,
        },
        binding_name: name.to_owned(),
        is_produced: false,
        alias_group,
        affine: delta,
    }))
}

fn extract_action_legs(
    assembly: &Assembly<'_>,
    payload: &Json,
    action: &Json,
) -> Option<Vec<ExtractedLeg>> {
    if !check_action_surface(payload, action) {
        return None;
    }
    let contract: ActionContractV2 =
        serde_json::from_value(at(action, "/contract").clone()).ok()?;
    let mut bindings: BTreeMap<&str, (&str, BindingMode)> = BTreeMap::new();
    for b in &contract.bindings {
        if bindings
            .insert(b.name.as_str(), (b.object_type.as_str(), b.mode))
            .is_some()
        {
            return None;
        }
    }

    let mut writes: BTreeMap<(&str, &str), RulePayloadV3> = BTreeMap::new();
    for write in array(at(action, "/writes")) {
        let binding = at(write, "/binding").as_str()?;
        let property = at(write, "/property").as_str()?;
        let rule = decode(at(write, "/rule")).ok()?;
        if writes.insert((binding, property), rule).is_some() {
            return None;
        }
    }

    let mut distinct_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for pair in array(at(action, "/distinctFrom")) {
        if let (Some(a), Some(b)) = (
            at(pair, "/left")
                .as_str()
                .or_else(|| pair.get(0).and_then(Json::as_str)),
            at(pair, "/right")
                .as_str()
                .or_else(|| pair.get(1).and_then(Json::as_str)),
        ) {
            distinct_pairs.insert((a.to_owned(), b.to_owned()));
            distinct_pairs.insert((b.to_owned(), a.to_owned()));
        }
    }
    let tables = ActionTables {
        bindings,
        writes,
        distinct_pairs,
    };

    let mut legs = Vec::new();
    for (name, (object_type, mode)) in &tables.bindings {
        if !assembly.effect_types.contains(*object_type) {
            continue;
        }
        let event_link = assembly.event_links.get(*object_type)?;
        if *mode != BindingMode::Produce {
            match extract_pinned_leg(assembly, action, name, object_type, event_link, &tables) {
                PinnedLeg::Skip => continue,
                PinnedLeg::Leg(leg) => {
                    legs.push(*leg);
                    continue;
                }
                PinnedLeg::Unsupported => return None,
            }
        }
        let amount_rule = tables.writes.get(&(*name, "amount"))?;
        let currency_rule = tables.writes.get(&(*name, "currency"))?;
        let event_binding = resolve_event_target(
            action,
            name,
            object_type,
            true,
            event_link,
            &tables.bindings,
            &assembly.event_types,
        )?;
        let affine = extract_affine(&amount_rule.program, amount_rule.program.body.result)?;
        let currency = extract_currency_key(
            &currency_rule.program,
            currency_rule.program.body.result,
            event_link,
            &event_binding,
            name,
        )?;
        legs.push(ExtractedLeg {
            partition: PartitionKey {
                event_binding,
                currency,
            },
            binding_name: (*name).to_owned(),
            is_produced: true,
            alias_group: (*object_type).to_owned(),
            affine,
        });
    }

    Some(legs)
}

fn lower_to_core_legs(
    extracted: &[ExtractedLeg],
) -> Option<(Vec<EffectLeg>, usize, Vec<PartitionKey>)> {
    let mut partition_ids: BTreeMap<PartitionKey, u64> = BTreeMap::new();
    let mut partition_names: Vec<PartitionKey> = Vec::new();
    let mut partition_scales: BTreeMap<u64, u8> = BTreeMap::new();
    let mut atom_ids: BTreeMap<Atom, usize> = BTreeMap::new();
    let mut group_ids: BTreeMap<String, u64> = BTreeMap::new();

    for leg in extracted {
        let next_partition = u64::try_from(partition_names.len()).unwrap_or(u64::MAX);
        let pid = *partition_ids
            .entry(leg.partition.clone())
            .or_insert_with(|| {
                partition_names.push(leg.partition.clone());
                next_partition
            });
        let slot = partition_scales.entry(pid).or_insert(0);
        *slot = (*slot).max(leg.affine.scale);
        for atom in leg.affine.terms.keys() {
            let next_atom = atom_ids.len();
            atom_ids.entry(atom.clone()).or_insert(next_atom);
        }
        let next_group = u64::try_from(group_ids.len()).unwrap_or(u64::MAX);
        group_ids
            .entry(leg.alias_group.clone())
            .or_insert(next_group);
    }

    let n_vars = atom_ids.len();
    let mut core_legs = Vec::with_capacity(extracted.len());
    for (idx, leg) in extracted.iter().enumerate() {
        let &pid = partition_ids.get(&leg.partition)?;
        let &target_scale = partition_scales.get(&pid)?;
        let scaled = leg.affine.clone().into_scale(target_scale)?;
        let mut coeffs = vec![0_i128; n_vars];
        for (atom, coeff) in scaled.terms {
            if let Some(&col) = atom_ids.get(&atom)
                && let Some(cell) = coeffs.get_mut(col)
            {
                *cell = coeff;
            }
        }
        let binding_id = u64::try_from(idx).unwrap_or(u64::MAX);
        let alias_group = group_ids.get(&leg.alias_group).copied().unwrap_or(0);
        core_legs.push(EffectLeg {
            partition: pid,
            binding_id,
            is_produced: leg.is_produced,
            alias_group,
            constant: scaled.constant,
            coeffs,
        });
    }
    Some((core_legs, n_vars, partition_names))
}

fn evaluate_action(assembly: &Assembly<'_>, payload: &Json) -> ActionEval {
    let mentions_effect = mentions_any(payload, &assembly.effect_types);
    let action = at(at(payload, EXT), "/action");
    if !action.is_object() {
        return if mentions_effect
            || mentions_any(payload, &BTreeSet::from([PARENT_ROWS_EFFECT.to_owned()]))
        {
            ActionEval::Unknown
        } else {
            ActionEval::NotWriter
        };
    }

    let touches_effect = array(at(action, "/contract/bindings")).iter().any(|b| {
        at(b, "/objectType")
            .as_str()
            .is_some_and(|ty| assembly.effect_types.contains(ty))
    }) || array(at(action, "/writes")).iter().any(|w| {
        at(w, "/objectType")
            .as_str()
            .is_some_and(|ty| assembly.effect_types.contains(ty))
    });
    if !touches_effect {
        return if mentions_effect {
            ActionEval::Unknown
        } else {
            ActionEval::NotWriter
        };
    }

    let Some(extracted) = extract_action_legs(assembly, payload, action) else {
        return ActionEval::Unknown;
    };
    if extracted.is_empty() {
        return ActionEval::NotWriter;
    }
    let Some((core_legs, n_vars, partition_names)) = lower_to_core_legs(&extracted) else {
        return ActionEval::Unknown;
    };

    match verify_action_balance(&core_legs, n_vars) {
        BalanceVerdict::Balanced(verified) => ActionEval::Balanced(verified),
        BalanceVerdict::Unbalanced { partition } => {
            let idx = usize::try_from(partition).unwrap_or(usize::MAX);
            partition_names
                .get(idx)
                .cloned()
                .map_or(ActionEval::Unknown, |p| ActionEval::Unbalanced {
                    partition: p,
                })
        }
        BalanceVerdict::Aliased {
            left_index,
            right_index,
        } => {
            let left = extracted
                .get(left_index)
                .map_or_else(String::new, |l| l.binding_name.clone());
            let right = extracted
                .get(right_index)
                .map_or_else(String::new, |l| l.binding_name.clone());
            ActionEval::Aliased {
                left_binding: left,
                right_binding: right,
            }
        }
        BalanceVerdict::Empty | BalanceVerdict::Malformed | BalanceVerdict::Overflow => {
            ActionEval::Unknown
        }
    }
}

fn format_currency(currency: &CurrencyKey) -> String {
    match currency {
        CurrencyKey::Literal(s) => format!("{s:?}"),
        CurrencyKey::Param(p) => format!("input.{p}"),
        CurrencyKey::Read(path) => {
            if path.hops.is_empty() {
                format!("{}.{}", path.alias, path.property.as_str())
            } else {
                let hops: Vec<&str> = path.hops.iter().map(norn_ir::LinkId::as_str).collect();
                format!(
                    "{}.{}.{}",
                    path.alias,
                    hops.join("."),
                    path.property.as_str()
                )
            }
        }
    }
}

pub(crate) fn inspect_assembly(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    law_artifact_id: &str,
    law_id: &str,
    assembly_digest: &str,
) -> (ConservationOutcome, Vec<ConservationFinding>) {
    let assembly = build_assembly(artifacts, base);
    if assembly.effect_types.is_empty() || assembly.balance_laws.is_empty() {
        return (ConservationOutcome::Unknown, Vec::new());
    }

    let mut covered_actions = Vec::new();
    let mut witnesses = Vec::new();
    let mut total_legs: usize = 0;
    let mut findings = Vec::new();
    let mut first_violation: Option<Violation> = None;
    let mut saw_unknown = false;

    for (artifact, payload) in &assembly.items {
        let kind = artifact.kind();
        if kind == ArtifactKind::Action {
            let action_id = at(payload, "/actionId")
                .as_str()
                .unwrap_or(&artifact.artifact_id)
                .to_owned();
            match evaluate_action(&assembly, payload) {
                ActionEval::NotWriter => {}
                ActionEval::Balanced(verified) => {
                    total_legs = total_legs.saturating_add(verified.leg_count());
                    covered_actions.push(action_id);
                    witnesses.push(verified);
                }
                ActionEval::Unbalanced { partition } => {
                    let currency = format_currency(&partition.currency);
                    let detail = format!(
                        "{action_id}: signed effects for event `{}` in currency {currency} do not balance to zero",
                        partition.event_binding
                    );
                    if first_violation.is_none() {
                        first_violation = Some(Violation {
                            action: action_id.clone(),
                            assignment: BTreeMap::from([
                                ("event".to_owned(), partition.event_binding),
                                ("currency".to_owned(), currency),
                            ]),
                        });
                    }
                    findings.push(ConservationFinding {
                        artifact_id: artifact.artifact_id.clone(),
                        action_id,
                        code: UNBALANCED_CODE,
                        detail,
                        pointer: "/payload/extensions/norn.v2~11.0.0/action/writes".to_owned(),
                    });
                }
                ActionEval::Aliased {
                    left_binding,
                    right_binding,
                } => {
                    let detail = format!(
                        "{action_id}: effect bindings `{left_binding}` and `{right_binding}` may alias the same row"
                    );
                    if first_violation.is_none() {
                        first_violation = Some(Violation {
                            action: action_id.clone(),
                            assignment: BTreeMap::from([
                                ("left".to_owned(), left_binding),
                                ("right".to_owned(), right_binding),
                            ]),
                        });
                    }
                    findings.push(ConservationFinding {
                        artifact_id: artifact.artifact_id.clone(),
                        action_id,
                        code: KEY_ALIAS_CODE,
                        detail,
                        pointer: "/payload/extensions/norn.v2~11.0.0/action/contract/bindings"
                            .to_owned(),
                    });
                }
                ActionEval::Unknown => {
                    saw_unknown = true;
                }
            }
        } else if kind != ArtifactKind::Entity
            && !is_passive(&kind)
            && mentions_any(payload, &assembly.effect_types)
        {
            saw_unknown = true;
        }
    }

    if let Some(violation) = first_violation {
        return (ConservationOutcome::Violated(violation), findings);
    }
    if saw_unknown || covered_actions.is_empty() || witnesses.is_empty() {
        return (ConservationOutcome::Unknown, findings);
    }

    covered_actions.sort();
    let cert = BalanceCertificate {
        law_artifact_id: law_artifact_id.to_owned(),
        law_id: law_id.to_owned(),
        assembly_digest: assembly_digest.to_owned(),
        covered_actions,
        total_legs,
        witnesses,
    };
    (ConservationOutcome::Certified(cert), findings)
}

#[must_use]
pub(crate) fn check_artifact_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let assembly = build_assembly(artifacts, base);
    if assembly.effect_types.is_empty() || assembly.balance_laws.is_empty() {
        return Vec::new();
    }
    let Some((law_artifact_id, law_id)) = assembly.balance_laws.first() else {
        return Vec::new();
    };
    let (_, findings) = inspect_assembly(artifacts, base, law_artifact_id, law_id, "");
    findings
        .into_iter()
        .map(|finding| Diagnostic {
            code: DiagnosticCode::new(finding.code),
            severity: norn_ir::DiagnosticSeverity::Error,
            message: finding.detail,
            artifact_id: Some(finding.artifact_id),
            span: Some(Span {
                pointer: finding.pointer,
                source: None,
                source_path: None,
                expression: None,
            }),
            remediation: RemediationHint::default(),
            witness: None,
        })
        .collect()
}

pub(crate) fn certify_for_report(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    assembly_digest_of: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String, ConservationOutcome)> {
    let assembly = build_assembly(artifacts, base);
    if assembly.effect_types.is_empty() || assembly.balance_laws.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(assembly.balance_laws.len());
    for (law_artifact_id, law_id) in &assembly.balance_laws {
        let Some(digest) = assembly_digest_of(law_artifact_id) else {
            continue;
        };
        let (outcome, _) = inspect_assembly(artifacts, base, law_artifact_id, law_id, &digest);
        out.push((law_artifact_id.clone(), law_id.clone(), outcome));
    }
    out
}
