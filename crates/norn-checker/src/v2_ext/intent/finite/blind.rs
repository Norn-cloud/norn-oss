use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::Op;
use norn_ir::v2::ingress::SYSTEM_PREFIX;
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{
    Action, EXT, EffectiveObjectType, Program, Result, Row, Shape, Subject, array, at, dependency,
    stored_fields,
};

mod classification;
#[cfg(test)]
mod classification_tests;
#[cfg(test)]
mod metadata;
#[cfg(test)]
mod projected;
#[cfg(test)]
mod samples;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Columns {
    names: BTreeSet<String>,
    amounts: BTreeMap<String, BTreeSet<String>>,
    classifications: BTreeMap<String, BTreeSet<String>>,
}

fn markings(field: &Value) -> Result<BTreeSet<&str>> {
    let Some(ids) = field.get("markings") else {
        return Ok(BTreeSet::new());
    };
    let ids = ids.as_array().ok_or("invalid column markings")?;
    let mut names = BTreeSet::new();
    for id in ids {
        let name = id.as_str().ok_or("invalid marking id")?;
        if name.is_empty() || name.trim() != name || !names.insert(name) {
            return Err("invalid or duplicate column marking".into());
        }
    }
    if names.is_empty() {
        return Err("empty column markings".into());
    }
    Ok(names)
}

pub(super) fn money_matches(field: &Value, prop: &Value, ty: &CoreType, shape: &Shape) -> bool {
    if field.get("markings").is_none() {
        return prop.get("markings").is_none()
            && super::annotations::money_matches(field, ty, shape);
    }
    let Ok(labels) = markings(field) else {
        return false;
    };
    if markings(prop).as_ref() != Ok(&labels) {
        return false;
    }
    let Some(mut plain) = field.as_object().cloned() else {
        return false;
    };
    plain.remove("markings");
    super::annotations::money_matches(&Value::Object(plain), ty, shape)
}

