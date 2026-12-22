use super::{
    HOST_AUDIENCE, HostTokens, ISSUER, PackInput, Q_DEV, ServeAuth, ServeState, TempWorkspace,
    TestHostIssuer, boot_durable_cell, boot_err, dispatch_serve, jwt_claims, make_request,
    prepare_data_dir, spawn_jwks_server,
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
const ADD: &str = "/v2/actions/store.add";
const SNAPSHOT: &str = "/v2/actions/store.add/snapshot";

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn signed(issuer: &TestHostIssuer, subject: &str, role: &str) -> Test<String> {
    let mut claims = jwt_claims(ISSUER, HOST_AUDIENCE, "org_demo", Some("dev"), 240);
    *claims.pointer_mut("/norn/role").ok_or("no role")? = json!("member");
    *claims
        .pointer_mut("/norn/domainRoles")
        .ok_or("no domain roles")? = json!([role]);
    *claims.get_mut("sub").ok_or("no subject")? = json!(subject);
    Ok(format!("Bearer {}", issuer.sign_jwt(&claims)))
}

fn saved_input(snapshot: &Value) -> Option<&Value> {
    snapshot
        .get("rows")?
        .as_array()?
        .iter()
        .find(|row| row.get("objectType") == Some(&json!("norn.ActionCall")))?
        .pointer("/values/input")
}

#[test]
fn a_snapshot_returns_a_saved_input_only_to_the_caller_who_resubmits_it() -> Test {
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
    let pack = PackInput::Source(scratch.write("store.ts", STORE)?);
    let cell = boot_durable_cell(
        ("org_demo", "dev"),
        None,
        &db,
        &["foundation".into()],
        Some(&pack),
        None,
    )
    .map_err(boot_err)?;
    let call = |subject: &str, role: &str, path: &str, body: &Value| -> Test<Value> {
        let auth = signed(&issuer, subject, role)?;
        let headers = [("authorization", auth.as_str())];
        let request = make_request("POST", path, Q_DEV, &headers, &body.to_string());
        let response = dispatch_serve(&cell, &state, &request);
        assert_eq!(
            response.status, 200,
            "{subject} {role} {path}: {}",
            response.body
        );
        Ok(serde_json::from_str(&response.body)?)
    };
    let sent = |price: u32| {
        json!({
            "ids": {"item": "I1"}, "input": {"label": "Box", "price": price},
            "idempotencyKey": "k1",
        })
    };
    let first = call("kai", "clerk", ADD, &sent(4242))?;
    assert_eq!(call("kai", "clerk", ADD, &sent(4242))?, first);

    let own = call("kai", "clerk", SNAPSHOT, &sent(4242))?;
    assert_eq!(
        saved_input(&own).and_then(|input| input.pointer("/input/price")),
        Some(&json!(4242))
    );
    for (subject, role, price) in [("kai", "clerk", 1), ("ren", "porter", 4242)] {
        let answer = call(subject, role, SNAPSHOT, &sent(price))?;
        assert_eq!(saved_input(&answer), None, "{subject} {price}");
    }
    assert_eq!(call("kai", "clerk", ADD, &sent(4242))?, first);
    Ok(())
}
