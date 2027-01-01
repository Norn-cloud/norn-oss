use super::{
    HOST_AUDIENCE, HostTokens, ISSUER, LocalCell, PackInput, Q_DEV, ServeAuth, ServeState,
    TempWorkspace, TestHostIssuer, boot_durable_cell, boot_err, dispatch_serve, jwt_claims,
    make_request, prepare_data_dir, spawn_jwks_server,
};
use serde_json::{Value, json};

const STORE: &str = r#"
import { Norn, T, marking } from "@norn/authoring/v2"

export const store = Norn.domain({
  namespace: "store", version: "1.0.0", scope: ["org", "environment"], access: "store.desk",
})
export const desk = Norn.access(store, {
  id: "desk", roles: ["clerk", "porter", "auditor"], reveal: { auditor: ["store.secret"] },
})
export const Item = Norn.object(store, {
  name: "Item", implements: ["inventory.Item"],
  properties: {
    label: T.text({ maxBytes: 40 }),
    price: marking("store.secret", T.int({ lo: 0, hi: 999999 })),
  },
})
export const add = Norn.action(store, {
  id: "add", produces: { item: Item },
  input: { label: Item.properties.label, price: Item.properties.price },
  decide: ctx => ({ write: { item: { label: ctx.input.label, price: ctx.input.price } } }),
})
"#;
const AISLE: &str = r#"
export const Aisle = Norn.object(store, {
  name: "Aisle", implements: ["inventory.Location"],
  properties: { label: T.text({ maxBytes: 40 }) },
})
export const Cost = Norn.object(store, {
  name: "Cost", implements: ["inventory.Location"],
  properties: { amount: marking("store.secret", T.int({ lo: 0, hi: 999999 })) },
})
export const stock = Norn.action(store, {
  id: "stock", produces: { aisle: Aisle },
  input: { label: Aisle.properties.label, norn_source_mapping: T.text({ maxBytes: 4096 }) },
  decide: ctx => ({ write: { aisle: { label: ctx.input.label } } }),
})
export const load = Norn.action(store, {
  id: "load", produces: { aisle: Aisle, cost: Cost },
  input: {
    label: Aisle.properties.label, amount: Cost.properties.amount,
    norn_source_mapping: T.text({ maxBytes: 4096 }),
  },
  decide: ctx => ({
    write: { aisle: { label: ctx.input.label }, cost: { amount: ctx.input.amount } },
  }),
})
"#;
const ADD: &str = "/v2/actions/store.add";
const SNAPSHOT: &str = "/v2/actions/store.add/snapshot";

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn signed(issuer: &TestHostIssuer, subject: &str, standing: &str, role: &str) -> Test<String> {
    let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
    *claims.pointer_mut("/norn/role").ok_or("no role")? = json!(standing);
    *claims
        .pointer_mut("/norn/domainRoles")
        .ok_or("no domain roles")? = json!([role]);
    *claims.get_mut("sub").ok_or("no subject")? = json!(subject);
    Ok(format!("Bearer {}", issuer.sign_jwt(&claims)))
}

fn saved<'a>(snapshot: &'a Value, property: &str) -> Option<&'a Value> {
    recorded(snapshot, "values")?.get(property)
}

fn recorded<'a>(snapshot: &'a Value, part: &str) -> Option<&'a Value> {
    snapshot
        .get("rows")?
        .as_array()?
        .iter()
        .find(|row| row.get("objectType") == Some(&json!("norn.ActionCall")))?
        .get(part)
}

type Ask<'a> = &'a dyn Fn(&LocalCell, &str, &str, &str, &Value) -> Test<Value>;

