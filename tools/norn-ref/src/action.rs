use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value as Json, json};

use crate::catalog::Catalog;
use crate::eval::{Context, rule};
use crate::store::{Key, Row, Rows, field, path};
use crate::value::{Ty, Value};
use crate::{Fault, Result, calendar, decode, ensure, items, string};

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
    let (mut bindings, mut claimed) = (Bindings::new(), BTreeMap::new());
    let decls = items(&action["contract"], "bindings")?;
    let mut slice_links = BTreeMap::new();
    if !decls.is_empty() {
        for s in items(action, "slice")? {
            if let Some(name) = s["name"].as_str() {
                slice_links
                    .entry(name)
                    .or_insert_with(|| s.pointer("/key/link"));
            }
        }
    }
    for b in decls {
        let (name, ty) = (string(&b["name"])?, string(&b["objectType"])?);
        c.object(ty)?;
        let provided = ids.get(name).map(string).transpose()?;
        let id = if let Some(Some(link)) = slice_links.get(name) {
            let (from, prop) = (bound(&bindings, &link["from"])?, string(&link["link"])?);
            ensure(
                c.object(&from.ty)?
                    .links
                    .get(prop)
                    .is_some_and(|l| l.target == ty),
                "link",
            )?;
            let target = from
                .get(snapshot)?
                .links
                .get(prop)
                .ok_or(Fault::Code("missing-link"))?;
            ensure(provided.is_none_or(|id| id == target), "binding")?;
            target
        } else if let Some(f) = b.get("objectIdField").filter(|v| !v.is_null()) {
            let id = string(&call["input"]["input"][string(f)?])?;
            ensure(provided.is_none_or(|given| given == id), "binding")?;
            id
        } else {
            provided.ok_or(Fault::Code("binding"))?
        };
        let key = Key::from(ty, id)?;
        let mode = string(&b["mode"])?;
        ensure(
            claimed
                .insert(key.clone(), mode)
                .is_none_or(|p| p == "pin" && mode == "pin"),
            "claim-conflict",
        )?;
        match mode {
            "produce" => {
                let set = staged.entry(ty.into()).or_default();
                ensure(
                    set.insert(id.into(), Row::default()).is_none(),
                    "already-produced",
                )?;
            }
            "consume" | "pin" => {
                ensure(!key.get(snapshot)?.consumed, "already-consumed")?;
                if mode == "consume" {
                    key.get_mut(staged)?.consumed = true;
                }
            }
            _ => return Err(Fault::Code("binding-mode")),
        }
        ensure(bindings.insert(name.into(), key).is_none(), "binding")?;
    }
    ensure(
        !ids.as_object()
            .is_some_and(|ids| ids.keys().any(|k| !bindings.contains_key(k))),
        "binding",
    )?;
    Ok(bindings)
}

fn inputs(call: &Json, action: &Json, today: Option<i32>) -> Result<Json> {
    let mut out = json!({});
    if let Some(input) = call["input"].get("input") {
        for (k, v) in input.as_object().ok_or(Fault::Code("input"))? {
            ensure(!k.starts_with("__norn_"), "reserved-input")?;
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
                ensure(ty["kind"] == "option", "missing-param")?;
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
        ensure(key.ty == string(&sep["objectType"])?, "maker-checker")?;
        let requester = key
            .get(rows)?
            .values
            .get(string(&sep["requesterField"])?)
            .and_then(Json::as_str)
            .ok_or(Fault::Code("maker-checker"))?;
        ensure(requester != actor(call)?, "maker-checker")?;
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
        ensure(
            !action.get(clause).is_some_and(|v| match v {
                Json::Null => false,
                Json::Array(xs) => !xs.is_empty(),
                _ => true,
            }),
            "unsupported-effect",
        )?;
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
        path(c, snapshot, key, &p.hops, &p.property, |_, _| Ok(()))
    };
    let ctx = Context {
        input: &input,
        read: &read,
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
        let prop = string(&t["property"])?;
        let ledger = c
            .ledgers
            .get(string(&t["ledger"])?)
            .ok_or(Fault::Code("ledger"))?;
        let amount = rule(&t["amount"], &ctx, fuel)?;
        ensure(
            amount.number()? >= crate::decimal::Dec::from(0),
            "negative-amount",
        )?;
        for (side, op) in [("from", "sub"), ("to", "add")] {
            let key = bound(&bindings, &t[side])?;
            ensure(
                ledger.property == prop && ledger.object_type == key.ty,
                "ledger",
            )?;
            let obj = c.object(&key.ty)?;
            let row = key.get_mut(&mut staged)?;
            let next = crate::ops::binary(op, &field(obj, row, prop)?, &amount)?;
            row.values
                .insert(prop.into(), obj.properties[prop].ty.conform(next)?.wire());
            ensure(moved.insert((key, prop)), "conflicting-transfer")?;
        }
    }
    for w in items(action, "writes")? {
        let (key, prop) = (bound(&bindings, &w["binding"])?, string(&w["property"])?);
        ensure(key.ty == string(&w["objectType"])?, "binding")?;
        let v = rule(&w["rule"], &ctx, fuel)?;
        let ty = &c
            .object(&key.ty)?
            .properties
            .get(prop)
            .ok_or(Fault::Code("property"))?
            .ty;
        let predicted = ty.conform(v)?.wire();
        let row = key.get_mut(&mut staged)?;
        ensure(
            !BTreeSet::contains(&moved, &(key, prop)) || row.values.get(prop) == Some(&predicted),
            "transfer-mismatch",
        )?;
        row.values.insert(prop.into(), predicted);
    }
    for w in items(action, "linkWrites")? {
        let (key, prop) = (bound(&bindings, &w["alias"])?, string(&w["link"])?);
        let target = if let Some(name) = w.get("targetBinding") {
            bound(&bindings, name)?.clone()
        } else {
            let Value::Text(id) = rule(&w["rule"], &ctx, fuel)? else {
                return Err(Fault::Code("link"));
            };
            Key::from(string(&w["targetType"])?, &id)?
        };
        ensure(
            c.object(&key.ty)?
                .links
                .get(prop)
                .is_some_and(|l| l.target == target.ty),
            "link",
        )?;
        target.get(&staged)?;
        key.get_mut(&mut staged)?
            .links
            .insert(prop.into(), target.id);
    }
    Ok(staged)
}
