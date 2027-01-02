use std::collections::BTreeMap;

use norn_ir::v2::core::{Block, ListQuery};
use norn_ir::v2::idx::ValueId;

use super::{Abs, Analyzer, CheckError, Env, ErrorCode, Inferred, err, lookup};

fn invalid(at: ValueId, detail: &str) -> CheckError {
    err(Some(at), ErrorCode::Type, detail)
}

fn scalar(value: &Abs) -> bool {
    matches!(
        value,
        Abs::Bool | Abs::Int { .. } | Abs::Text { .. } | Abs::Currency | Abs::Enum(_)
    )
}

fn comparable(left: &Abs, right: &Abs) -> bool {
    matches!(
        (left, right),
        (Abs::Bool, Abs::Bool)
            | (Abs::Int { .. }, Abs::Int { .. })
            | (Abs::Text { .. }, Abs::Text { .. })
            | (Abs::Currency, Abs::Currency)
    ) || matches!((left, right), (Abs::Enum(a), Abs::Enum(b)) if a == b)
}

fn compare_cost(limit: u32) -> u64 {
    u64::from(
        u32::BITS
            .saturating_sub(limit.saturating_sub(1).leading_zeros())
            .max(1),
    )
}

fn projection(at: ValueId, elem: &Abs, fields: &[String]) -> Result<Abs, CheckError> {
    let Abs::Record(members) = elem else {
        return Err(invalid(at, "a projection needs a list of records"));
    };
    if fields.is_empty() {
        return Err(invalid(at, "empty list projection"));
    }
    let mut selected = BTreeMap::new();
    for field in fields {
        let member = members
            .get(field)
            .filter(|m| scalar(m))
            .ok_or_else(|| invalid(at, "list projection requires a scalar member"))?;
        if selected.insert(field.clone(), member.clone()).is_some() {
            return Err(invalid(at, "repeated field in list projection"));
        }
    }
    Ok(Abs::Record(selected))
}

fn key_weight(at: ValueId, elem: &Abs, key: &Abs) -> Result<u64, CheckError> {
    if comparable(elem, key) {
        return Ok(elem.weight());
    }
    if let (Abs::Record(row), Abs::Record(fields)) = (elem, key)
        && !fields.is_empty()
    {
        let mut weight = 0_u64;
        for (name, value) in fields {
            let item = row
                .get(name)
                .filter(|v| comparable(v, value))
                .ok_or_else(|| invalid(at, "list key does not match the record member"))?;
            weight = weight.saturating_add(item.weight());
        }
        return Ok(weight);
    }
    Err(invalid(
        at,
        "expected a compatible scalar or nonempty record key",
    ))
}

impl<'p> Analyzer<'p> {
    pub(super) fn list_query(
        &mut self,
        id: ValueId,
        list: ValueId,
        query: &ListQuery,
        env: &Env,
    ) -> Result<Inferred, CheckError> {
        let get = |value| lookup(env, Some(id), value);
        let Abs::List { max_len, elem } = get(list)? else {
            return Err(invalid(id, "list query requires a bounded list"));
        };
        if let ListQuery::At { index } = query {
            if !matches!(get(*index)?, Abs::Int { .. }) || matches!(**elem, Abs::Opt { .. }) {
                return Err(invalid(
                    id,
                    "at requires an integer position and nonoptional items",
                ));
            }
            return Ok((
                Abs::Opt {
                    may_none: true,
                    inner: elem.clone(),
                },
                0,
                0,
            ));
        }
        if !self.stable_lists.contains(list) {
            return Err(invalid(
                id,
                "index requires an immutable list parameter or read",
            ));
        }
        let levels = compare_cost(*max_len);
        let (output, key_size, probe) = match query {
            ListQuery::HasKey { key } | ListQuery::Lookup { key, .. } => {
                let key = get(*key)?;
                let width = key_weight(id, elem, key)?;
                let output = if let ListQuery::Lookup { select, .. } = query {
                    Abs::Opt {
                        may_none: true,
                        inner: Box::new(projection(id, elem, select)?),
                    }
                } else {
                    Abs::Bool
                };
                (output, width, levels.saturating_add(key.weight()))
            }
            ListQuery::DistinctCount { fields } => {
                let key = projection(id, elem, fields)?;
                (
                    Abs::Int {
                        lo: 0,
                        hi: i64::from(*max_len),
                    },
                    key.weight(),
                    0,
                )
            }
            ListQuery::At { .. } => return Err(invalid(id, "positional query has no key")),
        };
        let per_item = key_size.saturating_add(levels);
        self.list_costs.insert(id, per_item);
        self.index_bound = self
            .index_bound
            .saturating_add(u64::from(*max_len).saturating_mul(per_item));
        Ok((output, probe, 0))
    }

    pub(super) fn agree_by(
        &mut self,
        id: ValueId,
        list: ValueId,
        fields: &[String],
        elem: ValueId,
        step: &'p Block,
        env: &mut Env,
    ) -> Result<Inferred, CheckError> {
        let Abs::List {
            max_len,
            elem: item,
        } = lookup(env, Some(id), list)?.clone()
        else {
            return Err(invalid(id, "agreement requires a bounded record list"));
        };
        if !self.stable_lists.contains(list) {
            return Err(invalid(
                id,
                "agreement requires an immutable list parameter or read",
            ));
        }
        let keys = projection(id, &item, fields)?;
        self.define(elem)?;
        let mark = env.mark();
        env.repeated = true;
        env.set_value(elem, *item);
        let analyzed = self.block(step, env, true);
        env.rewind(mark);
        let (result, cost) = analyzed?;
        let Abs::Opt { inner, .. } = result else {
            return Err(invalid(id, "group agreement needs an optional label"));
        };
        if !scalar(&inner)
            && !matches!(&*inner, Abs::Record(m) if !m.is_empty() && m.values().all(scalar))
        {
            return Err(invalid(
                id,
                "agreement labels must be scalars or flat records",
            ));
        }
        let per_item = compare_cost(max_len)
            .saturating_add(keys.weight())
            .saturating_add(inner.weight());
        self.list_costs.insert(id, per_item);
        let bound = u64::from(max_len).saturating_mul(per_item.saturating_add(cost));
        Ok((Abs::Bool, 0, bound))
    }
}
