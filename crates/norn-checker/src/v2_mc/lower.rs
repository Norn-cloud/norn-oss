use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::idx::IdxVec;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::{DerivedAggregate, ReversalSpec};
use norn_ir::{ArtifactEnvelope, Lifecycle, ObjectTypeName, PropertyId, TransitionId};
use norn_mc::{FieldDomain, FieldValue, LifecycleModel, McProgram};
use serde_json::Value;

use super::{Act, Exact, Kind, Law, MAX_INT_VALUES, MILLIS_PER_TICK, SkipReason, SkippedLaw};
use crate::v2_ext::{EXT, array, at, decode};

#[derive(Default)]
struct TypeHierarchy {
    objects: BTreeSet<ObjectTypeName>,
    extends: BTreeMap<ObjectTypeName, ObjectTypeName>,
    implements: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    iface_extends: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
}

impl TypeHierarchy {
    fn from_pool(pool: &[(&ArtifactEnvelope, Value)]) -> Self {
        let mut h = Self::default();
        for (_, payload) in pool {
            if let Some(iface_name) = at(payload, "/interface/name").as_str() {
                let entry = h
                    .iface_extends
                    .entry(ObjectTypeName(iface_name.to_owned()))
                    .or_default();
                for parent in array(at(payload, "/interface/extends")) {
                    if let Some(parent_name) = parent.as_str() {
                        entry.insert(ObjectTypeName(parent_name.to_owned()));
                    }
                }
            }
            let ext = at(payload, EXT);
            let Some(name) = at(payload, "/objectType/name")
                .as_str()
                .or_else(|| at(ext, "/object/name").as_str())
            else {
                continue;
            };
            let ty = ObjectTypeName(name.to_owned());
            h.objects.insert(ty.clone());
            if let Some(parent) = at(payload, "/objectType/extends")
                .as_str()
                .or_else(|| at(ext, "/object/extends").as_str())
            {
                h.extends
                    .insert(ty.clone(), ObjectTypeName(parent.to_owned()));
            }
            let ifaces = h.implements.entry(ty).or_default();
            for iface in array(at(payload, "/objectType/implements"))
                .iter()
                .chain(array(at(ext, "/object/implements")))
            {
                if let Some(iface_name) = iface.as_str() {
                    ifaces.insert(ObjectTypeName(iface_name.to_owned()));
                }
            }
        }
        h
    }

    fn ancestors(&self, ty: &ObjectTypeName) -> Vec<ObjectTypeName> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cur = Some(ty.clone());
        while let Some(next) = cur {
            if !seen.insert(next.clone()) {
                break;
            }
            let parent = self.extends.get(&next).cloned();
            out.push(next);
            cur = parent;
        }
        out
    }

    fn descendants(&self, base: &ObjectTypeName) -> BTreeSet<ObjectTypeName> {
        let mut out = BTreeSet::from([base.clone()]);
        for candidate in &self.objects {
            if self.ancestors(candidate).iter().any(|anc| anc == base) {
                out.insert(candidate.clone());
            }
        }
        out
    }

    fn supertypes(&self, ty: &ObjectTypeName) -> BTreeSet<ObjectTypeName> {
        let mut out = BTreeSet::new();
        let mut pending = Vec::new();
        for (idx, anc) in self.ancestors(ty).into_iter().enumerate() {
            if idx > 0 {
                out.insert(anc.clone());
            }
            if let Some(ifaces) = self.implements.get(&anc) {
                pending.extend(ifaces.iter().cloned());
            }
        }
        while let Some(iface) = pending.pop() {
            if out.insert(iface.clone())
                && let Some(parents) = self.iface_extends.get(&iface)
            {
                pending.extend(parents.iter().cloned());
            }
        }
        out
    }
}

#[derive(Default)]
pub(super) struct KernelMeta {
    kernel_fields: BTreeMap<ObjectTypeName, BTreeSet<PropertyId>>,
    opaque_kernel: BTreeSet<ObjectTypeName>,
    kernel_active: BTreeSet<ObjectTypeName>,
    kernel_supertypes: BTreeSet<ObjectTypeName>,
    affects: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    malformed_artifacts: Vec<String>,
}

