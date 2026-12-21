pub(super) mod disjunction;
#[cfg(test)]
mod peer_tests;
mod read_types;

use std::collections::{BTreeMap, BTreeSet};

pub(super) use read_types::{ReadConversion, classify_read, touches_disallowed_presence};

use norn_core::{Abs, Dec, EvalExit, TurnFuel, ValidatedInputs, Value as Cell, eval_with_budget};
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{BinOp, Op, ReadPath, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{SliceDeclaration, SliceKey};
use serde_json::{Value, json};

use crate::ifc::v2::admission::within;
use crate::v2_ext::{ProgramFacts, decode, each_op, env};

pub(super) type Row = BTreeMap<String, Cell>;
pub(super) type Shape = BTreeMap<String, CoreType>;
pub(super) type Result<T> = std::result::Result<T, String>;
pub(super) const ROW_LIMIT: usize = 256;
pub(super) use norn_core::fuel::V2_RULE_FUEL;
pub(super) type Analysis<T> = std::result::Result<T, Incomplete>;

#[derive(Debug)]
pub(super) struct Incomplete {
    pub(super) reason: String,
    fuel_witness: Option<Value>,
}

impl From<String> for Incomplete {
    fn from(reason: String) -> Self {
        Self {
            reason,
            fuel_witness: None,
        }
    }
}

impl From<&str> for Incomplete {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

impl Incomplete {
    pub(super) fn writer(mut self, action: &str) -> Self {
        self.reason = format!("{action}: {}", self.reason);
        if let Some(fields) = self.fuel_witness.as_mut().and_then(Value::as_object_mut) {
            fields.insert("action".into(), json!(action));
        }
        self
    }

    pub(super) fn on_target(&self, name: &str) -> Self {
        Self {
            reason: format!("{name}: {}", self.reason),
            fuel_witness: self.fuel_witness.clone(),
        }
    }

    pub(super) fn assessment(self) -> super::Assessment {
        let evidence = if let Some(case) = self.fuel_witness {
            json!({"reason":self.reason,"fuelWitness":case})
        } else {
            json!({"reason":self.reason})
        };
        super::Assessment {
            status: "unknown",
            evidence,
        }
    }
}

const VALUE_LIMIT: usize = 16;
const FIELD_LIMIT: usize = 8;
const PEER_KEY_PREFIX: &str = "$pin";
pub(super) const FUEL_ERROR: &str = "the project exhausted its finite analysis budget";

pub(super) fn peer_key(alias: &str, property: &str) -> String {
    format!("{PEER_KEY_PREFIX}{}:{alias}{property}", alias.len())
}

fn is_peer_key(key: &str) -> bool {
    key.starts_with(PEER_KEY_PREFIX)
}

fn unwrap_read(cell: &Cell) -> Option<&Cell> {
    match cell {
        Cell::None => None,
        Cell::Some(value) => Some(value.as_ref()),
        Cell::Bool(_)
        | Cell::Int(_)
        | Cell::Dec(_)
        | Cell::Text(_)
        | Cell::Date(_)
        | Cell::Instant(_)
        | Cell::Duration(_)
        | Cell::List(_)
        | Cell::Record(_)
        | Cell::Json(_) => Some(cell),
    }
}

fn values(ty: &CoreType) -> Option<Vec<Cell>> {
    match Abs::of(ty).ok()? {
        Abs::Bool => Some(vec![Cell::Bool(false), Cell::Bool(true)]),
        Abs::Int { lo, hi } => {
            if hi.abs_diff(lo) >= u64::try_from(VALUE_LIMIT).ok()? {
                return None;
            }
            Some((lo..=hi).map(Cell::Int).collect())
        }
        Abs::Dec { scale, lo, hi, .. } => {
            if lo.abs_diff(hi) >= u128::try_from(VALUE_LIMIT).ok()? {
                return None;
            }
            (lo..=hi)
                .map(|n| Dec::new(n, scale).map(Cell::Dec))
                .collect()
        }
        Abs::Enum(values)
            if values.len() <= VALUE_LIMIT && values.iter().all(|value| value.len() <= 128) =>
        {
            Some(values.into_iter().map(Cell::Text).collect())
        }
        Abs::Currency
        | Abs::Text { .. }
        | Abs::Enum(_)
        | Abs::Instant
        | Abs::Date { .. }
        | Abs::Duration
        | Abs::Opt { .. }
        | Abs::List { .. }
        | Abs::Record(_)
        | Abs::Json => None,
    }
}

pub(super) fn enumerable(shape: &Shape) -> bool {
    shape.len() <= FIELD_LIMIT
        && shape
            .values()
            .try_fold(1_usize, |n, ty| {
                let size = values(ty)?.len();
                let count = n.saturating_mul(size);
                (size != 0 && count <= ROW_LIMIT).then_some(count)
            })
            .is_some()
}

pub(super) fn rows(shape: &Shape) -> Result<Vec<Row>> {
    if shape.len() > FIELD_LIMIT {
        return Err(format!("more than {FIELD_LIMIT} fields in a row or input"));
    }
    let mut rows = vec![Row::new()];
    for (name, ty) in shape {
        let options = values(ty).filter(|options| !options.is_empty())
            .ok_or_else(|| format!("{name} needs a nonempty finite boolean, enum, integer or exact decimal domain within {VALUE_LIMIT} values"))?;
        if rows.len().saturating_mul(options.len()) > ROW_LIMIT {
            return Err(format!(
                "{name} exceeds the {ROW_LIMIT} combinations per row or input"
            ));
        }
        let mut next = Vec::new();
        for row in rows {
            for option in &options {
                let mut copy = row.clone();
                copy.insert(name.clone(), option.clone());
                next.push(copy);
            }
        }
        rows = next;
    }
    Ok(rows)
}

pub(super) fn display(row: &Row) -> Value {
    Value::Object(
        row.iter()
            .map(|(key, value)| {
                let encoded = if let Cell::Bool(x) = value {
                    json!(x)
                } else if let Cell::Int(x) = value {
                    json!(x)
                } else if let Cell::Dec(x) = value {
                    json!(x.to_string())
                } else if let Cell::Text(x) = value {
                    json!(x)
                } else {
                    Value::Null
                };
                (key.clone(), encoded)
            })
            .collect(),
    )
}

#[derive(Clone)]
enum PeerSlot {
    Plain(String),
    Linked { link: String, key: String },
}

impl PeerSlot {
    fn linked(link: &str, field: &str) -> Self {
        Self::Linked {
            link: link.to_owned(),
            key: peer_key(link, field),
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Plain(key) | Self::Linked { key, .. } => key,
        }
    }

    fn field<'a>(&'a self, path: &'a ReadPath) -> &'a str {
        match self {
            Self::Plain(_) => path.property.as_str(),
            Self::Linked { key, .. } => key,
        }
    }
}

pub(super) struct Program {
    id: String,
    output: CoreType,
    facts: ProgramFacts,
    reads: BTreeSet<ReadPath>,
    peers: BTreeMap<ReadPath, PeerSlot>,
    read_conversions: BTreeMap<ReadPath, ReadConversion>,
}

fn same_numeric_type(result: &CoreType, target: &CoreType) -> bool {
    if matches!((result, target), (CoreType::Int(_), CoreType::Int(_))) {
        return true;
    }
    let (Some((a, unit)), Some((b, target_unit))) =
        (result.decimal_parts(), target.decimal_parts())
    else {
        return false;
    };
    unit == target_unit
        && a.scale == b.scale
        && a.scale <= 18
        && a.rounding.is_none()
        && b.rounding.is_none()
}

fn proposal_output(rule: &mut RulePayloadV3, target: &CoreType) -> CoreType {
    let body = &rule.program.body;
    if &rule.output == target
        && let Some(result) = body.lets.iter().find(|term| term.id == body.result)
    {
        if matches!(
            result.op,
            Op::Bin {
                fun: BinOp::Add | BinOp::Sub | BinOp::Mul,
                ..
            }
        ) && same_numeric_type(&result.ty, target.non_optional())
        {
            rule.output.clone_from(&result.ty);
            return rule.output.clone();
        }
        if let CoreType::Option { inner } = target
            && !matches!(inner.as_ref(), CoreType::Option { .. })
            && !matches!(result.ty, CoreType::Option { .. })
        {
            rule.output.clone_from(inner);
            return rule.output.clone();
        }
    }
    target.clone()
}

impl Program {
    pub(super) fn load(value: &Value, alias: &str, object: &str, inputs: &Shape) -> Result<Self> {
        Self::direct(decode(value)?, alias, object, inputs, &[])
    }

    fn direct(
        rule: RulePayloadV3,
        alias: &str,
        object: &str,
        inputs: &Shape,
        links: &[(&str, &Shape)],
    ) -> Result<Self> {
        if rule.slice.len() > 1
            || rule.slice.iter().any(|entry| {
                entry.name != alias
                    || entry.object_type.0 != object
                    || entry.optional
                    || entry.key != SliceKey::TriggerObject
            })
        {
            return Err(format!(
                "{} needs a direct row and named inputs",
                rule.rule_id
            ));
        }
        let direct = Self::admit(rule, inputs, links)?;
        if direct.reads.iter().any(|path| path.alias != alias) {
            return Err(format!("{} reads outside a plain row", direct.id));
        }
        Ok(direct)
    }

    fn admit(rule: RulePayloadV3, inputs: &Shape, links: &[(&str, &Shape)]) -> Result<Self> {
        if rule.params.keys().any(|key| is_peer_key(key))
            || rule
                .program
                .params
                .iter()
                .any(|slot| is_peer_key(&slot.name))
            || inputs.keys().any(|key| is_peer_key(key))
        {
            return Err("named input overlaps a peer field".into());
        }
        if !rule
            .params
            .iter()
            .all(|(key, ty)| inputs.get(key) == Some(ty))
        {
            return Err(format!("{} needs named inputs", rule.rule_id));
        }
        let mut reads = BTreeSet::new();
        let mut unsupported = false;
        each_op(&rule.program, &mut |op| {
            if let Op::Read { path } = op {
                unsupported |= match path.hops.as_slice() {
                    [] => false,
                    [hop] => !links.iter().any(|(name, _)| *name == hop.as_str()),
                    _ => true,
                };
                reads.insert(path.clone());
            }
            unsupported |= matches!(
                op,
                Op::Exists { .. }
                    | Op::ReadSetting { .. }
                    | Op::Tally { .. }
                    | Op::Endorse { .. }
                    | Op::Declassify { .. }
            );
        });
        if unsupported || (!reads.is_empty() && rule.slice.is_empty()) {
            return Err(format!(
                "{} reads outside a plain row or uses a trust boundary",
                rule.rule_id
            ));
        }
        let mut context = env(&rule.slice);
        context.budget = V2_RULE_FUEL;
        let facts = ProgramFacts::admit_rule(&rule, &context).map_err(|why| why.to_string())?;
        if facts.escapes_output() {
            return Err(format!("{} may exceed its output type", rule.rule_id));
        }
        Ok(Self {
            id: rule.rule_id,
            output: rule.output,
            facts,
            reads,
            peers: BTreeMap::new(),
            read_conversions: BTreeMap::new(),
        })
    }

    pub(super) fn for_row(
        value: &Value,
        alias: &str,
        object: &str,
        inputs: &Shape,
        row: &Shape,
        expected: &CoreType,
    ) -> Result<Self> {
        Self::load(value, alias, object, inputs)?.in_row(row, expected)
    }

    pub(super) fn for_link_law(
        value: &Value,
        alias: &str,
        object: &str,
        row: &Shape,
        links: &[(&str, &Shape)],
    ) -> Result<Self> {
        let mut law = Self::direct(decode(value)?, alias, object, &Shape::new(), links)?;
        for path in std::mem::take(&mut law.reads) {
            if path.hops.is_empty() {
                law.reads.insert(path);
            } else {
                let key = path.property.as_str();
                let link = path.hops.first().ok_or("missing link name")?.as_str();
                let ty = links
                    .iter()
                    .find(|(name, _)| *name == link)
                    .and_then(|(_, immutable)| immutable.get(key))
                    .ok_or_else(|| {
                        format!(
                            "{} requires a public constructor-only field {link}.{key}",
                            law.id
                        )
                    })?;
                if law.facts.admitted().read_types().get(&path) != Some(ty) {
                    return Err(format!(
                        "{} reads {link}.{key} with a different type",
                        law.id
                    ));
                }
                let slot = if links.len() > 1 {
                    PeerSlot::linked(link, key)
                } else {
                    PeerSlot::Plain(peer_key("", key))
                };
                law.peers.insert(path, slot);
            }
        }
        law.in_row(row, &CoreType::Bool)
    }

    pub(super) fn for_inherited(
        value: &Value,
        alias: &str,
        owner: &str,
        row: &Shape,
    ) -> Result<Self> {
        Self::load(value, alias, owner, &Shape::new())?.in_inherited_row(row)
    }

    pub(super) fn for_write(
        value: &Value,
        alias: &str,
        object: &str,
        inputs: &Shape,
        row: &Shape,
        target: &CoreType,
    ) -> Result<Self> {
        let mut rule: RulePayloadV3 = decode(value)?;
        let stored = rule.output.clone();
        let raw = proposal_output(&mut rule, target);
        let mut site = Self::direct(rule, alias, object, inputs, &[])?.in_row(row, &raw)?;
        site.output = stored;
        Ok(site)
    }

    pub(super) fn needs_output_check(&self) -> Result<bool> {
        let raw = self.range();
        let target = if matches!(raw, Abs::Opt { .. }) {
            &self.output
        } else {
            self.output.non_optional()
        };
        Ok(!within(raw, &Abs::of(target)?))
    }

    pub(super) fn for_proposal(
        mut rule: RulePayloadV3,
        slice: &[SliceDeclaration],
        members: &[ResourceBinding],
        peers: &BTreeMap<&str, &Shape>,
        inputs: &Shape,
        row: &Shape,
        expected: &CoreType,
    ) -> Result<Self> {
        if rule.slice != slice {
            return Err(format!("{} needs the action's exact slice", rule.rule_id));
        }
        let stored = rule.output.clone();
        let expected = proposal_output(&mut rule, expected);
        let mut site = Self::admit(rule, inputs, &[])?;
        for path in std::mem::take(&mut site.reads) {
            let alias = path.alias.as_str();
            let key = path.property.as_str();
            if alias.is_empty()
                || !slice
                    .iter()
                    .any(|entry| entry.name == alias && !entry.optional)
            {
                return Err("unbound or optional read in proposal".into());
            }
            if members.iter().any(|b| {
                b.name == alias && matches!(b.mode, BindingMode::Pin | BindingMode::Consume)
            }) {
                site.reads.insert(path);
            } else {
                let field = peers
                    .get(alias)
                    .and_then(|fields| fields.get(key))
                    .ok_or("expected a direct field of a required input record")?;
                if site.facts.admitted().read_types().get(&path) != Some(field) {
                    return Err("peer read type differs from its stored declaration".into());
                }
                let name = peer_key(alias, key);
                if inputs.contains_key(&name) {
                    return Err("named input overlaps a peer field".into());
                }
                site.peers.insert(path, PeerSlot::Plain(name));
            }
        }
        let mut checked = site.in_row(row, &expected)?;
        checked.output = stored;
        Ok(checked)
    }

    pub(super) fn with_link_slots(mut self, aliases: &BTreeMap<&str, &str>) -> Result<Self> {
        for (path, slot) in &mut self.peers {
            let link = aliases
                .get(path.alias.as_str())
                .ok_or("unmapped required reference")?;
            *slot = PeerSlot::linked(link, path.property.as_str());
        }
        Ok(self)
    }

    pub(super) fn with_single_peer(mut self) -> Result<Self> {
        let mut reads = self.peers.keys();
        if let Some(first) = reads.next()
            && reads.any(|other| other.alias != first.alias)
        {
            return Err("cannot identify multiple peer bindings as one required link".into());
        }
        for (path, key) in &mut self.peers {
            *key = PeerSlot::Plain(peer_key("", path.property.as_str()));
        }
        Ok(self)
    }

    pub(super) fn identify_peers(mut self, roles: &BTreeMap<&str, &str>) -> Self {
        for (path, key) in &mut self.peers {
            let slot = if let Some(role) = roles.get(path.alias.as_str()) {
                peer_key(role, path.property.as_str())
            } else {
                format!("{PEER_KEY_PREFIX}:{}", key.key())
            };
            *key = PeerSlot::Plain(slot);
        }
        self
    }

    pub(super) fn bind_peer(
        &self,
        peer: Option<&Row>,
        inputs: &mut std::borrow::Cow<'_, Row>,
    ) -> Analysis<()> {
        for (path, slot) in &self.peers {
            let value = peer
                .and_then(|row| row.get(slot.field(path)))
                .ok_or("missing required peer field")?;
            inputs.to_mut().insert(slot.key().to_owned(), value.clone());
        }
        Ok(())
    }

    pub(super) fn peer_input(&self, path: &ReadPath) -> Option<&str> {
        self.peers.get(path).map(PeerSlot::key)
    }

    pub(super) fn peer_field<'a>(&'a self, path: &'a ReadPath) -> Option<&'a str> {
        self.peers.get(path).map(|slot| slot.field(path))
    }

    pub(super) fn reference_fields(&self) -> impl Iterator<Item = (Option<&str>, &str)> {
        self.peers.iter().map(|(path, slot)| {
            let link = match slot {
                PeerSlot::Linked { link, .. } => Some(link.as_str()),
                PeerSlot::Plain(_) => None,
            };
            (link, path.property.as_str())
        })
    }

    pub(super) fn read_conversion(&self, path: &ReadPath) -> Option<ReadConversion> {
        self.read_conversions.get(path).copied()
    }

    pub(super) fn has_read_conversions(&self) -> bool {
        !self.read_conversions.is_empty()
    }

    pub(super) fn peer_reads(&self) -> impl Iterator<Item = (&str, &str)> {
        self.peers
            .keys()
            .map(|p| (p.alias.as_str(), p.property.as_str()))
    }

    fn in_row(self, row: &Shape, expected: &CoreType) -> Result<Self> {
        let core = self.facts.admitted();
        for path in &self.reads {
            let field = path.property.as_str();
            let Some(actual) = row.get(field) else {
                return Err(format!("{} reads unknown field {field}", self.id));
            };
            let Some(declared) = core.read_types().get(path) else {
                return Err(format!("{} has an unadmitted row read", self.id));
            };
            if Abs::of(actual)? != Abs::of(declared)? {
                return Err(format!(
                    "{} reads {field} with an incompatible type",
                    self.id
                ));
            }
        }
        let target = Abs::of(expected)?;
        if !within(&Abs::of(&self.output)?, &target) || !within(core.range(), &target) {
            return Err(format!(
                "{} output does not match the declared target type",
                self.id
            ));
        }
        Ok(self)
    }

    fn in_inherited_row(mut self, row: &Shape) -> Result<Self> {
        let core = self.facts.admitted();
        let program = core.program();
        let mut conversions = BTreeMap::new();
        for path in &self.reads {
            let field = path.property.as_str();
            let Some(actual) = row.get(field) else {
                return Err(format!("{} reads unknown field {field}", self.id));
            };
            let Some(declared) = core.read_types().get(path) else {
                return Err(format!("{} has an unadmitted row read", self.id));
            };
            let presence_only = read_types::only_is_some_reads(program, path);
            let conversion = read_types::classify_read(actual, declared, presence_only)
                .map_err(|why| format!("{} reads {field} incompatibly: {why}", self.id))?;
            if conversion != ReadConversion::Exact {
                conversions.insert(path.clone(), conversion);
            }
        }
        if self.output != CoreType::Bool || !within(core.range(), &Abs::Bool) {
            return Err(format!(
                "{} output does not match the declared target type",
                self.id
            ));
        }
        self.read_conversions = conversions;
        Ok(self)
    }

    pub(super) fn read_fields(&self) -> impl Iterator<Item = &str> {
        self.reads.iter().map(|path| path.property.as_str())
    }

    pub(super) fn include_inputs(&self, inputs: &mut Shape) -> Result<()> {
        let program = self.total_program()?;
        for (path, name) in &self.peers {
            let ty = self
                .facts
                .admitted()
                .read_types()
                .get(path)
                .ok_or("missing peer type")?;
            if inputs
                .entry(name.key().to_owned())
                .or_insert_with(|| ty.clone())
                != ty
            {
                return Err("inconsistent peer field types".into());
            }
        }
        let mut valid = true;
        each_op(program, &mut |op| {
            if let Op::Param { param } = op {
                if let Some(slot) = program.params.get(*param) {
                    valid &= inputs
                        .entry(slot.name.clone())
                        .or_insert_with(|| slot.ty.clone())
                        == &slot.ty;
                } else {
                    valid = false;
                }
            }
        });
        valid
            .then_some(())
            .ok_or_else(|| format!("unbound input in {}", self.id))
    }

    pub(super) fn range(&self) -> &Abs {
        self.facts.admitted().range()
    }

    pub(super) fn total_program(&self) -> Result<&norn_ir::v2::core::CoreProgram> {
        if !self.facts.total() {
            return Err(format!("{} is not a total expression", self.id));
        }
        Ok(self.facts.admitted().program())
    }

    pub(super) fn persisted(&self, values: &serde_json::Map<String, Value>) -> Result<Row> {
        let mut row = Row::new();
        let mut error = None;
        crate::v2_ext::law_flow::each_let(self.facts.admitted().program(), &mut |binding| {
            if let Op::Read { path } = &binding.op {
                let key = path.property.as_str();
                let cell = values
                    .get(key)
                    .and_then(|value| norn_ir::RuntimeValue::from_json_text(value.to_string()).ok())
                    .and_then(|value| norn_core::persisted::core(&binding.ty, &value));
                if let Some(value) = cell {
                    row.insert(key.to_owned(), value);
                } else {
                    error = Some(format!(
                        "cannot resolve the installed ontology law input {key}"
                    ));
                }
            }
        });
        error.map_or(Ok(row), Err)
    }

    pub(super) fn eval(&self, before: &Row, input: &Row, fuel: &mut TurnFuel) -> Analysis<Cell> {
        let core = self.facts.admitted();
        let params = core
            .program()
            .params
            .iter()
            .map(|param| {
                input
                    .get(&param.name)
                    .cloned()
                    .ok_or_else(|| format!("missing input {}", param.name))
            })
            .collect::<Result<_>>()?;
        let mut reads = BTreeMap::new();
        for path in &self.reads {
            let cell = before
                .get(&path.property.0)
                .ok_or_else(|| format!("missing field {}", path.property.0))?;
            if let Some(value) = unwrap_read(cell) {
                reads.insert(path.clone(), value.clone());
            }
        }
        for (path, slot) in &self.peers {
            let key = slot.key();
            let cell = input
                .get(key)
                .ok_or_else(|| format!("missing peer input {key}"))?;
            if let Some(value) = unwrap_read(cell) {
                reads.insert(path.clone(), value.clone());
            }
        }
        let args = ValidatedInputs::new(core, params, reads).map_err(|why| why.to_string())?;
        let limit = core.budget().min(fuel.remaining());
        if limit == 0 {
            return Err(FUEL_ERROR.into());
        }
        let report = eval_with_budget(core, &args, limit).map_err(|why| why.to_string())?;
        let used = if report.exit == EvalExit::OutOfFuel {
            limit
        } else {
            report.fuel_used.max(1)
        };
        fuel.charge(used).map_err(|_err| FUEL_ERROR)?;
        match report.exit {
            EvalExit::Value(cell) => Abs::rule_output(&self.output, cell).ok_or_else(|| {
                format!("{} returned a value outside its declared output", self.id).into()
            }),
            EvalExit::Trap(_) => Err("a Core evaluation traps on a declared case".into()),
            EvalExit::OutOfFuel if limit < core.budget() => Err(FUEL_ERROR.into()),
            EvalExit::OutOfFuel => Err(Incomplete {
                reason: format!(
                    "{} exhausted the {limit}-unit rule budget on a declared input",
                    self.id
                ),
                fuel_witness: Some(json!({
                    "scope":"core_rule_input", "ruleId":self.id, "budget":limit,
                    "costBound":core.report().cost_bound, "exit":"out_of_fuel",
                    "row":display(before), "input":display(input)
                })),
            }),
        }
    }

    pub(super) fn test(&self, before: &Row, input: &Row, fuel: &mut TurnFuel) -> Analysis<bool> {
        if let Cell::Bool(value) = self.eval(before, input, fuel)? {
            return Ok(value);
        }
        Err("expected a boolean Core predicate".into())
    }
}
