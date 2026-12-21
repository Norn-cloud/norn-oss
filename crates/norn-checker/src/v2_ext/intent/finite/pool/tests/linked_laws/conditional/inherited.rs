use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::core::Literal;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, ObjectTypeDef};
use serde_json::{Value, json};

use super::super::super::assess as assess_pool;
use super::super::check_closed_unknown;
use super::{
    EXT_PROPS, FIRST, Graph, LAW_ID, LINK, PEER, PROJECT_FUEL, ResolvedTypes, Result, Subject,
    Writer, check_fields, obj, put, rule,
};
use crate::entity_instance::EffectiveObjectType;
use crate::entity_model::{EntityContext, EntityModel, effective_object_types};
use crate::v2_ext::payload_json;

const BASE: &str = "demo.TaxonomyBase";
const SUB: &str = "demo.SubTaxonomy";

fn kind_ty() -> CoreType {
    CoreType::Enum {
        values: ["reduced".to_owned(), "standard".to_owned()]
            .into_iter()
            .collect(),
    }
}

const fn code_ty() -> CoreType {
    CoreType::Text { max_bytes: 32 }
}

fn stored_enum() -> Value {
    json!({"kind": "enum", "values": [{"value": "reduced"}, {"value": "standard"}]})
}

fn typed_rule(id: &str, output: &CoreType, slice: &Value, lets: &Value, result: u32) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": output,
        "slice": slice,
        "program": {"params": [], "body": {"lets": lets, "result": result}}
    })
}

fn base_payload() -> Value {
    json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": BASE,
            "properties": [{"id": "kind", "type": stored_enum()}]
        }
    })
}

fn peer_law() -> Value {
    let k = kind_ty();
    let slice = json!([{"name": "tax", "objectType": PEER, "key": "triggerObject"}]);
    let lets = json!([
        {"id": 0, "ty": &k, "op": {"kind": "read", "path": {"alias": "tax", "property": "kind"}}},
        {"id": 1, "ty": &k, "op": {"kind": "const", "value": Literal::Enum("standard".into())}},
        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
    ]);
    rule("demo.Taxonomy.kind_standard", &slice, &lets, 2)
}

fn peer_payload(law: &Value) -> Value {
    let k = kind_ty();
    let t = code_ty();
    json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": PEER,
            "extends": BASE,
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "secret", "type": {"kind": "text"}, "markings": ["demo.pii"]}
            ]
        },
        "extensions": {
            "norn.v2/1.0.0": {
                "object": {
                    "name": PEER,
                    "extends": BASE,
                    "properties": {
                        "kind": {"type": k},
                        "code": {"type": &t},
                        "secret": {"type": &t, "markings": ["demo.pii"]}
                    }
                },
                "laws": [law]
            }
        }
    })
}

fn peer_ctor() -> Value {
    let k = kind_ty();
    let t = code_ty();
    let empty = json!([]);
    let kind_write = typed_rule(
        "demo.write_taxonomy_kind",
        &k,
        &empty,
        &json!([{"id": 0, "ty": &k, "op": {"kind": "const", "value": Literal::Enum("standard".into())}}]),
        0,
    );
    let code_write = typed_rule(
        "demo.write_taxonomy_code",
        &t,
        &empty,
        &json!([{"id": 0, "ty": &t, "op": {"kind": "const", "value": Literal::Text("tax-std".into())}}]),
        0,
    );
    let secret_write = typed_rule(
        "demo.write_taxonomy_secret",
        &t,
        &empty,
        &json!([{"id": 0, "ty": &t, "op": {"kind": "const", "value": Literal::Text("pii-1".into())}}]),
        0,
    );
    json!({"action": {
        "contract": {"bindings": [{"name": "tax", "objectType": PEER, "mode": "produce"}]},
        "slice": [],
        "writes": [
            {"binding": "tax", "objectType": PEER, "property": "kind", "rule": kind_write},
            {"binding": "tax", "objectType": PEER, "property": "code", "rule": code_write},
            {"binding": "tax", "objectType": PEER, "property": "secret", "rule": secret_write}
        ]
    }})
}

