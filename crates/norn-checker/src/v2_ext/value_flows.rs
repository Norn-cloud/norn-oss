use norn_ir::entity_v2::object::{ObjectTypeDef, Property};
use norn_ir::{ActionEffectProgram, ActionInputDerivation, ActionRoot, ObjectTypeExtension};

use super::law_flow::{self, canonical_declassify_rule};
use super::{
    ActionFlows, ArtifactEnvelope, Audit, BTreeMap, BTreeSet, CoreProgram, EXT, GoverningLaw,
    LabelExpr, LabelSet, MarkingId, ObjectTypeName, Op, ProgramFacts, PropertyId, ReadPath, Sink,
    Value, World, WriteTarget, admit_rule_cached, aliases, approved, at, programs, snapshot_env,
    strings,
};
use crate::ifc::flow_core::covers;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MarkedPlace {
    pub object_type: String,
    pub property: Option<String>,
}

impl MarkedPlace {
    #[must_use]
    pub fn whole(object_type: &str) -> Self {
        Self {
            object_type: object_type.to_owned(),
            property: None,
        }
    }

    #[must_use]
    pub fn field(object_type: &str, property: &str) -> Self {
        Self {
            object_type: object_type.to_owned(),
            property: Some(property.to_owned()),
        }
    }
}

