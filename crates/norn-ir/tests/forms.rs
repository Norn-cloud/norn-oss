use hegel::generators as gs;
use norn_ir::{
    AccessIr, EntityExtensionRootV2, EntityInterfaceRootV2, EntityRoot, EntityRootV2, JsonValue,
    MarkingCatalogRootV2, PolicyRoot, PropertyTypeCatalogRootV2,
    access::{ApprovalPolicyRoot, ObligationPolicyRoot},
};
use serde::Deserialize;
use serde::de::IntoDeserializer as _;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "data did not match any variant of untagged enum EntityRoot"
)]
enum AnyEntity {
    V2(EntityRootV2),
    V2Interface(EntityInterfaceRootV2),
    V2Extension(EntityExtensionRootV2),
    V2PropertyTypes(PropertyTypeCatalogRootV2),
    V2Markings(MarkingCatalogRootV2),
}

impl From<AnyEntity> for EntityRoot {
    fn from(read: AnyEntity) -> Self {
        match read {
            AnyEntity::V2(root) => Self::V2(root),
            AnyEntity::V2Interface(root) => Self::V2Interface(root),
            AnyEntity::V2Extension(root) => Self::V2Extension(root),
            AnyEntity::V2PropertyTypes(root) => Self::V2PropertyTypes(root),
            AnyEntity::V2Markings(root) => Self::V2Markings(root),
        }
    }
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "data did not match any variant of untagged enum PolicyRoot"
)]
enum AnyPolicy {
    Obligations(ObligationPolicyRoot),
    Approval(ApprovalPolicyRoot),
    Access(AccessIr),
}

impl From<AnyPolicy> for PolicyRoot {
    fn from(read: AnyPolicy) -> Self {
        match read {
            AnyPolicy::Obligations(root) => Self::Obligations(root),
            AnyPolicy::Approval(root) => Self::Approval(root),
            AnyPolicy::Access(root) => Self::Access(root),
        }
    }
}

fn payloads() -> Vec<Value> {
    let mut all: Vec<Value> = [
        include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce-purchase-order.entity.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Process.interface.json"),
        include_str!(
            "../../../fixtures/ir/entity-v2/artifact-set/acme-sku.extension.entity.json"
        ),
        include_str!(
            "../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json"
        ),
        include_str!(
            "../../../fixtures/packs/compartmented-ifc/artifacts/intel.compartment.markings.entity.json"
        ),
        include_str!("../../../fixtures/packs/batches/artifacts/lab.batch.access.policy.json"),
        include_str!("../../../fixtures/ir/retail-procurement.policy.json"),
    ]
    .into_iter()
    .filter_map(|text| serde_json::from_str::<Value>(text).ok())
    .filter_map(|mut artifact| Some(artifact.get_mut("payload")?.take()))
    .collect();
    all.push(json!({
        "policyId": "demo.review",
        "appliesTo": "demo.Order",
        "reviewRequiredWhen": "always",
        "approvalRoles": ["reviewer"]
    }));
    all
}