fn order_law() -> Value {
    let k = kind_ty();
    let t = code_ty();
    let slice = json!([{"name": "rec", "objectType": FIRST, "key": "triggerObject"}]);
    let lets = json!([
        {"id": 0, "ty": &k, "op": {"kind": "read", "path": {"alias": "rec", "property": "kind"}}},
        {"id": 1, "ty": &k, "op": {"kind": "read", "path": {"alias": "rec", "hops": [LINK], "property": "kind"}}},
        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}},
        {"id": 3, "ty": &t, "op": {"kind": "read", "path": {"alias": "rec", "property": "code"}}},
        {"id": 4, "ty": &t, "op": {"kind": "read", "path": {"alias": "rec", "hops": [LINK], "property": "code"}}},
        {"id": 5, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 3, "rhs": 4}},
        {"id": 6, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "and", "lhs": 2, "rhs": 5}}
    ]);
    rule(LAW_ID, &slice, &lets, 6)
}

fn order_payload(law: &Value) -> Value {
    let k = kind_ty();
    let t = code_ty();
    let card = json!({"from": "many", "to": "one", "required": true});
    json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": FIRST,
            "properties": [
                {"id": "kind", "type": stored_enum()},
                {"id": "code", "type": {"kind": "text"}}
            ],
            "links": [{"id": LINK, "target": PEER, "cardinality": card}]
        },
        "extensions": {
            "norn.v2/1.0.0": {
                "object": {
                    "name": FIRST,
                    "properties": {
                        "kind": {"type": k},
                        "code": {"type": t}
                    },
                    "links": {LINK: {"target": PEER, "cardinality": card}}
                },
                "laws": [law]
            }
        }
    })
}

fn order_ctor() -> Value {
    let k = kind_ty();
    let t = code_ty();
    let slice = json!([{"name": "tax", "objectType": PEER, "key": "triggerObject"}]);
    let kind_write = typed_rule(
        "demo.write_order_kind",
        &k,
        &slice,
        &json!([{"id": 0, "ty": &k, "op": {"kind": "read", "path": {"alias": "tax", "property": "kind"}}}]),
        0,
    );
    let code_write = typed_rule(
        "demo.write_order_code",
        &t,
        &slice,
        &json!([{"id": 0, "ty": &t, "op": {"kind": "read", "path": {"alias": "tax", "property": "code"}}}]),
        0,
    );
    json!({"action": {
        "contract": {"bindings": [
            {"name": "rec", "objectType": FIRST, "mode": "produce"},
            {"name": "tax", "objectType": PEER, "mode": "pin"}
        ]},
        "slice": slice,
        "writes": [
            {"binding": "rec", "objectType": FIRST, "property": "kind", "rule": kind_write},
            {"binding": "rec", "objectType": FIRST, "property": "code", "rule": code_write}
        ],
        "linkWrites": [{
            "alias": "rec",
            "objectType": FIRST,
            "link": LINK,
            "targetType": PEER,
            "targetBinding": "tax"
        }]
    }})
}

fn update_writer(
    object_type: &str,
    alias: &str,
    property: &str,
    ty: &CoreType,
    value: &Literal,
    rule_id: &str,
) -> Value {
    let slice = json!([{"name": alias, "objectType": object_type, "key": "triggerObject"}]);
    let write = typed_rule(
        rule_id,
        ty,
        &slice,
        &json!([{"id": 0, "ty": ty, "op": {"kind": "const", "value": value}}]),
        0,
    );
    json!({"action": {
        "contract": {"bindings": [{"name": alias, "objectType": object_type, "mode": "pin"}]},
        "slice": slice,
        "writes": [{"binding": alias, "objectType": object_type, "property": property, "rule": write}]
    }})
}

fn action_payload(id: &str, ext: &Value) -> Value {
    json!({
        "actionId": id,
        "idempotent": false,
        "ledgered": true,
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "scopeRequired": ["orgId", "environmentId"],
        "extensions": {"norn.v2/1.0.0": ext}
    })
}

fn envelope(kind: &str, name: &str, payload: &Value) -> Result<ArtifactEnvelope> {
    serde_json::from_value(json!({
        "artifactId": format!("demo.{name}.{kind}"),
        "dependencies": [],
        "irVersion": "0.1",
        "kind": kind,
        "lifecycle": "draft",
        "name": name,
        "namespace": "demo",
        "payload": payload,
        "provenance": {"source": "authoring_sdk"},
        "scope": {"environmentId": "dev", "orgId": "org_demo"},
        "version": "1.0.0"
    }))
    .map_err(|e| e.to_string())
}

struct InheritedFixture {
    base: Value,
    peer: Value,
    peer_ctor: Value,
    order: Value,
    order_ctor: Value,
    peer_law: Value,
    order_law: Value,
}

