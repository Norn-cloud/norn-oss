use std::collections::{BTreeMap, BTreeSet};

use norn_core::Dec;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::{CoreType, DecimalTy};
use serde_json::Value;

use crate::obligations::frame_core::{
    TypeRelation, WriteTargetKind, WriterCoverage, frame_preservation_holds, is_subtype_or_equal,
    writer_effective_mask, writer_is_open, writer_matches_subject,
};

use super::{array, at};

pub struct Written {
    pub label: LabelSet,
    pub program: Option<CoreProgram>,
    pub output: Option<CoreType>,
}

pub type Writes = BTreeMap<(String, String), Written>;

pub fn register_receipt_write(writes: &mut Writes, binding: &str, property: &str) {
    writes
        .entry((binding.to_owned(), property.to_owned()))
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

#[must_use]
pub fn canonical_declassify_rule(rule: &str) -> Option<(&str, &str)> {
    let (marking, purpose) = rule.split_once('/')?;
    (!marking.is_empty() && !purpose.is_empty() && !purpose.contains('/'))
        .then_some((marking, purpose))
}

pub(crate) fn entity_object_shape(payload: &Value) -> Option<(String, Value)> {
    let object_type = payload.get("objectType")?;
    let name = at(object_type, "/name").as_str()?.to_owned();
    let mut properties = serde_json::Map::new();
    for prop in array(at(object_type, "/properties")) {
        if let Some(id) = at(prop, "/id").as_str() {
            properties.insert(id.to_owned(), prop.clone());
        }
    }
    let mut links = serde_json::Map::new();
    for link in array(at(object_type, "/links")) {
        if let Some(id) = at(link, "/id").as_str() {
            links.insert(id.to_owned(), link.clone());
        }
    }
    let mut shape = serde_json::Map::new();
    shape.insert("name".to_owned(), Value::String(name.clone()));
    if let Some(markings) = object_type.get("markings") {
        shape.insert("markings".to_owned(), markings.clone());
    }
    if let Some(lifecycles) = object_type.get("lifecycles") {
        shape.insert("lifecycles".to_owned(), lifecycles.clone());
    }
    if let Some(naming_series) = object_type.get("namingSeries") {
        shape.insert("namingSeries".to_owned(), naming_series.clone());
    }
    if let Some(identity) = object_type.get("identity") {
        shape.insert("identity".to_owned(), identity.clone());
    }
    shape.insert("properties".to_owned(), Value::Object(properties));
    shape.insert("links".to_owned(), Value::Object(links));
    Some((name, Value::Object(shape)))
}

pub(crate) fn bad_timezones(ext: &Value) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (slot, id_ptr, suffix) in [
        ("action", "/contract/actionId", "/action/timezone"),
        ("object", "/name", "/object/timezone"),
    ] {
        let Some(decl) = ext.get(slot) else {
            continue;
        };
        let raw = at(decl, "/timezone");
        if raw.is_null() {
            continue;
        }
        let name = at(decl, id_ptr).as_str().unwrap_or_default();
        let Some(tz) = raw.as_str() else {
            out.push((
                suffix,
                format!("{name}: timezone must be an IANA timezone string"),
            ));
            continue;
        };
        if norn_expr::temporal::validate_timezone(tz).is_err() {
            out.push((
                suffix,
                format!(
                    "{name}: timezone {tz:?} is not present in the pinned IANA timezone database"
                ),
            ));
        }
    }
    out
}

pub struct Binding<'a> {
    pub name: &'a str,
    pub object_type: &'a str,
    pub group: &'a str,
    pub produced: bool,
}

pub struct LinkWrite<'a> {
    pub alias: &'a str,
    pub link: &'a str,
    pub target: Option<&'a str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bindings {
    produced: BTreeMap<String, bool>,
    groups: BTreeMap<String, String>,
    targets: BTreeMap<(String, String), String>,
    stable: bool,
}

