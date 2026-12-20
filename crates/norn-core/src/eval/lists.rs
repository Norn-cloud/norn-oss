use std::collections::BTreeMap;

use norn_ir::v2::core::ListQuery;
use norn_ir::v2::idx::ValueId;

use super::{CompiledBlock, FrameSlot, Machine, Stop, Value};

#[derive(PartialOrd, Ord, PartialEq, Eq)]
pub(super) enum Atom<'a> {
    Bool(bool),
    Int(i64),
    Text(&'a str),
}

pub(super) type Index<'a> = BTreeMap<Vec<Atom<'a>>, Option<usize>>;

fn atom(value: &Value) -> Result<Atom<'_>, Stop> {
    match value {
        Value::Bool(v) => Ok(Atom::Bool(*v)),
        Value::Int(v) => Ok(Atom::Int(*v)),
        Value::Text(v) => Ok(Atom::Text(v)),
        Value::None
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Dec(_)
        | Value::Json(_)
        | Value::Date(_)
        | Value::Duration(_)
        | Value::Instant(_) => Err(Stop::Internal("expected a scalar key")),
    }
}

fn key<'a>(row: &'a Value, fields: &[&str]) -> Result<Vec<Atom<'a>>, Stop> {
    if fields.is_empty() {
        return Ok(vec![atom(row)?]);
    }
    let Value::Record(members) = row else {
        return Err(Stop::Internal("expected a record key"));
    };
    fields
        .iter()
        .map(|name| {
            atom(
                members
                    .get(*name)
                    .ok_or(Stop::Internal("missing key member"))?,
            )
        })
        .collect()
}

fn projected(row: &Value, fields: &[String]) -> Result<Value, Stop> {
    let Value::Record(members) = row else {
        return Err(Stop::Internal("expected a selected record"));
    };
    let mut selected = BTreeMap::new();
    for field in fields {
        let value = members
            .get(field)
            .ok_or(Stop::Internal("missing selected member"))?;
        selected.insert(field.clone(), value.clone());
    }
    Ok(Value::Some(Box::new(Value::Record(selected))))
}

fn index<'a>(items: &'a [Value], fields: &[&str]) -> Result<Index<'a>, Stop> {
    let mut by_key = Index::new();
    for (position, row) in items.iter().enumerate() {
        by_key
            .entry(key(row, fields)?)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(position));
    }
    Ok(by_key)
}

impl<'a> Machine<'a> {
    pub(super) fn list_query(
        &mut self,
        at: ValueId,
        list: usize,
        query: &ListQuery,
        operand: Option<usize>,
        per_item: u64,
    ) -> Result<Value, Stop> {
        let slot = || operand.ok_or(Stop::Internal("missing list operand"));
        if matches!(query, ListQuery::At { .. }) {
            let Value::List(items) = self.get_slot(list)? else {
                return Err(Stop::Internal("expected a list"));
            };
            let Value::Int(position) = self.get_slot(slot()?)? else {
                return Err(Stop::Internal("expected a list position"));
            };
            return Ok(usize::try_from(*position)
                .ok()
                .and_then(|pos| items.get(pos))
                .map_or(Value::None, |v| Value::Some(Box::new(v.clone()))));
        }
        let Some(Value::List(items)) = self.borrowed_slot_ref(list) else {
            return Err(Stop::Internal("index needs a stable input"));
        };
        if let Some(position) = operand {
            self.materialize_slot(position)?;
        }
        if !self.indexes.contains_key(&at) {
            let count =
                u64::try_from(items.len()).map_err(|_overflow| Stop::Internal("list length"))?;
            self.charge(per_item.saturating_mul(count))?;
            let fields: Vec<&str> = if let ListQuery::DistinctCount { fields } = query {
                fields.iter().map(String::as_str).collect()
            } else if let Value::Record(members) = self.get_slot(slot()?)? {
                members.keys().map(String::as_str).collect()
            } else {
                Vec::new()
            };
            let indexed = index(items, &fields)?;
            self.indexes.insert(at, indexed);
        }
        let by_key = self
            .indexes
            .get(&at)
            .ok_or(Stop::Internal("unbound list index"))?;
        if matches!(query, ListQuery::DistinctCount { .. }) {
            return i64::try_from(by_key.len())
                .map(Value::Int)
                .map_err(|_overflow| Stop::Internal("key count"));
        }
        let value = self.get_slot(slot()?)?;
        let parts = if let Value::Record(members) = value {
            members.values().map(atom).collect::<Result<Vec<_>, _>>()?
        } else {
            vec![atom(value)?]
        };
        let found = by_key.get(&parts);
        if let ListQuery::Lookup { select, .. } = query {
            if let Some(Some(pos)) = found {
                return projected(
                    items.get(*pos).ok_or(Stop::Internal("lookup position"))?,
                    select,
                );
            }
            return Ok(Value::None);
        }
        Ok(Value::Bool(found.is_some()))
    }

    pub(super) fn agree_by(
        &mut self,
        list: usize,
        fields: &[String],
        elem: usize,
        step: &'a CompiledBlock,
        per_item: u64,
    ) -> Result<Value, Stop> {
        let Some(Value::List(items)) = self.borrowed_slot_ref(list) else {
            return Err(Stop::Internal("group agreement needs a stable input"));
        };
        let names: Vec<_> = fields.iter().map(String::as_str).collect();
        let mut labels = BTreeMap::new();
        let mut agrees = true;
        let slot = u16::try_from(self.fold_borrows.len())
            .map_err(|_overflow| Stop::Internal("group depth"))?;
        for item in items {
            self.charge(per_item)?;
            self.fold_borrows.push(item);
            self.set_slot(elem, FrameSlot::FoldBorrow(slot))?;
            let result = self.block(step)?;
            let label = self
                .slot_into_value(result)
                .ok_or(Stop::Internal("missing group label"))?;
            self.fold_borrows.pop();
            if let Value::Some(label) = label {
                match labels.entry(key(item, &names)?) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(label);
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        agrees &= *entry.get() == label;
                    }
                }
            } else if label != Value::None {
                return Err(Stop::Internal("expected an optional group label"));
            }
        }
        Ok(Value::Bool(agrees))
    }
}