impl std::fmt::Display for MarkedPlace {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.object_type)?;
        self.property
            .as_ref()
            .map_or(Ok(()), |property| write!(out, ".{property}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CopiedMarking {
    pub to: MarkedPlace,
    pub from: MarkedPlace,
    pub marking: MarkingId,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Source {
    place: MarkedPlace,
    released: Option<MarkingId>,
}

type Sources = BTreeSet<Source>;
type Field = (String, String);
type Flows = BTreeMap<Source, BTreeSet<MarkedPlace>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReachedFields {
    pub copied: BTreeSet<CopiedMarking>,
    pub allowed: BTreeSet<CopiedMarking>,
}

#[derive(Debug, Clone, Default)]
pub struct ValueFlows {
    into: Flows,
    allowed: Flows,
    unread: BTreeSet<String>,
}

struct Written {
    target: Field,
    sources: Option<Sources>,
    compared: Sources,
    allowed: Sources,
    inputs: BTreeSet<String>,
}

struct Comparing {
    sources: Sources,
    fields: BTreeSet<Field>,
    decides: bool,
}

struct FlowFrom<'a> {
    released: Option<&'a MarkingId>,
    to: &'a BTreeSet<MarkedPlace>,
    allowed: bool,
}

fn row_paths(label: &LabelExpr, out: &mut BTreeSet<ReadPath>) {
    match label {
        LabelExpr::Static { .. } | LabelExpr::LinkMarkings { .. } => {}
        LabelExpr::RowMarkings { path } => {
            out.insert(path.clone());
        }
        LabelExpr::Join { parts } => parts.iter().for_each(|part| row_paths(part, out)),
        LabelExpr::Endorsed { label } => row_paths(label, out),
    }
}

impl World {
    fn places(
        &self,
        aliases: &BTreeMap<String, String>,
        path: &ReadPath,
        types: &law_flow::TypesByKind,
    ) -> Option<Vec<MarkedPlace>> {
        let start = ObjectTypeName(aliases.get(&path.alias)?.clone());
        let stages = self.stages(&start, path, types)?;
        let mut places = vec![MarkedPlace::whole(start.as_str())];
        let reached = stages.iter().flatten();
        places.extend(reached.map(|reached| MarkedPlace::whole(reached.as_str())));
        let alone = BTreeSet::from([start]);
        let ends = stages.last().unwrap_or(&alone).iter();
        let field = path.property.as_str();
        places.extend(ends.map(|end| MarkedPlace::field(end.as_str(), field)));
        Some(places)
    }

    fn sources(
        &self,
        aliases: &BTreeMap<String, String>,
        read: impl IntoIterator<Item = (ReadPath, Option<MarkingId>)>,
        types: &law_flow::TypesByKind,
    ) -> Option<Sources> {
        let mut sources = Sources::new();
        for (path, released) in read {
            let places = self.places(aliases, &path, types)?.into_iter();
            sources.extend(places.map(|place| Source {
                place,
                released: released.clone(),
            }));
        }
        Some(sources)
    }

    fn read_by(
        &self,
        facts: &ProgramFacts,
        aliases: &BTreeMap<String, String>,
        audit: &Audit<'_>,
    ) -> Option<Sources> {
        let core = facts.admitted().program();
        let approved = approved(core, audit.grants);
        let target = WriteTarget {
            object_type: ObjectTypeName(String::new()),
            property: PropertyId(String::new()),
            value: core.body.result,
            sink: LabelSet::default(),
        };
        let flows = ActionFlows {
            preconditions: &[],
            identity: &[],
            writes: std::slice::from_ref(&target),
            governing: &[],
            declassify: audit.guard(&approved),
            schema: &self.schema(core, aliases),
        };
        let report = facts.summarize(&self.catalog, &flows);
        let summary = &report.summary;
        let written = summary.writes.iter().map(|site| (&site.label, None));
        let used = summary.declassify.iter();
        let used = used.filter(|site| report.written_releases.contains(&site.at));
        let released = used.map(|site| {
            let named = canonical_declassify_rule(&site.rule);
            (&site.from, named.map(|(marking, _)| marking))
        });
        let mut read = Vec::new();
        for (label, released) in written.chain(released) {
            let mut paths = BTreeSet::new();
            row_paths(label, &mut paths);
            let released = released.map(|marking| MarkingId(marking.to_owned()));
            read.extend(paths.into_iter().map(|path| (path, released.clone())));
        }
        self.sources(aliases, read, &law_flow::TypesByKind::new())
    }

    fn value_flows(
        &self,
        (action_id, payload, action): (&str, &Value, &Value),
        derived: &[DerivedField],
    ) -> Vec<Written> {
        let scope = strings(at(payload, "/scopeRequired"));
        let audit = self.audit((action_id, payload, action), &scope);
        let aliases = aliases(action);
        let core_env = snapshot_env(aliases.keys().cloned());
        let programs = programs(action);
        let admitted: Vec<_> = programs
            .iter()
            .map(|program| admit_rule_cached(program.rule, &core_env))
            .collect();
        let mut found: BTreeMap<Field, Written> = BTreeMap::new();
        for (program, cached) in programs.iter().zip(&admitted) {
            let Sink::Write {
                binding,
                object_type,
                property,
            } = &program.sink
            else {
                continue;
            };
            let facts = cached.as_ref().ok();
            let sources = facts.and_then(|(_, facts)| {
                let mut sources = self.read_by(facts, &aliases, &audit)?;
                sources.extend(reviewed(action, facts));
                Some(sources)
            });
            let inputs: BTreeSet<String> = facts
                .into_iter()
                .flat_map(|(_, facts)| facts.admitted().program().used_params())
                .map(str::to_owned)
                .collect();
            let key = (binding.clone(), property.clone());
            match found.get_mut(&key) {
                None => {
                    let target = (object_type.clone(), property.clone());
                    let written = Written {
                        target,
                        sources,
                        compared: Sources::new(),
                        allowed: Sources::new(),
                        inputs,
                    };
                    found.insert(key, written);
                }
                Some(written) => {
                    written.inputs.extend(inputs);
                    written.sources = written.sources.take().zip(sources).map(|(held, more)| {
                        let both = held.into_iter().chain(more);
                        both.collect()
                    });
                }
            }
        }
        let writes = self.writes(&programs, &admitted, &aliases, &audit);
        let Some(mut laws) = self.comparing((action, derived), &writes, &found) else {
            for written in found.values_mut() {
                written.sources = None;
            }
            return found.into_values().collect();
        };
        while pass_on(&mut laws, &mut found) {}
        for written in found.values_mut() {
            for law in laws.iter().filter(|law| law.decides) {
                written.allowed.extend(law.sources.iter().cloned());
            }
            if let Some(sources) = &mut written.sources {
                sources.append(&mut written.compared);
                written.allowed.retain(|source| !sources.contains(source));
            }
        }
        found.into_values().collect()
    }

    fn comparing(
        &self,
        (action, derived): (&Value, &[DerivedField]),
        writes: &law_flow::Writes,
        found: &BTreeMap<Field, Written>,
    ) -> Option<Vec<Comparing>> {
        let mut written = law_flow::written(action).into_iter();
        if written.any(|(_, object_type)| !self.has_complete_rules(object_type)) {
            return None;
        }
        let mut comparing = Vec::new();
        for governing in self.governing_laws(action, writes) {
            let GoverningLaw {
                binding,
                object_type,
                law,
                decides,
                presence,
            } = governing;
            let mut paths = BTreeSet::new();
            law.payload.program.each_op(&mut |op| {
                if let Op::Read { path } | Op::Exists { path } = op
                    && !presence.contains(path)
                {
                    paths.insert(path.clone());
                }
            });
            let (mut sources, mut fields) = (Sources::new(), BTreeSet::new());
            for path in paths {
                if law.reads_written(&path, binding, writes).is_some() {
                    let key = (binding.to_owned(), path.property.as_str().to_owned());
                    if decides {
                        sources.extend(found.get(&key)?.sources.clone()?);
                        sources.insert(Source {
                            place: MarkedPlace::whole(object_type),
                            released: None,
                        });
                    }
                    fields.insert(key);
                    continue;
                }
                let read = self.places(&law.slice_aliases, &path, &self.types);
                for read in read.into_iter().flatten() {
                    fields.extend(self.written_into(&read, derived, found));
                }
                if decides {
                    sources.extend(self.sources(
                        &law.slice_aliases,
                        [(path, None)],
                        &self.types,
                    )?);
                }
            }
            comparing.push(Comparing {
                sources,
                fields,
                decides,
            });
        }
        Some(comparing)
    }

    fn written_into(
        &self,
        read: &MarkedPlace,
        derived: &[DerivedField],
        found: &BTreeMap<Field, Written>,
    ) -> BTreeSet<Field> {
        let mut open: Vec<&str> = read.property.as_deref().into_iter().collect();
        let mut properties = BTreeSet::new();
        while let Some(property) = open.pop() {
            if !properties.insert(property) {
                continue;
            }
            let from = derived.iter().filter(|(object_type, _, to)| {
                to.as_str() == property && self.related(object_type.as_str(), &read.object_type)
            });
            open.extend(from.map(|(_, from, _)| from.as_str()));
        }
        found
            .iter()
            .filter(|(_, written)| {
                let (object_type, property) = &written.target;
                properties.contains(property.as_str())
                    && self.related(object_type, &read.object_type)
            })
            .map(|(field, _)| field.clone())
            .collect()
    }

    fn related(&self, one: &str, other: &str) -> bool {
        one == other
            || self.contracts.kinds(one).contains(other)
            || self.contracts.kinds(other).contains(one)
    }

    fn narrower(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut narrower: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for name in self.objects.keys() {
            let kinds = self.contracts.kinds(name).into_iter();
            for kind in kinds.chain([name.as_str()]) {
                narrower.entry(kind).or_default().insert(name);
            }
        }
        narrower
    }
}

fn extend(held: &mut Sources, more: &Sources) -> bool {
    let known = held.len();
    held.extend(more.iter().cloned());
    held.len() != known
}

fn pass_on(laws: &mut [Comparing], found: &mut BTreeMap<Field, Written>) -> bool {
    let mut changed = false;
    for law in laws {
        for field in &law.fields {
            if let Some(written) = found.get(field) {
                changed |= extend(&mut law.sources, &written.compared);
            }
        }
        for field in &law.fields {
            if let Some(written) = found.get_mut(field) {
                changed |= extend(&mut written.compared, &law.sources);
            }
        }
    }
    let mut by_input: BTreeMap<String, Sources> = BTreeMap::new();
    for written in found.values() {
        for input in &written.inputs {
            let held = by_input.entry(input.clone()).or_default();
            held.extend(written.compared.iter().cloned());
        }
    }
    for written in found.values_mut() {
        for sources in written
            .inputs
            .iter()
            .filter_map(|input| by_input.get(input))
        {
            changed |= extend(&mut written.compared, sources);
        }
    }
    changed
}

fn reviewed(action: &Value, facts: &ProgramFacts) -> Sources {
    let review = at(action, "/review");
    let mapped = at(review, "/inputs").as_object();
    let used = facts.admitted().program().used_params();
    let named = mapped.is_some_and(|inputs| used.iter().any(|name| inputs.contains_key(*name)));
    let subject = at(review, "/subjectType").as_str();
    let evidence = subject.zip(at(review, "/graphProperty").as_str());
    let Some((object_type, property)) = evidence.filter(|_| named) else {
        return Sources::new();
    };
    [
        MarkedPlace::whole(object_type),
        MarkedPlace::field(object_type, property),
    ]
    .into_iter()
    .map(|place| Source {
        place,
        released: None,
    })
    .collect()
}

type DerivedField = (ObjectTypeName, PropertyId, PropertyId);

fn computed_fields(
    object_type: &ObjectTypeName,
    properties: &[Property],
) -> impl Iterator<Item = DerivedField> {
    properties.iter().flat_map(move |property| {
        let program = property.computed.iter();
        let read = program.flat_map(CoreProgram::read_paths);
        read.map(move |path| (object_type.clone(), path.property, property.id.clone()))
    })
}

fn derived_fields_declared(
    declared: &[(&ArtifactEnvelope, Value)],
    unread: &mut BTreeSet<String>,
) -> Vec<DerivedField> {
    let mut found = Vec::new();
    for (artifact, payload) in declared {
        if let Some(stated) = payload.get("objectTypeExtension") {
            if let Ok(added) = serde_json::from_value::<ObjectTypeExtension>(stated.clone()) {
                found.extend(computed_fields(&added.target, &added.properties));
            } else {
                let name = at(stated, "/target").as_str();
                unread.insert(name.unwrap_or(&artifact.artifact_id).to_owned());
            }
        }
        let Some(stated) = payload.get("objectType") else {
            continue;
        };
        let Ok(object) = serde_json::from_value::<ObjectTypeDef>(stated.clone()) else {
            let name = at(stated, "/name").as_str();
            unread.insert(name.unwrap_or(&artifact.artifact_id).to_owned());
            continue;
        };
        found.extend(computed_fields(&object.name, &object.properties));
        for key in &object.identity {
            let series = key.naming_series.iter();
            for from in series.flat_map(|series| &series.scope_fields) {
                let generated = key.properties.iter();
                found.extend(generated.map(|to| (object.name.clone(), from.clone(), to.clone())));
            }
        }
    }
    found
}

const READ_FROM_RECORDS: [&str; 3] = ["slice", "aggregates", "approved"];

fn reads_the_input_only(derived: &ActionInputDerivation) -> bool {
    let ActionInputDerivation {
        field: _field,
        expression,
        input_required: _input_required,
    } = derived;
    expression.params.is_empty()
        && expression.read_paths().iter().all(|path| {
            path.alias == "self"
                && path.hops.is_empty()
                && !READ_FROM_RECORDS.contains(&path.property.as_str())
        })
}

fn saves_the_input_only(action: &ActionRoot) -> bool {
    let ActionRoot {
        action_id: _action_id,
        title: _title,
        description: _description,
        scope_required: _scope_required,
        idempotent: _idempotent,
        ledgered: _ledgered,
        ledger_category: _ledger_category,
        input_schema: _input_schema,
        output_schema: _output_schema,
        preconditions: _preconditions,
        slice: _slice,
        aggregates: _aggregates,
        derive,
        commands: _commands,
        synchronous_rule,
        effect_program,
        quantity_effect,
        create_links: _create_links,
        writes,
        compensation: _compensation,
        access: _access,
        slice_read_policy: _slice_read_policy,
        independent_of: _independent_of,
        ui_effects: _ui_effects,
        interval: _interval,
        extensions,
    } = action;
    let effect = match effect_program {
        Some(ActionEffectProgram::UpsertInputObject {
            object_id_field: _object_id_field,
            object_kind: _object_kind,
            entity_artifact_id: _entity_artifact_id,
            entity_artifact_version: _entity_artifact_version,
            write_mode: _write_mode,
        }) => true,
        Some(ActionEffectProgram::FireTransition {
            object_id_field: _object_id_field,
            object_kind: _object_kind,
            entity_artifact_id: _entity_artifact_id,
            entity_artifact_version: _entity_artifact_version,
            lifecycle: _lifecycle,
            transition: _transition,
            accept_receipt,
            set_fields: _set_fields,
        }) => accept_receipt.is_none(),
        Some(ActionEffectProgram::MutateParentWithRows { .. }) => false,
        None => writes.is_empty(),
    };
    effect
        && synchronous_rule.is_none()
        && quantity_effect.is_none()
        && extensions.as_ref().is_none_or(BTreeMap::is_empty)
        && derive.iter().all(reads_the_input_only)
}

fn earlier_form(artifact: &ArtifactEnvelope) -> Option<String> {
    if artifact.kind() != norn_ir::ArtifactKind::Action {
        return None;
    }
    let map = artifact.payload.as_object_map();
    let current = map
        .get("extensions")
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|ext| ext.get(super::EXTENSION_KEY))
        .and_then(norn_ir::JsonValue::as_object)
        .is_some_and(|v2| v2.contains_key("action"));
    if current {
        return None;
    }
    let action = crate::ir_json::decode_action_root_ir(map);
    if action.is_ok_and(|action| saves_the_input_only(&action)) {
        return None;
    }
    let action_id = map.get("actionId").and_then(norn_ir::JsonValue::as_str);
    Some(action_id.unwrap_or(&artifact.artifact_id).to_owned())
}

