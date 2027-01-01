#![allow(missing_docs, reason = "property checks over synthetic definitions")]

use norn_cell::MAIN_WORLD;
use norn_ir::RuntimeValue;
use serde_json::{Value, json};

use crate::carried_markings::{Failure, VAULT, held_markings, kept};
use crate::cell_fixture::put_row;
use crate::opened_reports::{marked_columns, opened_columns, told};

const START: i64 = 100;
const FORM: &str = "/payload/extensions/norn.v2~11.0.0";

#[derive(Debug, Clone, Copy)]
enum Use {
    Decides,
    Releases,
}

impl Use {
    const fn action(self) -> &'static str {
        match self {
            Self::Decides => "decide",
            Self::Releases => "release",
        }
    }
}

fn at<'a>(value: &'a mut Value, path: &str) -> Result<&'a mut Value, Failure> {
    value
        .pointer_mut(path)
        .ok_or_else(|| format!("no {path}").into())
}

fn list<'a>(value: &'a mut Value, path: &str) -> Result<&'a mut Vec<Value>, Failure> {
    at(value, path)?
        .as_array_mut()
        .ok_or_else(|| format!("no list {path}").into())
}

fn using(template: &Value, field: usize, use_: Use) -> Result<Value, Failure> {
    let name = use_.action();
    let text = template.to_string();
    let text = text.replace("treasury.disburse", &format!("treasury.{name}"));
    let mut document: Value = serde_json::from_str(&text)?;
    *at(&mut document, "/name")? = json!(name);
    let form = at(&mut document, FORM)?;
    for conditions in ["/action/preconditions", "/action/refusals", "/refusals"] {
        *at(form, conditions)? = json!([]);
    }
    let own = format!("field_{field}");
    let (read, written) = match use_ {
        Use::Decides => ("copied", own.as_str()),
        Use::Releases => (own.as_str(), "copied"),
    };
    let amount = json!({"kind": "int", "lo": 1, "hi": 1000});
    let wide = json!({"kind": "int", "lo": 0, "hi": 1000});
    let mut lets = vec![json!({"id": 0, "ty": wide, "op": {
        "kind": "read", "path": {"alias": "vault", "property": read}
    }})];
    match use_ {
        Use::Decides => lets.extend([
            json!({"id": 1, "ty": amount, "op": {"kind": "param", "param": 0}}),
            json!({"id": 2, "ty": {"kind": "int", "lo": -1000, "hi": 1000}, "op": {
                "kind": "bin", "fun": "sub", "lhs": 0, "rhs": 1
            }}),
        ]),
        Use::Releases => {
            let rule = format!("{}/audit", held_markings(field).concat());
            lets.push(json!({"id": 1, "ty": wide, "op": {
                "kind": "declassify", "rule": rule, "value": 0
            }}));
        }
    }
    let result = lets.len().saturating_sub(1);
    *at(form, "/action/writes/0/property")? = json!(written);
    *at(form, "/action/writes/0/rule/program/body")? = json!({"lets": lets, "result": result});
    Ok(document)
}

fn documents(field: usize, uses: &[Use]) -> Result<Vec<Value>, Failure> {
    let mut documents = marked_columns(field)?;
    let template = documents.get(3).ok_or("no action")?.clone();
    let releasers: Vec<String> = (0..8).map(|held| format!("releaser_{held}")).collect();
    let access = at(documents.get_mut(4).ok_or("no policy")?, "/payload")?;
    let roles = list(access, "/extensions/norn.v2~11.0.0/access/roles")?;
    roles.extend(releasers.iter().map(|role| json!(role)));
    let roles = json!(roles);
    let rules = list(access, "/rules")?;
    let mut more = Vec::new();
    for rule in rules.iter_mut() {
        let id = rule.get("ruleId").and_then(Value::as_str);
        let id = id.unwrap_or_default().to_owned();
        if id.starts_with("read_") {
            *at(rule, "/allOf/0/role/anyOf")? = roles.clone();
        }
        if id.starts_with("disburse_") {
            for name in uses.iter().map(|use_| use_.action()) {
                let mut rule = rule.clone();
                *at(&mut rule, "/ruleId")? = json!(format!("{name}_{id}"));
                *at(&mut rule, "/actions")? = json!([format!("treasury.{name}")]);
                *at(&mut rule, "/allOf/0/role/anyOf")? = roles.clone();
                more.push(rule);
            }
        }
    }
    for (held, role) in releasers.iter().enumerate().skip(1) {
        more.push(json!({
            "ruleId": format!("release_{held}"), "actions": ["norn.declassify"],
            "resourceType": "norn.Marking", "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": [role]}}, {"marking": {"anyOf": held_markings(held)}}]
        }));
    }
    rules.extend(more);
    for use_ in uses {
        documents.push(using(&template, field, *use_)?);
    }
    Ok(documents)
}

#[test]
fn an_action_needs_every_marking_it_decides_by_or_releases() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    norn_testkit::finite::check_oracle(1_usize..8, |field| -> Result<(), Failure> {
        let releases = field.is_power_of_two();
        let uses: &[Use] = if releases {
            &[Use::Decides, Use::Releases]
        } else {
            &[Use::Decides]
        };
        let path = directory.path().join(format!("field_{field}"));
        let start = || RuntimeValue::from(START);
        let own = format!("field_{field}");
        let plain = [
            ("label", "plain".into()),
            ("balance", start()),
            ("copied", 0_i64.into()),
            (own.as_str(), start()),
        ];
        let beside = vec![
            put_row("treasury.Ledger", "l1", [("note", "ops".into())]),
            put_row(VAULT, "plain", plain),
        ];
        let runtime = opened_columns(&path, &documents(field, uses)?, field, beside)?;
        for use_ in uses {
            let (role, vault) = match use_ {
                Use::Decides => ("reader", "main"),
                Use::Releases => ("releaser", "plain"),
            };
            let mut readers: Vec<usize> = (0..8).collect();
            readers.sort_by_key(|held| field & !held == 0);
            for held in readers {
                let body = json!({
                    "ids": {"ledger": "l1", "vault": vault}, "input": {"amount": 1},
                    "idempotencyKey": format!("{use_:?}-{held}")
                });
                let role = format!("{role}_{held}");
                let action = format!("/v2/actions/treasury.{}", use_.action());
                let (status, answer) = told(&runtime, &role, &action, Some(&body));
                let wanted = if field & !held == 0 { 200 } else { 403 };
                assert_eq!(status, wanted, "{use_:?} {field:03b} {held:03b}: {answer}");
            }
        }
        drop(runtime);
        let store = kept(&path)?;
        let stored = |vault: &str, property: &str| -> Result<Option<RuntimeValue>, Failure> {
            let row = store.read().object(MAIN_WORLD, VAULT, vault)?;
            Ok(row.and_then(|row| row.values.get(property).cloned()))
        };
        let decided = i64::try_from(field)?.saturating_sub(1);
        let written = stored("main", &own)?;
        assert_eq!(written, Some(RuntimeValue::from(decided)), "{field:03b}");
        let released = if releases { START } else { 0 };
        let copied = stored("plain", "copied")?;
        assert_eq!(copied, Some(RuntimeValue::from(released)), "{field:03b}");
        Ok(())
    })
}
