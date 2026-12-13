use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value as Json, json};

use crate::catalog::Catalog;
use crate::eval::{Context, rule};
use crate::store::{Key, Row, Rows, field, path};
use crate::value::{Ty, Value};
use crate::{Fault, Result, calendar, decode, items, string};

type Bindings = BTreeMap<String, Key>;

fn bound<'a>(bindings: &'a Bindings, alias: &Json) -> Result<&'a Key> {
    bindings.get(string(alias)?).ok_or(Fault::Code("binding"))
}

fn bind(
    action: &Json,
    call: &Json,
    c: &Catalog,
    snapshot: &Rows,
    staged: &mut Rows,
) -> Result<Bindings> {
    let ids = &call["input"]["ids"];
    let mut bindings = Bindings::new();
    let mut claimed = BTreeMap::new();
    for b in items(&action["contract"], "bindings")? {
        let name = string(&b["name"])?;
        let ty = string(&b["objectType"])?;
        c.object(ty)?;
        let provided = ids.get(name).map(string).transpose()?;
        let via = items(action, "slice")?
            .iter()
            .find(|s| s["name"] == name)
            .and_then(|s| s.pointer("/key/link"));
        let id = if let Some(link) = via {
            let from = bound(&bindings, &link["from"])?;
            let prop = string(&link["link"])?;
            if c.object(&from.ty)?
                .links
                .get(prop)
                .is_none_or(|l| l.target != ty)
            {
                return Err(Fault::Code("link"));
            }
            let target = from
                .get(snapshot)?
                .links
                .get(prop)
                .ok_or(Fault::Code("missing-link"))?;
            if provided.is_some_and(|id| id != target) {
                return Err(Fault::Code("binding"));
            }
            target
        } else if let Some(field) = b.get("objectIdField").filter(|v| !v.is_null()) {
            let id = string(&call["input"]["input"][string(field)?])?;
            if provided.is_some_and(|given| given != id) {
                return Err(Fault::Code("binding"));
            }
            id
        } else {
            provided.ok_or(Fault::Code("binding"))?
        };
        let key = Key::from(ty, id)?;
        let mode = string(&b["mode"])?;
        if let Some(prior) = claimed.insert(key.clone(), mode)
            && (prior != "pin" || mode != "pin")
        {
            return Err(Fault::Code("claim-conflict"));
        }
        match mode {
            "produce" => {
                let set = staged.entry(ty.into()).or_default();
                if set.contains_key(id) {
                    return Err(Fault::Code("already-produced"));
                }
                set.insert(id.into(), Row::default());
            }
            "consume" | "pin" => {
                if key.get(snapshot)?.consumed {
                    return Err(Fault::Code("already-consumed"));
                }
                if mode == "consume" {
                    key.get_mut(staged)?.consumed = true;
                }
            }
            _ => return Err(Fault::Code("binding-mode")),
        }
        if bindings.insert(name.into(), key).is_some() {
            return Err(Fault::Code("binding"));
        }
    }
    if ids
        .as_object()
        .is_some_and(|ids| ids.keys().any(|k| !bindings.contains_key(k)))
    {
        return Err(Fault::Code("binding"));
    }
    Ok(bindings)
}

fn inputs(call: &Json, action: &Json, today: Option<i32>) -> Result<Json> {
    let mut out = json!({});
    if let Some(input) = call["input"].get("input") {
        for (k, v) in input.as_object().ok_or(Fault::Code("input"))? {
            if k.starts_with("__norn_") {
                return Err(Fault::Code("reserved-input"));
            }
            let ty: Ty = decode(
                action["inputSchema"]
                    .get(k)
                    .ok_or(Fault::Code("unknown-input"))?,
            )?;
            out[k] = ty.read(v)?.wire();
        }
    }
    if let Some(schema) = action.get("inputSchema") {
        for (k, ty) in schema.as_object().ok_or(Fault::Code("input-schema"))? {
            if out.get(k).is_none() {
                if ty["kind"] != "option" {
                    return Err(Fault::Code("missing-param"));
                }
                out[k] = Json::Null;
            }
        }
    }
    if let Some(system) = action.get("systemParams") {
        for k in system
            .as_object()
            .ok_or(Fault::Code("system-param"))?
            .keys()
        {
            out[k] = match k.as_str() {
                "__norn_today" => json!(calendar::format_date(today.ok_or(Fault::Code("date"))?)),
                "__norn_now" => call.get("now").ok_or(Fault::Code("instant"))?.clone(),
                "__norn_actor_id" => json!(actor(call)?),
                "__norn_actor_roles" => call["actor"]["roles"].clone(),
                _ => return Err(Fault::Code("system-param")),
            };
        }
    }
    Ok(out)
}

fn actor(call: &Json) -> Result<&str> {
    string(call["actor"].get("userId").unwrap_or(&call["actor"]))
}