fn widened(narrower: &BTreeMap<&str, BTreeSet<&str>>, place: &MarkedPlace) -> Vec<MarkedPlace> {
    let names = narrower.get(place.object_type.as_str());
    let names = names.into_iter().flatten().copied();
    names
        .map(|name| MarkedPlace {
            object_type: name.to_owned(),
            property: place.property.clone(),
        })
        .chain([place.clone()])
        .collect()
}

fn count(flows: &Flows) -> usize {
    flows.values().map(BTreeSet::len).sum::<usize>()
}

impl ValueFlows {
    pub fn add(&mut self, artifacts: &[ArtifactEnvelope]) {
        let declared: Vec<(&ArtifactEnvelope, Value)> = artifacts
            .iter()
            .map(|artifact| (artifact, super::payload_json(artifact)))
            .collect();
        let world = World::from_declared(&declared);
        let narrower = world.narrower();
        let flow = |flows: &mut Flows, source: &Source, to: &MarkedPlace| {
            for place in widened(&narrower, &source.place) {
                let released = source.released.clone();
                flows
                    .entry(Source { place, released })
                    .or_default()
                    .extend(widened(&narrower, to));
            }
        };
        let mut unread: BTreeSet<String> = artifacts.iter().filter_map(earlier_form).collect();
        let derived = derived_fields_declared(&declared, &mut unread);
        for (object_type, from, to) in &derived {
            let source = Source {
                place: MarkedPlace::field(object_type.as_str(), from.as_str()),
                released: None,
            };
            flow(
                &mut self.into,
                &source,
                &MarkedPlace::field(object_type.as_str(), to.as_str()),
            );
        }
        for (_, payload) in &declared {
            let Some(action) = at(payload, EXT).get("action") else {
                continue;
            };
            let action_id = at(action, "/contract/actionId")
                .as_str()
                .unwrap_or_default();
            for written in world.value_flows((action_id, payload, action), &derived) {
                let Some(sources) = written.sources else {
                    unread.insert(action_id.to_owned());
                    continue;
                };
                let (object_type, property) = &written.target;
                let to = MarkedPlace::field(object_type, property);
                for source in &sources {
                    flow(&mut self.into, source, &to);
                }
                for source in &written.allowed {
                    flow(&mut self.allowed, source, &to);
                }
            }
        }
        self.unread.extend(unread);
    }

