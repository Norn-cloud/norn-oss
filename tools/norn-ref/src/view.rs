use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::catalog::{Catalog, Property};
use crate::eval::{Context, rule};
use crate::ir::Path;
use crate::labels::{Clearance, Label};
use crate::store::{Key, Rows, path};
use crate::value::{Ty, Value};
use crate::{Fault, Result, decode, ensure, opt_date, optional};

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
    fn property(&self, hops: &[String], property: &str) -> Result<&Property> {
        let c = self.clearance.catalog;
        let mut obj = c.object(&self.view.from)?;
        for hop in hops {
            obj = c.object(&obj.links.get(hop).ok_or(Fault::Code("link"))?.target)?;
            ensure(
                self.clearance.visible(&Label::default(), &obj.markings)?,
                "unrevealable",
            )?;
        }
        ensure(
            hops.is_empty()
                || self
                    .view
                    .joins
                    .iter()
                    .any(|j| j.hops == hops && j.target == obj.name),
            "undeclared-join",
        )?;
        let prop = obj
            .properties
            .get(property)
            .ok_or(Fault::Code("property"))?;
        ensure(
            self.clearance.visible(&Label::default(), &prop.markings)?,
            "unrevealable",
        )?;
        Ok(prop)
    }

    fn program_paths(&self, raw: &Json) -> Result<()> {
        match raw {
            Json::Object(map) => {
                if matches!(raw["kind"].as_str(), Some("read" | "exists")) {
                    let p: Path = decode(&raw["path"])?;
                    self.property(&p.hops, &p.property)?;
                }
                map.values().try_for_each(|v| self.program_paths(v))
            }
            Json::Array(items) => items.iter().try_for_each(|v| self.program_paths(v)),
            _ => Ok(()),
        }
    }

    fn read_checked(&self, key: &Key, hops: &[String], property: &str) -> Result<Option<Json>> {
        path(
            self.clearance.catalog,
            self.rows,
            key,
            hops,
            property,
            |obj, row| {
                ensure(
                    self.clearance.visible(&row.label, &obj.markings)?,
                    "unrevealable",
                )
            },
        )
    }

    fn cell(&self, key: &Key, hops: &[String], property: &str) -> Result<Value> {
        let prop = self.property(hops, property)?;
        let raw = self
            .read_checked(key, hops, property)?
            .unwrap_or(Json::Null);
        prop.ty.read(&raw)
    }

    fn rule(&self, key: &Key, raw: &Json, fuel: &mut u64) -> Result<Value> {
        let read = |p: &Path| {
            self.property(&p.hops, &p.property)?;
            self.read_checked(key, &p.hops, &p.property)
        };
        let ctx = Context {
            input: &Json::Null,
            read: &read,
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
        for prop in &v.group_by {
            self.property(&[], prop)?;
        }
        let mut groups = BTreeMap::<Vec<Value>, Vec<Key>>::new();
        if grouped && v.group_by.is_empty() {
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
                let tuple = v
                    .group_by
                    .iter()
                    .map(|p| self.cell(&key, &[], p))
                    .collect::<Result<_>>()?;
                groups.entry(tuple).or_default().push(key);
            } else {
                singles.push(vec![key]);
            }
        }
        Ok(if grouped {
            groups.into_values().collect()
        } else {
            singles
        })
    }

    fn aggregate(&self, fun: Aggregate, p: Option<&Stored>, members: &[Key]) -> Result<Value> {
        if matches!(fun, Aggregate::Count) {
            ensure(p.is_none(), "count-path")?;
            return Ok(Value::Int(
                i64::try_from(members.len()).map_err(Fault::number("overflow"))?,
            ));
        }
        let p = p.ok_or(Fault::Code("aggregate-path"))?;
        let (mut total, mut sum, mut decimal) = (None, crate::decimal::Dec::from(0), false);
        for key in members {
            let item = match self.cell(key, &p.hops, &p.property)? {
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
                    Some(prev) if matches!(fun, Aggregate::Min) => Value::min(prev, item),
                    Some(prev) => Value::max(prev, item),
                });
            }
        }
        if matches!(fun, Aggregate::Sum) {
            if decimal {
                Ok(Value::Dec(sum))
            } else {
                Ok(Value::Int(
                    i64::try_from(sum.mantissa).map_err(Fault::number("overflow"))?,
                ))
            }
        } else {
            Ok(total.unwrap_or(Value::Option(None)))
        }
    }

    fn project(&self, members: &[Key], fuel: &mut u64) -> Result<Vec<Value>> {
        self.view
            .select
            .iter()
            .map(|col| {
                let first = || members.first().ok_or(Fault::Code("empty-group"));
                let v = match &col.value {
                    Selection::Field { path } => self.cell(first()?, &path.hops, &path.property)?,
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
        ensure(
            self.clearance
                .visible(&Label::default(), &from_obj.markings)?,
            "unrevealable",
        )?;
        let mut col_idx = BTreeMap::new();
        for (i, col) in self.view.select.iter().enumerate() {
            ensure(
                col_idx.insert(col.name.as_str(), i).is_none(),
                "duplicate-column",
            )?;
            match &col.value {
                Selection::Computed { rule } => {
                    self.program_paths(rule.get("program").unwrap_or(rule))?
                }
                Selection::Field { path }
                | Selection::Aggregate {
                    path: Some(path), ..
                } => {
                    self.property(&path.hops, &path.property)?;
                }
                Selection::Aggregate { path: None, .. } => {}
            }
        }
        if let Some(filter) = &self.view.filter {
            self.program_paths(filter.get("program").unwrap_or(filter))?;
        }
        let order = self
            .view
            .order_by
            .iter()
            .map(|s| {
                Ok((
                    *col_idx
                        .get(s.column.as_str())
                        .ok_or(Fault::Code("order-column"))?,
                    &s.direction,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut out = self
            .groups(fuel)?
            .iter()
            .map(|m| self.project(m, fuel))
            .collect::<Result<Vec<_>>>()?;
        out.sort_by(|a, b| {
            order
                .iter()
                .map(|(i, d)| match d {
                    Direction::Asc => a[*i].cmp(&b[*i]),
                    Direction::Desc => b[*i].cmp(&a[*i]),
                })
                .find(|v| !v.is_eq())
                .unwrap_or(Ordering::Equal)
        });
        let rows: Vec<Json> = out
            .into_iter()
            .take(limit)
            .map(|vals| {
                self.view
                    .select
                    .iter()
                    .zip(vals)
                    .map(|(c, v)| (c.name.clone(), v.wire()))
                    .collect()
            })
            .collect();
        Ok(json!(rows))
    }
}

pub(crate) fn evaluate(request: &Json, fuel: &mut u64) -> Result<Json> {
    let c = Catalog::load(&request["pack"])?;
    let raw = match request["view"].as_str() {
        Some(id) => c.views.get(id).ok_or(Fault::Code("view"))?,
        None => &request["view"],
    };
    let view: View = decode(raw)?;
    let limit = request
        .get("limit")
        .map(decode)
        .transpose()?
        .unwrap_or(view.default_limit);
    ensure(limit > 0 && limit <= view.max_limit, "limit")?;
    let label: Label = decode(&request["clearance"])?;
    let order: Vec<String> = optional(request, "markingOrder")?;
    let rows = optional(request, "rows")?;
    let today = opt_date(request, "today")?;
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
