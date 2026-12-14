use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::catalog::{Catalog, Object};
use crate::labels::Label;
use crate::value::Value;
use crate::{Fault, Result, ensure};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Row {
    pub values: BTreeMap<String, Json>,
    pub links: BTreeMap<String, String>,
    pub consumed: bool,
    pub label: Label,
}

pub(crate) type Rows = BTreeMap<String, BTreeMap<String, Row>>;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Key {
    pub ty: String,
    pub id: String,
}

impl Key {
    pub fn from(ty: &str, id: &str) -> Result<Self> {
        ensure(!id.is_empty() && !ty.is_empty(), "binding")?;
        Ok(Self {
            ty: ty.into(),
            id: id.into(),
        })
    }

    pub fn get<'a>(&self, rows: &'a Rows) -> Result<&'a Row> {
        rows.get(&self.ty)
            .and_then(|r| r.get(&self.id))
            .ok_or(Fault::Code("missing-claim"))
    }

    pub fn get_mut<'a>(&self, rows: &'a mut Rows) -> Result<&'a mut Row> {
        rows.get_mut(&self.ty)
            .and_then(|r| r.get_mut(&self.id))
            .ok_or(Fault::Code("missing-claim"))
    }
}

pub(crate) fn path(
    catalog: &Catalog,
    rows: &Rows,
    root: &Key,
    hops: &[String],
    property: &str,
    check: impl Fn(&Object, &Row) -> Result<()>,
) -> Result<Option<Json>> {
    let mut key = root.clone();
    for hop in hops {
        let obj = catalog.object(&key.ty)?;
        let link = obj.links.get(hop).ok_or(Fault::Code("link"))?;
        let row = key.get(rows)?;
        check(obj, row)?;
        let Some(id) = row.links.get(hop) else {
            return Ok(None);
        };
        key = Key::from(&link.target, id)?;
    }
    let obj = catalog.object(&key.ty)?;
    ensure(obj.properties.contains_key(property), "property")?;
    let row = key.get(rows)?;
    check(obj, row)?;
    Ok(row.values.get(property).cloned())
}

pub(crate) fn field(obj: &Object, row: &Row, prop: &str) -> Result<Value> {
    let property = obj.properties.get(prop).ok_or(Fault::Code("property"))?;
    property
        .ty
        .read(row.values.get(prop).ok_or(Fault::Code("missing-read"))?)
}

pub(crate) fn dimension(obj: &Object, row: &Row, prop: &str) -> Result<Value> {
    if obj.links.contains_key(prop) {
        Ok(Value::Text(
            row.links
                .get(prop)
                .ok_or(Fault::Code("missing-link"))?
                .clone(),
        ))
    } else {
        field(obj, row, prop)
    }
}
