#![doc = " What a law governing a row an action writes reads in the post-state."]
#![doc = ""]
#![doc = " The kernel evaluates every law of a written row over the post-state, so a"]
#![doc = " law's read of a property the same action writes on that row yields exactly"]
#![doc = " the value of that write's program: its label is the write program's label,"]
#![doc = " not the property's declared marking (which bounds only stored values the"]
#![doc = " action did not compute). A law whose every read is such a write and whose"]
#![doc = " body is a linear identity over the write programs (`a + (b - a) == b`)"]
#![doc = " holds on every post-state, so whether it holds depends on nothing. A read"]
#![doc = " through a link the action sets resolves to the row the link's target"]
#![doc = " binding names (`Bindings`), and a law of an existing row reading none of"]
#![doc = " the properties the action writes on it keeps its pre-state value"]
#![doc = " ([`framed`])."]

use std::collections::{BTreeMap, BTreeSet};

use norn_core::Dec;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::{CoreType, DecimalTy};
use serde_json::Value;

use super::{array, at};

#[doc = " One property an action writes on one binding: the label of the value it"]
#[doc = " stores and, when a single program writes it, that program and its declared"]
#[doc = " output type (enforced before the write commits)."]
pub struct Written {
    pub label: LabelSet,
    pub program: Option<CoreProgram>,
    pub output: Option<CoreType>,
}

#[doc = " Every `(binding, property)` an action writes."]
pub type Writes = BTreeMap<(String, String), Written>;

#[doc = " Parse a canonical `\"<marking>/<purpose>\"` declassification rule id: both"]
#[doc = " sides non-empty and `<purpose>` free of extra `'/'`."]
#[must_use]
pub fn canonical_declassify_rule(rule: &str) -> Option<(&str, &str)> {
    let (marking, purpose) = rule.split_once('/')?;
    (!marking.is_empty() && !purpose.is_empty() && !purpose.contains('/'))
        .then_some((marking, purpose))
}

#[doc = " Project a v1/base `payload.objectType` into the map shape `World` reads for"]
#[doc = " object markings, property markings, and link targets."]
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

#[doc = " Validate any `timezone` field declared on `ext`'s `action` or `object`"]
#[doc = " against the pinned offline IANA timezone database."]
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

#[doc = " One binding of an action: its name, object type, aliasing group (object"]
#[doc = " type statically; concrete row key at runtime) and whether it produces its"]
#[doc = " row."]
pub struct Binding<'a> {
    pub name: &'a str,
    pub object_type: &'a str,
    pub group: &'a str,
    pub produced: bool,
}

#[doc = " One link an action writes: `alias.link` set to the row `target` binds,"]
#[doc = " or to a computed id when `target` is `None`."]
pub struct LinkWrite<'a> {
    pub alias: &'a str,
    pub link: &'a str,
    pub target: Option<&'a str>,
}

#[doc = " The bindings of one action and the binding each `(binding, link)` targets"]
#[doc = " once it commits."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bindings {
    produced: BTreeMap<String, bool>,
    groups: BTreeMap<String, String>,
    targets: BTreeMap<(String, String), String>,
    #[doc = " Every link the action writes starts at a row it produces, so no stored"]
    #[doc = " row's links change."]
    stable: bool,
}

#[doc = " What a law's read of the post-state is: a property the action writes, or"]
#[doc = " a pre-state read the action leaves unchanged."]
enum Source<'w> {
    Written(&'w Written),
    Unchanged(ReadPath),
}

impl Bindings {
    #[doc = " Each produced row links to the one non-produced binding of each of its"]
    #[doc = " links' target type, unless the action writes that link itself; an"]
    #[doc = " explicit link write targets its named binding. `links_of` lists the"]
    #[doc = " `(link, target type)` of an object type."]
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