fn maker(c: &Catalog, action: &Json, call: &Json, bindings: &Bindings, rows: &Rows) -> Result<()> {
    let policy = c
        .access
        .get(string(&action["access"])?)
        .ok_or(Fault::Code("policy"))?;
    for sep in items(&policy["abac"], "makerChecker")? {
        if sep["action"] != call["actionId"] {
            continue;
        }
        let key = bound(bindings, &sep["binding"])?;
        if key.ty != string(&sep["objectType"])? {
            return Err(Fault::Code("maker-checker"));
        }
        let requester = key
            .get(rows)?
            .values
            .get(string(&sep["requesterField"])?)
            .and_then(Json::as_str)
            .ok_or(Fault::Code("maker-checker"))?;
        if requester == actor(call)? {
            return Err(Fault::Code("maker-checker"));
        }
    }
    Ok(())
}

pub(crate) fn apply(
    c: &Catalog,
    snapshot: &Rows,
    call: &Json,
    today: Option<i32>,
    fuel: &mut u64,
) -> Result<Rows> {
    actor(call)?;
    let action = c
        .actions
        .get(string(&call["actionId"])?)
        .ok_or(Fault::Code("action"))?;
    for clause in ["commands", "timers", "ownedRows", "acceptReceipt"] {
        let present = action.get(clause).is_some_and(|v| match v {
            Json::Null => false,
            Json::Array(items) => !items.is_empty(),
            _ => true,
        });
        if present {
            return Err(Fault::Code("unsupported-effect"));
        }
    }
    let mut staged = snapshot.clone();
    let bindings = bind(action, call, c, snapshot, &mut staged)?;
    maker(c, action, call, &bindings, snapshot)?;
    let input = inputs(call, action, today)?;
    let read = |p: &crate::ir::Path| {
        let key = bindings.get(&p.alias).ok_or(Fault::Code("binding"))?;
        if key.get(snapshot).is_err() {
            return Ok(None);
        }
        path(c, snapshot, key, p, |_, _| Ok(()))
    };
    let peek = |p: &crate::ir::Path| {
        let key = bindings.get(&p.alias)?;
        if key.get(snapshot).is_err() {
            return None;
        }
        path(c, snapshot, key, p, |_, _| Ok(())).ok().flatten()
    };
    let ctx = Context {
        input: &input,
        read: &read,
        peek_read: &peek,
        settings: &c.settings,
        today,
    };
    for guard in items(action, "preconditions")? {
        if rule(&guard["rule"], &ctx, fuel)?.boolean()? {
            return Err(Fault::Refused(string(&guard["refusal"])?.into()));
        }
    }
    let mut moved = BTreeSet::new();
    for t in items(action, "transfers")? {
        let property = string(&t["property"])?;
        let ledger = c
            .ledgers
            .get(string(&t["ledger"])?)
            .ok_or(Fault::Code("ledger"))?;
        let amount = rule(&t["amount"], &ctx, fuel)?;
        if amount.number()? < crate::decimal::Dec::from(0) {
            return Err(Fault::Code("negative-amount"));
        }
        for (side, op) in [("from", "sub"), ("to", "add")] {
            let key = bound(&bindings, &t[side])?;
            if ledger.property != property || ledger.object_type != key.ty {
                return Err(Fault::Code("ledger"));
            }
            let obj = c.object(&key.ty)?;
            let row = key.get_mut(&mut staged)?;
            let balance = field(obj, row, property)?;
            let next = crate::ops::binary(op, &balance, &amount)?;
            let v = obj.properties[property].ty.conform(next)?;
            row.values.insert(property.into(), v.wire());
            if !moved.insert((key.clone(), property)) {
                return Err(Fault::Code("conflicting-transfer"));
            }
        }
    }
    for w in items(action, "writes")? {
        let key = bound(&bindings, &w["binding"])?;
        let property = string(&w["property"])?;
        if key.ty != string(&w["objectType"])? {
            return Err(Fault::Code("binding"));
        }
        let v = rule(&w["rule"], &ctx, fuel)?;
        let ty = &c
            .object(&key.ty)?
            .properties
            .get(property)
            .ok_or(Fault::Code("property"))?
            .ty;
        let predicted = ty.conform(v)?.wire();
        let row = key.get_mut(&mut staged)?;
        // The compiler also emits a write program for each transfer leg.
        if moved.contains(&(key.clone(), property)) && row.values.get(property) != Some(&predicted)
        {
            return Err(Fault::Code("transfer-mismatch"));
        }
        row.values.insert(property.into(), predicted);
    }
    for w in items(action, "linkWrites")? {
        let key = bound(&bindings, &w["alias"])?;
        let prop = string(&w["link"])?;
        let target = if let Some(name) = w.get("targetBinding") {
            bound(&bindings, name)?.clone()
        } else {
            let Value::Text(id) = rule(&w["rule"], &ctx, fuel)? else {
                return Err(Fault::Code("link"));
            };
            Key::from(string(&w["targetType"])?, &id)?
        };
        if c.object(&key.ty)?
            .links
            .get(prop)
            .is_none_or(|l| l.target != target.ty)
        {
            return Err(Fault::Code("link"));
        }
        target.get(&staged)?;
        key.get_mut(&mut staged)?
            .links
            .insert(prop.into(), target.id);
    }
    Ok(staged)
}
