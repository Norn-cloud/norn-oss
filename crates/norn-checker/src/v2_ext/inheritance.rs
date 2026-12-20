use std::collections::BTreeSet;

use serde_json::Value;

use super::{EXT, GovernedLaw, LabelSet, NULL, World, array, at, member};

pub(super) fn object_parents(payload: &Value) -> impl Iterator<Item = &str> {
    at(payload, "/objectType/extends")
        .as_str()
        .into_iter()
        .chain(at(at(payload, EXT), "/object/extends").as_str())
}

impl World {
    fn lineage<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        let mut seen = BTreeSet::new();
        std::iter::successors(Some(name), move |current| {
            let parent = self.parents.get(*current)?.as_str();
            (parent != name && seen.insert(parent)).then_some(parent)
        })
    }

    pub(super) fn shapes<'a, 'b>(&'a self, name: &'b str) -> impl Iterator<Item = &'a Value> + 'b
    where
        'a: 'b,
    {
        self.lineage(name)
            .filter_map(move |ty| self.objects.get(ty))
    }

    pub(super) fn governing_laws<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a GovernedLaw> {
        let mut seen = BTreeSet::new();
        self.lineage(name)
            .flat_map(move |ty| self.governed.get(ty).into_iter().flatten())
            .filter(move |law| {
                law.decoded
                    .as_ref()
                    .is_none_or(|d| seen.insert(&d.payload.rule_id))
            })
    }

    pub(super) fn field(&self, name: &str, key: &str) -> &Value {
        self.shapes(name)
            .find_map(|obj| at(obj, "/properties").get(key))
            .unwrap_or(&NULL)
    }

    pub(super) fn unmarked_field(&self, name: &str, key: &str) -> bool {
        self.shapes(name).all(|obj| {
            let field = member(at(obj, "/properties"), key);
            array(at(obj, "/markings")).is_empty() && array(at(field, "/markings")).is_empty()
        })
    }

    pub(super) fn sink(&self, object_type: &str, property: &str) -> Result<LabelSet, String> {
        let mut labels = self.row(object_type)?;
        for obj in self.shapes(object_type) {
            let field = member(at(obj, "/properties"), property);
            let own = self.marked(at(field, "/markings"))?;
            labels = self.catalog.join(&labels, &own);
        }
        Ok(labels)
    }

    pub(super) fn row(&self, object_type: &str) -> Result<LabelSet, String> {
        let mut shapes = self.shapes(object_type);
        let object = shapes
            .next()
            .ok_or_else(|| format!("whose object type {object_type} no v2 declaration declares"))?;
        let mut labels = self.marked(at(object, "/markings"))?;
        for ancestor in shapes {
            let own = self.marked(at(ancestor, "/markings"))?;
            labels = self.catalog.join(&labels, &own);
        }
        Ok(labels)
    }
}
