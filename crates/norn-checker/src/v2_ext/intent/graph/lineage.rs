use std::collections::btree_map::Entry;

use norn_ir::{InterfaceDef, InterfaceName, Invariant, ObjectTypeName, ScopeRef};

use super::super::InheritedLaw;
use super::{BTreeMap, BTreeSet, EXT, Subject, Value, array, at, string};
use crate::entity_scopes::scope_visible;
use crate::v2_ext::obligations::attached_laws;

#[cfg(test)]
mod tests;

const MAX_PARENTS: usize = 32;

struct Source<'a, T> {
    id: &'a str,
    scope: ScopeRef,
    definition: T,
}

#[derive(Default)]
pub(super) struct Definitions<'a> {
    rows: BTreeMap<&'a str, Option<Source<'a, &'a Value>>>,
    interfaces: BTreeMap<InterfaceName, Option<Source<'a, InterfaceDef>>>,
    extended: BTreeSet<&'a str>,
    external: BTreeMap<&'a str, &'a str>,
}

impl<'a> Definitions<'a> {
    pub(super) fn include(&mut self, id: &'a str, scope: &ScopeRef, payload: &'a Value) {
        if let Some(name) = string(payload, "/objectType/name") {
            self.rows
                .entry(name)
                .and_modify(|row| *row = None)
                .or_insert_with(|| {
                    Some(Source {
                        id,
                        scope: scope.clone(),
                        definition: payload,
                    })
                });
        }
        if let Some(name) = string(payload, "/interface/name") {
            self.interfaces
                .entry(InterfaceName(name.to_owned()))
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| {
                    serde_json::from_value(at(payload, "/interface").clone())
                        .ok()
                        .map(|definition| Source {
                            id,
                            scope: scope.clone(),
                            definition,
                        })
                });
        }
        if let Some(target) = string(payload, "/objectTypeExtension/target") {
            self.extended.insert(target);
        }
    }

    pub(super) fn record_external_writer(&mut self, kind: &'a str, id: &'a str) {
        self.external
            .entry(kind)
            .and_modify(|prior| *prior = (*prior).min(id))
            .or_insert(id);
    }

    pub(super) fn attach(&self, subject: &mut Subject<'a>) {
        if let Err(why) = self.try_attach(subject) {
            subject.boundaries.insert(why);
        }
    }

    fn try_attach(&self, subject: &mut Subject<'a>) -> Result<(), String> {
        let mut current = subject.name;
        let mut seen = BTreeSet::new();
        let mut consumer = None;
        let mut roots = Vec::new();
        let target = ObjectTypeName(subject.name.to_owned());
        loop {
            let source = self
                .rows
                .get(current)
                .and_then(Option::as_ref)
                .ok_or_else(|| format!("missing or ambiguous definition of {current}"))?;
            if self.extended.contains(current) {
                subject
                    .boundaries
                    .insert(format!("extended definition of {current}"));
            }
            if seen.len() > MAX_PARENTS || !seen.insert(current) {
                return Err(format!("unresolved lineage at {current}"));
            }
            if consumer.is_some_and(|scope| !scope_visible(scope, &source.scope)) {
                return Err(format!("invisible ancestor {current}"));
            }
            consumer = Some(&source.scope);
            let payload = source.definition;
            let stored = at(payload, "/objectType");
            let object = at(at(payload, EXT), "/object");
            if !object.is_null()
                && (object.get("extends") != stored.get("extends")
                    || string(object, "/name") != Some(current))
            {
                return Err(format!("inconsistent definition of {current}"));
            }
            if object.get("namingSeries").is_some()
                || stored.get("namingSeries").is_some()
                || array(at(stored, "/identity"))
                    .iter()
                    .any(|key| key.get("namingSeries").is_some())
            {
                subject
                    .boundaries
                    .insert(format!("generated identity on {current}"));
            }
            if let Some(raw) = stored.get("invariants") {
                let invariants: Vec<Invariant> = serde_json::from_value(raw.clone())
                    .map_err(|error| format!("invalid invariants on {current}: {error}"))?;
                if current == subject.name {
                    for invariant in invariants {
                        invariant.integrity_on(current, &target)?;
                    }
                } else {
                    subject.inherit_invariants(
                        source.id,
                        current,
                        "object",
                        &invariants,
                        &target,
                    )?;
                }
            }
            if current != subject.name {
                if let Some(writer) = self.external.get(current) {
                    subject
                        .boundaries
                        .insert(format!("external writer {writer} on ancestor {current}"));
                }
                subject.ancestors.push(payload);
                subject.inherit_attached(source.id, current, payload)?;
            }
            if let Some(implements) = stored.get("implements") {
                let names: Vec<InterfaceName> = serde_json::from_value(implements.clone())
                    .map_err(|error| format!("invalid interface list on {current}: {error}"))?;
                for name in names {
                    self.visible_interface(&source.scope, &name)?;
                    roots.push(name);
                }
            }
            let Some(parent) = stored.get("extends") else {
                break;
            };
            current = parent
                .as_str()
                .ok_or_else(|| format!("unresolved parent of {current}"))?;
        }
        self.attach_interfaces(subject, &target, &roots)
    }

    fn attach_interfaces(
        &self,
        subject: &mut Subject<'a>,
        target: &ObjectTypeName,
        roots: &[InterfaceName],
    ) -> Result<(), String> {
        let owners = InterfaceDef::required_owners(roots, |name| {
            self.interfaces
                .get(name)?
                .as_ref()
                .map(|src| &src.definition)
        })
        .map_err(|name| format!("missing or cyclic interface {}", name.as_str()))?;
        for owner in owners {
            let source = self
                .interfaces
                .get(&owner.name)
                .and_then(Option::as_ref)
                .ok_or_else(|| format!("missing interface {}", owner.name.as_str()))?;
            for parent in &owner.extends {
                self.visible_interface(&source.scope, parent)?;
            }
            subject.inherit_invariants(
                source.id,
                owner.name.as_str(),
                "interface",
                &owner.invariants,
                target,
            )?;
        }
        Ok(())
    }

    fn visible_interface(&self, consumer: &ScopeRef, name: &InterfaceName) -> Result<(), String> {
        self.interfaces
            .get(name)
            .and_then(Option::as_ref)
            .filter(|s| scope_visible(consumer, &s.scope))
            .map(|_| ())
            .ok_or_else(|| {
                format!(
                    "missing, ambiguous or invisible interface {}",
                    name.as_str()
                )
            })
    }
}