impl KernelMeta {
    pub(super) fn from_pool(pool: &[(&ArtifactEnvelope, Value)]) -> Self {
        let has_specs = pool.iter().any(|(_, payload)| {
            let ext = at(payload, EXT);
            !at(ext, "/derivedAggregates").is_null() || !at(ext, "/reversal").is_null()
        });
        if !has_specs {
            return Self::default();
        }
        let hierarchy = TypeHierarchy::from_pool(pool);
        let mut meta = Self::default();
        for (artifact, payload) in pool {
            let ext = at(payload, EXT);
            let obj_name = at(payload, "/objectType/name")
                .as_str()
                .or_else(|| at(ext, "/object/name").as_str());
            let id = artifact.artifact_id.as_str();
            meta.index_aggregates(id, ext, obj_name, &hierarchy);
            meta.index_reversal(id, ext, obj_name, &hierarchy);
        }
        meta.close_affects();
        meta.finalize_supertypes(&hierarchy);
        meta
    }

    fn record_malformed(
        &mut self,
        artifact_id: &str,
        obj_name: Option<&str>,
        hierarchy: &TypeHierarchy,
    ) {
        if !self.malformed_artifacts.iter().any(|id| id == artifact_id) {
            self.malformed_artifacts.push(artifact_id.to_owned());
        }
        if let Some(name) = obj_name {
            for desc in hierarchy.descendants(&ObjectTypeName(name.to_owned())) {
                self.kernel_active.insert(desc.clone());
                self.opaque_kernel.insert(desc);
            }
        }
    }

    fn record_kernel_field(
        &mut self,
        owner: &ObjectTypeName,
        property: &PropertyId,
        hierarchy: &TypeHierarchy,
    ) {
        self.kernel_fields
            .entry(owner.clone())
            .or_default()
            .insert(property.clone());
        for sup in hierarchy.supertypes(owner) {
            self.kernel_fields
                .entry(sup)
                .or_default()
                .insert(property.clone());
        }
    }

    fn index_aggregates(
        &mut self,
        artifact_id: &str,
        ext: &Value,
        obj_name: Option<&str>,
        hierarchy: &TypeHierarchy,
    ) {
        let aggs_val = at(ext, "/derivedAggregates");
        if aggs_val.is_null() {
            return;
        }
        let Ok(aggs) = serde_json::from_value::<Vec<DerivedAggregate>>(aggs_val.clone()) else {
            self.record_malformed(artifact_id, obj_name, hierarchy);
            return;
        };
        for agg in aggs {
            let parent_descs = hierarchy.descendants(&agg.parent);
            let child_descs = hierarchy.descendants(&agg.from);
            for p in &parent_descs {
                self.record_kernel_field(p, &agg.property, hierarchy);
                self.kernel_active.insert(p.clone());
            }
            for c in &child_descs {
                self.kernel_active.insert(c.clone());
                let entry = self.affects.entry(c.clone()).or_default();
                for p in &parent_descs {
                    entry.insert(p.clone());
                    entry.extend(hierarchy.supertypes(p));
                }
            }
        }
    }

    fn index_reversal(
        &mut self,
        artifact_id: &str,
        ext: &Value,
        obj_name: Option<&str>,
        hierarchy: &TypeHierarchy,
    ) {
        let rev_val = at(ext, "/reversal");
        if rev_val.is_null() {
            return;
        }
        let Ok(spec) = serde_json::from_value::<ReversalSpec>(rev_val.clone()) else {
            self.record_malformed(artifact_id, obj_name, hierarchy);
            return;
        };
        let event_descs = hierarchy.descendants(&spec.event);
        for e in &event_descs {
            self.record_kernel_field(e, &spec.reversed_property, hierarchy);
            self.record_kernel_field(e, &spec.is_reversal_property, hierarchy);
            self.kernel_active.insert(e.clone());
        }
        if let Some(chain) = &spec.chain {
            let parent_descs = hierarchy.descendants(&chain.parent);
            for p in &parent_descs {
                self.record_kernel_field(p, &chain.revision_property, hierarchy);
                self.kernel_active.insert(p.clone());
            }
            for e in &event_descs {
                let entry = self.affects.entry(e.clone()).or_default();
                for p in &parent_descs {
                    entry.insert(p.clone());
                    entry.extend(hierarchy.supertypes(p));
                }
            }
        }
    }

