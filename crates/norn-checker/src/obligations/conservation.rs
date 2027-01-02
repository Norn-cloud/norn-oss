use std::collections::{BTreeMap, BTreeSet};

use norn_core::Dec;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, Literal, Op, ReadPath, RulePayloadV3, TallyMeasure, UnOp,
};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::row::RowComparison;
use norn_ir::v2::ty::CoreType;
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
enum EventPartition {
    Bound(String),
    PinnedLink { binding: String, link: String },
}

impl EventPartition {
    fn display_name(&self) -> String {
        match self {
            Self::Bound(name) => name.clone(),
            Self::PinnedLink { binding, link } => format!("{binding}.{link}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PartitionKey {
    event: EventPartition,
    currency: CurrencyKey,
}

struct ExtractedLeg {
    partition: PartitionKey,
    binding_name: String,
    is_produced: bool,
    alias_group: String,
    affine: Affine,
    atom_bounds: BTreeMap<Atom, (Dec, Dec)>,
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
    object_extends: BTreeMap<String, String>,
    links_by_type: BTreeMap<String, LinkList>,
    effect_types: BTreeSet<String>,
    effect_ancestors: BTreeSet<String>,
    other_effects_linkers: BTreeSet<String>,
    event_types: BTreeSet<String>,
    event_ancestors: BTreeSet<String>,
    event_links: BTreeMap<String, (String, String)>,
    balance_laws: Vec<(String, String)>,
    ambiguous_schema: bool,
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

fn let_of(block: &Block, id: ValueId) -> Option<&norn_ir::v2::core::Let> {
    block.lets.iter().find(|binding| binding.id == id)
}

fn op_of(block: &Block, id: ValueId) -> Option<&Op> {
    let_of(block, id).map(|binding| &binding.op)
}

fn core_type_bounds(ty: &CoreType) -> Option<(Dec, Dec)> {
    match ty {
        CoreType::Int(range) => Some((
            Dec::new(i128::from(range.lo), 0)?,
            Dec::new(i128::from(range.hi), 0)?,
        )),
        CoreType::Decimal(dec) => {
            Some((Dec::parse(dec.lo.as_str())?, Dec::parse(dec.hi.as_str())?))
        }
        CoreType::Bool
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Date
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn record_bound(bounds: &mut BTreeMap<Atom, (Dec, Dec)>, atom: Atom, ty: &CoreType) {
    let Some((lo, hi)) = core_type_bounds(ty) else {
        return;
    };
    bounds
        .entry(atom)
        .and_modify(|(cur_lo, cur_hi)| {
            let scale = cur_lo
                .scale()
                .max(cur_hi.scale())
                .max(lo.scale())
                .max(hi.scale());
            if let (Some(cl), Some(ch), Some(nl), Some(nh)) = (
                rescale(cur_lo.mantissa(), cur_lo.scale(), scale),
                rescale(cur_hi.mantissa(), cur_hi.scale(), scale),
                rescale(lo.mantissa(), lo.scale(), scale),
                rescale(hi.mantissa(), hi.scale(), scale),
            ) && let (Some(ml), Some(mh)) =
                (Dec::new(cl.max(nl), scale), Dec::new(ch.min(nh), scale))
            {
                *cur_lo = ml;
                *cur_hi = mh;
            }
        })
        .or_insert((lo, hi));
}

fn extract_affine_with_bounds(
    core: &CoreProgram,
    id: ValueId,
    bounds: &mut BTreeMap<Atom, (Dec, Dec)>,
) -> Option<Affine> {
    let mut memo: BTreeMap<ValueId, Option<Affine>> = BTreeMap::new();
    let mut visiting: BTreeSet<ValueId> = BTreeSet::new();
    extract_affine_inner(core, id, &mut memo, &mut visiting, bounds)
}

fn extract_affine_inner(
    core: &CoreProgram,
    id: ValueId,
    memo: &mut BTreeMap<ValueId, Option<Affine>>,
    visiting: &mut BTreeSet<ValueId>,
    bounds: &mut BTreeMap<Atom, (Dec, Dec)>,
) -> Option<Affine> {
    if let Some(cached) = memo.get(&id) {
        return cached.clone();
    }
    if !visiting.insert(id) {
        return None;
    }
    let binding = let_of(&core.body, id);
    let computed = binding.and_then(|binding| match &binding.op {
        Op::Const {
            value: Literal::Int(value),
        } => Dec::new(i128::from(*value), 0).map(Affine::constant),
        Op::Const {
            value: Literal::Decimal(value),
        } => Dec::parse(value.as_str()).map(Affine::constant),
        Op::Param { param } => {
            let decl = core.params.get(*param)?;
            let atom = Atom::Param(decl.name.clone());
            record_bound(bounds, atom.clone(), &decl.ty);
            Some(Affine::atom(atom))
        }
        Op::Read { path } => {
            let atom = Atom::Read(path.clone());
            record_bound(bounds, atom.clone(), &binding.ty);
            Some(Affine::atom(atom))
        }
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            extract_affine_inner(core, *value, memo, visiting, bounds)
        }
        Op::Un {
            fun: UnOp::Neg,
            arg,
        } => Affine::default().add_scaled(
            &extract_affine_inner(core, *arg, memo, visiting, bounds)?,
            -1,
        ),
        Op::Bin {
            fun: fun @ (BinOp::Add | BinOp::Sub),
            lhs,
            rhs,
        } => {
            let sign = if *fun == BinOp::Add { 1 } else { -1 };
            let left = extract_affine_inner(core, *lhs, memo, visiting, bounds)?;
            let right = extract_affine_inner(core, *rhs, memo, visiting, bounds)?;
            left.add_scaled(&right, sign)
        }
        Op::Bin {
            fun: BinOp::Mul,
            lhs,
            rhs,
        } => {
            let left = extract_affine_inner(core, *lhs, memo, visiting, bounds)?;
            let right = extract_affine_inner(core, *rhs, memo, visiting, bounds)?;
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
    });
    visiting.remove(&id);
    memo.insert(id, computed.clone());
    computed
}

fn extract_currency_key(
    core: &CoreProgram,
    id: ValueId,
    event_link: &str,
    event_binding: &str,
    effect_binding: &str,
) -> Option<CurrencyKey> {
    let mut visiting = BTreeSet::new();
    extract_currency_key_inner(
        core,
        id,
        event_link,
        event_binding,
        effect_binding,
        &mut visiting,
    )
}

fn extract_currency_key_inner(
    core: &CoreProgram,
    id: ValueId,
    event_link: &str,
    event_binding: &str,
    effect_binding: &str,
    visiting: &mut BTreeSet<ValueId>,
) -> Option<CurrencyKey> {
    if !visiting.insert(id) {
        return None;
    }
    let result = match op_of(&core.body, id)? {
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
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => extract_currency_key_inner(
            core,
            *value,
            event_link,
            event_binding,
            effect_binding,
            visiting,
        ),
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
    };
    visiting.remove(&id);
    result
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

fn is_self_effects_read(block: &Block, id: ValueId) -> bool {
    matches!(
        op_of(block, id),
        Some(Op::Read { path })
            if path.alias == "self"
                && path.hops.is_empty()
                && path.property.as_str() == "effects"
    )
}

fn is_zero_const(block: &Block, id: ValueId) -> bool {
    match op_of(block, id) {
        Some(Op::Const {
            value: Literal::Int(0),
        }) => true,
        Some(Op::Const {
            value: Literal::Decimal(raw),
        }) => Dec::parse(raw.as_str()).is_some_and(|d| d.mantissa() == 0),
        _ => false,
    }
}

fn condition_matches_non_empty_effects(core: &CoreProgram) -> bool {
    if !core.params.is_empty() {
        return false;
    }
    let Some(Op::Bin { fun, lhs, rhs }) = op_of(&core.body, core.body.result) else {
        return false;
    };
    let len_of_effects = |id: ValueId| {
        matches!(
            op_of(&core.body, id),
            Some(Op::Un { fun: UnOp::Len, arg }) if is_self_effects_read(&core.body, *arg)
        )
    };
    match fun {
        BinOp::Gt => len_of_effects(*lhs) && is_zero_const(&core.body, *rhs),
        BinOp::Ge => {
            len_of_effects(*lhs)
                && matches!(
                    op_of(&core.body, *rhs),
                    Some(Op::Const {
                        value: Literal::Int(1)
                    })
                )
        }
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Min
        | BinOp::Max
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::And
        | BinOp::Or => false,
    }
}

fn response_matches_effects_sum_zero(core: &CoreProgram) -> bool {
    if !core.params.is_empty() {
        return false;
    }
    let Some(Op::Tally {
        list,
        filter: None,
        measure:
            TallyMeasure::SumCompare {
                field: Some(field),
                cmp: RowComparison::Equal,
                rhs,
            },
    }) = op_of(&core.body, core.body.result)
    else {
        return false;
    };
    field == "amount" && is_self_effects_read(&core.body, *list) && is_zero_const(&core.body, *rhs)
}

fn is_absent_or_empty_array(value: &Json) -> bool {
    value.is_null() || value.as_array().is_some_and(Vec::is_empty)
}

fn is_effects_balance_law(payload: &Json) -> bool {
    if at(payload, "/id").as_str() != Some(EFFECTS_BALANCE_LAW_ID)
        || at(payload, "/subject").as_str() != Some(VALUED_EVENT_INTERFACE)
        || at(payload, "/modality/kind").as_str() != Some("always")
        || at(payload, "/response/kind").as_str() != Some("predicate")
        || !at(payload, "/rule").is_null()
        || !at(payload, "/timing").is_null()
        || !at(payload, "/objectType").is_null()
        || !is_absent_or_empty_array(at(payload, "/exceptions"))
        || !is_absent_or_empty_array(at(at(payload, EXT), "/laws"))
        || !is_absent_or_empty_array(at(at(payload, EXT), "/ledgers"))
    {
        return false;
    }
    let scope_types: Vec<&str> = array(at(payload, "/scope/objectTypes"))
        .iter()
        .filter_map(Json::as_str)
        .collect();
    if scope_types != [VALUED_EVENT_INTERFACE] {
        return false;
    }
    let cond_json = at(payload, "/condition");
    if !cond_json.is_null() {
        let Ok(cond) = serde_json::from_value::<CoreProgram>(cond_json.clone()) else {
            return false;
        };
        if !condition_matches_non_empty_effects(&cond) {
            return false;
        }
    }
    let Ok(expr) =
        serde_json::from_value::<CoreProgram>(at(payload, "/response/expression").clone())
    else {
        return false;
    };
    response_matches_effects_sum_zero(&expr)
}

fn lineage_root(object_extends: &BTreeMap<String, String>, start: &str) -> String {
    let mut current = start;
    let mut seen = BTreeSet::new();
    while seen.insert(current) {
        let Some(parent) = object_extends.get(current) else {
            break;
        };
        current = parent.as_str();
    }
    current.to_owned()
}

type LinkList = Vec<(String, String, Option<String>)>;

#[derive(Default)]
struct EntityMeta {
    all_parents: BTreeMap<String, Vec<String>>,
    object_extends: BTreeMap<String, String>,
    object_names: BTreeSet<String>,
    links_by_type: BTreeMap<String, LinkList>,
    computed_effect_fields: BTreeSet<String>,
    ambiguous_schema: bool,
}

fn collect_object_links(links: &[Json], target_links: &mut LinkList, ambiguous_schema: &mut bool) {
    for link in links {
        match (at(link, "/id").as_str(), at(link, "/target").as_str()) {
            (Some(id), Some(target)) => {
                let inv_val = at(link, "/inverse");
                if !inv_val.is_null() && inv_val.as_str().is_none() {
                    *ambiguous_schema = true;
                }
                let inv = inv_val.as_str().map(str::to_owned);
                target_links.push((id.to_owned(), target.to_owned(), inv));
            }
            _ => {
                *ambiguous_schema = true;
            }
        }
    }
}

fn collect_v2_object_links(
    v2_links: &Json,
    target_links: &mut LinkList,
    ambiguous_schema: &mut bool,
) {
    if v2_links.is_null() {
        return;
    }
    let Some(map) = v2_links.as_object() else {
        *ambiguous_schema = true;
        return;
    };
    for (id, link) in map {
        let Some(target) = at(link, "/target").as_str() else {
            *ambiguous_schema = true;
            continue;
        };
        let inv_val = at(link, "/inverse");
        if !inv_val.is_null() && inv_val.as_str().is_none() {
            *ambiguous_schema = true;
        }
        let inv = inv_val.as_str().map(str::to_owned);
        if let Some((_, existing_target, existing_inv)) =
            target_links.iter_mut().find(|(eid, _, _)| eid == id)
        {
            if existing_target != target {
                *ambiguous_schema = true;
            } else if let Some(new_inv) = inv {
                match existing_inv {
                    Some(prev) if *prev != new_inv => *ambiguous_schema = true,
                    Some(_) => {}
                    None => *existing_inv = Some(new_inv),
                }
            }
        } else {
            target_links.push((id.clone(), target.to_owned(), inv));
        }
    }
}

fn collect_computed_effect_fields(
    owner: &str,
    props: &[Json],
    computed_effect_fields: &mut BTreeSet<String>,
) {
    for prop in props {
        if matches!(at(prop, "/id").as_str(), Some("amount" | "currency"))
            && !at(prop, "/computed").is_null()
        {
            computed_effect_fields.insert(owner.to_owned());
        }
    }
}

fn check_optional_array(value: &Json, ambiguous_schema: &mut bool) {
    if !value.is_null() && !value.is_array() {
        *ambiguous_schema = true;
    }
}

fn collect_entity_metadata(payload: &Json, meta: &mut EntityMeta) {
    let iface = at(payload, "/interface");
    if let Some(name) = at(iface, "/name").as_str() {
        let ext_val = at(iface, "/extends");
        check_optional_array(ext_val, &mut meta.ambiguous_schema);
        let entry = meta.all_parents.entry(name.to_owned()).or_default();
        for item in array(ext_val) {
            if let Some(parent) = item.as_str() {
                entry.push(parent.to_owned());
            } else {
                meta.ambiguous_schema = true;
            }
        }
    }
    let ext_obj = at(payload, "/objectTypeExtension");
    if let Some(target_obj) = at(ext_obj, "/target").as_str() {
        meta.object_names.insert(target_obj.to_owned());
        let ext_links = at(ext_obj, "/links");
        let ext_props = at(ext_obj, "/properties");
        check_optional_array(ext_links, &mut meta.ambiguous_schema);
        check_optional_array(ext_props, &mut meta.ambiguous_schema);
        let type_links = meta.links_by_type.entry(target_obj.to_owned()).or_default();
        collect_object_links(array(ext_links), type_links, &mut meta.ambiguous_schema);
        collect_computed_effect_fields(
            target_obj,
            array(ext_props),
            &mut meta.computed_effect_fields,
        );
    }
    if let Some((name, _)) = law_flow::entity_object_shape(payload) {
        meta.object_names.insert(name);
    }
    let obj = at(payload, "/objectType");
    let Some(name) = at(obj, "/name").as_str() else {
        return;
    };
    meta.object_names.insert(name.to_owned());
    let entry = meta.all_parents.entry(name.to_owned()).or_default();
    let v2_obj = at(at(payload, EXT), "/object");
    for ext_val in [at(obj, "/extends"), at(v2_obj, "/extends")] {
        if !ext_val.is_null() && ext_val.as_str().is_none() {
            meta.ambiguous_schema = true;
        }
        if let Some(ext) = ext_val.as_str() {
            if !entry.iter().any(|p| p == ext) {
                entry.push(ext.to_owned());
            }
            if let Some(prev) = meta.object_extends.insert(name.to_owned(), ext.to_owned())
                && prev != ext
            {
                meta.ambiguous_schema = true;
            }
        }
    }
    for imp_val in [at(obj, "/implements"), at(v2_obj, "/implements")] {
        check_optional_array(imp_val, &mut meta.ambiguous_schema);
        for item in array(imp_val) {
            if let Some(imp) = item.as_str() {
                entry.push(imp.to_owned());
            } else {
                meta.ambiguous_schema = true;
            }
        }
    }
    let obj_props = at(obj, "/properties");
    let obj_links = at(obj, "/links");
    check_optional_array(obj_props, &mut meta.ambiguous_schema);
    check_optional_array(obj_links, &mut meta.ambiguous_schema);
    collect_computed_effect_fields(name, array(obj_props), &mut meta.computed_effect_fields);
    let type_links = meta.links_by_type.entry(name.to_owned()).or_default();
    collect_object_links(array(obj_links), type_links, &mut meta.ambiguous_schema);
    collect_v2_object_links(at(v2_obj, "/links"), type_links, &mut meta.ambiguous_schema);
}

fn upward_closure(
    seeds: &BTreeSet<String>,
    all_parents: &BTreeMap<String, Vec<String>>,
    object_extends: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    let mut seen: BTreeSet<String> = seeds.clone();
    let mut ancestors = BTreeSet::new();
    let mut stack: Vec<String> = seeds.iter().cloned().collect();
    while let Some(node) = stack.pop() {
        if let Some(parents) = all_parents.get(&node) {
            for parent in parents {
                if seen.insert(parent.clone()) {
                    ancestors.insert(parent.clone());
                    stack.push(parent.clone());
                }
            }
        }
        if let Some(parent) = object_extends.get(&node)
            && seen.insert(parent.clone())
        {
            ancestors.insert(parent.clone());
            stack.push(parent.clone());
        }
    }
    ancestors
}

fn find_inherited_event_link(
    eff: &str,
    object_extends: &BTreeMap<String, String>,
    links_by_type: &BTreeMap<String, LinkList>,
    event_types: &BTreeSet<String>,
) -> Option<(String, String)> {
    let mut matches: Vec<(String, String)> = Vec::new();
    let mut seen_types = BTreeSet::new();
    let mut overridden_ids = BTreeSet::new();
    let mut current = Some(eff);
    while let Some(ty) = current {
        if !seen_types.insert(ty) {
            break;
        }
        let mut level_ids = BTreeSet::new();
        if let Some(links) = links_by_type.get(ty) {
            for (id, target, inv) in links {
                if !level_ids.insert(id.as_str()) {
                    return None;
                }
                if overridden_ids.contains(id.as_str()) {
                    continue;
                }
                if inv.as_deref() == Some("effects") {
                    if event_types.contains(target) || target == VALUED_EVENT_INTERFACE {
                        matches.push((id.clone(), target.clone()));
                    } else {
                        return None;
                    }
                }
            }
        }
        overridden_ids.extend(level_ids.into_iter().map(str::to_owned));
        current = object_extends.get(ty).map(String::as_str);
    }
    match matches.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }
}

fn has_any_effects_inverse_link(
    ty: &str,
    object_extends: &BTreeMap<String, String>,
    links_by_type: &BTreeMap<String, LinkList>,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(name) = current {
        if !seen.insert(name) {
            break;
        }
        if links_by_type.get(name).is_some_and(|links| {
            links
                .iter()
                .any(|(_, _, inv)| inv.as_deref() == Some("effects"))
        }) {
            return true;
        }
        current = object_extends.get(name).map(String::as_str);
    }
    false
}

fn has_computed_effect_field(
    ty: &str,
    object_extends: &BTreeMap<String, String>,
    computed_effect_fields: &BTreeSet<String>,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(name) = current {
        if !seen.insert(name) {
            break;
        }
        if computed_effect_fields.contains(name) {
            return true;
        }
        current = object_extends.get(name).map(String::as_str);
    }
    false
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

    let mut meta = EntityMeta::default();
    let mut balance_laws = Vec::new();

    for (artifact, payload) in &items {
        if artifact.kind() == ArtifactKind::Law && is_effects_balance_law(payload) {
            balance_laws.push((
                artifact.artifact_id.clone(),
                EFFECTS_BALANCE_LAW_ID.to_owned(),
            ));
        }
        if artifact.kind() == ArtifactKind::Entity {
            collect_entity_metadata(payload, &mut meta);
        }
    }

    let mut event_types = BTreeSet::new();
    let mut effect_types = BTreeSet::new();
    for name in &meta.object_names {
        if reaches(&meta.all_parents, name, VALUED_EVENT_INTERFACE) {
            event_types.insert(name.clone());
        }
        if reaches(&meta.all_parents, name, VALUED_LEDGER_EFFECT_INTERFACE) {
            effect_types.insert(name.clone());
        }
    }

    let mut other_effects_linkers = BTreeSet::new();
    for name in &meta.object_names {
        if !effect_types.contains(name)
            && has_any_effects_inverse_link(name, &meta.object_extends, &meta.links_by_type)
        {
            other_effects_linkers.insert(name.clone());
        }
    }

    let mut effect_ancestors =
        upward_closure(&effect_types, &meta.all_parents, &meta.object_extends);
    for ancestor in upward_closure(
        &other_effects_linkers,
        &meta.all_parents,
        &meta.object_extends,
    ) {
        if !effect_types.contains(&ancestor) {
            effect_ancestors.insert(ancestor);
        }
    }
    let event_ancestors = upward_closure(&event_types, &meta.all_parents, &meta.object_extends);

    if effect_types.iter().any(|eff| {
        has_computed_effect_field(eff, &meta.object_extends, &meta.computed_effect_fields)
    }) {
        meta.ambiguous_schema = true;
    }

    let mut event_links = BTreeMap::new();
    for eff in &effect_types {
        if let Some(found) =
            find_inherited_event_link(eff, &meta.object_extends, &meta.links_by_type, &event_types)
        {
            event_links.insert(eff.clone(), found);
        }
    }

    Assembly {
        items,
        object_extends: meta.object_extends,
        links_by_type: meta.links_by_type,
        effect_types,
        effect_ancestors,
        other_effects_linkers,
        event_types,
        event_ancestors,
        event_links,
        balance_laws,
        ambiguous_schema: meta.ambiguous_schema,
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
    if !is_absent_or_empty_array(at(action, "/ownedRows"))
        || !is_absent_or_empty_array(at(action, "/transfers"))
        || !is_absent_or_empty_array(at(action, "/commands"))
        || !at(action, "/acceptReceipt").is_null()
    {
        return false;
    }
    true
}

fn resolve_event_target(
    action: &Json,
    binding_name: &str,
    is_produced: bool,
    (event_link, event_link_target): (&str, &str),
    bindings: &BTreeMap<&str, (&str, BindingMode)>,
    event_types: &BTreeSet<String>,
) -> Option<EventPartition> {
    let link_writes = array(at(action, "/linkWrites"));
    if link_writes.iter().any(|lw| {
        at(lw, "/alias").as_str().is_none()
            || at(lw, "/link").as_str().is_none()
            || at(lw, "/targetBinding").as_str() == Some(binding_name)
            || at(lw, "/link").as_str() == Some("effects")
    }) {
        return None;
    }
    let matching: Vec<&Json> = link_writes
        .iter()
        .filter(|lw| {
            at(lw, "/alias").as_str() == Some(binding_name)
                && at(lw, "/link").as_str() == Some(event_link)
        })
        .collect();
    if matching.len() > 1 {
        return None;
    }
    if let Some(&lw) = matching.first() {
        if !at(lw, "/rule").is_null() {
            return None;
        }
        let target = at(lw, "/targetBinding").as_str()?;
        let (target_ty, _) = bindings.get(target)?;
        return event_types
            .contains(*target_ty)
            .then(|| EventPartition::Bound(target.to_owned()));
    }
    if !is_produced {
        return Some(EventPartition::PinnedLink {
            binding: binding_name.to_owned(),
            link: event_link.to_owned(),
        });
    }
    let mut implicit_targets = bindings
        .iter()
        .filter(|(_, (ty, mode))| {
            *mode != BindingMode::Produce && *ty == event_link_target && event_types.contains(*ty)
        })
        .map(|(name, _)| *name);
    match (implicit_targets.next(), implicit_targets.next()) {
        (Some(only), None) => Some(EventPartition::Bound(only.to_owned())),
        _ => None,
    }
}

struct ActionTables<'a> {
    bindings: BTreeMap<&'a str, (&'a str, BindingMode)>,
    writes: BTreeMap<(&'a str, &'a str), RulePayloadV3>,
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
    (event_link, event_link_target): (&str, &str),
    tables: &ActionTables<'_>,
) -> PinnedLeg {
    let relinks_event = array(at(action, "/linkWrites")).iter().any(|lw| {
        at(lw, "/alias").as_str().is_none()
            || at(lw, "/link").as_str().is_none()
            || at(lw, "/link").as_str() == Some("effects")
            || at(lw, "/targetBinding").as_str() == Some(name)
            || (at(lw, "/alias").as_str() == Some(name)
                && at(lw, "/link").as_str() == Some(event_link))
    });
    if relinks_event || tables.writes.contains_key(&(name, "currency")) {
        return PinnedLeg::Unsupported;
    }
    let Some(amount_rule) = tables.writes.get(&(name, "amount")) else {
        return PinnedLeg::Skip;
    };
    let Some(event) = resolve_event_target(
        action,
        name,
        false,
        (event_link, event_link_target),
        &tables.bindings,
        &assembly.event_types,
    ) else {
        return PinnedLeg::Unsupported;
    };
    let mut atom_bounds = BTreeMap::new();
    let Some(after) = extract_affine_with_bounds(
        &amount_rule.program,
        amount_rule.program.body.result,
        &mut atom_bounds,
    ) else {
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
    let alias_group = lineage_root(&assembly.object_extends, object_type);
    PinnedLeg::Leg(Box::new(ExtractedLeg {
        partition: PartitionKey { event, currency },
        binding_name: name.to_owned(),
        is_produced: false,
        alias_group,
        affine: delta,
        atom_bounds,
    }))
}

fn extract_action_legs<'a>(
    assembly: &Assembly<'_>,
    payload: &Json,
    action: &'a Json,
    bindings: BTreeMap<&'a str, (&'a str, BindingMode)>,
) -> Option<Vec<ExtractedLeg>> {
    if !check_action_surface(payload, action) {
        return None;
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

    let tables = ActionTables { bindings, writes };

    let mut legs = Vec::new();
    for (name, (object_type, mode)) in &tables.bindings {
        if !assembly.effect_types.contains(*object_type) {
            continue;
        }
        let (event_link, event_link_target) = assembly.event_links.get(*object_type)?;
        match *mode {
            BindingMode::Consume => return None,
            BindingMode::Pin => {
                match extract_pinned_leg(
                    assembly,
                    action,
                    name,
                    object_type,
                    (event_link.as_str(), event_link_target.as_str()),
                    &tables,
                ) {
                    PinnedLeg::Skip => continue,
                    PinnedLeg::Leg(leg) => {
                        legs.push(*leg);
                        continue;
                    }
                    PinnedLeg::Unsupported => return None,
                }
            }
            BindingMode::Produce => {}
        }
        let amount_rule = tables.writes.get(&(*name, "amount"))?;
        let currency_rule = tables.writes.get(&(*name, "currency"))?;
        let event = resolve_event_target(
            action,
            name,
            true,
            (event_link.as_str(), event_link_target.as_str()),
            &tables.bindings,
            &assembly.event_types,
        )?;
        let EventPartition::Bound(ref event_binding) = event else {
            return None;
        };
        let mut atom_bounds = BTreeMap::new();
        let affine = extract_affine_with_bounds(
            &amount_rule.program,
            amount_rule.program.body.result,
            &mut atom_bounds,
        )?;
        let currency = extract_currency_key(
            &currency_rule.program,
            currency_rule.program.body.result,
            event_link,
            event_binding,
            name,
        )?;
        let alias_group = lineage_root(&assembly.object_extends, object_type);
        legs.push(ExtractedLeg {
            partition: PartitionKey { event, currency },
            binding_name: (*name).to_owned(),
            is_produced: true,
            alias_group,
            affine,
            atom_bounds,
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

fn action_has_guards(payload: &Json, action: &Json) -> bool {
    let ext = at(payload, EXT);
    !array(at(action, "/preconditions")).is_empty()
        || !array(at(action, "/refusals")).is_empty()
        || !array(at(action, "/distinctFrom")).is_empty()
        || !array(at(ext, "/refusals")).is_empty()
        || !at(ext, "/makerChecker").is_null()
        || !at(ext, "/noOverlap").is_null()
        || !at(ext, "/unique").is_null()
}

fn binding_is_caller_supplied(action: &Json, binding_name: &str) -> bool {
    let slice = array(at(action, "/slice"));
    match slice
        .iter()
        .find(|entry| at(entry, "/name").as_str() == Some(binding_name))
    {
        Some(entry) => at(entry, "/key").as_str() == Some("triggerObject"),
        None => true,
    }
}

fn is_effect_related_type(assembly: &Assembly<'_>, ty: &str) -> bool {
    assembly.effect_types.contains(ty)
        || assembly.effect_ancestors.contains(ty)
        || assembly.other_effects_linkers.contains(ty)
}

fn declared_link_entries<'a>(
    assembly: &'a Assembly<'_>,
    source_ty: &str,
    link_id: &str,
) -> Vec<(&'a str, Option<&'a str>)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current = Some(source_ty);
    while let Some(ty) = current {
        if !seen.insert(ty) {
            break;
        }
        if let Some(links) = assembly.links_by_type.get(ty) {
            for (id, target, inv) in links {
                if id == link_id {
                    out.push((target.as_str(), inv.as_deref()));
                }
            }
        }
        current = assembly.object_extends.get(ty).map(String::as_str);
    }
    out
}

fn event_has_implicit_effects_link(assembly: &Assembly<'_>, event_ty: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut current = Some(event_ty);
    while let Some(ty) = current {
        if !seen.insert(ty) {
            break;
        }
        if assembly.links_by_type.get(ty).is_some_and(|links| {
            links
                .iter()
                .any(|(id, target, _)| id == "effects" || is_effect_related_type(assembly, target))
        }) {
            return true;
        }
        current = assembly.object_extends.get(ty).map(String::as_str);
    }
    false
}

fn writes_event_effects(assembly: &Assembly<'_>, payload: &Json, action: &Json) -> bool {
    let raw_links = at(action, "/linkWrites");
    let has_effects_link_write = (!raw_links.is_null() && !raw_links.is_array())
        || array(raw_links).iter().any(|lw| {
            at(lw, "/link").as_str().is_none()
                || at(lw, "/alias").as_str().is_none()
                || at(lw, "/link").as_str() == Some("effects")
        });
    let has_event_binding = array(at(action, "/contract/bindings")).iter().any(|b| {
        at(b, "/objectType").as_str().is_some_and(|ty| {
            assembly.event_types.contains(ty) || assembly.event_ancestors.contains(ty)
        })
    });
    let produces_linking_event = array(at(action, "/contract/bindings")).iter().any(|b| {
        at(b, "/mode").as_str() == Some("produce")
            && at(b, "/objectType").as_str().is_some_and(|ty| {
                (assembly.event_types.contains(ty) || assembly.event_ancestors.contains(ty))
                    && event_has_implicit_effects_link(assembly, ty)
            })
    });
    let has_event_unmodeled_surface = has_event_binding
        && (!check_action_surface(payload, action)
            || array(at(action, "/writes"))
                .iter()
                .any(|w| at(w, "/property").as_str() == Some("effects")));
    has_effects_link_write || produces_linking_event || has_event_unmodeled_surface
}

fn has_unsafe_link_write(
    assembly: &Assembly<'_>,
    action: &Json,
    bindings: &BTreeMap<&str, (&str, BindingMode)>,
) -> bool {
    for lw in array(at(action, "/linkWrites")) {
        let (Some(alias), Some(link)) = (at(lw, "/alias").as_str(), at(lw, "/link").as_str())
        else {
            return true;
        };
        if link == "effects" {
            continue;
        }
        let Some(&(source_ty, source_mode)) = bindings.get(alias) else {
            return true;
        };
        if assembly.effect_ancestors.contains(source_ty)
            || assembly.other_effects_linkers.contains(source_ty)
        {
            return true;
        }
        let declared = declared_link_entries(assembly, source_ty, link);
        if declared.is_empty()
            || declared
                .iter()
                .any(|(target, _)| is_effect_related_type(assembly, target))
        {
            return true;
        }
        if assembly.effect_types.contains(source_ty) {
            let Some((event_link, _)) = assembly.event_links.get(source_ty) else {
                return true;
            };
            if link == event_link {
                if source_mode != BindingMode::Produce {
                    return true;
                }
                continue;
            }
        }
        if declared.iter().any(|(_, inv)| *inv == Some("effects")) {
            return true;
        }
        if let Some(target) = at(lw, "/targetBinding").as_str() {
            if !at(lw, "/rule").is_null() {
                return true;
            }
            let Some(&(target_ty, _)) = bindings.get(target) else {
                return true;
            };
            if is_effect_related_type(assembly, target_ty) {
                return true;
            }
        }
    }
    false
}

fn is_produced_binding(action: &Json, binding_name: &str) -> bool {
    array(at(action, "/contract/bindings")).iter().any(|b| {
        at(b, "/name").as_str() == Some(binding_name) && at(b, "/mode").as_str() == Some("produce")
    })
}

fn event_partition_is_produced(action: &Json, event: &EventPartition) -> bool {
    match event {
        EventPartition::Bound(name) => is_produced_binding(action, name),
        EventPartition::PinnedLink { .. } => false,
    }
}

fn residual_has_feasible_nonzero(
    payload: &Json,
    action: &Json,
    extracted: &[ExtractedLeg],
    partition: &PartitionKey,
) -> bool {
    if action_has_guards(payload, action) {
        return false;
    }
    if !event_partition_is_produced(action, &partition.event)
        && extracted.iter().any(|leg| {
            leg.partition.event != partition.event
                && !event_partition_is_produced(action, &leg.partition.event)
        })
    {
        return false;
    }
    let event_currencies: BTreeSet<&CurrencyKey> = extracted
        .iter()
        .filter(|leg| leg.partition.event == partition.event)
        .map(|leg| &leg.partition.currency)
        .collect();
    if event_currencies.len() > 1
        && event_currencies
            .iter()
            .any(|ccy| !matches!(ccy, CurrencyKey::Literal(_)))
    {
        return false;
    }
    let mut residual = Affine::default();
    let mut bounds: BTreeMap<Atom, (Dec, Dec)> = BTreeMap::new();
    for leg in extracted {
        for (atom, (lo, hi)) in &leg.atom_bounds {
            bounds
                .entry(atom.clone())
                .and_modify(|(cur_lo, cur_hi)| {
                    let scale = cur_lo
                        .scale()
                        .max(cur_hi.scale())
                        .max(lo.scale())
                        .max(hi.scale());
                    if let (Some(cl), Some(ch), Some(nl), Some(nh)) = (
                        rescale(cur_lo.mantissa(), cur_lo.scale(), scale),
                        rescale(cur_hi.mantissa(), cur_hi.scale(), scale),
                        rescale(lo.mantissa(), lo.scale(), scale),
                        rescale(hi.mantissa(), hi.scale(), scale),
                    ) && let (Some(ml), Some(mh)) =
                        (Dec::new(cl.max(nl), scale), Dec::new(ch.min(nh), scale))
                    {
                        *cur_lo = ml;
                        *cur_hi = mh;
                    }
                })
                .or_insert((*lo, *hi));
        }
        if leg.partition == *partition {
            let Some(next) = residual.add_scaled(&leg.affine, 1) else {
                return false;
            };
            residual = next;
        }
    }
    let mut var_scale = 0_u8;
    for atom in residual.terms.keys() {
        let Some((lo, hi)) = bounds.get(atom) else {
            return false;
        };
        var_scale = var_scale.max(lo.scale()).max(hi.scale());
    }
    let Some(mut eval_at_lo) = rescale(residual.constant, 0, var_scale) else {
        return false;
    };
    let mut has_free_param = false;
    let mut has_read_term = false;
    for (atom, &coeff) in &residual.terms {
        let Some((lo, hi)) = bounds.get(atom) else {
            return false;
        };
        let (Some(lo_s), Some(hi_s)) = (
            rescale(lo.mantissa(), lo.scale(), var_scale),
            rescale(hi.mantissa(), hi.scale(), var_scale),
        ) else {
            return false;
        };
        if lo_s > hi_s {
            return false;
        }
        if coeff != 0 {
            match atom {
                Atom::Param(_) if lo_s < hi_s => has_free_param = true,
                Atom::Param(_) => {}
                Atom::Read(_) => has_read_term = true,
            }
        }
        let Some(term) = coeff.checked_mul(lo_s) else {
            return false;
        };
        let Some(next_eval) = eval_at_lo.checked_add(term) else {
            return false;
        };
        eval_at_lo = next_eval;
    }
    has_free_param || (!has_read_term && eval_at_lo != 0)
}

fn writes_match_bindings(action: &Json, bindings: &BTreeMap<&str, (&str, BindingMode)>) -> bool {
    let raw_writes = at(action, "/writes");
    if !raw_writes.is_null() && !raw_writes.is_array() {
        return false;
    }
    for w in array(raw_writes) {
        let Some(binding) = at(w, "/binding").as_str() else {
            return false;
        };
        let Some(&(bound_ty, _)) = bindings.get(binding) else {
            return false;
        };
        if w.get("objectType")
            .is_some_and(|declared| declared.as_str() != Some(bound_ty))
        {
            return false;
        }
    }
    true
}

fn eval_balance_verdict(
    payload: &Json,
    action: &Json,
    extracted: &[ExtractedLeg],
    partition_names: &[PartitionKey],
    verdict: BalanceVerdict,
) -> ActionEval {
    match verdict {
        BalanceVerdict::Balanced(verified) => ActionEval::Balanced(verified),
        BalanceVerdict::Unbalanced { partition } => {
            let idx = usize::try_from(partition).unwrap_or(usize::MAX);
            partition_names
                .get(idx)
                .cloned()
                .map_or(ActionEval::Unknown, |p| {
                    if residual_has_feasible_nonzero(payload, action, extracted, &p) {
                        ActionEval::Unbalanced { partition: p }
                    } else {
                        ActionEval::Unknown
                    }
                })
        }
        BalanceVerdict::Aliased {
            left_index,
            right_index,
        } => {
            if action_has_guards(payload, action) {
                return ActionEval::Unknown;
            }
            let left = extracted
                .get(left_index)
                .map_or_else(String::new, |l| l.binding_name.clone());
            let right = extracted
                .get(right_index)
                .map_or_else(String::new, |l| l.binding_name.clone());
            if !binding_is_caller_supplied(action, &left)
                || !binding_is_caller_supplied(action, &right)
            {
                return ActionEval::Unknown;
            }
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

fn evaluate_action(assembly: &Assembly<'_>, payload: &Json) -> ActionEval {
    if (!assembly.other_effects_linkers.is_empty()
        && mentions_any(payload, &assembly.other_effects_linkers))
        || (!assembly.effect_ancestors.is_empty()
            && mentions_any(payload, &assembly.effect_ancestors))
    {
        return ActionEval::Unknown;
    }
    let mentions_effect = mentions_any(payload, &assembly.effect_types);
    let action = at(at(payload, EXT), "/action");
    if !action.is_object()
        || !at(payload, "/effectProgram").is_null()
        || !at(payload, "/synchronousRule").is_null()
    {
        return if mentions_effect
            || mentions_any(payload, &assembly.event_types)
            || mentions_any(payload, &assembly.event_ancestors)
            || mentions_any(payload, &BTreeSet::from([PARENT_ROWS_EFFECT.to_owned()]))
        {
            ActionEval::Unknown
        } else {
            ActionEval::NotWriter
        };
    }

    if writes_event_effects(assembly, payload, action) {
        return ActionEval::Unknown;
    }

    let Ok(contract) = serde_json::from_value::<ActionContractV2>(at(action, "/contract").clone())
    else {
        return ActionEval::Unknown;
    };
    let mut bindings: BTreeMap<&str, (&str, BindingMode)> = BTreeMap::new();
    for b in &contract.bindings {
        if bindings
            .insert(b.name.as_str(), (b.object_type.as_str(), b.mode))
            .is_some()
        {
            return ActionEval::Unknown;
        }
    }

    if has_unsafe_link_write(assembly, action, &bindings)
        || !writes_match_bindings(action, &bindings)
    {
        return ActionEval::Unknown;
    }

    let touches_effect = bindings
        .values()
        .any(|(ty, _)| assembly.effect_types.contains(*ty));
    if !touches_effect {
        return if mentions_effect {
            ActionEval::Unknown
        } else {
            ActionEval::NotWriter
        };
    }
    if contract.preflight_only {
        return ActionEval::Unknown;
    }

    let Some(extracted) = extract_action_legs(assembly, payload, action, bindings) else {
        return ActionEval::Unknown;
    };
    if extracted.is_empty() {
        return ActionEval::NotWriter;
    }
    let Some((core_legs, n_vars, partition_names)) = lower_to_core_legs(&extracted) else {
        return ActionEval::Unknown;
    };
    let verdict = verify_action_balance(&core_legs, n_vars);
    eval_balance_verdict(payload, action, &extracted, &partition_names, verdict)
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

fn record_violation_finding(
    artifact_id: &str,
    action_id: String,
    eval: ActionEval,
    first_violation: &mut Option<Violation>,
    findings: &mut Vec<ConservationFinding>,
) {
    match eval {
        ActionEval::Unbalanced { partition } => {
            let event_name = partition.event.display_name();
            let currency = format_currency(&partition.currency);
            let detail = format!(
                "{action_id}: signed effects for event `{event_name}` in currency {currency} do not balance to zero"
            );
            if first_violation.is_none() {
                *first_violation = Some(Violation {
                    action: action_id.clone(),
                    assignment: BTreeMap::from([
                        ("event".to_owned(), event_name),
                        ("currency".to_owned(), currency),
                    ]),
                });
            }
            findings.push(ConservationFinding {
                artifact_id: artifact_id.to_owned(),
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
                *first_violation = Some(Violation {
                    action: action_id.clone(),
                    assignment: BTreeMap::from([
                        ("left".to_owned(), left_binding),
                        ("right".to_owned(), right_binding),
                    ]),
                });
            }
            findings.push(ConservationFinding {
                artifact_id: artifact_id.to_owned(),
                action_id,
                code: KEY_ALIAS_CODE,
                detail,
                pointer: "/payload/extensions/norn.v2~11.0.0/action/contract/bindings".to_owned(),
            });
        }
        ActionEval::NotWriter | ActionEval::Balanced(_) | ActionEval::Unknown => {}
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
    if assembly.ambiguous_schema
        || assembly.effect_types.is_empty()
        || assembly.balance_laws.is_empty()
    {
        return (ConservationOutcome::Unknown, Vec::new());
    }

    let mut covered = Vec::new();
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
                    covered.push((action_id, verified));
                }
                eval @ (ActionEval::Unbalanced { .. } | ActionEval::Aliased { .. }) => {
                    record_violation_finding(
                        &artifact.artifact_id,
                        action_id,
                        eval,
                        &mut first_violation,
                        &mut findings,
                    );
                }
                ActionEval::Unknown => {
                    saw_unknown = true;
                }
            }
        } else if kind != ArtifactKind::Entity
            && !is_passive(&kind)
            && (mentions_any(payload, &assembly.effect_types)
                || mentions_any(payload, &assembly.effect_ancestors)
                || mentions_any(payload, &assembly.other_effects_linkers))
        {
            saw_unknown = true;
        }
    }

    if let Some(violation) = first_violation {
        return (ConservationOutcome::Violated(violation), findings);
    }
    if saw_unknown || covered.is_empty() {
        return (ConservationOutcome::Unknown, findings);
    }

    covered.sort_by(|(left, _), (right, _)| left.cmp(right));
    let (covered_actions, witnesses): (Vec<String>, Vec<VerifiedBalance>) =
        covered.into_iter().unzip();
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
    if assembly.ambiguous_schema
        || assembly.effect_types.is_empty()
        || assembly.balance_laws.is_empty()
    {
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
    if assembly.ambiguous_schema
        || assembly.effect_types.is_empty()
        || assembly.balance_laws.is_empty()
    {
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