enum Source<'w> {
    Written(&'w Written),
    Unchanged(ReadPath),
}

impl Bindings {
    #[must_use]
    pub fn new(
        bindings: &[Binding<'_>],
        writes: &[LinkWrite<'_>],
        links_of: &dyn Fn(&str) -> Vec<(String, String)>,
    ) -> Self {
        let produced: BTreeMap<String, bool> = bindings
            .iter()
            .map(|binding| (binding.name.to_owned(), binding.produced))
            .collect();
        let groups: BTreeMap<String, String> = bindings
            .iter()
            .map(|binding| (binding.name.to_owned(), binding.group.to_owned()))
            .collect();
        let aliases = |a: &str, b: &str| {
            a == b
                || (produced.get(a) == Some(&false)
                    && produced.get(b) == Some(&false)
                    && groups.contains_key(a)
                    && groups.get(a) == groups.get(b))
        };
        let mut explicit: BTreeMap<(String, String), Option<String>> = BTreeMap::new();
        for write in writes {
            let conflicting = writes
                .iter()
                .filter(|other| other.link == write.link && aliases(other.alias, write.alias))
                .count()
                > 1;
            let named = (!conflicting)
                .then_some(write.target)
                .flatten()
                .filter(|name| produced.contains_key(*name));
            explicit
                .entry((write.alias.to_owned(), write.link.to_owned()))
                .and_modify(|slot| *slot = None)
                .or_insert_with(|| named.map(str::to_owned));
        }
        let mut targets = BTreeMap::new();
        for binding in bindings.iter().filter(|binding| binding.produced) {
            for (link, object_type) in links_of(binding.object_type) {
                let key = (binding.name.to_owned(), link);
                if explicit.contains_key(&key) {
                    continue;
                }
                let mut found = bindings
                    .iter()
                    .filter(|other| !other.produced && other.object_type == object_type);
                if let (Some(other), None) = (found.next(), found.next()) {
                    targets.insert(key, other.name.to_owned());
                }
            }
        }
        for (key, target) in explicit {
            if let Some(target) = target {
                targets.insert(key, target);
            }
        }
        let stable = writes
            .iter()
            .all(|write| produced.get(write.alias) == Some(&true));
        Self {
            produced,
            groups,
            targets,
            stable,
        }
    }

    fn may_alias(&self, a: &str, b: &str) -> bool {
        a == b
            || (self.produced.get(a) == Some(&false)
                && self.produced.get(b) == Some(&false)
                && self.groups.contains_key(a)
                && self.groups.get(a) == self.groups.get(b))
    }

    #[must_use]
    pub(super) fn of_action(action: &Value, world: &super::World) -> Self {
        fn text<'v>(value: &'v Value, pointer: &str) -> &'v str {
            at(value, pointer).as_str().unwrap_or_default()
        }
        let bindings: Vec<Binding<'_>> = array(at(action, "/contract/bindings"))
            .iter()
            .map(|binding| {
                let object_type = text(binding, "/objectType");
                Binding {
                    name: text(binding, "/name"),
                    object_type,
                    group: object_type,
                    produced: text(binding, "/mode") == "produce",
                }
            })
            .collect();
        let writes: Vec<LinkWrite<'_>> = array(at(action, "/linkWrites"))
            .iter()
            .map(|write| LinkWrite {
                alias: text(write, "/alias"),
                link: text(write, "/link"),
                target: at(write, "/targetBinding")
                    .as_str()
                    .filter(|_| at(write, "/rule").is_null()),
            })
            .collect();
        let links_of = |object_type: &str| {
            let mut out = BTreeMap::new();
            for object in world.shapes(object_type) {
                for (link, decl) in at(object, "/links").as_object().into_iter().flatten() {
                    if let Some(target) = at(decl, "/target").as_str() {
                        out.entry(link.clone()).or_insert_with(|| target.to_owned());
                    }
                }
            }
            out.into_iter().collect()
        };
        Self::new(&bindings, &writes, &links_of)
    }