    #[doc = " The bindings and link writes of a v2 `action` declaration, each"]
    #[doc = " object type's links read from `objects`."]
    #[must_use]
    pub(crate) fn of_action(action: &Value, objects: &BTreeMap<String, Value>) -> Self {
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
            let mut out = Vec::new();
            let Some(object) = objects.get(object_type) else {
                return out;
            };
            for (link, decl) in at(object, "/links").as_object().into_iter().flatten() {
                if let Some(target) = at(decl, "/target").as_str() {
                    out.push((link.clone(), target.to_owned()));
                }
            }
            out
        };
        Self::new(&bindings, &writes, &links_of)
    }

    #[doc = " What `path`, read by a law on the row `binding` names, is in the"]
    #[doc = " post-state: the write of a property the action writes on the row it"]
    #[doc = " reaches with no further hop, or the pre-state read of a non-produced"]
    #[doc = " row a link the action sets reaches when nothing the action writes can"]
    #[doc = " change it (no binding writes that property, and no stored row's link"]
    #[doc = " changes when the read hops on)."]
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

#[doc = " Every `(binding, object type)` a v2 `action` declaration consumes,"]
#[doc = " produces or writes."]
pub(crate) fn written(action: &Value) -> BTreeSet<(&str, &str)> {
    let sources: BTreeSet<_> = array(at(action, "/linkWrites"))
        .iter()
        .filter_map(|write| at(write, "/alias").as_str())
        .collect();
    let bindings = array(at(action, "/contract/bindings"))
        .iter()
        .filter(|binding| {
            at(binding, "/mode").as_str() != Some("pin")
                || at(binding, "/name")
                    .as_str()
                    .is_some_and(|name| BTreeSet::contains(&sources, name))
        });
    bindings
        .chain(array(at(action, "/writes")))
        .filter_map(|entry| {
            let binding = at(entry, "/name")
                .as_str()
                .or_else(|| at(entry, "/binding").as_str())?;
            Some((binding, at(entry, "/objectType").as_str()?))
        })
        .collect()
}

#[doc = " A value of the action's pre-state or input."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Atom {
    Read(ReadPath),
    Param(String),
}

#[doc = " `constant + Σ coefficient · atom`, exactly."]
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

    #[doc = " `self + sign · other`, or `None` when a coefficient overflows."]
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

#[doc = " The value `id` of `core`'s top-level block as a linear form, reading"]
#[doc = " through `read`; `None` outside `+`, `-`, negation, constants, inputs and"]
#[doc = " declassification."]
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
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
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
                Op::Fold { step, .. } => walk(step, visit),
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

#[doc = " Whether `law`, evaluated on the row `binding` names, holds on every"]
#[doc = " post-state of an action writing `writes`: every `Op` anywhere in it"]
#[doc = " (including unreferenced `lets`, nested blocks and match tables) reads a"]
#[doc = " post-state value `shape` resolves with `CoreType` covering the write"]
#[doc = " program's output or participating read type, with no parameters, settings"]
#[doc = " or existence probes, and its result is a conjunction of `==`, `<=` or `>=`"]
#[doc = " comparisons whose sides are equal linear forms once each read is replaced"]
#[doc = " by the program that writes it or its unchanged pre-state read. A write"]
#[doc = " that traps never commits, so only the law itself must be total."]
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
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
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

#[doc = " Whether `law`, governing the existing row `binding` names, reads only"]
#[doc = " direct properties of that row the action does not write (through `binding`"]
#[doc = " or any binding that may alias it), with no parameters, settings, existence"]
#[doc = " probes or links: its post-state value is its pre-state value, so the action"]
#[doc = " neither changes nor depends on it."]
#[must_use]
pub fn framed(
    law: &CoreProgram,
    (trigger, binding): (&str, &str),
    writes: &Writes,
    shape: &Bindings,
) -> bool {
    let mut unchanged = law.params.is_empty() && shape.produced.get(binding) == Some(&false);
    super::each_op(law, &mut |op| match op {
        Op::Param { .. } | Op::Exists { .. } | Op::ReadSetting { .. } => unchanged = false,
        Op::Read { path } => {
            let prop = path.property.as_str();
            let direct = path.alias == trigger && path.hops.is_empty();
            let written = writes
                .keys()
                .any(|(other, key)| key == prop && shape.may_alias(binding, other));
            unchanged &= direct && !written;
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
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. } => {}
    });
    unchanged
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