fn desk(run: impl FnOnce(&dyn Fn(&str) -> Test<LocalCell>, Ask<'_>) -> Test) -> Test {
    let issuer = TestHostIssuer::from_seed([9_u8; 32], "saved-input");
    let jwks = spawn_jwks_server(issuer.jwks_json())?;
    let host = HostTokens::new(jwks.url.clone(), ISSUER.into(), HOST_AUDIENCE.into())?
        .with_environment_scope();
    let state = ServeState::new(
        ServeAuth {
            token: None,
            host: Some(host),
        },
        "127.0.0.1:1".parse()?,
    );
    let scratch = TempWorkspace::new("saved-input")?;
    let db = prepare_data_dir(&scratch.path().join("data"))?;
    let open = |source: &str| -> Test<LocalCell> {
        let pack = PackInput::Source(scratch.write("store.ts", source)?);
        let base = [std::path::PathBuf::from("foundation")];
        Ok(
            boot_durable_cell(("org_demo", "dev"), None, &db, &base, Some(&pack), None)
                .map_err(boot_err)?,
        )
    };
    let ask =
        |cell: &LocalCell, subject: &str, role: &str, path: &str, body: &Value| -> Test<Value> {
            let (method, standing, text) = if body.is_null() {
                ("GET", "admin", String::new())
            } else {
                ("POST", "member", body.to_string())
            };
            let auth = signed(&issuer, subject, standing, role)?;
            let headers = [("authorization", auth.as_str())];
            let request = make_request(method, path, Q_DEV, &headers, &text);
            let response = dispatch_serve(cell, &state, &request);
            assert_eq!(
                response.status, 200,
                "{subject} {role} {path}: {}",
                response.body
            );
            Ok(serde_json::from_str(&response.body)?)
        };
    run(&open, &ask)
}

fn sent(price: u32) -> Value {
    json!({
        "ids": {"item": "I1"}, "input": {"label": "Box", "price": price}, "idempotencyKey": "k1",
    })
}

#[test]
fn a_snapshot_returns_a_saved_input_only_to_the_caller_who_resubmits_it() -> Test {
    desk(|open, ask| {
        let cell = open(STORE)?;
        let first = ask(&cell, "kai", "clerk", ADD, &sent(4242))?;
        assert_eq!(ask(&cell, "kai", "clerk", ADD, &sent(4242))?, first);

        let own = ask(&cell, "kai", "clerk", SNAPSHOT, &sent(4242))?;
        assert_eq!(
            saved(&own, "input").and_then(|input| input.pointer("/input/price")),
            Some(&json!(4242))
        );
        for (subject, role, price) in [("kai", "clerk", 1), ("ren", "porter", 4242)] {
            let answer = ask(&cell, subject, role, SNAPSHOT, &sent(price))?;
            assert_eq!(saved(&answer, "input"), None, "{subject} {price}");
        }
        assert_eq!(ask(&cell, "kai", "clerk", ADD, &sent(4242))?, first);
        Ok(())
    })
}

#[test]
fn a_result_protected_later_is_withheld_from_the_caller_who_resubmits_its_input() -> Test {
    let secret = |open: &str| format!("marking(\"store.secret\", {open})");
    let (label, status) = ("T.text({ maxBytes: 40 })", "T.text({ maxBytes: 8 })");
    let price = "T.int({ lo: 0, hi: 999999 })";
    let later = STORE
        .replace("1.0.0", "1.0.1")
        .replace(", reveal: { auditor: [\"store.secret\"] }", "")
        .replace(
            &format!("label: {label},"),
            &format!("label: {label}, status: {},", secret(status)),
        )
        .replace(
            "label: ctx.input.label,",
            "label: ctx.input.label, status: \"stocked\",",
        );
    let earlier = later
        .replace("1.0.1", "1.0.0")
        .replace(&secret(price), price)
        .replace(&secret(status), status);
    desk(|open, ask| {
        for (source, shown) in [(&earlier, true), (&later, false)] {
            let cell = open(source)?;
            if shown {
                ask(&cell, "kai", "clerk", ADD, &sent(4242))?;
            }
            let own = ask(&cell, "kai", "clerk", SNAPSHOT, &sent(4242))?;
            assert_eq!(
                saved(&own, "input").and_then(|input| input.pointer("/input/price")),
                Some(&json!(4242))
            );
            let stocked = json!("stocked");
            assert_eq!(saved(&own, "to"), shown.then_some(&stocked));
            let markings = recorded(&own, "markings").ok_or("no markings")?;
            assert!(markings.get("to").is_some(), "{markings}");
        }
        Ok(())
    })
}

#[test]
fn a_reported_source_is_hidden_when_its_call_filled_a_protected_field_it_does_not_list() -> Test {
    let source = format!("{STORE}{AISLE}");
    let mapping = |fields: &[&str]| {
        let rules: serde_json::Map<String, Value> = fields
            .iter()
            .map(|field| {
                let rule = json!({"sourceFields": ["name"], "transform": "copy"});
                ((*field).to_owned(), rule)
            })
            .collect();
        json!({
            "sourceRecordRef": {"system": "erp", "record": "aisle/7"},
            "sourceVersion": "1", "mappingVersion": "aisles@1", "fields": rules,
        })
        .to_string()
    };
    let label = mapping(&["label"]);
    let stale = mapping(&["gone"]);
    let mixed = mapping(&["gone", "label"]);
    let cases = [
        ("A1", "stock", label.as_str(), (true, false), (true, false)),
        ("A2", "load", label.as_str(), (true, false), (false, true)),
        ("A3", "load", stale.as_str(), (false, false), (false, false)),
        ("A4", "stock", mixed.as_str(), (false, true), (false, true)),
        ("A5", "load", "{}", (false, false), (false, false)),
    ];
    desk(|open, ask| {
        let cell = open(&source)?;
        for (id, action, mapping, auditor, porter) in cases {
            let mut body = json!({
                "ids": {"aisle": id}, "idempotencyKey": id,
                "input": {"label": "Tea", "norn_source_mapping": mapping},
            });
            if action == "load" {
                *body.pointer_mut("/ids").ok_or("ids")? = json!({"aisle": id, "cost": id});
                body.pointer_mut("/input")
                    .and_then(Value::as_object_mut)
                    .ok_or("input")?
                    .insert("amount".into(), json!(4242));
            }
            ask(
                &cell,
                "kai",
                "clerk",
                &format!("/v2/actions/store.{action}"),
                &body,
            )?;
            let path = format!("/v1/objects/store.Aisle/{id}/lineage");
            for (role, expected) in [("auditor", auditor), ("porter", porter)] {
                let history = ask(&cell, "ren", role, &path, &Value::Null)?;
                let version = history.pointer("/versions/0").ok_or("version")?;
                let shown = version
                    .get("reportedSource")
                    .is_some_and(|source| !source.is_null());
                let hidden = version
                    .get("reportedSourceHidden")
                    .and_then(Value::as_bool)
                    .ok_or("flag")?;
                assert_eq!((shown, hidden), expected, "{id} {role}");
                assert_eq!(history.to_string().contains("aisle/7"), shown);
            }
        }
        Ok(())
    })
}