    fn source<'w>(
        &self,
        path: &ReadPath,
        (trigger, binding): (&str, &str),
        writes: &'w Writes,
    ) -> Option<Source<'w>> {
        if path.alias != trigger {
            return None;
        }
        let (alias, hops) = match path.hops.split_first() {
            None => (binding, &[][..]),
            Some((link, rest)) => {
                let key = (binding.to_owned(), link.as_str().to_owned());
                (self.targets.get(&key)?.as_str(), rest)
            }
        };
        let property = path.property.as_str();
        let aliased_write = writes.keys().any(|(other, prop)| {
            other != alias && prop == property && self.may_alias(alias, other)
        });
        if hops.is_empty()
            && !aliased_write
            && (alias == binding || self.produced.get(alias) == Some(&true))
            && let Some(written) = writes.get(&(alias.to_owned(), property.to_owned()))
        {
            return Some(Source::Written(written));
        }
        let unchanged = alias != binding
            && self.produced.get(alias) == Some(&false)
            && (hops.is_empty() || self.stable)
            && !writes.keys().any(|(_, written)| written == property);
        let read = ReadPath {
            alias: alias.to_owned(),
            hops: hops.to_vec(),
            property: path.property.clone(),
        };
        unchanged.then_some(Source::Unchanged(read))
    }
}

fn written_aliases(action: &Value) -> impl Iterator<Item = &str> {
    array(at(action, "/linkWrites"))
        .iter()
        .filter_map(|write| at(write, "/alias").as_str())
        .chain(
            array(at(action, "/writes"))
                .iter()
                .filter_map(|write| at(write, "/binding").as_str()),
        )
        .chain(at(action, "/acceptReceipt/binding").as_str())
}

pub(crate) fn consistent_write_bindings(action: &Value) -> bool {
    let mut bindings = BTreeMap::new();
    for row in array(at(action, "/contract/bindings")) {
        let (Some(name), Some(object)) =
            (at(row, "/name").as_str(), at(row, "/objectType").as_str())
        else {
            return false;
        };
        if bindings.insert(name, object).is_some() {
            return false;
        }
    }
    let matches = |entry: &Value, path: &str| {
        at(entry, path).as_str().is_some_and(|alias| {
            bindings
                .get(alias)
                .is_some_and(|&bound| at(entry, "/objectType").as_str() == Some(bound))
        })
    };
    array(at(action, "/writes"))
        .iter()
        .all(|w| matches(w, "/binding"))
        && array(at(action, "/linkWrites"))
            .iter()
            .all(|w| matches(w, "/alias"))
        && (at(action, "/acceptReceipt").is_null()
            || at(action, "/acceptReceipt/binding")
                .as_str()
                .is_some_and(|name| bindings.contains_key(name)))
}