fn places(value: &Value, at: &str, all: &mut Vec<String>) {
    all.push(at.to_owned());
    match value {
        Value::Object(members) => {
            for (name, member) in members {
                let name = name.replace('~', "~0").replace('/', "~1");
                places(member, &format!("{at}/{name}"), all);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                places(item, &format!("{at}/{index}"), all);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn change(tc: &hegel::TestCase, payload: &mut Value) {
    let mut all = Vec::new();
    places(payload, "", &mut all);
    let deep = tc.draw(gs::booleans());
    let at = if deep {
        tc.draw(gs::sampled_from(all))
    } else {
        String::new()
    };
    let names = [
        "objectType",
        "interface",
        "objectTypeExtension",
        "propertyTypes",
        "markings",
        "entityVersion",
        "accessVersion",
        "policyVersion",
        "policyId",
        "rules",
        "obligations",
        "scopeRequired",
        "appliesTo",
        "reviewRequiredWhen",
        "approvalRoles",
        "extensions",
        "name",
        "surprise",
    ];
    let name = tc.draw(gs::sampled_from(names.to_vec()));
    let put = tc.draw(gs::sampled_from(vec![
        Value::Null,
        json!(true),
        json!(1),
        json!(-1),
        json!(1.0),
        json!(0.5),
        json!(u64::MAX),
        json!("0.1"),
        json!("2.0"),
        json!([]),
        json!({}),
        json!({"demo/1.0.0": {"size": 1.0}}),
    ]));
    let way = tc.draw(gs::integers::<u8>().max_value(2));
    let Some(target) = payload.pointer_mut(&at) else {
        return;
    };
    match (target, way) {
        (Value::Object(members), 0) => {
            members.insert(name.to_owned(), put);
        }
        (Value::Object(members), 1) => {
            let held: Vec<String> = members.keys().cloned().collect();
            if !held.is_empty() {
                members.remove(&tc.draw(gs::sampled_from(held)));
            }
        }
        (target, _) if deep => *target = put,
        (_, _) => {}
    }
}

fn ir<T: for<'de> Deserialize<'de>>(value: JsonValue) -> Result<T, String> {
    T::deserialize(value.into_deserializer())
        .map_err(|error: serde::de::value::Error| error.to_string())
}

fn json<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, String> {
    T::deserialize(value).map_err(|error| error.to_string())
}

fn text<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

fn same(payload: &Value) -> bool {
    let entity = json::<AnyEntity>(payload).map(EntityRoot::from);
    let policy = json::<AnyPolicy>(payload).map(PolicyRoot::from);
    assert_eq!(json(payload), entity);
    assert_eq!(json(payload), policy);
    assert_eq!(text(&payload.to_string()), entity);
    assert_eq!(text(&payload.to_string()), policy);
    let (entity, policy) = (entity.ok(), policy.ok());
    assert_eq!(EntityRoot::from_json(payload.clone()).ok(), entity);
    assert_eq!(PolicyRoot::from_json(payload.clone()).ok(), policy);
    if let Ok(tree) = json::<JsonValue>(payload) {
        same_ir(&tree);
    }
    entity.is_some() || policy.is_some()
}

fn same_ir(tree: &JsonValue) {
    let wanted = ir::<AnyEntity>(tree.clone()).map(EntityRoot::from);
    assert_eq!(ir(tree.clone()), wanted);
    let wanted = ir::<AnyPolicy>(tree.clone()).map(PolicyRoot::from);
    assert_eq!(ir(tree.clone()), wanted);
}

#[test]
fn a_form_is_read_as_if_each_were_tried() {
    let payloads = payloads();
    assert_eq!(payloads.len(), 8);
    crate::check_property(0..payloads.len(), |index| assert!(same(&payloads[index])));
    crate::assert_hegel(2_048, |tc| {
        let mut payload = tc.draw(gs::sampled_from(payloads.clone()));
        for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(3)) {
            change(&tc, &mut payload);
        }
        same(&payload);
    });
    crate::check_property([f64::NAN, f64::INFINITY, f64::NEG_INFINITY], |number| {
        for payload in &payloads {
            let Ok(JsonValue::Object(mut members)) = serde_json::from_value(payload.clone()) else {
                unreachable!("a payload is an object")
            };
            members.insert(
                "extensions".to_owned(),
                JsonValue::Object([("demo/1.0.0".to_owned(), JsonValue::Number(number))].into()),
            );
            let tree = JsonValue::Object(members);
            assert!(ir::<EntityRoot>(tree.clone()).is_err());
            assert!(ir::<PolicyRoot>(tree.clone()).is_err());
            same_ir(&tree);
        }
    });
    crate::check_property(0..payloads.len(), |index| {
        let once = payloads[index].to_string();
        let twice = once.replacen('{', r#"{"extensions":{"demo/1.0.0":{"a":1,"a":2}},"#, 1);
        assert!(text::<EntityRoot>(&twice).is_err() && text::<PolicyRoot>(&twice).is_err());
    });
    crate::check_property(
        [
            json!([]),
            json!(["p", "demo.Order", "always", ["reviewer"]]),
        ],
        |list| {
            assert!(json::<EntityRoot>(&list).is_err() && json::<PolicyRoot>(&list).is_err());
        },
    );
}
