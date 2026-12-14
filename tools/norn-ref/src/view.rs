use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::catalog::{Catalog, Property};
use crate::eval::{Context, rule};
use crate::ir::Path;
use crate::labels::{Clearance, Label};
use crate::store::{Key, Rows, path};
use crate::value::{Ty, Value};
use crate::{Fault, Result, calendar, decode, optional, string};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    from: String,
    #[serde(default)]
    joins: Vec<Join>,
    #[serde(default)]
    group_by: Vec<String>,
    filter: Option<Json>,
    select: Vec<Column>,
    #[serde(default)]
    order_by: Vec<Order>,
    default_limit: usize,
    max_limit: usize,
}

#[derive(Deserialize)]
struct Join {
    hops: Vec<String>,
    target: String,
}

#[derive(Deserialize)]
struct Order {
    column: String,
    direction: Direction,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Asc,
    Desc,
}

#[derive(Deserialize)]
struct Column {
    name: String,
    ty: Ty,
    value: Selection,
}

#[derive(Deserialize)]
struct Stored {
    #[serde(default)]
    hops: Vec<String>,
    property: String,
}

impl Stored {
    fn path(&self) -> Path {
        Path {
            alias: String::new(),
            hops: self.hops.clone(),
            property: self.property.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Selection {
    Field {
        path: Stored,
    },
    Computed {
        rule: Json,
    },
    Aggregate {
        fun: Aggregate,
        path: Option<Stored>,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Aggregate {
    Count,
    Sum,
    Min,
    Max,
}

struct Query<'a> {
    rows: &'a Rows,
    view: &'a View,
    clearance: Clearance<'a>,
    today: Option<i32>,
}

impl Query<'_> {
    fn property(&self, p: &Path) -> Result<&Property> {
        let c = self.clearance.catalog;
        let mut obj = c.object(&self.view.from)?;
        for hop in &p.hops {
            obj = c.object(&obj.links.get(hop).ok_or(Fault::Code("link"))?.target)?;
            if !self.clearance.visible(&Label::default(), &obj.markings)? {
                return Err(Fault::Code("unrevealable"));
            }
        }
        if !p.hops.is_empty()
            && !self
                .view
                .joins
                .iter()
                .any(|j| j.hops == p.hops && j.target == obj.name)
        {
            return Err(Fault::Code("undeclared-join"));
        }
        let prop = obj
            .properties
            .get(&p.property)
            .ok_or(Fault::Code("property"))?;
        if !self.clearance.visible(&Label::default(), &prop.markings)? {
            return Err(Fault::Code("unrevealable"));
        }
        Ok(prop)
    }

    fn program_paths(&self, raw: &Json) -> Result<()> {
        match raw {
            Json::Object(map) => {
                if matches!(raw["kind"].as_str(), Some("read" | "exists")) {
                    self.property(&decode(&raw["path"])?)?;
                }
                for v in map.values() {
                    self.program_paths(v)?;
                }
            }
            Json::Array(items) => {
                for v in items {
                    self.program_paths(v)?;
                }
            }
            Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => {}
        }
        Ok(())
    }

    fn read(&self, key: &Key, p: &Path) -> Result<Option<Json>> {
        self.property(p)?;
        path(self.clearance.catalog, self.rows, key, p, |obj, row| {
            if self.clearance.visible(&row.label, &obj.markings)? {
                Ok(())
            } else {
                Err(Fault::Code("unrevealable"))
            }
        })
    }

    fn cell(&self, key: &Key, p: &Path) -> Result<Value> {
        let raw = self.read(key, p)?.unwrap_or(Json::Null);
        self.property(p)?.ty.read(&raw)
    }

    fn rule(&self, key: &Key, raw: &Json, fuel: &mut u64) -> Result<Value> {
        let read = |p: &Path| self.read(key, p);
        let peek = |p: &Path| self.read(key, p).ok().flatten();
        let ctx = Context {
            input: &Json::Null,
            read: &read,
            peek_read: &peek,
            settings: &self.clearance.catalog.settings,
            today: self.today,
        };
        rule(raw, &ctx, fuel)
    }

    fn groups(&self, fuel: &mut u64) -> Result<Vec<Vec<Key>>> {
        let v = self.view;
        let obj = self.clearance.catalog.object(&v.from)?;
        let grouped = !v.group_by.is_empty()
            || v.select
                .iter()
                .any(|c| matches!(c.value, Selection::Aggregate { .. }));
        let paths: Vec<_> = v
            .group_by
            .iter()
            .map(|property| Path {
                alias: String::new(),
                hops: Vec::new(),
                property: property.clone(),
            })
            .collect();
        for p in &paths {
            self.property(p)?;
        }
        let mut groups = BTreeMap::<Vec<Value>, Vec<Key>>::new();
        if grouped && paths.is_empty() {
            groups.insert(Vec::new(), Vec::new());
        }
        let mut singles = Vec::new();
        for (id, row) in self.rows.get(&v.from).into_iter().flatten() {
            if !self.clearance.visible(&row.label, &obj.markings)? {
                continue;
            }
            let key = Key::from(&v.from, id)?;
            if let Some(filter) = &v.filter
                && !self.rule(&key, filter, fuel)?.boolean()?
            {
                continue;
            }
            if grouped {
                let tuple = paths
                    .iter()
                    .map(|p| self.cell(&key, p))
                    .collect::<Result<_>>()?;
                groups.entry(tuple).or_default().push(key);
            } else {
                singles.push(vec![key]);
            }
        }
        if grouped {
            Ok(groups.into_values().collect())
        } else {
            Ok(singles)
        }
    }

    fn aggregate(&self, fun: Aggregate, p: Option<&Stored>, members: &[Key]) -> Result<Value> {
        if matches!(fun, Aggregate::Count) {
            if p.is_some() {
                return Err(Fault::Code("count-path"));
            }
            let count = i64::try_from(members.len()).map_err(Fault::number("overflow"))?;
            return Ok(Value::Int(count));
        }
        let p = p.ok_or(Fault::Code("aggregate-path"))?.path();
        let mut total = None;
        let mut sum = crate::decimal::Dec::from(0);
        let mut decimal = false;
        for key in members {
            let item = match self.cell(key, &p)? {
                Value::Option(None) => continue,
                Value::Option(Some(v)) => *v,
                other => other,
            };
            if matches!(fun, Aggregate::Sum) {
                decimal |= matches!(item, Value::Dec(_));
                sum = sum.arithmetic(item.number()?, "add")?;
            } else {
                total = Some(match total {
                    None => item,
                    Some(previous) if matches!(fun, Aggregate::Min) => Value::min(previous, item),
                    Some(previous) => Value::max(previous, item),
                });
            }
        }
        match fun {
            Aggregate::Sum if decimal => Ok(Value::Dec(sum)),
            Aggregate::Sum => Ok(Value::Int(
                i64::try_from(sum.mantissa).map_err(Fault::number("overflow"))?,
            )),
            Aggregate::Min | Aggregate::Max => Ok(total.unwrap_or(Value::Option(None))),
            Aggregate::Count => Err(Fault::Code("count-path")),
        }
    }

    fn project(&self, members: &[Key], fuel: &mut u64) -> Result<Vec<Value>> {
        self.view
            .select
            .iter()
            .map(|col| {
                let first = || members.first().ok_or(Fault::Code("empty-group"));
                let v = match &col.value {
                    Selection::Field { path } => self.cell(first()?, &path.path())?,
                    Selection::Computed { rule } => self.rule(first()?, rule, fuel)?,
                    Selection::Aggregate { fun, path } => {
                        self.aggregate(*fun, path.as_ref(), members)?
                    }
                };
                col.ty.conform(v)
            })
            .collect()
    }

    fn run(&self, limit: usize, fuel: &mut u64) -> Result<Json> {
        self.clearance.validate()?;
        let from_obj = self.clearance.catalog.object(&self.view.from)?;
        if !self
            .clearance
            .visible(&Label::default(), &from_obj.markings)?
        {
            return Err(Fault::Code("unrevealable"));
        }
        let mut names = BTreeSet::new();
        for col in &self.view.select {
            if !names.insert(&col.name) {
                return Err(Fault::Code("duplicate-column"));
            }
            match &col.value {
                Selection::Computed { rule } => {
                    self.program_paths(rule.get("program").unwrap_or(rule))?;
                }
                Selection::Field { path }
                | Selection::Aggregate {
                    path: Some(path), ..
                } => {
                    self.property(&path.path())?;
                }
                Selection::Aggregate { path: None, .. } => {}
            }
        }
        if let Some(filter) = &self.view.filter {
            self.program_paths(filter.get("program").unwrap_or(filter))?;
        }
        let mut order = Vec::new();
        for spec in &self.view.order_by {
            let i = self
                .view
                .select
                .iter()
                .position(|c| c.name == spec.column)
                .ok_or(Fault::Code("order-column"))?;
            order.push((i, &spec.direction));
        }
        let mut out = self
            .groups(fuel)?
            .iter()
            .map(|members| self.project(members, fuel))
            .collect::<Result<Vec<_>>>()?;
        out.sort_by(|a, b| {
            order
                .iter()
                .map(|(i, dir)| match dir {
                    Direction::Asc => a[*i].cmp(&b[*i]),
                    Direction::Desc => b[*i].cmp(&a[*i]),
                })
                .find(|v| !v.is_eq())
                .unwrap_or(Ordering::Equal)
        });
        let rows: Vec<Json> = out
            .into_iter()
            .take(limit)
            .map(|values| {
                self.view
                    .select
                    .iter()
                    .zip(values)
                    .map(|(col, v)| (col.name.clone(), v.wire()))
                    .collect()
            })
            .collect();
        Ok(json!(rows))
    }
}

pub(crate) fn evaluate(request: &Json, fuel: &mut u64) -> Result<Json> {
    let c = Catalog::load(&request["pack"])?;
    let raw = if let Some(id) = request["view"].as_str() {
        c.views.get(id).ok_or(Fault::Code("view"))?
    } else {
        &request["view"]
    };
    let view: View = decode(raw)?;
    let limit = request
        .get("limit")
        .map(decode)
        .transpose()?
        .unwrap_or(view.default_limit);
    if limit == 0 || limit > view.max_limit {
        return Err(Fault::Code("limit"));
    }
    let label: Label = decode(&request["clearance"])?;
    let order: Vec<String> = optional(request, "markingOrder")?;
    let rows = optional(request, "rows")?;
    let today = request
        .get("today")
        .map(|s| calendar::date(string(s)?))
        .transpose()?;
    let clearance = Clearance {
        label: &label,
        order: &order,
        catalog: &c,
    };
    Query {
        rows: &rows,
        view: &view,
        clearance,
        today,
    }
    .run(limit, fuel)
}