pub(crate) fn written(action: &Value) -> BTreeSet<(&str, &str)> {
    let sources: BTreeSet<_> = written_aliases(action).collect();
    array(at(action, "/contract/bindings"))
        .iter()
        .filter_map(|row| {
            let name = at(row, "/name").as_str()?;
            if at(row, "/mode").as_str() == Some("pin") && !sources.contains(name) {
                return None;
            }
            Some((name, at(row, "/objectType").as_str()?))
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Atom {
    Read(ReadPath),
    Param(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Linear {
    terms: BTreeMap<Atom, i128>,
    mantissa: i128,
    scale: u8,
}

impl Linear {
    fn atom(atom: Atom) -> Self {
        Self {
            terms: BTreeMap::from([(atom, 1)]),
            ..Self::default()
        }
    }

    fn constant(value: Dec) -> Self {
        Self {
            mantissa: value.mantissa(),
            scale: value.scale(),
            ..Self::default()
        }
    }

    fn plus(mut self, other: &Self, sign: i128) -> Option<Self> {
        for (atom, coefficient) in &other.terms {
            let slot = self.terms.entry(atom.clone()).or_insert(0);
            *slot = slot.checked_add(coefficient.checked_mul(sign)?)?;
        }
        self.terms.retain(|_, coefficient| *coefficient != 0);
        let scale = self.scale.max(other.scale);
        let lhs = rescale(self.mantissa, self.scale, scale)?;
        let rhs = rescale(other.mantissa, other.scale, scale)?.checked_mul(sign)?;
        self.mantissa = lhs.checked_add(rhs)?;
        self.scale = scale;
        Some(self)
    }

    fn is_zero(&self) -> bool {
        self.terms.is_empty() && self.mantissa == 0
    }
}

fn rescale(mantissa: i128, from: u8, to: u8) -> Option<i128> {
    mantissa.checked_mul(10_i128.checked_pow(u32::from(to.checked_sub(from)?))?)
}

fn op_of(block: &Block, id: ValueId) -> Option<&Op> {
    block
        .lets
        .iter()
        .find(|binding| binding.id == id)
        .map(|binding| &binding.op)
}

fn linear(
    core: &CoreProgram,
    id: ValueId,
    allow_params: bool,
    read: &dyn Fn(&ReadPath) -> Option<Linear>,
) -> Option<Linear> {
    match op_of(&core.body, id)? {
        Op::Const {
            value: Literal::Int(value),
        } => Dec::new(i128::from(*value), 0).map(Linear::constant),
        Op::Const {
            value: Literal::Decimal(value),
        } => Dec::parse(value.as_str()).map(Linear::constant),
        Op::Param { param } if allow_params => Some(Linear::atom(Atom::Param(
            core.params.get(*param)?.name.clone(),
        ))),
        Op::Read { path } => read(path),
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            linear(core, *value, allow_params, read)
        }
        Op::Un {
            fun: UnOp::Neg,
            arg,
        } => Linear::default().plus(&linear(core, *arg, allow_params, read)?, -1),
        Op::Bin {
            fun: fun @ (BinOp::Add | BinOp::Sub),
            lhs,
            rhs,
        } => {
            let sign = if *fun == BinOp::Add { 1 } else { -1 };
            linear(core, *lhs, allow_params, read)?
                .plus(&linear(core, *rhs, allow_params, read)?, sign)
        }
        Op::Const { .. }
        | Op::Param { .. }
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

fn ty_of(block: &Block, id: ValueId) -> Option<&CoreType> {
    block
        .lets
        .iter()
        .find(|binding| binding.id == id)
        .map(|binding| &binding.ty)
}

fn dec_covers(outer: &DecimalTy, inner: &DecimalTy) -> bool {
    let Some(((olo, ohi), (ilo, ihi))) = Dec::parse(outer.lo.as_str())
        .zip(Dec::parse(outer.hi.as_str()))
        .zip(Dec::parse(inner.lo.as_str()).zip(Dec::parse(inner.hi.as_str())))
    else {
        return false;
    };
    let cmp = |a: Dec, b: Dec| {
        let scale = a.scale().max(b.scale());
        rescale(a.mantissa(), a.scale(), scale)
            .zip(rescale(b.mantissa(), b.scale(), scale))
            .map(|(x, y)| x.cmp(&y))
    };
    outer.scale == inner.scale
        && cmp(olo, ilo).is_some_and(|ord| !ord.is_gt())
        && cmp(ohi, ihi).is_some_and(|ord| !ord.is_lt())
}

fn ty_covers(outer: &CoreType, inner: &CoreType) -> bool {
    if outer == inner {
        return true;
    }
    match (outer, inner) {
        (CoreType::Option { inner: o }, CoreType::Option { inner: i }) => ty_covers(o, i),
        (CoreType::Option { inner: o }, i) => ty_covers(o, i),
        (CoreType::Int(o), CoreType::Int(i)) => o.lo <= i.lo && o.hi >= i.hi,
        (CoreType::Decimal(o), CoreType::Decimal(i)) => dec_covers(o, i),
        (CoreType::Quantity(o), CoreType::Quantity(i)) => {
            o.unit == i.unit && dec_covers(&o.amount, &i.amount)
        }
        (CoreType::Text { max_bytes: o }, CoreType::Text { max_bytes: i }) => o >= i,
        (CoreType::Enum { values: o }, CoreType::Enum { values: i }) => i.is_subset(o),
        _ => false,
    }
}

pub(super) fn each_let<'a>(core: &'a CoreProgram, visit: &mut impl FnMut(&'a Let)) {
    fn walk<'a>(block: &'a Block, visit: &mut impl FnMut(&'a Let)) {
        for binding in &block.lets {
            visit(binding);
            match &binding.op {
                Op::If {
                    then, otherwise, ..
                } => {
                    walk(then, visit);
                    walk(otherwise, visit);
                }
                Op::Fold { step, .. } | Op::AgreeBy { step, .. } => walk(step, visit),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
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
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }
    walk(&core.body, visit);
    for table in core.tables.iter() {
        for arm in table.arms.iter() {
            walk(&arm.body, visit);
            if let Some(guard) = &arm.guard {
                walk(guard, visit);
            }
        }
    }
}

#[must_use]
pub fn holds(
    law: &CoreProgram,
    (trigger, binding): (&str, &str),
    writes: &Writes,
    shape: &Bindings,
) -> bool {
    let mut accounted = law.params.is_empty();
    let mut unchanged_reads: Vec<(ReadPath, &CoreType)> = Vec::new();
    let mut covered_reads: BTreeMap<ReadPath, Vec<&CoreType>> = BTreeMap::new();
    each_let(law, &mut |let_binding| match &let_binding.op {
        Op::Param { .. } | Op::Exists { .. } | Op::ReadSetting { .. } => accounted = false,
        Op::Read { path } => match shape.source(path, (trigger, binding), writes) {
            Some(Source::Written(written)) => {
                let Some(program) = written.program.as_ref() else {
                    accounted = false;
                    return;
                };
                let Some(result_ty) = ty_of(&program.body, program.body.result) else {
                    accounted = false;
                    return;
                };
                let covered = ty_covers(&let_binding.ty, result_ty)
                    || matches!(&written.output, Some(out) if ty_covers(&let_binding.ty, out));
                if !covered {
                    accounted = false;
                    return;
                }
                each_let(program, &mut |inner| {
                    if let Op::Read { path } = &inner.op {
                        covered_reads
                            .entry(path.clone())
                            .or_default()
                            .push(&inner.ty);
                    }
                });
            }
            Some(Source::Unchanged(canonical)) => {
                unchanged_reads.push((canonical, &let_binding.ty));
            }
            None => accounted = false,
        },
        Op::Const { .. }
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
        | Op::Declassify { .. }
        | Op::Endorse { .. } => {}
    });
    accounted &= unchanged_reads.iter().all(|(path, law_ty)| {
        covered_reads
            .get(path)
            .is_some_and(|tys| tys.iter().any(|write_ty| ty_covers(law_ty, write_ty)))
    });
    let read = |path: &ReadPath| match shape.source(path, (trigger, binding), writes)? {
        Source::Written(written) => {
            let program = written.program.as_ref()?;
            linear(program, program.body.result, true, &|inner: &ReadPath| {
                Some(Linear::atom(Atom::Read(inner.clone())))
            })
        }
        Source::Unchanged(path) => Some(Linear::atom(Atom::Read(path))),
    };
    accounted && always(law, law.body.result, &read)
}

fn collect_direct_reads<'a>(law: &'a CoreProgram, trigger: &str) -> (bool, Vec<&'a str>) {
    let mut direct_only = law.params.is_empty();
    let mut reads = BTreeSet::new();
    super::each_op(law, &mut |op| match op {
        Op::Param { .. } | Op::Exists { .. } | Op::ReadSetting { .. } => direct_only = false,
        Op::Read { path } => {
            if path.alias == trigger && path.hops.is_empty() {
                reads.insert(path.property.as_str());
            } else {
                direct_only = false;
            }
        }
        Op::Const { .. }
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
        | Op::Declassify { .. }
        | Op::Endorse { .. } => {}
    });
    (direct_only, reads.into_iter().collect())
}

#[must_use]
pub fn framed(
    law: &CoreProgram,
    (trigger, binding): (&str, &str),
    writes: &Writes,
    shape: &Bindings,
) -> bool {
    let (direct_only, fields) = collect_direct_reads(law, trigger);
    let mut chunks = fields.chunks(64).peekable();
    loop {
        let slice = chunks.next().unwrap_or_default();
        let mut law_reads_mask = 0_u64;
        for bit in 0..slice.len() {
            if let Ok(shift) = u32::try_from(bit)
                && let Some(mask) = 1_u64.checked_shl(shift)
            {
                law_reads_mask |= mask;
            }
        }
        let mut has_open = false;
        let mut has_matching = false;
        let mut writer_writes_mask = 0_u64;
        for (other, prop) in writes.keys() {
            let relation = if other.as_str() == binding {
                TypeRelation::Same
            } else if shape.may_alias(binding, other) {
                TypeRelation::Lineage
            } else {
                TypeRelation::Disjoint
            };
            let matches_subject = is_subtype_or_equal(relation);
            let writes_mask = slice
                .binary_search(&prop.as_str())
                .ok()
                .and_then(|bit| u32::try_from(bit).ok())
                .and_then(|shift| 1_u64.checked_shl(shift))
                .unwrap_or_default();
            let target = WriteTargetKind::ClosedExact {
                is_subtype_or_equal: matches_subject,
                writes_mask,
            };
            has_open |= writer_is_open(target);
            has_matching |= writer_matches_subject(target);
            writer_writes_mask |= writer_effective_mask(target);
        }
        if shape.produced.get(binding) != Some(&false) {
            let target = WriteTargetKind::ClosedWholeObject {
                is_subtype_or_equal: true,
            };
            has_open |= writer_is_open(target);
            has_matching |= writer_matches_subject(target);
            writer_writes_mask |= writer_effective_mask(target);
        }
        if !direct_only {
            let target = WriteTargetKind::OpenWriteAll;
            has_open |= writer_is_open(target);
            has_matching |= writer_matches_subject(target);
            writer_writes_mask |= writer_effective_mask(target);
        }
        let coverage = if has_open {
            WriterCoverage::HasOpenWriter
        } else if has_matching {
            WriterCoverage::ClosedMatching
        } else {
            WriterCoverage::NoneMatching
        };
        if !frame_preservation_holds(law_reads_mask, writer_writes_mask, coverage) {
            return false;
        }
        if chunks.peek().is_none() {
            return true;
        }
    }
}

fn always(core: &CoreProgram, id: ValueId, read: &dyn Fn(&ReadPath) -> Option<Linear>) -> bool {
    match op_of(&core.body, id) {
        Some(Op::Const {
            value: Literal::Bool(true),
        }) => true,
        Some(Op::Bin {
            fun: BinOp::And,
            lhs,
            rhs,
        }) => always(core, *lhs, read) && always(core, *rhs, read),
        Some(Op::Bin {
            fun: BinOp::Eq | BinOp::Le | BinOp::Ge,
            lhs,
            rhs,
        }) => linear(core, *lhs, false, read)
            .zip(linear(core, *rhs, false, read))
            .and_then(|(lhs, rhs)| lhs.plus(&rhs, -1))
            .is_some_and(|difference| difference.is_zero()),
        _ => false,
    }
}