    fn close_affects(&mut self) {
        loop {
            let mut changed = false;
            let snapshot = self.affects.clone();
            for (src, targets) in &snapshot {
                let mut additions = Vec::new();
                for mid in targets {
                    if let Some(nexts) = snapshot.get(mid) {
                        for next in nexts {
                            if !targets.contains(next) {
                                additions.push(next.clone());
                            }
                        }
                    }
                }
                if !additions.is_empty() {
                    let entry = self.affects.entry(src.clone()).or_default();
                    for next in additions {
                        if entry.insert(next) {
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn finalize_supertypes(&mut self, hierarchy: &TypeHierarchy) {
        let active: Vec<ObjectTypeName> = self.kernel_active.iter().cloned().collect();
        for ty in &active {
            let downstream = self.affects.get(ty).cloned().unwrap_or_default();
            let sups = hierarchy.supertypes(ty);
            if !sups.is_empty() {
                self.affects
                    .entry(ty.clone())
                    .or_default()
                    .extend(sups.iter().cloned());
            }
            for sup in &sups {
                if !self.kernel_active.contains(sup) {
                    self.kernel_supertypes.insert(sup.clone());
                }
                let entry = self.affects.entry(sup.clone()).or_default();
                entry.insert(ty.clone());
                entry.extend(downstream.iter().cloned());
                entry.extend(sups.iter().cloned());
            }
        }
    }

    pub(super) fn fields_of(&self, ty: &ObjectTypeName) -> BTreeSet<PropertyId> {
        self.kernel_fields.get(ty).cloned().unwrap_or_default()
    }

    pub(super) fn is_opaque(&self, ty: &ObjectTypeName) -> bool {
        self.opaque_kernel.contains(ty)
    }

    pub(super) fn has_malformed_kernel(&self) -> bool {
        !self.malformed_artifacts.is_empty()
    }

    pub(super) fn may_match_active(&self, ty: &ObjectTypeName) -> bool {
        self.kernel_active.contains(ty) || self.kernel_supertypes.contains(ty)
    }

    pub(super) fn into_parts(
        self,
    ) -> (
        BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
        Vec<String>,
    ) {
        (self.affects, self.malformed_artifacts)
    }
}

pub(super) fn kind(
    artifact: &str,
    object: &Value,
    payload: &Value,
    kernel_fields: BTreeSet<PropertyId>,
    opaque_kernel: bool,
) -> Kind {
    let mut fields = BTreeMap::new();
    for (name, property) in at(object, "/properties").as_object().into_iter().flatten() {
        let domain = serde_json::from_value::<CoreType>(at(property, "/type").clone())
            .ok()
            .and_then(|ty| finite(&ty));
        if let Some(domain) = domain {
            fields.insert(PropertyId(name.clone()), domain);
        }
    }
    let lifecycles = array(at(payload, "/objectType/lifecycles"));
    let lifecycle = match lifecycles {
        [only] => serde_json::from_value::<Lifecycle>(only.clone())
            .ok()
            .and_then(|lifecycle| LifecycleModel::from_ir(&lifecycle, MILLIS_PER_TICK).ok())
            .filter(|lifecycle| {
                !lifecycle.initial.is_empty()
                    && matches!(fields.get(&lifecycle.property), Some(FieldDomain::Enum(_)))
            }),
        _ => None,
    };
    for declared in lifecycles {
        let property = at(declared, "/property").as_str().unwrap_or_default();
        if lifecycle
            .as_ref()
            .is_none_or(|lifecycle| lifecycle.property.0 != property)
        {
            fields.remove(&PropertyId(property.to_owned()));
        }
    }
    for prop in &kernel_fields {
        fields.remove(prop);
    }
    Kind {
        artifact: artifact.to_owned(),
        consumption: serde_json::from_value(at(object, "/consumption").clone()).unwrap_or_default(),
        lifecycle,
        fields,
        kernel_fields,
        opaque_kernel,
    }
}

pub(super) fn finite(ty: &CoreType) -> Option<FieldDomain> {
    match ty {
        CoreType::Bool => Some(FieldDomain::Bool),
        CoreType::Enum { values } => Some(FieldDomain::Enum(values.clone())),
        CoreType::Int(range) => range
            .hi
            .checked_sub(range.lo)
            .filter(|span| u64::try_from(*span).is_ok_and(|span| span < MAX_INT_VALUES))
            .map(|_| FieldDomain::Int {
                lo: range.lo,
                hi: range.hi,
            }),
        CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

pub(super) fn values(domain: &FieldDomain) -> Vec<FieldValue> {
    match domain {
        FieldDomain::Bool => vec![FieldValue::Bool(false), FieldValue::Bool(true)],
        FieldDomain::Int { lo, hi } => (*lo..=*hi).map(FieldValue::Int).collect(),
        FieldDomain::Enum(values) => values.iter().cloned().map(FieldValue::Enum).collect(),
    }
}

fn closed_program(
    mut core: CoreProgram,
    classify_read: &dyn Fn(&ReadPath) -> Result<(), SkipReason>,
) -> Result<CoreProgram, SkipReason> {
    let mut skip = None;
    core.each_op(&mut |op| {
        if skip.is_some() {
            return;
        }
        if matches!(op, Op::Param { .. }) {
            skip = Some(SkipReason::Input);
        } else if matches!(op, Op::ReadSetting { .. }) {
            skip = Some(SkipReason::Setting);
        } else if let Op::Read { path } | Op::Exists { path } = op {
            if !path.hops.is_empty() {
                skip = Some(SkipReason::LinkedRead);
            } else if let Err(reason) = classify_read(path) {
                skip = Some(reason);
            }
        }
    });
    if let Some(reason) = skip {
        return Err(reason);
    }
    core.params = IdxVec::default();
    Ok(core)
}

pub(super) fn program(
    rule: &Value,
    classify_read: &dyn Fn(&ReadPath) -> Result<(), SkipReason>,
) -> Result<CoreProgram, SkipReason> {
    let core = decode(rule)
        .map_err(|_err| SkipReason::UnsupportedRuleShape)?
        .program;
    closed_program(core, classify_read)
}

pub(super) fn constant(rule: &Value) -> Option<String> {
    let core = decode(rule).ok()?.program;
    let [only] = core.body.lets.as_slice() else {
        return None;
    };
    if let Op::Const {
        value: Literal::Enum(text) | Literal::Text(text),
    } = &only.op
    {
        return Some(text.clone());
    }
    None
}

fn keep(exact: &mut Option<Exact>, skip: &mut Option<SkipReason>, part: Result<(), SkipReason>) {
    if let Err(reason) = part {
        *exact = None;
        if skip.is_none() {
            *skip = Some(reason);
        }
    }
}

pub(super) fn law(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    opaque_all: bool,
    artifact: &str,
    pointer: &str,
    rule: &Value,
) -> Result<Law, SkippedLaw> {
    let rule_id = at(rule, "/ruleId").as_str().unwrap_or(artifact).to_owned();
    let skipped = |object_type: Option<ObjectTypeName>, reason: SkipReason| SkippedLaw {
        artifact: artifact.to_owned(),
        pointer: pointer.to_owned(),
        id: rule_id.clone(),
        object_type,
        reason,
    };
    let payload = decode(rule).map_err(|_err| skipped(None, SkipReason::UnsupportedRuleShape))?;
    let [entry] = payload.slice.as_slice() else {
        return Err(skipped(None, SkipReason::UnsupportedRuleShape));
    };
    let object_type = Some(entry.object_type.clone());
    if at(rule, "/slice/0/key").as_str() != Some("triggerObject") {
        return Err(skipped(object_type, SkipReason::UnsupportedRuleShape));
    }
    if opaque_all {
        return Err(skipped(object_type, SkipReason::UnsupportedRuleShape));
    }
    let Some(kind) = kinds.get(&entry.object_type) else {
        return Err(skipped(object_type, SkipReason::UnsupportedField));
    };
    if kind.opaque_kernel {
        return Err(skipped(object_type, SkipReason::UnsupportedRuleShape));
    }
    let core = closed_program(payload.program, &|path| {
        if path.alias != entry.name {
            Err(SkipReason::LinkedRead)
        } else if kind.kernel_fields.contains(&path.property) {
            Err(SkipReason::UnsupportedRuleShape)
        } else if !kind.fields.contains_key(&path.property) {
            Err(SkipReason::UnsupportedField)
        } else {
            Ok(())
        }
    })
    .map_err(|reason| skipped(object_type.clone(), reason))?;
    let admitted = McProgram::admit(core, &[entry.name.as_str()])
        .map_err(|_err| skipped(object_type, SkipReason::UnsupportedRuleShape))?;
    Ok(Law {
        artifact: artifact.to_owned(),
        pointer: pointer.to_owned(),
        id: payload.rule_id,
        object_type: entry.object_type.clone(),
        alias: entry.name.clone(),
        program: admitted,
    })
}

fn lower_write(
    write: &Value,
    bindings: &[ResourceBinding],
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    admit: &dyn Fn(&Value) -> Result<McProgram, SkipReason>,
    moves: &mut BTreeMap<String, Option<String>>,
    exact: &mut Option<Exact>,
) -> Result<(), SkipReason> {
    let name = at(write, "/binding").as_str().unwrap_or_default();
    let property = PropertyId(
        at(write, "/property")
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    );
    let rule = at(write, "/rule");
    let slot = bindings.iter().find(|binding| binding.name == name);
    let kind = slot.and_then(|binding| kinds.get(&binding.object_type));
    let lifecycle = kind
        .and_then(|kind| kind.lifecycle.as_ref())
        .filter(|lifecycle| lifecycle.property == property);
    if let Some(lifecycle) = lifecycle {
        let target = constant(rule);
        moves.insert(name.to_owned(), target.clone());
        let ids: Vec<TransitionId> = lifecycle
            .transitions
            .iter()
            .filter(|transition| {
                target.as_ref() == Some(&transition.to) && transition.timer_ticks.is_none()
            })
            .map(|transition| transition.id.clone())
            .collect();
        let fresh = slot.is_none_or(|binding| binding.mode == BindingMode::Produce);
        if ids.is_empty() || fresh {
            return Err(SkipReason::UnsupportedRuleShape);
        }
        if let Some(exact) = exact.as_mut() {
            if exact.transition.is_some() {
                return Err(SkipReason::UnsupportedRuleShape);
            }
            exact.transition = Some((name.to_owned(), ids));
        }
        return Ok(());
    }
    let target = ReadPath {
        alias: name.to_owned(),
        hops: Vec::new(),
        property,
    };
    if kind.is_none_or(|kind| !kind.fields.contains_key(&target.property)) {
        return Err(SkipReason::UnsupportedField);
    }
    let program = admit(rule)?;
    if let Some(exact) = exact.as_mut() {
        exact.writes.push((target, program));
    }
    Ok(())
}

pub(super) fn act(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    kernel: &KernelMeta,
    artifact: &str,
    id: String,
    action: &Value,
) -> Act {
    let bindings: Vec<ResourceBinding> =
        serde_json::from_value(at(action, "/contract/bindings").clone()).unwrap_or_default();
    let linked: BTreeSet<&str> = array(at(action, "/slice"))
        .iter()
        .filter(|entry| !at(entry, "/key").is_string())
        .filter_map(|entry| at(entry, "/name").as_str())
        .collect();
    let slot = |name: &str| bindings.iter().find(|binding| binding.name == name);
    let classify_read = |path: &ReadPath| {
        if linked.contains(path.alias.as_str()) {
            return Err(SkipReason::LinkedRead);
        }
        let Some(binding) = slot(&path.alias) else {
            return Err(SkipReason::UnsupportedRuleShape);
        };
        if binding.mode == BindingMode::Produce {
            return Err(SkipReason::UnsupportedRuleShape);
        }
        let Some(kind) = kinds.get(&binding.object_type) else {
            return Err(SkipReason::UnsupportedField);
        };
        if kind.opaque_kernel || kind.kernel_fields.contains(&path.property) {
            return Err(SkipReason::UnsupportedRuleShape);
        }
        if !kind.fields.contains_key(&path.property) {
            return Err(SkipReason::UnsupportedField);
        }
        Ok(())
    };
    let names: Vec<&str> = bindings
        .iter()
        .map(|binding| binding.name.as_str())
        .collect();
    let admit = |rule: &Value| {
        program(rule, &classify_read).and_then(|core| {
            McProgram::admit(core, &names).map_err(|_err| SkipReason::UnsupportedRuleShape)
        })
    };
    let mut moves = BTreeMap::new();
    let mut exact = Some(Exact::default());
    let mut skip = None;
    let owned_children: Vec<ObjectTypeName> = array(at(action, "/ownedRows"))
        .iter()
        .filter_map(|owned| {
            owned
                .get("childType")
                .or_else(|| owned.get("child"))
                .and_then(Value::as_str)
        })
        .map(|c| ObjectTypeName(c.to_owned()))
        .collect();
    let touches_kernel_owned = owned_children
        .iter()
        .any(|child| kernel.may_match_active(child));
    if kernel.has_malformed_kernel()
        || !at(action, "/reverses").is_null()
        || touches_kernel_owned
        || bindings
            .iter()
            .any(|binding| kernel.may_match_active(&binding.object_type))
    {
        keep(&mut exact, &mut skip, Err(SkipReason::UnsupportedRuleShape));
    }
    for precondition in array(at(action, "/preconditions")) {
        let part = admit(at(precondition, "/rule")).map(|refusal| {
            if let Some(exact) = exact.as_mut() {
                exact.refusals.push(refusal);
            }
        });
        keep(&mut exact, &mut skip, part);
    }
    for write in array(at(action, "/writes")) {
        let part = lower_write(write, &bindings, kinds, &admit, &mut moves, &mut exact);
        keep(&mut exact, &mut skip, part);
    }
    if bindings
        .iter()
        .any(|binding| !kinds.contains_key(&binding.object_type))
    {
        keep(&mut exact, &mut skip, Err(SkipReason::UnsupportedField));
    }
    Act {
        artifact: artifact.to_owned(),
        id,
        bindings,
        owned_children,
        moves,
        exact,
        skip,
    }
}

pub(super) fn read_fields<'a>(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    acts: impl IntoIterator<Item = &'a Act>,
    laws: &[Law],
) -> BTreeSet<(ObjectTypeName, PropertyId)> {
    let mut read = BTreeSet::new();
    for act in acts {
        let Some(exact) = &act.exact else {
            continue;
        };
        let programs = exact
            .refusals
            .iter()
            .chain(exact.writes.iter().map(|(_, program)| program));
        let types: BTreeMap<&str, &ObjectTypeName> = act
            .bindings
            .iter()
            .map(|binding| (binding.name.as_str(), &binding.object_type))
            .collect();
        for path in programs.flat_map(|program| program.reads().iter()) {
            if let Some(object_type) = types.get(path.alias.as_str()) {
                read.insert(((*object_type).clone(), path.property.clone()));
            }
        }
    }
    for law in laws {
        for path in law.program.reads() {
            read.insert((law.object_type.clone(), path.property.clone()));
        }
    }
    read.retain(|(object_type, _)| kinds.contains_key(object_type));
    read
}

pub(super) fn covers(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    act: &Act,
    read: &BTreeSet<(ObjectTypeName, PropertyId)>,
) -> bool {
    let Some(exact) = &act.exact else {
        return false;
    };
    act.bindings
        .iter()
        .filter(|binding| binding.mode == BindingMode::Produce)
        .all(|binding| {
            let lifecycle = kinds
                .get(&binding.object_type)
                .and_then(|kind| kind.lifecycle.as_ref());
            let single = lifecycle.is_none_or(|lifecycle| lifecycle.initial.len() == 1);
            single
                && read
                    .iter()
                    .filter(|(object_type, property)| {
                        object_type == &binding.object_type
                            && lifecycle.is_none_or(|lifecycle| &lifecycle.property != property)
                    })
                    .all(|(_, property)| {
                        exact.writes.iter().any(|(target, _)| {
                            target.alias == binding.name && &target.property == property
                        })
                    })
        })
}
