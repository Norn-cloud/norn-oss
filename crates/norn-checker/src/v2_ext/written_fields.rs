use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op, ReadPath};
use norn_ir::v2::label::{LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::confidential_outcome::is_lifecycle_property;
use super::flow_text::{describe, release};
use super::{
    Audit, EXT, Program, SLOT, Sink, Site, World, admit_rule_cached, aliases, approved, array, at,
    codes, programs, snapshot_env, strings,
};
use crate::entity_instance::{EffectiveObjectType, EffectiveProperty, WrittenValue};
use crate::entity_scopes::ScopedView;
use crate::ifc::v2::admission::{ActionFlows, ProgramFacts};
use crate::ifc::v2::summary::DeclassifyGuard;

struct Known<'a> {
    world: &'a World,
    aliases: BTreeMap<String, String>,
    outcome: LabelSet,
    bound: BTreeSet<String>,
}

struct Reach<'a> {
    ends: Vec<&'a EffectiveObjectType>,
    label: LabelSet,
    is_required: bool,
}

impl Known<'_> {
    fn misread(
        &self,
        (facts, declassify): (&ProgramFacts, DeclassifyGuard<'_>),
        views: &[&ScopedView<'_>],
        is_condition: bool,
    ) -> BTreeSet<String> {
        let World { catalog, .. } = self.world;
        let core = facts.admitted().program();
        let schema = self.schema(views, core);
        let result = [core.body.result];
        let flows = ActionFlows {
            preconditions: if is_condition { &result } else { &[] },
            identity: &[],
            writes: &[],
            governing: &[],
            declassify,
            schema: &schema,
        };
        let commit = facts.summarize(catalog, &flows).summary.commit_pc;
        let counted = catalog.join(&self.outcome, &self.world.floor(&commit, &schema));
        let mut found = BTreeSet::new();
        core.each_let(&mut |held| {
            if let Op::Read { path } = &held.op
                && schema
                    .get(path)
                    .is_none_or(|label| !catalog.flows_to(label, &counted))
                && !self.always_fits(views, path, &held.ty)
            {
                found.insert(describe(&LabelExpr::RowMarkings { path: path.clone() }));
            }
        });
        found
    }

    fn reach<'v>(&self, views: &[&'v ScopedView<'_>], path: &ReadPath) -> Option<Reach<'v>> {
        let World { catalog, .. } = self.world;
        let rows = |types: &[&EffectiveObjectType]| {
            self.world.each_label(types, |name| self.world.row(name))
        };
        let mut ends = targets(views, self.aliases.get(&path.alias)?)?;
        let is_bound = path.hops.is_empty() && self.bound.contains(&path.alias);
        let mut label = if is_bound {
            LabelSet::default()
        } else {
            rows(&ends)?
        };
        let mut is_required = true;
        for hop in &path.hops {
            let mut named = BTreeSet::new();
            for held in &ends {
                let found = views.iter().filter_map(|view| {
                    let links = view.catalog().links_for_object_type(held.name.as_str())?;
                    links.iter().find(|link| link.id == *hop)
                });
                let mut found = found.peekable();
                found.peek()?;
                for link in found {
                    is_required &= link.cardinality.required;
                    named.insert(link.target.as_str());
                }
            }
            let next = named.into_iter().map(|name| targets(views, name));
            ends = next.collect::<Option<Vec<_>>>()?.concat();
            label = catalog.join(&label, &rows(&ends)?);
        }
        let own = self.world.each_label(&ends, |name| {
            let own = self.world.sink(name, path.property.as_str())?;
            let counted = catalog.join(&self.outcome, &self.world.row(name)?);
            if is_bound && catalog.flows_to(&own, &counted) {
                Ok(LabelSet::default())
            } else {
                Ok(own)
            }
        })?;
        Some(Reach {
            label: catalog.join(&label, &own),
            ends,
            is_required,
        })
    }

    fn schema(
        &self,
        views: &[&ScopedView<'_>],
        core: &CoreProgram,
    ) -> BTreeMap<ReadPath, LabelSet> {
        let mut schema = self.world.schema(core, &self.aliases);
        for (path, label) in &mut schema {
            *label = self
                .reach(views, path)
                .map_or_else(|| self.world.every.clone(), |reach| reach.label);
        }
        schema
    }

    fn always_fits(&self, views: &[&ScopedView<'_>], path: &ReadPath, read: &CoreType) -> bool {
        let property = path.property.as_str();
        let can_be_empty = matches!(read, CoreType::Option { .. });
        self.reach(views, path).is_some_and(|reach| {
            (can_be_empty || reach.is_required)
                && reach.ends.into_iter().all(|held| {
                    let form = self.world.form(held, property);
                    held.property(property)
                        .is_some_and(|field| field.always_fits(form, read))
                })
        })
    }

    fn fields<'v>(
        &self,
        views: &[&'v ScopedView<'_>],
        path: &ReadPath,
    ) -> Option<Vec<&'v EffectiveProperty>> {
        let ends = self.reach(views, path)?.ends.into_iter();
        ends.map(|held| held.property(path.property.as_str()))
            .collect()
    }

    fn told(
        &self,
        views: &[&ScopedView<'_>],
        (facts, declassify): (&ProgramFacts, DeclassifyGuard<'_>),
    ) -> Option<String> {
        let World { catalog, .. } = self.world;
        let core = facts.admitted().program();
        let schema = self.schema(views, core);
        let public = LabelSet::default();
        if schema
            .values()
            .all(|label| catalog.flows_to(label, &public))
        {
            return None;
        }
        let result = [core.body.result];
        let decided_by = |preconditions| {
            let flows = ActionFlows {
                preconditions,
                identity: &[],
                writes: &[],
                governing: &[],
                declassify,
                schema: &schema,
            };
            facts.summarize(catalog, &flows).summary.commit_pc
        };
        let floor = |label: &LabelExpr| self.world.floor(label, &schema);
        let source = decided_by(&result);
        let label = floor(&source);
        if catalog.flows_to(&label, &self.outcome)
            || catalog.flows_to(&label, &floor(&decided_by(&[])))
        {
            return None;
        }
        let clears = release(self.world.untrusted(&source, &schema));
        Some(format!("{}; {clears} it first", describe(&source)))
    }
}

fn targets<'a>(
    views: &[&'a ScopedView<'_>],
    object_type: &str,
) -> Option<Vec<&'a EffectiveObjectType>> {
    let mut found = Vec::new();
    let mut is_known = false;
    for view in views {
        let catalog = view.catalog();
        if !catalog.knows_type(object_type) {
            continue;
        }
        is_known = true;
        for name in catalog.target_types(object_type)? {
            found.push(catalog.object_type_named(&name)?.ok()?);
        }
    }
    is_known.then_some(found)
}

impl World {
    fn each_label(
        &self,
        types: &[&EffectiveObjectType],
        label: impl Fn(&str) -> Result<LabelSet, String>,
    ) -> Option<LabelSet> {
        types.iter().try_fold(LabelSet::default(), |all, held| {
            Some(self.catalog.join(&all, &label(held.name.as_str()).ok()?))
        })
    }

    fn can_refuse(
        &self,
        views: &[&ScopedView<'_>],
        (object_type, property): (&str, &str),
        written: &WrittenValue<'_>,
    ) -> bool {
        targets(views, object_type).is_none_or(|types| {
            types.into_iter().any(|held| {
                let form = self.form(held, property);
                held.can_refuse(property, form, written, &self.judged)
            })
        })
    }

    fn form(&self, held: &EffectiveObjectType, property: &str) -> Option<&CoreType> {
        held.owners()
            .find_map(|owner| self.forms.get(owner)?.get(property))
    }

    fn tells_status(
        &self,
        views: &[&ScopedView<'_>],
        (object_type, property): (&str, Option<&str>),
        outcome: &LabelSet,
    ) -> bool {
        let beyond = |label: &LabelSet, counted: &LabelSet| !self.catalog.flows_to(label, counted);
        let Some(types) = targets(views, object_type) else {
            let can_be_status = property.is_none_or(|property| {
                let mut names = self.objects.keys();
                names.any(|name| is_lifecycle_property(self, name, property))
            });
            return can_be_status && beyond(&self.every, outcome);
        };
        types.into_iter().any(|held| {
            let name = held.name.as_str();
            let whole = self.row(name).unwrap_or_default();
            let counted = self.catalog.join(outcome, &whole);
            let statuses = held.lifecycles.iter();
            statuses
                .map(|status| status.lifecycle.property.as_str())
                .filter(|status| property.is_none_or(|property| property == *status))
                .any(|status| {
                    let own = self.marked(&self.property_markings(name, status));
                    beyond(&own.unwrap_or_else(|_| self.every.clone()), &counted)
                })
        })
    }

    fn whole_markings(&self, held: &[&Value]) -> LabelSet {
        held.iter()
            .filter_map(|held| self.row(at(held, "/objectType").as_str()?).ok())
            .fold(LabelSet::default(), |all, label| {
                self.catalog.join(&all, &label)
            })
    }
}

fn each_rule<'v>(held: &'v Value, place: &str, found: &mut Vec<(String, &'v Value)>) {
    if held.get("program").is_some() && held.get("ruleId").is_some() {
        found.push((place.to_owned(), held));
        return;
    }
    for (name, part) in held.as_object().into_iter().flatten() {
        each_rule(part, &format!("{place}/{name}"), found);
    }
    for (index, part) in array(held).iter().enumerate() {
        each_rule(part, &format!("{place}/{index}"), found);
    }
}

fn written_places(action: &Value) -> Vec<(String, &Value, &str)> {
    let each = array(at(action, "/writes")).iter().enumerate();
    let mut found: Vec<(String, &Value, &str)> = each
        .filter_map(|(index, write)| {
            let property = at(write, "/property").as_str()?;
            let place = format!("{SLOT}/action/writes/{index}");
            Some((place, at(write, "/binding"), property))
        })
        .collect();
    let receipt = at(action, "/acceptReceipt");
    let results = at(receipt, "/resultBindings").as_object();
    let results = results.into_iter().flatten().map(|(name, _)| name.as_str());
    let digest = at(receipt, "/digestProperty").as_str();
    found.extend(digest.into_iter().chain(results).map(|property| {
        let place = format!("{SLOT}/action/acceptReceipt");
        (place, at(receipt, "/binding"), property)
    }));
    found
}

fn stored_statuses(
    known: &Known<'_>,
    site: &mut Site<'_>,
    (action_id, action): (&str, &Value),
    views: &[&ScopedView<'_>],
) {
    let bindings = array(at(action, "/contract/bindings"));
    let is_new = |bound: Option<&Value>| bound.is_some_and(|held| at(held, "/mode") == "produce");
    for (place, binding, property) in written_places(action) {
        let bound = bindings.iter().find(|held| at(held, "/name") == binding);
        if is_new(bound) {
            continue;
        }
        let object_type = bound.map(|held| at(held, "/objectType"));
        let object_type = object_type.and_then(Value::as_str).unwrap_or_default();
        let written = (object_type, Some(property));
        if !known.world.tells_status(views, written, &known.outcome) {
            continue;
        }
        let binding = binding.as_str().unwrap_or_default();
        site.push(
            codes::IFC_FLOW,
            &place,
            format!(
                "{action_id}: whether {object_type}.{property} can change depends on its stored value, so whether the action commits depends on marked {binding}.{property}; mark the whole type {object_type}"
            ),
        );
    }
    for (index, rows) in array(at(action, "/ownedRows")).iter().enumerate() {
        let owner = at(rows, "/binding");
        let child = at(rows, "/childType").as_str().unwrap_or_default();
        if is_new(bindings.iter().find(|held| at(held, "/name") == owner))
            || !known
                .world
                .tells_status(views, (child, None), &known.outcome)
        {
            continue;
        }
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/ownedRows/{index}"),
            format!(
                "{action_id}: whether the rows of {child} can be replaced depends on their stored status, so whether the action commits depends on a marked status; mark the whole type {child} or keep the status in a type that is not owned"
            ),
        );
    }
}

fn misread(
    known: &Known<'_>,
    site: &mut Site<'_>,
    (action_id, form): (&str, &Value),
    views: &[&ScopedView<'_>],
    audit: &Audit<'_>,
) {
    let env = snapshot_env(known.aliases.keys().cloned());
    let mut rules = Vec::new();
    each_rule(form, SLOT, &mut rules);
    let conditions = format!("{SLOT}/action/preconditions/");
    for (place, rule) in rules {
        let Ok((_, facts)) = admit_rule_cached(rule, &env) else {
            continue;
        };
        let approved = approved(facts.admitted().program(), audit.grants);
        let is_condition = place.starts_with(&conditions) && place.ends_with("/rule");
        let read = (&facts, audit.guard(&approved));
        for source in known.misread(read, views, is_condition) {
            site.push(
                codes::IFC_FLOW,
                &place,
                format!(
                    "{action_id}: the stored value of {source} can fail to fit the type it is read as, so whether the action commits depends on it; read it as the type of its field or state its marking in confidentialOutcome"
                ),
            );
        }
    }
}

pub(super) fn check(
    world: &World,
    site: &mut Site<'_>,
    payload: &Value,
    views: &[&ScopedView<'_>],
) {
    let Some(action) = at(payload, EXT).get("action") else {
        return;
    };
    let action_id = at(action, "/contract/actionId")
        .as_str()
        .unwrap_or_default();
    let scope = strings(at(payload, "/scopeRequired"));
    let audit = world.audit((action_id, payload, action), &scope);
    let outcome = strings(at(action, "/confidentialOutcome"));
    let outcome = world
        .marked(&outcome.into_iter().map(norn_ir::MarkingId).collect())
        .unwrap_or_default();
    let held: Vec<&Value> = array(at(action, "/contract/bindings"))
        .iter()
        .filter(|held| matches!(at(held, "/mode").as_str(), Some("pin" | "consume")))
        .collect();
    let bound = held.iter().filter_map(|held| at(held, "/name").as_str());
    let known = Known {
        world,
        bound: bound.map(str::to_owned).collect(),
        aliases: aliases(action),
        outcome: world.catalog.join(&outcome, &world.whole_markings(&held)),
    };
    stored_statuses(&known, site, (action_id, action), views);
    misread(&known, site, (action_id, at(payload, EXT)), views, &audit);
    let env = snapshot_env(known.aliases.keys().cloned());
    for Program {
        pointer,
        rule,
        sink,
    } in programs(action)
    {
        let Sink::Write {
            object_type,
            property,
            ..
        } = &sink
        else {
            continue;
        };
        let Ok((payload, facts)) = admit_rule_cached(rule, &env) else {
            continue;
        };
        let approved = approved(facts.admitted().program(), audit.grants);
        let Some(source) = known.told(views, (&facts, audit.guard(&approved))) else {
            continue;
        };
        let written = WrittenValue::of((&payload.output, &payload.program), |path| {
            known.fields(views, path)
        });
        if world.can_refuse(views, (object_type, property), &written) {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!(
                    "{action_id}: property {object_type}.{property} can refuse the written value, so whether the action commits depends on {source}, or write only values that the property always takes"
                ),
            );
        }
    }
    for (index, link) in array(at(action, "/linkWrites")).iter().enumerate() {
        let rule = at(link, "/rule");
        if rule.is_null() {
            continue;
        }
        let Ok((_, facts)) = admit_rule_cached(rule, &env) else {
            continue;
        };
        if let Some(source) = known.told(views, (&facts, DeclassifyGuard::default())) {
            let from = at(link, "/objectType").as_str().unwrap_or_default();
            let named = at(link, "/link").as_str().unwrap_or_default();
            site.push(
                codes::IFC_FLOW,
                &format!("{SLOT}/action/linkWrites/{index}/rule"),
                format!(
                    "{action_id}: link {from}.{named} can refuse the calculated target, so whether the action commits depends on {source}, or use the target of a binding"
                ),
            );
        }
    }
}