impl InheritedFixture {
    fn new() -> Self {
        let p_law = peer_law();
        let o_law = order_law();
        Self {
            base: base_payload(),
            peer: peer_payload(&p_law),
            peer_ctor: peer_ctor(),
            order: order_payload(&o_law),
            order_ctor: order_ctor(),
            peer_law: p_law,
            order_law: o_law,
        }
    }

    fn graph(&self) -> Graph<'_> {
        let mut graph = Graph::default();
        graph.subjects.insert(
            PEER,
            Subject {
                name: PEER,
                artifact: PEER,
                payload: &self.peer,
                ancestors: vec![&self.base],
                candidate: true,
                laws: BTreeMap::from([(
                    "demo.Taxonomy.kind_standard".to_owned(),
                    self.peer_law.clone(),
                )]),
                inherited: BTreeMap::new(),
                writers: BTreeMap::from([(
                    "demo.create_taxonomy",
                    Writer {
                        artifact: "demo.create_taxonomy",
                        extension: &self.peer_ctor,
                        creates: true,
                        updates: false,
                    },
                )]),
                reads: BTreeSet::new(),
                boundaries: BTreeSet::new(),
            },
        );
        graph.subjects.insert(
            FIRST,
            Subject {
                name: FIRST,
                artifact: FIRST,
                payload: &self.order,
                ancestors: Vec::new(),
                candidate: true,
                laws: BTreeMap::from([(LAW_ID.to_owned(), self.order_law.clone())]),
                inherited: BTreeMap::new(),
                writers: BTreeMap::from([(
                    "demo.create_order",
                    Writer {
                        artifact: "demo.create_order",
                        extension: &self.order_ctor,
                        creates: true,
                        updates: false,
                    },
                )]),
                reads: BTreeSet::new(),
                boundaries: BTreeSet::new(),
            },
        );
        graph
    }
}

fn resolve_peer(peer: &Value, ancestor: &Value) -> Result<EffectiveObjectType> {
    let defs: Vec<ObjectTypeDef> = [peer, ancestor]
        .into_iter()
        .map(|item| {
            let raw = item
                .get("objectType")
                .cloned()
                .ok_or("missing objectType")?;
            serde_json::from_value(raw).map_err(|e| e.to_string())
        })
        .collect::<Result<_>>()?;
    let registry = BTreeSet::new();
    let model = EntityModel {
        interfaces: &[],
        object_types: &defs,
        extensions: &[],
    };
    let context = EntityContext {
        catalog: &[],
        registry: &registry,
        base: EntityModel::EMPTY,
        tenant: None,
    };
    effective_object_types(&model, &context)
        .map_err(|err| format!("effective view refused: {}", err.dimension))?
        .remove(&0)
        .map(|(ty, _)| ty)
        .ok_or_else(|| "missing effective object type".to_owned())
}

fn check_inherited(g: &Graph<'_>, eff: Option<&EffectiveObjectType>, linked: bool) -> Result<()> {
    check_fields(g, eff, linked, &["code", "kind"])
}

fn check_no_full_proof(g: &Graph<'_>, eff: Option<&EffectiveObjectType>) -> Result<()> {
    let peer = g.subjects.get(PEER).ok_or("missing peer")?;
    let first = g.subjects.get(FIRST).ok_or("missing first")?;
    let named = eff.map_or_else(ResolvedTypes::new, |e| ResolvedTypes::from([(PEER, e)]));
    let mut fuel = TurnFuel::new(PROJECT_FUEL);
    let report = assess_pool(vec![peer, first], g, &named, &mut fuel);
    check_closed_unknown(&report, PEER)?;
    check_closed_unknown(&report, FIRST)
}

#[test]
fn inherited_enum_and_local_code_with_unrelated_marked_field_get_checked_implication() -> Result<()>
{
    let fx = InheritedFixture::new();
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let mut g = fx.graph();
    check_inherited(&g, None, true)?;
    check_inherited(&g, Some(&eff), true)?;
    check_no_full_proof(&g, None)?;
    check_no_full_proof(&g, Some(&eff))?;

    let secret_edit = update_writer(
        PEER,
        "tax",
        "secret",
        &code_ty(),
        &Literal::Text("pii-2".into()),
        "demo.edit_taxonomy_secret",
    );
    put(
        &mut g,
        PEER,
        "demo.edit_taxonomy_secret",
        &secret_edit,
        false,
    )?;
    check_inherited(&g, None, true)?;
    check_inherited(&g, Some(&eff), true)?;
    check_no_full_proof(&g, None)?;
    check_no_full_proof(&g, Some(&eff))
}