impl<'a> Subject<'a> {
    fn inherit_attached(
        &mut self,
        artifact: &'a str,
        owner: &str,
        payload: &Value,
    ) -> Result<(), String> {
        for (_, mut rule) in attached_laws(payload) {
            let binding = rule
                .pointer_mut("/slice/0/objectType")
                .filter(|name| name.as_str() == Some(owner))
                .ok_or_else(|| format!("unresolved inherited law trigger on {owner}"))?;
            *binding = Value::String(self.name.to_owned());
            self.inherit_rule(artifact, owner, "object", rule)?;
        }
        Ok(())
    }

    fn inherit_invariants(
        &mut self,
        artifact: &'a str,
        owner: &str,
        origin: &'static str,
        invariants: &[Invariant],
        target: &ObjectTypeName,
    ) -> Result<(), String> {
        for invariant in invariants {
            if let Some(rebound) = invariant.integrity_on(owner, target)? {
                let rule = serde_json::to_value(rebound)
                    .map_err(|error| format!("invalid invariant on {owner}: {error}"))?;
                self.inherit_rule(artifact, owner, origin, rule)?;
            }
        }
        Ok(())
    }

    fn inherit_rule(
        &mut self,
        artifact_id: &'a str,
        owner: &str,
        origin: &'static str,
        rule: Value,
    ) -> Result<(), String> {
        let law =
            string(&rule, "/ruleId").ok_or_else(|| format!("unnamed inherited law on {owner}"))?;
        let Entry::Vacant(slot) = self.inherited.entry(law.to_owned()) else {
            return Err(format!("duplicate inherited law {law}"));
        };
        if self.laws.contains_key(law) {
            return Err(format!("duplicate law {law}"));
        }
        slot.insert(InheritedLaw {
            artifact_id,
            owner: owner.to_owned(),
            origin,
            rule,
        });
        Ok(())
    }
}