    #[must_use]
    pub const fn unread(&self) -> &BTreeSet<String> {
        &self.unread
    }

    #[must_use]
    pub fn size(&self) -> usize {
        self.unread
            .len()
            .saturating_add(count(&self.into))
            .saturating_add(count(&self.allowed))
    }

    #[must_use]
    pub fn reached(
        &self,
        added: &BTreeMap<MarkedPlace, BTreeSet<MarkingId>>,
        now: &BTreeMap<MarkedPlace, BTreeSet<MarkingId>>,
    ) -> ReachedFields {
        let mut into: BTreeMap<&MarkedPlace, Vec<FlowFrom<'_>>> = BTreeMap::new();
        for (flows, allowed) in [(&self.into, false), (&self.allowed, true)] {
            for (source, to) in flows {
                into.entry(&source.place).or_default().push(FlowFrom {
                    released: source.released.as_ref(),
                    to,
                    allowed,
                });
            }
        }
        let mut open = Vec::new();
        for (place, markings) in added {
            open.extend(
                markings
                    .iter()
                    .map(|marking| (place, place, marking, false)),
            );
        }
        let mut seen = BTreeSet::new();
        let mut found = ReachedFields::default();
        while let Some((place, from, marking, allowed)) = open.pop() {
            if !seen.insert((place, from, marking, allowed)) {
                continue;
            }
            let covering = |held: &MarkingId| covers(held.as_str(), marking.as_str());
            for flow in into.get(place).into_iter().flatten() {
                if flow.released.is_some_and(covering) {
                    continue;
                }
                let allowed = allowed || flow.allowed;
                for to in flow.to {
                    let held = now.get(to);
                    if held.is_some_and(|held| !held.iter().any(covering)) {
                        let fields = if allowed {
                            &mut found.allowed
                        } else {
                            &mut found.copied
                        };
                        fields.insert(CopiedMarking {
                            to: to.clone(),
                            from: from.clone(),
                            marking: marking.clone(),
                        });
                    }
                    open.push((to, from, marking, allowed));
                }
            }
        }
        found.allowed.retain(|field| !found.copied.contains(field));
        found
    }
}