fn supported(ty: &CoreType) -> bool {
    match ty {
        CoreType::Text { .. } => true,
        CoreType::Decimal(d) => d.scale <= 18 && d.rounding.is_none(),
        CoreType::Int(_)
        | CoreType::Bool
        | CoreType::Enum { .. }
        | CoreType::Date
        | CoreType::Currency
        | CoreType::Quantity(_)
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Option { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

impl Columns {
    pub(super) fn load(
        subject: &Subject<'_>,
        shape: &Shape,
        effective: Option<&EffectiveObjectType>,
    ) -> Result<Self> {
        let object = at(at(subject.payload, EXT), "/object");
        let props = at(object, "/properties");
        let mut names = BTreeSet::new();
        let mut amounts = BTreeMap::new();
        let mut classifications = BTreeMap::new();
        if effective.is_some_and(|entity| {
            entity.name.as_str() != subject.name || !entity.markings.is_empty()
        }) {
            return Err("row-level markings are outside the writer model".into());
        }
        for field in stored_fields(at(subject.payload, "/objectType"))? {
            let key = at(field, "/id").as_str().ok_or("missing property id")?;
            let prop = props.get(key).ok_or("missing property declaration")?;
            let labels = markings(field)?;
            if labels != markings(prop)? {
                return Err("inconsistent column markings".into());
            }
            if labels.is_empty() {
                continue;
            }
            let ty = shape.get(key).ok_or("missing marked field type")?;
            if !(supported(ty) || matches!(ty, CoreType::Enum { .. }))
                || (key == "status"
                    && (object.get("lifecycle").is_some()
                        || at(subject.payload, "/objectType")
                            .get("lifecycles")
                            .is_some()))
                || prop.get("named").is_some()
                || array(at(object, "/unique"))
                    .iter()
                    .flat_map(array)
                    .any(|p| p == key)
            {
                return Err("marked data must be local non-key text, decimal or classification fields outside the lifecycle".into());
            }
            let entity = effective.ok_or("missing effective markings")?;
            let storage = super::named::unique_effective_property(entity, key)
                .ok_or("missing or duplicate effective property")?;
            if !matches!(
                storage.property_kind,
                crate::entity_instance::PropertyKind::Stored { .. }
            ) || storage.named_type.is_some()
                || storage.markings.len() != labels.len()
                || labels
                    != storage
                        .markings
                        .iter()
                        .map(norn_ir::MarkingId::as_str)
                        .collect::<BTreeSet<_>>()
            {
                return Err("inconsistent effective markings".into());
            }
            if matches!(ty, CoreType::Decimal(_)) {
                amounts.insert(
                    key.to_owned(),
                    labels.into_iter().map(str::to_owned).collect(),
                );
            } else if matches!(ty, CoreType::Enum { .. }) {
                classifications.insert(
                    key.to_owned(),
                    labels.into_iter().map(str::to_owned).collect(),
                );
            }
            names.insert(key.to_owned());
        }
        if props.as_object().is_some_and(|entries| {
            entries
                .iter()
                .any(|(key, prop)| prop.get("markings").is_some() && !names.contains(key))
        }) || effective.is_some_and(|entity| {
            entity.properties.iter().any(|property| {
                !property.markings.is_empty() && !names.contains(property.id.as_str())
            })
        }) {
            return Err("unmatched marked property".into());
        }
        if !names.is_empty() {
            let entity = effective.ok_or("missing effective markings")?;
            if !super::named::lineage_matches(subject, entity)
                || !super::lineage::ColumnLineage::ancestors(subject)?.permits_local_marks(&names)
            {
                return Err(
                    "marked columns must be introduced on a child with unmarked ancestors".into(),
                );
            }
        }
        Ok(Self {
            names,
            amounts,
            classifications,
        })
    }

    pub(super) fn retain_amounts<'a>(
        subject: &Subject<'_>,
        shape: &mut Shape,
        effective: Option<&'a EffectiveObjectType>,
        marked: &mut BTreeSet<&'a str>,
    ) {
        if let Some(entity) = effective {
            marked.extend(
                entity
                    .properties
                    .iter()
                    .filter(|p| !p.markings.is_empty())
                    .map(|p| p.id.as_str()),
            );
        }
        if marked.is_empty() {
            return;
        }
        let eligible = effective.and_then(|entity| {
            let object = at(at(subject.payload, EXT), "/object");
            if object.get("markings").is_some()
                || at(subject.payload, "/objectType").get("markings").is_some()
            {
                return None;
            }
            Self::load(subject, shape, Some(entity))
                .ok()
                .map(|columns| (columns, entity))
        });
        shape.retain(|name, ty| {
            if !marked.contains(name.as_str()) {
                return true;
            }
            let Some((columns, entity)) = &eligible else {
                return false;
            };
            matches!(ty, CoreType::Decimal(_))
                && columns.names.contains(name)
                && super::named::unique_effective_property(entity, name).is_some_and(|p| {
                    matches!(
                        p.property_kind,
                        crate::entity_instance::PropertyKind::Stored { default: None }
                    ) && !p.protected()
                        && p.origin().is_none()
                        && !p.immutable_after_create()
                        && crate::entity_artifacts::named::compatible(p, ty)
                })
        });
    }

    pub(super) fn active(&self) -> bool {
        !self.names.is_empty()
    }

    pub(super) fn field_count(&self) -> usize {
        self.names.len()
    }

    pub(super) fn public_target(
        &self,
        mut shape: Shape,
        mut samples: Vec<Vec<Row>>,
        binding: [u8; 32],
        actions: &BTreeMap<String, Action>,
    ) -> dependency::Target {
        if self.active() {
            shape.retain(|name, _| !self.names.contains(name));
            for group in &mut samples {
                let mut public = Vec::new();
                for mut row in std::mem::take(group) {
                    row.retain(|name, _| !self.names.contains(name));
                    if !public.contains(&row) {
                        public.push(row);
                    }
                }
                *group = public;
            }
        }
        dependency::Target {
            immutable: dependency::Immutable::from_writers(&shape, actions),
            shape,
            samples,
            binding,
        }
    }

    pub(super) fn check(
        &self,
        scope: dependency::Scope<'_>,
        laws: &BTreeMap<String, Program>,
        actions: &BTreeMap<String, Action>,
    ) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        if matches!(scope, dependency::Scope::Coupled { .. }) {
            return Err("coupled writers require unmarked columns".into());
        }
        for law in laws.values() {
            self.disjoint(law, &BTreeMap::new())?;
        }
        for action in actions.values() {
            self.public_rules(action)?;
        }
        Ok(())
    }

    fn disjoint(&self, rule: &Program, private: &BTreeMap<&str, &str>) -> Result<()> {
        if rule.read_fields().any(|name| self.names.contains(name)) {
            return Err("the writer model cannot read a marked column".into());
        }
        if !private.is_empty() {
            let mut used = Shape::new();
            rule.include_inputs(&mut used)?;
            if used.keys().any(|name| private.contains_key(name.as_str())) {
                return Err("public operations cannot use a marked assignment input".into());
            }
        }
        Ok(())
    }
}

fn direct_input(rule: &Program) -> Result<&str> {
    let program = rule.total_program()?;
    if let [term] = program.body.lets.as_slice()
        && term.id == program.body.result
        && let Op::Param { param } = &term.op
        && let Some(input) = program.params.get(*param)
        && supported(&input.ty)
        && supported(&term.ty)
        && !input.name.starts_with(SYSTEM_PREFIX)
        && !rule.needs_output_check()?
    {
        return Ok(&input.name);
    }
    Err("marked assignments require a direct input within storage bounds".into())
}