#[test]
fn marked_ancestor_or_read_fields_lose_claim() -> Result<()> {
    let mut fx = InheritedFixture::new();
    obj(&mut fx.base, "/objectType")?.insert("markings".into(), json!(["demo.pii"]));
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let g = fx.graph();
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)?;

    let mut fx = InheritedFixture::new();
    obj(&mut fx.base, "/objectType/properties/0")?.insert("markings".into(), json!(["demo.pii"]));
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let g = fx.graph();
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)?;

    let mut fx = InheritedFixture::new();
    obj(&mut fx.peer, "/objectType/properties/0")?.insert("markings".into(), json!(["demo.pii"]));
    obj(&mut fx.peer, &format!("{EXT_PROPS}/code"))?.insert("markings".into(), json!(["demo.pii"]));
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let g = fx.graph();
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)
}

#[test]
fn omitted_storage_and_mutated_kind_lose_claim() -> Result<()> {
    let mut fx = InheritedFixture::new();
    obj(&mut fx.base, "/objectType")?.insert("properties".into(), json!([]));
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let g = fx.graph();
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)?;

    let mut fx = InheritedFixture::new();
    fx.peer
        .pointer_mut("/objectType/properties")
        .and_then(Value::as_array_mut)
        .ok_or("missing peer properties")?
        .retain(|field| field.get("id").and_then(Value::as_str) != Some("code"));
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let g = fx.graph();
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)?;

    let fx = InheritedFixture::new();
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let edit_kind = update_writer(
        PEER,
        "tax",
        "kind",
        &kind_ty(),
        &Literal::Enum("reduced".into()),
        "demo.edit_taxonomy_kind",
    );
    let mut g = fx.graph();
    put(&mut g, PEER, "demo.edit_taxonomy_kind", &edit_kind, false)?;
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)?;

    let mut fx = InheritedFixture::new();
    fx.peer_ctor
        .pointer_mut("/action/writes")
        .and_then(Value::as_array_mut)
        .ok_or("missing peer writes")?
        .retain(|write| write.get("property").and_then(Value::as_str) != Some("kind"));
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let g = fx.graph();
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)
}

#[test]
fn descendant_writer_blocks_inherited_target_claim() -> Result<()> {
    let fx = InheritedFixture::new();
    let eff = resolve_peer(&fx.peer, &fx.base)?;
    let mut artifacts = vec![
        envelope("entity", "TaxonomyBase", &fx.base)?,
        envelope("entity", "Taxonomy", &fx.peer)?,
        envelope(
            "action",
            "create_taxonomy",
            &action_payload("demo.create_taxonomy", &fx.peer_ctor),
        )?,
        envelope("entity", "Order", &fx.order)?,
        envelope(
            "action",
            "create_order",
            &action_payload("demo.create_order", &fx.order_ctor),
        )?,
    ];
    let pool: Vec<_> = artifacts.iter().map(|a| (a, payload_json(a))).collect();
    let g = Graph::build(&pool, 0);
    check_inherited(&g, None, true)?;
    check_inherited(&g, Some(&eff), true)?;

    let k = kind_ty();
    let t = code_ty();
    let sub_entity = json!({
        "entityVersion": "2.0",
        "objectType": {"name": SUB, "extends": PEER, "properties": []},
        "extensions": {
            "norn.v2/1.0.0": {
                "object": {
                    "name": SUB,
                    "extends": PEER,
                    "properties": {
                        "kind": {"type": &k},
                        "code": {"type": &t},
                        "secret": {"type": &t, "markings": ["demo.pii"]}
                    }
                }
            }
        }
    });
    let sub_edit = update_writer(
        SUB,
        "sub",
        "kind",
        &k,
        &Literal::Enum("reduced".into()),
        "demo.edit_sub_taxonomy_kind",
    );
    artifacts.push(envelope("entity", "SubTaxonomy", &sub_entity)?);
    artifacts.push(envelope(
        "action",
        "edit_sub_taxonomy_kind",
        &action_payload("demo.edit_sub_taxonomy_kind", &sub_edit),
    )?);
    let pool: Vec<_> = artifacts.iter().map(|a| (a, payload_json(a))).collect();
    let g = Graph::build(&pool, 0);
    let peer = g.subjects.get(PEER).ok_or("missing peer")?;
    assert!(
        peer.boundaries
            .iter()
            .any(|b| b.contains("inherited writes"))
    );
    check_inherited(&g, None, false)?;
    check_inherited(&g, Some(&eff), false)
}
