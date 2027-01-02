use std::collections::{BTreeMap, BTreeSet};

use norn_checker::grades::grade_rules_with_solver;
use norn_checker::law_honesty::LawProofStatus;
use norn_checker::obligations::conservation::{
    EFFECTS_BALANCE_LAW_ID, KEY_ALIAS_CODE, UNBALANCED_CODE,
};
use norn_checker::obligations::prove::{LinearSolver, prove_admitted_artifact_set};
use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set};
use norn_ir::v2::closure::LawPolicy;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, Let, Literal, Op, Param, ReadPath, RulePayloadV3, RuleVersionV3,
    UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance,
    ObjectTypeName, PropertyId, ProvenanceSource, ScopeRef, SliceDeclaration, SliceKey,
};
use serde_json::{Value, json};

const BALANCE_LAW_ARTIFACT_ID: &str = "core.ValuedEvent.effects_balance.law";

fn env(kind: &ArtifactKind, id: &str, name: &str, payload: Value) -> ArtifactEnvelope {
    let json_payload: norn_ir::JsonValue =
        serde_json::from_value(payload).unwrap_or(norn_ir::JsonValue::Null);
    let artifact_payload = ArtifactPayload::from_kind_json(kind, json_payload)
        .unwrap_or_else(|_| ArtifactPayload::from_kind_object(kind, BTreeMap::new()));
    let namespace = id.split('.').next().unwrap_or("acme").to_owned();
    ArtifactEnvelope {
        ir_version: norn_ir::SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: id.to_owned(),
        namespace,
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: ArtifactLifecycle::Draft,
        scope: ScopeRef {
            org_id: Some("acme".to_owned()),
            environment_id: Some("dev".to_owned()),
            ..ScopeRef::default()
        },
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: Some("fixture.ts".to_owned()),
            actor_id: None,
            created_at: None,
        },
        payload: artifact_payload,
    }
}

fn int_ty(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

fn text_ty() -> CoreType {
    CoreType::Text { max_bytes: 16 }
}

fn params_vec(items: &[(&str, CoreType)]) -> IdxVec<ParamId, Param> {
    let mut out = IdxVec::new();
    for (name, ty) in items {
        assert!(
            out.push(Param {
                name: (*name).to_owned(),
                ty: ty.clone(),
            })
            .is_ok()
        );
    }
    out
}

fn params_map(items: &[(&str, CoreType)]) -> BTreeMap<String, CoreType> {
    items
        .iter()
        .map(|(name, ty)| ((*name).to_owned(), ty.clone()))
        .collect()
}

fn param_rule(id: &str, name: &str, ty: CoreType, slice: Vec<SliceDeclaration>) -> RulePayloadV3 {
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[(name, ty.clone())]),
        output: ty.clone(),
        slice,
        program: CoreProgram {
            params: params_vec(&[(name, ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty,
                    op: Op::Param {
                        param: ParamId::from_raw(0),
                    },
                }],
                result: ValueId::from_raw(0),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn neg_param_rule(
    id: &str,
    name: &str,
    ty: CoreType,
    slice: Vec<SliceDeclaration>,
) -> RulePayloadV3 {
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[(name, ty.clone())]),
        output: ty.clone(),
        slice,
        program: CoreProgram {
            params: params_vec(&[(name, ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: ty.clone(),
                        op: Op::Param {
                            param: ParamId::from_raw(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty,
                        op: Op::Un {
                            fun: UnOp::Neg,
                            arg: ValueId::from_raw(0),
                        },
                    },
                ],
                result: ValueId::from_raw(1),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn affine_param_rule(
    id: &str,
    name: &str,
    scale: i64,
    offset: i64,
    slice: Vec<SliceDeclaration>,
) -> RulePayloadV3 {
    let ty = int_ty(-10_000, 10_000);
    let p_ty = int_ty(-1_000, 1_000);
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[(name, p_ty.clone())]),
        output: ty.clone(),
        slice,
        program: CoreProgram {
            params: params_vec(&[(name, p_ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: p_ty,
                        op: Op::Param {
                            param: ParamId::from_raw(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: int_ty(scale, scale),
                        op: Op::Const {
                            value: Literal::Int(scale),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: ty.clone(),
                        op: Op::Bin {
                            fun: BinOp::Mul,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(3),
                        ty: int_ty(offset, offset),
                        op: Op::Const {
                            value: Literal::Int(offset),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(4),
                        ty,
                        op: Op::Bin {
                            fun: BinOp::Add,
                            lhs: ValueId::from_raw(2),
                            rhs: ValueId::from_raw(3),
                        },
                    },
                ],
                result: ValueId::from_raw(4),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn nonlinear_mul_rule(id: &str) -> RulePayloadV3 {
    let p_ty = int_ty(-100, 100);
    let out_ty = int_ty(-10_000, 10_000);
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[("amt", p_ty.clone()), ("rate", p_ty.clone())]),
        output: out_ty.clone(),
        slice: Vec::new(),
        program: CoreProgram {
            params: params_vec(&[("amt", p_ty.clone()), ("rate", p_ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: p_ty.clone(),
                        op: Op::Param {
                            param: ParamId::from_raw(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: p_ty,
                        op: Op::Param {
                            param: ParamId::from_raw(1),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: out_ty,
                        op: Op::Bin {
                            fun: BinOp::Mul,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn const_text_rule(id: &str, value: &str) -> RulePayloadV3 {
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: BTreeMap::new(),
        output: text_ty(),
        slice: Vec::new(),
        program: CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: text_ty(),
                    op: Op::Const {
                        value: Literal::Text(value.to_owned()),
                    },
                }],
                result: ValueId::from_raw(0),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn canonical_balance_law_payload() -> Value {
    json!({
        "id": EFFECTS_BALANCE_LAW_ID,
        "lawVersion": "0.1",
        "modality": {"kind": "always"},
        "owner": "core",
        "provenance": {"source": "authoring_sdk", "sourcePath": "fixture.ts"},
        "rationale": "signed ledger effects balance to zero",
        "condition": {
            "params": [],
            "body": {
                "lets": [
                    {
                        "id": 0,
                        "ty": {"kind": "list", "maxLen": 1000, "elem": {"kind": "record", "members": {}}},
                        "op": {"kind": "read", "path": {"alias": "self", "property": "effects"}}
                    },
                    {"id": 1, "ty": {"kind": "int", "lo": 0, "hi": 1000}, "op": {"kind": "un", "fun": "len", "arg": 0}},
                    {"id": 2, "ty": {"kind": "int", "lo": 0, "hi": 0}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
                    {"id": 3, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "gt", "lhs": 1, "rhs": 2}}
                ],
                "result": 3
            }
        },
        "response": {
            "kind": "predicate",
            "expression": {
                "params": [],
                "body": {
                    "lets": [
                        {
                            "id": 0,
                            "ty": {
                                "kind": "list",
                                "maxLen": 1000,
                                "elem": {
                                    "kind": "record",
                                    "members": {
                                        "amount": {"kind": "decimal", "scale": 6, "lo": "-10000.000000", "hi": "10000.000000"}
                                    }
                                }
                            },
                            "op": {"kind": "read", "path": {"alias": "self", "property": "effects"}}
                        },
                        {"id": 1, "ty": {"kind": "decimal", "scale": 6, "lo": "0.000000", "hi": "0.000000"}, "op": {"kind": "const", "value": {"kind": "decimal", "value": "0.000000"}}},
                        {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "tally", "list": 0, "measure": {"kind": "sum-compare", "field": "amount", "cmp": "equal", "rhs": 1}}}
                    ],
                    "result": 2
                }
            }
        },
        "scope": {"objectTypes": ["core.ValuedEvent"], "root": {"id": "core.ValuedEvent", "kind": "entity"}},
        "severity": "error",
        "subject": "core.ValuedEvent"
    })
}

fn valued_interfaces_with_law(law_payload: Value) -> Vec<ArtifactEnvelope> {
    let valued_event_iface = env(
        &ArtifactKind::Entity,
        "core.ValuedEvent.interface",
        "ValuedEvent",
        json!({
            "entityVersion": "2.0",
            "interface": {
                "name": "core.ValuedEvent",
                "role": "happening",
                "properties": [
                    {"id": "valuation_currency", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}
                ]
            }
        }),
    );
    let valued_effect_iface = env(
        &ArtifactKind::Entity,
        "core.ValuedLedgerEffect.interface",
        "ValuedLedgerEffect",
        json!({
            "entityVersion": "2.0",
            "interface": {
                "name": "core.ValuedLedgerEffect",
                "role": "happening",
                "properties": [
                    {"id": "amount", "type": {"kind": "integer"}, "constraints": {"min": "-10000", "max": "10000"}},
                    {"id": "currency", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}
                ]
            }
        }),
    );
    let balance_law = env(
        &ArtifactKind::Law,
        BALANCE_LAW_ARTIFACT_ID,
        "effects_balance",
        law_payload,
    );
    vec![valued_event_iface, valued_effect_iface, balance_law]
}

fn valued_interfaces_and_law() -> Vec<ArtifactEnvelope> {
    valued_interfaces_with_law(canonical_balance_law_payload())
}

fn journal_entities() -> Vec<ArtifactEnvelope> {
    let journal = env(
        &ArtifactKind::Entity,
        "acme.Journal.entity",
        "Journal",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Journal",
                "implements": ["core.ValuedEvent"],
                "properties": [
                    {"id": "valuation_currency", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}
                ]
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "acme.Journal",
                        "implements": ["core.ValuedEvent"],
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "properties": {
                            "valuation_currency": {"type": {"kind": "text", "maxBytes": 16}}
                        }
                    }
                }
            }
        }),
    );
    let line = env(
        &ArtifactKind::Entity,
        "acme.LedgerLine.entity",
        "LedgerLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.LedgerLine",
                "implements": ["core.ValuedLedgerEffect"],
                "properties": [
                    {"id": "amount", "type": {"kind": "integer"}, "constraints": {"min": "-10000", "max": "10000"}},
                    {"id": "currency", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}
                ],
                "links": [
                    {"id": "event", "target": "acme.Journal", "inverse": "effects", "cardinality": {"to": "one", "from": "many", "required": true}}
                ]
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "acme.LedgerLine",
                        "implements": ["core.ValuedLedgerEffect"],
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "properties": {
                            "amount": {"type": {"kind": "int", "lo": -10000, "hi": 10000}},
                            "currency": {"type": {"kind": "text", "maxBytes": 16}}
                        }
                    }
                }
            }
        }),
    );
    vec![journal, line]
}

fn access_policy(actions: &[&str]) -> ArtifactEnvelope {
    let mut rules: Vec<Value> = actions
        .iter()
        .map(|a| {
            let rid = a.split('.').nth(1).unwrap_or(a);
            json!({
                "ruleId": rid,
                "resourceType": "acme.Journal",
                "actions": [a],
                "allOf": [{"role": {"anyOf": ["operator"]}}],
                "scope": {"dimensions": ["org", "environment"]}
            })
        })
        .collect();
    for ty in ["acme.Journal", "acme.LedgerLine"] {
        let rid = format!("read_{}", ty.split('.').nth(1).unwrap_or(ty));
        rules.push(json!({
            "ruleId": rid,
            "resourceType": ty,
            "actions": ["norn.read"],
            "allOf": [{"role": {"anyOf": ["operator"]}}],
            "scope": {"dimensions": ["org", "environment"]}
        }));
    }
    env(
        &ArtifactKind::Policy,
        "acme.read.policy",
        "read",
        json!({
            "accessVersion": "0.1",
            "policyId": "acme.read",
            "extensions": {
                "norn.v2/1.0.0": {
                    "access": {"policyId": "acme.read", "roles": ["operator"], "version": "1.0.0"},
                    "declared": true,
                    "domain": {
                        "access": "acme.read",
                        "namespace": "acme",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "version": "1.0.0"
                    }
                }
            },
            "rules": rules
        }),
    )
}

fn post_pair_action(
    name: &str,
    debit_rule: &RulePayloadV3,
    credit_rule: &RulePayloadV3,
    debit_currency: &str,
    credit_currency: &str,
) -> ArtifactEnvelope {
    let action_id = format!("acme.{name}");
    let art_id = format!("acme.{name}.action");
    let ccy_d = const_text_rule(&format!("{action_id}.d_ccy"), debit_currency);
    let ccy_c = const_text_rule(&format!("{action_id}.c_ccy"), credit_currency);
    let ccy_j = const_text_rule(&format!("{action_id}.j_ccy"), debit_currency);
    env(
        &ArtifactKind::Action,
        &art_id,
        name,
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": action_id,
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["ev", "debit", "credit"],
                        "properties": {
                            "ev": {"type": "string"},
                            "debit": {"type": "string"},
                            "credit": {"type": "string"}
                        }
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["amt"],
                        "properties": {"amt": {"type": "integer"}}
                    }
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [
                {"change": "created", "entityKind": "acme.Journal"},
                {"change": "created", "entityKind": "acme.LedgerLine"}
            ],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": action_id,
                            "actionVersion": "2",
                            "bindings": [
                                {"name": "ev", "objectType": "acme.Journal", "mode": "produce"},
                                {"name": "debit", "objectType": "acme.LedgerLine", "mode": "produce"},
                                {"name": "credit", "objectType": "acme.LedgerLine", "mode": "produce"}
                            ]
                        },
                        "inputSchema": {
                            "amt": {"kind": "int", "lo": -1000, "hi": 1000}
                        },
                        "linkWrites": [
                            {"alias": "debit", "link": "event", "targetBinding": "ev"},
                            {"alias": "credit", "link": "event", "targetBinding": "ev"}
                        ],
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": [
                            {"binding": "ev", "objectType": "acme.Journal", "property": "valuation_currency", "rule": ccy_j},
                            {"binding": "debit", "objectType": "acme.LedgerLine", "property": "amount", "rule": debit_rule},
                            {"binding": "debit", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_d},
                            {"binding": "credit", "objectType": "acme.LedgerLine", "property": "amount", "rule": credit_rule},
                            {"binding": "credit", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_c}
                        ]
                    }
                }
            }
        }),
    )
}

fn post_three_leg_split_action() -> ArtifactEnvelope {
    let leg1 = affine_param_rule("acme.split.l1", "amt", 3, 0, Vec::new());
    let leg2 = affine_param_rule("acme.split.l2", "amt", -1, 0, Vec::new());
    let leg3 = affine_param_rule("acme.split.l3", "amt", -2, 0, Vec::new());
    let ccy_usd = const_text_rule("acme.split.usd", "USD");
    let ccy_eur = const_text_rule("acme.split.eur", "EUR");
    let eur_d = param_rule("acme.split.ed", "eur", int_ty(-1_000, 1_000), Vec::new());
    let eur_c = neg_param_rule("acme.split.ec", "eur", int_ty(-1_000, 1_000), Vec::new());
    env(
        &ArtifactKind::Action,
        "acme.split.action",
        "split",
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": "acme.split",
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["ev", "l1", "l2", "l3", "ed", "ec"],
                        "properties": {
                            "ev": {"type": "string"},
                            "l1": {"type": "string"},
                            "l2": {"type": "string"},
                            "l3": {"type": "string"},
                            "ed": {"type": "string"},
                            "ec": {"type": "string"}
                        }
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["amt", "eur"],
                        "properties": {
                            "amt": {"type": "integer"},
                            "eur": {"type": "integer"}
                        }
                    }
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [
                {"change": "created", "entityKind": "acme.Journal"},
                {"change": "created", "entityKind": "acme.LedgerLine"}
            ],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": "acme.split",
                            "actionVersion": "2",
                            "bindings": [
                                {"name": "ev", "objectType": "acme.Journal", "mode": "produce"},
                                {"name": "l1", "objectType": "acme.LedgerLine", "mode": "produce"},
                                {"name": "l2", "objectType": "acme.LedgerLine", "mode": "produce"},
                                {"name": "l3", "objectType": "acme.LedgerLine", "mode": "produce"},
                                {"name": "ed", "objectType": "acme.LedgerLine", "mode": "produce"},
                                {"name": "ec", "objectType": "acme.LedgerLine", "mode": "produce"}
                            ]
                        },
                        "inputSchema": {
                            "amt": {"kind": "int", "lo": -1000, "hi": 1000},
                            "eur": {"kind": "int", "lo": -1000, "hi": 1000}
                        },
                        "linkWrites": [
                            {"alias": "l1", "link": "event", "targetBinding": "ev"},
                            {"alias": "l2", "link": "event", "targetBinding": "ev"},
                            {"alias": "l3", "link": "event", "targetBinding": "ev"},
                            {"alias": "ed", "link": "event", "targetBinding": "ev"},
                            {"alias": "ec", "link": "event", "targetBinding": "ev"}
                        ],
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": [
                            {"binding": "ev", "objectType": "acme.Journal", "property": "valuation_currency", "rule": ccy_usd},
                            {"binding": "l1", "objectType": "acme.LedgerLine", "property": "amount", "rule": leg1},
                            {"binding": "l1", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_usd},
                            {"binding": "l2", "objectType": "acme.LedgerLine", "property": "amount", "rule": leg2},
                            {"binding": "l2", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_usd},
                            {"binding": "l3", "objectType": "acme.LedgerLine", "property": "amount", "rule": leg3},
                            {"binding": "l3", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_usd},
                            {"binding": "ed", "objectType": "acme.LedgerLine", "property": "amount", "rule": eur_d},
                            {"binding": "ed", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_eur},
                            {"binding": "ec", "objectType": "acme.LedgerLine", "property": "amount", "rule": eur_c},
                            {"binding": "ec", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_eur}
                        ]
                    }
                }
            }
        }),
    )
}

fn aliased_pinned_action() -> ArtifactEnvelope {
    let ty = int_ty(-1_000, 1_000);
    let add_a = RulePayloadV3 {
        rule_id: "acme.alias.a".to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[("amt", ty.clone())]),
        output: int_ty(-10_000, 10_000),
        slice: vec![SliceDeclaration {
            name: "a".to_owned(),
            object_type: ObjectTypeName("acme.LedgerLine".to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }],
        program: CoreProgram {
            params: params_vec(&[("amt", ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(-10_000, 10_000),
                        op: Op::Read {
                            path: ReadPath {
                                alias: "a".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("amount".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: ty.clone(),
                        op: Op::Param {
                            param: ParamId::from_raw(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: int_ty(-10_000, 10_000),
                        op: Op::Bin {
                            fun: BinOp::Add,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    };
    let sub_b = RulePayloadV3 {
        rule_id: "acme.alias.b".to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[("amt", ty.clone())]),
        output: int_ty(-10_000, 10_000),
        slice: vec![SliceDeclaration {
            name: "b".to_owned(),
            object_type: ObjectTypeName("acme.LedgerLine".to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }],
        program: CoreProgram {
            params: params_vec(&[("amt", ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(-10_000, 10_000),
                        op: Op::Read {
                            path: ReadPath {
                                alias: "b".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("amount".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty,
                        op: Op::Param {
                            param: ParamId::from_raw(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: int_ty(-10_000, 10_000),
                        op: Op::Bin {
                            fun: BinOp::Sub,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    };
    env(
        &ArtifactKind::Action,
        "acme.alias_edit.action",
        "alias_edit",
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": "acme.alias_edit",
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["a", "b"],
                        "properties": {"a": {"type": "string"}, "b": {"type": "string"}}
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["amt"],
                        "properties": {"amt": {"type": "integer"}}
                    }
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"change": "modified", "entityKind": "acme.LedgerLine"}],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": "acme.alias_edit",
                            "actionVersion": "2",
                            "bindings": [
                                {"name": "a", "objectType": "acme.LedgerLine", "mode": "pin"},
                                {"name": "b", "objectType": "acme.LedgerLine", "mode": "pin"}
                            ]
                        },
                        "slice": [
                            {"name": "a", "objectType": "acme.LedgerLine", "key": "triggerObject"},
                            {"name": "b", "objectType": "acme.LedgerLine", "key": "triggerObject"}
                        ],
                        "inputSchema": {"amt": {"kind": "int", "lo": -1000, "hi": 1000}},
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": [
                            {"binding": "a", "objectType": "acme.LedgerLine", "property": "amount", "rule": add_a},
                            {"binding": "b", "objectType": "acme.LedgerLine", "property": "amount", "rule": sub_b}
                        ]
                    }
                }
            }
        }),
    )
}

fn check_diags(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base,
        tenant: None,
    };
    check_artifact_set(artifacts, &ctx)
        .into_iter()
        .filter(Diagnostic::is_error)
        .map(|d| d.code.as_str().to_owned())
        .collect()
}

#[test]
fn positive_witnesses_certify_balanced_actions_and_grade_checked_proof() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |witness| {
        let mut base = Vec::new();
        let mut artifacts = Vec::new();
        let debit = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let credit = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        let post = post_pair_action("post", &debit, &credit, "USD", "USD");

        match witness {
            0 => {
                artifacts.extend(valued_interfaces_and_law());
                artifacts.extend(journal_entities());
                artifacts.push(post);
                artifacts.push(access_policy(&["acme.post"]));
            }
            1 => {
                artifacts.extend(valued_interfaces_and_law());
                artifacts.extend(journal_entities());
                artifacts.push(post);
                artifacts.push(post_three_leg_split_action());
                artifacts.push(access_policy(&["acme.post", "acme.split"]));
            }
            _ => {
                base.extend(valued_interfaces_and_law());
                base.extend(journal_entities());
                base.push(post);
                artifacts.push(post_three_leg_split_action());
                artifacts.push(access_policy(&["acme.post", "acme.split"]));
            }
        }

        let errors = check_diags(&artifacts, &base);
        assert!(errors.is_empty(), "witness {witness}: {errors:?}");

        let report = prove_admitted_artifact_set(&artifacts, &base, &BTreeSet::new(), None);
        let cert = report.balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID);
        assert!(cert.is_some(), "witness {witness} missing balance cert");
        let cert = cert.unwrap_or_else(|| unreachable!());
        assert_ne!(cert.covered_actions().len(), 0);
        assert_ne!(cert.assembly_digest().len(), 0);
        assert_eq!(cert.witness_count(), cert.covered_actions().len());

        if witness == 2 {
            assert_eq!(cert.covered_actions(), &["acme.post", "acme.split"]);
        } else {
            if witness == 1 {
                let mut reversed = artifacts.clone();
                reversed.reverse();
                let rev_report =
                    prove_admitted_artifact_set(&reversed, &base, &BTreeSet::new(), None);
                let rev_cert =
                    rev_report.balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID);
                assert_eq!(rev_cert, Some(cert));
            }
            let receipts = report.law_receipts(&artifacts);
            let receipt = receipts.iter().find(|r| {
                r.artifact_id == BALANCE_LAW_ARTIFACT_ID && r.law_id == EFFECTS_BALANCE_LAW_ID
            });
            assert!(receipt.is_some(), "witness {witness} missing law receipt");
            if let Some(entry) = receipt {
                assert_eq!(entry.proof, LawProofStatus::CheckedProof);
                assert!(entry.evidence_digest.is_some());
            }
            let mut solver = LinearSolver;
            let grading = grade_rules_with_solver(
                &artifacts,
                &base,
                &BTreeSet::new(),
                &[],
                true,
                Some(&mut solver),
            );
            let graded = grading
                .grades
                .iter()
                .find(|g| g.member == EFFECTS_BALANCE_LAW_ID);
            assert!(graded.is_some(), "missing graded law entry");
            if let Some(entry) = graded {
                assert_eq!(entry.evidence_kind, LawProofStatus::CheckedProof);
            }
        }
    });
}

#[test]
fn mutant_matrix_kills_unbalanced_cross_currency_aliased_and_base_writers() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4], |mutant| {
        let mut base = Vec::new();
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());

        let expected_code = match mutant {
            0 => {
                let d = affine_param_rule("acme.bad.d", "amt", 1, 1, Vec::new());
                let c = neg_param_rule("acme.bad.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
                artifacts.push(access_policy(&["acme.post"]));
                UNBALANCED_CODE
            }
            1 => {
                let d = affine_param_rule("acme.bad.d", "amt", 2, 0, Vec::new());
                let c = neg_param_rule("acme.bad.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
                artifacts.push(access_policy(&["acme.post"]));
                UNBALANCED_CODE
            }
            2 => {
                let d = param_rule("acme.bad.d", "amt", int_ty(-1_000, 1_000), Vec::new());
                let c = neg_param_rule("acme.bad.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                artifacts.push(post_pair_action("post", &d, &c, "USD", "EUR"));
                artifacts.push(access_policy(&["acme.post"]));
                UNBALANCED_CODE
            }
            3 => {
                artifacts.push(aliased_pinned_action());
                artifacts.push(access_policy(&["acme.alias_edit"]));
                KEY_ALIAS_CODE
            }
            _ => {
                let bad_d = affine_param_rule("acme.base_bad.d", "amt", 1, 5, Vec::new());
                let bad_c =
                    neg_param_rule("acme.base_bad.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                base.push(post_pair_action("base_bad", &bad_d, &bad_c, "USD", "USD"));
                let ok_d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
                let ok_c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                artifacts.push(post_pair_action("post", &ok_d, &ok_c, "USD", "USD"));
                artifacts.push(access_policy(&["acme.post", "acme.base_bad"]));
                UNBALANCED_CODE
            }
        };

        let errors = check_diags(&artifacts, &base);
        assert!(
            errors.iter().any(|code| code == expected_code),
            "mutant {mutant} expected {expected_code}, got {errors:?}"
        );
        let report = prove_admitted_artifact_set(&artifacts, &base, &BTreeSet::new(), None);
        assert!(
            report
                .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_none()
        );
        assert!(
            report
                .counterexample(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_some()
        );
    });
}

#[test]
fn fail_closed_on_vacuous_and_nonlinear_writers_and_invariant_on_unrelated_sets() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |case| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        match case {
            0 => {
                artifacts.push(access_policy(&[]));
                let errors = check_diags(&artifacts, &[]);
                assert!(
                    errors.is_empty(),
                    "vacuous set should not refuse: {errors:?}"
                );
                let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
                assert!(
                    report
                        .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                        .is_none()
                );
            }
            1 => {
                let nl = nonlinear_mul_rule("acme.nl.d");
                let c = neg_param_rule("acme.nl.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                artifacts.push(post_pair_action("nl", &nl, &c, "USD", "USD"));
                artifacts.push(access_policy(&["acme.nl"]));
                let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
                assert!(
                    report
                        .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                        .is_none()
                );
            }
            _ => {
                let plain_entity = env(
                    &ArtifactKind::Entity,
                    "acme.Note.entity",
                    "Note",
                    json!({
                        "entityVersion": "2.0",
                        "objectType": {
                            "name": "acme.Note",
                            "properties": [{"id": "count", "type": {"kind": "integer"}, "constraints": {"min": "0", "max": "10"}}]
                        },
                        "extensions": {
                            "norn.v2/1.0.0": {
                                "object": {
                                    "name": "acme.Note",
                                    "version": "1.0.0",
                                    "scope": ["org", "environment"],
                                    "timezone": "UTC",
                                    "properties": {"count": {"type": {"kind": "int", "lo": 0, "hi": 10}}}
                                }
                            }
                        }
                    }),
                );
                let plain = vec![plain_entity];
                let errors = check_diags(&plain, &[]);
                assert!(errors.is_empty(), "unrelated set errors: {errors:?}");
                let report = prove_admitted_artifact_set(&plain, &[], &BTreeSet::new(), None);
                assert!(
                    report
                        .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                        .is_none()
                );
            }
        }
    });
}

fn sub_ledger_line_entity() -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        "acme.SubLedgerLine.entity",
        "SubLedgerLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubLedgerLine",
                "extends": "acme.LedgerLine",
                "properties": []
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "acme.SubLedgerLine",
                        "extends": "acme.LedgerLine",
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "properties": {}
                    }
                }
            }
        }),
    )
}

fn dynamic_link_write_action(dynamic_credit: bool) -> ArtifactEnvelope {
    let debit = param_rule("acme.dyn.d", "amt", int_ty(-1_000, 1_000), Vec::new());
    let credit = neg_param_rule("acme.dyn.c", "amt", int_ty(-1_000, 1_000), Vec::new());
    let ccy_d = const_text_rule("acme.dyn.d_ccy", "USD");
    let ccy_c = const_text_rule("acme.dyn.c_ccy", "USD");
    let target_rule = const_text_rule("acme.dyn.target", "other-ev");
    let credit_link = if dynamic_credit {
        json!({"alias": "credit", "link": "event", "rule": target_rule})
    } else {
        json!({"alias": "credit", "link": "event", "targetBinding": "ev"})
    };
    env(
        &ArtifactKind::Action,
        "acme.dyn.action",
        "dyn",
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": "acme.dyn",
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["ev", "debit", "credit"],
                        "properties": {"ev": {"type": "string"}, "debit": {"type": "string"}, "credit": {"type": "string"}}
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["amt"],
                        "properties": {"amt": {"type": "integer"}}
                    }
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"change": "created", "entityKind": "acme.LedgerLine"}],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": "acme.dyn",
                            "actionVersion": "2",
                            "bindings": [
                                {"name": "ev", "objectType": "acme.Journal", "mode": "pin"},
                                {"name": "debit", "objectType": "acme.LedgerLine", "mode": "produce"},
                                {"name": "credit", "objectType": "acme.LedgerLine", "mode": "produce"}
                            ]
                        },
                        "slice": [{"name": "ev", "objectType": "acme.Journal", "key": "triggerObject"}],
                        "inputSchema": {"amt": {"kind": "int", "lo": -1000, "hi": 1000}},
                        "linkWrites": [
                            {"alias": "debit", "link": "event", "targetBinding": "ev"},
                            credit_link
                        ],
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": [
                            {"binding": "debit", "objectType": "acme.LedgerLine", "property": "amount", "rule": debit},
                            {"binding": "debit", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_d},
                            {"binding": "credit", "objectType": "acme.LedgerLine", "property": "amount", "rule": credit},
                            {"binding": "credit", "objectType": "acme.LedgerLine", "property": "currency", "rule": ccy_c}
                        ]
                    }
                }
            }
        }),
    )
}

#[test]
fn dynamic_rule_link_write_does_not_certify_as_balanced() {
    norn_testkit::finite::check_property([false, true], |dynamic_credit| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        artifacts.push(dynamic_link_write_action(dynamic_credit));
        artifacts.push(access_policy(&["acme.dyn"]));
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(
            certified, !dynamic_credit,
            "dynamic_credit={dynamic_credit}"
        );
    });
}

#[test]
fn bogus_predicate_with_balance_law_id_never_grades_checked_proof() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3], |variant| {
        let mut payload = canonical_balance_law_payload();
        match variant {
            0 => {
                payload["response"] = json!({
                    "kind": "predicate",
                    "expression": {
                        "params": [],
                        "body": {
                            "lets": [{"id": 0, "ty": {"kind": "bool"}, "op": {"kind": "const", "value": {"kind": "bool", "value": true}}}],
                            "result": 0
                        }
                    }
                });
            }
            1 => {
                if let Some(m) = payload.pointer_mut("/response/expression/body/lets/2/op/measure")
                {
                    m["field"] = json!("fee");
                }
            }
            2 => {
                if let Some(m) = payload.pointer_mut("/response/expression/body/lets/2/op/measure")
                {
                    m["cmp"] = json!("greater_than");
                }
            }
            _ => {
                if let Some(v) =
                    payload.pointer_mut("/response/expression/body/lets/1/op/value/value")
                {
                    *v = json!("1.000000");
                }
            }
        }
        let mut artifacts = valued_interfaces_with_law(payload);
        artifacts.extend(journal_entities());
        let debit = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let credit = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        artifacts.push(post_pair_action("post", &debit, &credit, "USD", "USD"));
        artifacts.push(access_policy(&["acme.post"]));

        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        assert!(
            report
                .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_none(),
            "variant {variant} must not certify"
        );
        let mut solver = LinearSolver;
        let grading = grade_rules_with_solver(
            &artifacts,
            &[],
            &BTreeSet::new(),
            &[],
            true,
            Some(&mut solver),
        );
        for entry in grading
            .grades
            .iter()
            .filter(|g| g.member == EFFECTS_BALANCE_LAW_ID)
        {
            assert_ne!(
                entry.evidence_kind,
                LawProofStatus::CheckedProof,
                "variant {variant} must not grade CheckedProof"
            );
        }
    });
}

fn mutate_payload(artifact: &mut ArtifactEnvelope, f: impl FnOnce(&mut Value)) {
    let kind = artifact.kind();
    let mut payload = serde_json::to_value(artifact.payload.to_json_value()).unwrap_or(Value::Null);
    f(&mut payload);
    let jp: norn_ir::JsonValue =
        serde_json::from_value(payload).unwrap_or(norn_ir::JsonValue::Null);
    artifact.payload = ArtifactPayload::from_kind_json(&kind, jp)
        .unwrap_or_else(|_| ArtifactPayload::from_kind_object(&kind, BTreeMap::new()));
}

#[test]
fn subtype_and_base_pinned_effects_detected_as_aliased() {
    norn_testkit::finite::check_property([0_u8, 1], |order| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        artifacts.push(sub_ledger_line_entity());
        let (first_ty, second_ty) = if order == 0 {
            ("acme.LedgerLine", "acme.SubLedgerLine")
        } else {
            ("acme.SubLedgerLine", "acme.LedgerLine")
        };
        let mut action = aliased_pinned_action();
        mutate_payload(&mut action, |payload| {
            payload["writes"] = json!([
                {"change": "modified", "entityKind": "acme.LedgerLine"},
                {"change": "modified", "entityKind": "acme.SubLedgerLine"}
            ]);
            for (ptr, ty) in [
                (
                    "/extensions/norn.v2~11.0.0/action/contract/bindings/0",
                    first_ty,
                ),
                (
                    "/extensions/norn.v2~11.0.0/action/contract/bindings/1",
                    second_ty,
                ),
                ("/extensions/norn.v2~11.0.0/action/slice/0", first_ty),
                ("/extensions/norn.v2~11.0.0/action/slice/1", second_ty),
                ("/extensions/norn.v2~11.0.0/action/writes/0", first_ty),
                ("/extensions/norn.v2~11.0.0/action/writes/1", second_ty),
                (
                    "/extensions/norn.v2~11.0.0/action/writes/0/rule/slice/0",
                    first_ty,
                ),
                (
                    "/extensions/norn.v2~11.0.0/action/writes/1/rule/slice/0",
                    second_ty,
                ),
            ] {
                let slot = payload.pointer_mut(ptr);
                assert!(slot.is_some(), "missing {ptr}");
                if let Some(obj) = slot {
                    obj["objectType"] = json!(ty);
                }
            }
        });
        artifacts.push(action);
        let mut policy = access_policy(&["acme.alias_edit"]);
        mutate_payload(&mut policy, |pp| {
            if let Some(rules) = pp["rules"].as_array_mut() {
                rules.push(json!({
                    "ruleId": "read_SubLedgerLine",
                    "resourceType": "acme.SubLedgerLine",
                    "actions": ["norn.read"],
                    "allOf": [{"role": {"anyOf": ["operator"]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                }));
            }
        });
        artifacts.push(policy);

        let errors = check_diags(&artifacts, &[]);
        assert!(
            errors.iter().any(|code| code == KEY_ALIAS_CODE),
            "order {order} expected {KEY_ALIAS_CODE}, got {errors:?}"
        );
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        assert!(
            report
                .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_none()
        );
    });
}

#[test]
fn consumed_effect_without_amount_write_does_not_certify() {
    norn_testkit::finite::check_property([false, true], |with_consume| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let debit = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let credit = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        let mut action = post_pair_action("post", &debit, &credit, "USD", "USD");
        if with_consume {
            mutate_payload(&mut action, |payload| {
                let bindings =
                    payload.pointer_mut("/extensions/norn.v2~11.0.0/action/contract/bindings");
                assert!(bindings.is_some());
                if let Some(arr) = bindings.and_then(Value::as_array_mut) {
                    arr.push(json!({
                        "name": "old_leg",
                        "objectType": "acme.LedgerLine",
                        "mode": "consume"
                    }));
                }
                if let Some(map) = payload
                    .pointer_mut("/inputSchema/properties/ids/properties")
                    .and_then(Value::as_object_mut)
                {
                    map.insert("old_leg".to_owned(), json!({"type": "string"}));
                }
                if let Some(arr) = payload
                    .pointer_mut("/inputSchema/properties/ids/required")
                    .and_then(Value::as_array_mut)
                {
                    arr.push(json!("old_leg"));
                }
            });
        }
        artifacts.push(action);
        artifacts.push(access_policy(&["acme.post"]));

        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(certified, !with_consume, "with_consume={with_consume}");
    });
}

#[test]
fn cyclic_and_diamond_amount_programs_terminate_without_stalling() {
    norn_testkit::finite::check_property([false, true], |cyclic| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let p_ty = int_ty(-10, 10);
        let body = if cyclic {
            Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: p_ty.clone(),
                    op: Op::Un {
                        fun: UnOp::Neg,
                        arg: ValueId::from_raw(0),
                    },
                }],
                result: ValueId::from_raw(0),
            }
        } else {
            let mut lets = vec![Let {
                id: ValueId::from_raw(0),
                ty: p_ty.clone(),
                op: Op::Param {
                    param: ParamId::from_raw(0),
                },
            }];
            for step in 1_u32..=24 {
                let prev = ValueId::from_raw(step.saturating_sub(1));
                lets.push(Let {
                    id: ValueId::from_raw(step),
                    ty: int_ty(-10_000_000, 10_000_000),
                    op: Op::Bin {
                        fun: BinOp::Add,
                        lhs: prev,
                        rhs: prev,
                    },
                });
            }
            Block {
                lets,
                result: ValueId::from_raw(24),
            }
        };
        let debit = RulePayloadV3 {
            rule_id: "acme.dag.d".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: params_map(&[("amt", p_ty.clone())]),
            output: int_ty(-10_000_000, 10_000_000),
            slice: Vec::new(),
            program: CoreProgram {
                params: params_vec(&[("amt", p_ty.clone())]),
                tables: IdxVec::new(),
                body,
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        let credit = neg_param_rule("acme.dag.c", "amt", p_ty, Vec::new());
        artifacts.push(post_pair_action("dag", &debit, &credit, "USD", "USD"));
        artifacts.push(access_policy(&["acme.dag"]));
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        assert!(
            report
                .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_none()
        );
    });
}

#[test]
fn non_effects_inverse_and_infeasible_imbalance_fail_closed_without_false_errors() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |case| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        match case {
            0 => {
                if let Some(line) = artifacts
                    .iter_mut()
                    .find(|a| a.artifact_id == "acme.LedgerLine.entity")
                {
                    mutate_payload(line, |p| {
                        let link = p.pointer_mut("/objectType/links/0");
                        assert!(link.is_some());
                        if let Some(link) = link {
                            link["inverse"] = json!("audit");
                        }
                    });
                }
                let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
                let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
                artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
                artifacts.push(access_policy(&["acme.post"]));
                let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
                assert!(
                    report
                        .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                        .is_none(),
                    "non-effects inverse must not certify"
                );
            }
            1 => {
                let d = param_rule("acme.zero.d", "amt", int_ty(0, 0), Vec::new());
                let c = affine_param_rule("acme.zero.c", "amt", 0, 0, Vec::new());
                let mut act = post_pair_action("zero", &d, &c, "USD", "USD");
                mutate_payload(&mut act, |p| {
                    let inp = p.pointer_mut("/extensions/norn.v2~11.0.0/action/inputSchema");
                    assert!(inp.is_some());
                    if let Some(inp) = inp {
                        inp["amt"] = json!({"kind": "int", "lo": 0, "hi": 0});
                    }
                });
                artifacts.push(act);
                artifacts.push(access_policy(&["acme.zero"]));
                let errors = check_diags(&artifacts, &[]);
                assert!(
                    !errors.iter().any(|code| code == UNBALANCED_CODE),
                    "singleton zero should not emit {UNBALANCED_CODE}: {errors:?}"
                );
            }
            _ => {
                let p_ty = int_ty(-1_000, 1_000);
                let eq_guard = RulePayloadV3 {
                    rule_id: "acme.guarded.eq".to_owned(),
                    rule_version: RuleVersionV3::V3,
                    params: params_map(&[("credit", p_ty.clone()), ("debit", p_ty.clone())]),
                    output: CoreType::Bool,
                    slice: Vec::new(),
                    program: CoreProgram {
                        params: params_vec(&[("credit", p_ty.clone()), ("debit", p_ty.clone())]),
                        tables: IdxVec::new(),
                        body: Block {
                            lets: vec![
                                Let {
                                    id: ValueId::from_raw(0),
                                    ty: p_ty.clone(),
                                    op: Op::Param {
                                        param: ParamId::from_raw(0),
                                    },
                                },
                                Let {
                                    id: ValueId::from_raw(1),
                                    ty: p_ty.clone(),
                                    op: Op::Param {
                                        param: ParamId::from_raw(1),
                                    },
                                },
                                Let {
                                    id: ValueId::from_raw(2),
                                    ty: CoreType::Bool,
                                    op: Op::Bin {
                                        fun: BinOp::Ne,
                                        lhs: ValueId::from_raw(0),
                                        rhs: ValueId::from_raw(1),
                                    },
                                },
                            ],
                            result: ValueId::from_raw(2),
                        },
                    },
                    bound: None,
                    on_unknown: LawPolicy::default(),
                };
                let d = param_rule("acme.guarded.d", "debit", p_ty.clone(), Vec::new());
                let c = neg_param_rule("acme.guarded.c", "credit", p_ty, Vec::new());
                let mut act = post_pair_action("guarded", &d, &c, "USD", "USD");
                mutate_payload(&mut act, |p| {
                    p["inputSchema"]["properties"]["input"] = json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["debit", "credit"],
                        "properties": {
                            "debit": {"type": "integer"},
                            "credit": {"type": "integer"}
                        }
                    });
                    let action = p.pointer_mut("/extensions/norn.v2~11.0.0/action");
                    assert!(action.is_some());
                    if let Some(action) = action {
                        action["inputSchema"] = json!({
                            "debit": {"kind": "int", "lo": -1000, "hi": 1000},
                            "credit": {"kind": "int", "lo": -1000, "hi": 1000}
                        });
                        action["preconditions"] = json!([{"refusal": "acme.unbalanced", "rule": eq_guard, "payload": {}}]);
                        action["refusals"] = json!(["acme.unbalanced"]);
                    }
                });
                artifacts.push(act);
                let mut policy = access_policy(&["acme.guarded"]);
                mutate_payload(&mut policy, |pp| {
                    let ext = pp.pointer_mut("/extensions/norn.v2~11.0.0");
                    assert!(ext.is_some());
                    if let Some(ext) = ext {
                        ext["refusals"] =
                            json!([{"category": "precondition", "code": "acme.unbalanced"}]);
                    }
                });
                artifacts.push(policy);
                let errors = check_diags(&artifacts, &[]);
                assert!(
                    errors.is_empty(),
                    "guarded debit == credit action must admit cleanly: {errors:?}"
                );
                let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
                assert!(
                    report
                        .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                        .is_none()
                );
            }
        }
    });
}

#[test]
fn guarded_aliased_pinned_action_is_unknown_not_refused() {
    norn_testkit::finite::check_property([false, true], |with_guard| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let mut act = aliased_pinned_action();
        let mut policy = access_policy(&["acme.alias_edit"]);
        if with_guard {
            let guard_rule = RulePayloadV3 {
                rule_id: "acme.alias_edit.guard".to_owned(),
                rule_version: RuleVersionV3::V3,
                params: BTreeMap::new(),
                output: CoreType::Bool,
                slice: vec![
                    SliceDeclaration {
                        name: "a".to_owned(),
                        object_type: ObjectTypeName("acme.LedgerLine".to_owned()),
                        key: SliceKey::TriggerObject,
                        optional: false,
                    },
                    SliceDeclaration {
                        name: "b".to_owned(),
                        object_type: ObjectTypeName("acme.LedgerLine".to_owned()),
                        key: SliceKey::TriggerObject,
                        optional: false,
                    },
                ],
                program: CoreProgram {
                    params: IdxVec::new(),
                    tables: IdxVec::new(),
                    body: Block {
                        lets: vec![
                            Let {
                                id: ValueId::from_raw(0),
                                ty: int_ty(-10_000, 10_000),
                                op: Op::Read {
                                    path: ReadPath {
                                        alias: "a".to_owned(),
                                        hops: Vec::new(),
                                        property: PropertyId("amount".to_owned()),
                                    },
                                },
                            },
                            Let {
                                id: ValueId::from_raw(1),
                                ty: int_ty(-10_000, 10_000),
                                op: Op::Read {
                                    path: ReadPath {
                                        alias: "b".to_owned(),
                                        hops: Vec::new(),
                                        property: PropertyId("amount".to_owned()),
                                    },
                                },
                            },
                            Let {
                                id: ValueId::from_raw(2),
                                ty: CoreType::Bool,
                                op: Op::Bin {
                                    fun: BinOp::Eq,
                                    lhs: ValueId::from_raw(0),
                                    rhs: ValueId::from_raw(1),
                                },
                            },
                        ],
                        result: ValueId::from_raw(2),
                    },
                },
                bound: None,
                on_unknown: LawPolicy::default(),
            };
            mutate_payload(&mut act, |p| {
                let action = p.pointer_mut("/extensions/norn.v2~11.0.0/action");
                assert!(action.is_some());
                if let Some(action) = action {
                    action["preconditions"] =
                        json!([{"refusal": "acme.same_row", "rule": guard_rule, "payload": {}}]);
                    action["refusals"] = json!(["acme.same_row"]);
                }
            });
            mutate_payload(&mut policy, |pp| {
                let ext = pp.pointer_mut("/extensions/norn.v2~11.0.0");
                assert!(ext.is_some());
                if let Some(ext) = ext {
                    ext["refusals"] =
                        json!([{"category": "precondition", "code": "acme.same_row"}]);
                }
            });
        }
        artifacts.push(act);
        artifacts.push(policy);
        let errors = check_diags(&artifacts, &[]);
        let has_alias_err = errors.iter().any(|code| code == KEY_ALIAS_CODE);
        assert_eq!(
            has_alias_err, !with_guard,
            "with_guard={with_guard}: {errors:?}"
        );
        if with_guard {
            assert!(
                errors.is_empty(),
                "guarded pinned pair must admit cleanly: {errors:?}"
            );
        }
    });
}

fn event_side_action(mode: u8) -> ArtifactEnvelope {
    let ccy_j = const_text_rule("acme.side.j_ccy", "USD");
    let target_rule = const_text_rule("acme.side.target", "eff-1");
    let (bindings, ids_req, ids_props, link_writes, writes) = match mode {
        0 => (
            json!([{"name": "ev", "objectType": "acme.Journal", "mode": "pin"}]),
            json!(["ev"]),
            json!({"ev": {"type": "string"}}),
            json!([{"alias": "ev", "link": "effects", "rule": target_rule}]),
            json!([]),
        ),
        1 => (
            json!([
                {"name": "ev", "objectType": "acme.Journal", "mode": "pin"},
                {"name": "e", "objectType": "acme.LedgerLine", "mode": "pin"}
            ]),
            json!(["ev", "e"]),
            json!({"ev": {"type": "string"}, "e": {"type": "string"}}),
            json!([{"alias": "ev", "link": "effects", "targetBinding": "e"}]),
            json!([]),
        ),
        _ => (
            json!([{"name": "ev", "objectType": "acme.Journal", "mode": "pin"}]),
            json!(["ev"]),
            json!({"ev": {"type": "string"}}),
            json!([]),
            json!([{"binding": "ev", "objectType": "acme.Journal", "property": "valuation_currency", "rule": ccy_j}]),
        ),
    };
    let slice = if mode == 1 {
        json!([
            {"name": "ev", "objectType": "acme.Journal", "key": "triggerObject"},
            {"name": "e", "objectType": "acme.LedgerLine", "key": "triggerObject"}
        ])
    } else {
        json!([{"name": "ev", "objectType": "acme.Journal", "key": "triggerObject"}])
    };
    env(
        &ArtifactKind::Action,
        "acme.side.action",
        "side",
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": "acme.side",
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ids_req,
                        "properties": ids_props
                    },
                    "input": {"type": "object", "additionalProperties": false, "properties": {}}
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"change": "modified", "entityKind": "acme.Journal"}],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": "acme.side",
                            "actionVersion": "2",
                            "bindings": bindings
                        },
                        "slice": slice,
                        "inputSchema": {},
                        "linkWrites": link_writes,
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": writes
                    }
                }
            }
        }),
    )
}

#[test]
fn event_side_effects_link_write_does_not_certify() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |mode| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
        artifacts.push(event_side_action(mode));
        artifacts.push(access_policy(&["acme.post", "acme.side"]));
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        if mode < 2 {
            assert!(
                !certified,
                "mode {mode}: event-side effects write must not certify"
            );
        } else {
            assert!(
                certified,
                "mode {mode}: unrelated event write should still certify"
            );
        }
    });
}

#[test]
fn two_pinned_events_do_not_falsely_emit_unbalanced() {
    norn_testkit::finite::check_property([false, true], |shared_target| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let d = param_rule("acme.two_ev.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.two_ev.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        let mut act = post_pair_action("two_ev", &d, &c, "USD", "USD");
        mutate_payload(&mut act, |p| {
            p["inputSchema"]["properties"]["ids"] = json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["ev1", "ev2", "debit", "credit"],
                "properties": {
                    "ev1": {"type": "string"},
                    "ev2": {"type": "string"},
                    "debit": {"type": "string"},
                    "credit": {"type": "string"}
                }
            });
            p["writes"] = json!([{"change": "created", "entityKind": "acme.LedgerLine"}]);
            let action = p.pointer_mut("/extensions/norn.v2~11.0.0/action");
            assert!(action.is_some());
            if let Some(action) = action {
                action["contract"]["bindings"] = json!([
                    {"name": "ev1", "objectType": "acme.Journal", "mode": "pin"},
                    {"name": "ev2", "objectType": "acme.Journal", "mode": "pin"},
                    {"name": "debit", "objectType": "acme.LedgerLine", "mode": "produce"},
                    {"name": "credit", "objectType": "acme.LedgerLine", "mode": "produce"}
                ]);
                action["slice"] = json!([
                    {"name": "ev1", "objectType": "acme.Journal", "key": "triggerObject"},
                    {"name": "ev2", "objectType": "acme.Journal", "key": "triggerObject"}
                ]);
                let credit_target = if shared_target { "ev1" } else { "ev2" };
                action["linkWrites"] = json!([
                    {"alias": "debit", "link": "event", "targetBinding": "ev1"},
                    {"alias": "credit", "link": "event", "targetBinding": credit_target}
                ]);
                if let Some(writes) = action["writes"].as_array_mut() {
                    writes.retain(|w| w["binding"] != "ev");
                }
            }
        });
        artifacts.push(act);
        artifacts.push(access_policy(&["acme.two_ev"]));
        let errors = check_diags(&artifacts, &[]);
        assert!(
            errors.is_empty(),
            "shared_target={shared_target} must admit cleanly: {errors:?}"
        );
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let cert = report.balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID);
        assert_eq!(cert.is_some(), shared_target);
    });
}

#[test]
fn unmodeled_effects_inverse_linker_prevents_certification() {
    norn_testkit::finite::check_property([false, true], |writes_unmodeled| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let base_line = env(
            &ArtifactKind::Entity,
            "acme.BaseLine.entity",
            "BaseLine",
            json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "acme.BaseLine",
                    "properties": [
                        {"id": "amount", "type": {"kind": "integer"}, "constraints": {"min": "-1000000", "max": "1000000"}},
                        {"id": "currency", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}
                    ],
                    "links": [{
                        "id": "event",
                        "target": "acme.Journal",
                        "inverse": "effects",
                        "cardinality": {"to": "one", "from": "many", "required": true}
                    }]
                },
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "name": "acme.BaseLine",
                            "version": "1.0.0",
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "properties": {
                                "amount": {"type": {"kind": "int", "lo": -1_000_000, "hi": 1_000_000}},
                                "currency": {"type": {"kind": "text", "maxBytes": 16}}
                            },
                            "links": {
                                "event": {
                                    "target": "acme.Journal",
                                    "cardinality": {"to": "one", "from": "many", "required": true}
                                }
                            }
                        }
                    }
                }
            }),
        );
        artifacts.push(base_line);
        let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        let mut act = post_pair_action("post", &d, &c, "USD", "USD");
        if writes_unmodeled {
            let extra_amt = param_rule("acme.post.e", "amt", int_ty(-1_000, 1_000), Vec::new());
            let extra_ccy = const_text_rule("acme.post.e_ccy", "USD");
            mutate_payload(&mut act, |p| {
                p["inputSchema"]["properties"]["ids"]["required"] =
                    json!(["ev", "debit", "credit", "extra"]);
                p["inputSchema"]["properties"]["ids"]["properties"]["extra"] =
                    json!({"type": "string"});
                if let Some(w) = p["writes"].as_array_mut() {
                    w.push(json!({"change": "created", "entityKind": "acme.BaseLine"}));
                }
                let action = p.pointer_mut("/extensions/norn.v2~11.0.0/action");
                assert!(action.is_some());
                if let Some(action) = action {
                    if let Some(b) = action["contract"]["bindings"].as_array_mut() {
                        b.push(json!({
                            "name": "extra",
                            "objectType": "acme.BaseLine",
                            "mode": "produce"
                        }));
                    }
                    if let Some(lw) = action["linkWrites"].as_array_mut() {
                        lw.push(json!({
                            "alias": "extra",
                            "link": "event",
                            "targetBinding": "ev"
                        }));
                    }
                    if let Some(ws) = action["writes"].as_array_mut() {
                        ws.push(json!({
                            "binding": "extra",
                            "objectType": "acme.BaseLine",
                            "property": "amount",
                            "rule": extra_amt
                        }));
                        ws.push(json!({
                            "binding": "extra",
                            "objectType": "acme.BaseLine",
                            "property": "currency",
                            "rule": extra_ccy
                        }));
                    }
                }
            });
        }
        artifacts.push(act);
        let mut policy = access_policy(&["acme.post"]);
        mutate_payload(&mut policy, |pp| {
            if let Some(rules) = pp["rules"].as_array_mut() {
                rules.push(json!({
                    "ruleId": "read_base",
                    "resourceType": "acme.BaseLine",
                    "actions": ["norn.read"],
                    "allOf": [{"role": {"anyOf": ["operator"]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                }));
            }
        });
        artifacts.push(policy);
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let cert = report.balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID);
        assert_eq!(cert.is_some(), !writes_unmodeled);
    });
}

fn read_text_prop_rule(id: &str, alias: &str, object_type: &str, prop: &str) -> RulePayloadV3 {
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: BTreeMap::new(),
        output: text_ty(),
        slice: vec![SliceDeclaration {
            name: alias.to_owned(),
            object_type: ObjectTypeName(object_type.to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }],
        program: CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: text_ty(),
                    op: Op::Read {
                        path: ReadPath {
                            alias: alias.to_owned(),
                            hops: Vec::new(),
                            property: PropertyId(prop.to_owned()),
                        },
                    },
                }],
                result: ValueId::from_raw(0),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn shift_amount_by_param_rule(
    id: &str,
    alias: &str,
    object_type: &str,
    param_name: &str,
    fun: BinOp,
) -> RulePayloadV3 {
    let p_ty = int_ty(-1_000, 1_000);
    let row_ty = int_ty(-10_000, 10_000);
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: params_map(&[(param_name, p_ty.clone())]),
        output: row_ty.clone(),
        slice: vec![SliceDeclaration {
            name: alias.to_owned(),
            object_type: ObjectTypeName(object_type.to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }],
        program: CoreProgram {
            params: params_vec(&[(param_name, p_ty.clone())]),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: row_ty.clone(),
                        op: Op::Read {
                            path: ReadPath {
                                alias: alias.to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("amount".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: p_ty,
                        op: Op::Param {
                            param: ParamId::from_raw(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: row_ty,
                        op: Op::Bin {
                            fun,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn add_const_amount_rule(id: &str, alias: &str, object_type: &str, delta: i64) -> RulePayloadV3 {
    let row_ty = int_ty(-10_000, 10_000);
    RulePayloadV3 {
        rule_id: id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: BTreeMap::new(),
        output: row_ty.clone(),
        slice: vec![SliceDeclaration {
            name: alias.to_owned(),
            object_type: ObjectTypeName(object_type.to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }],
        program: CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: row_ty.clone(),
                        op: Op::Read {
                            path: ReadPath {
                                alias: alias.to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("amount".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: int_ty(delta, delta),
                        op: Op::Const {
                            value: Literal::Int(delta),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: row_ty,
                        op: Op::Bin {
                            fun: BinOp::Add,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

fn base_row_entity() -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        "acme.BaseRow.entity",
        "BaseRow",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.BaseRow",
                "properties": [
                    {"id": "amount", "type": {"kind": "integer"}, "constraints": {"min": "-10000", "max": "10000"}},
                    {"id": "currency", "type": {"kind": "text"}, "constraints": {"maxLength": 16}}
                ]
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "acme.BaseRow",
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "properties": {
                            "amount": {"type": {"kind": "int", "lo": -10000, "hi": 10000}},
                            "currency": {"type": {"kind": "text", "maxBytes": 16}}
                        }
                    }
                }
            }
        }),
    )
}

fn tamper_target_action(name: &str, target_type: &str) -> ArtifactEnvelope {
    let action_id = format!("acme.{name}");
    let rule = add_const_amount_rule(&format!("{action_id}.amt"), "row", target_type, 500);
    env(
        &ArtifactKind::Action,
        &format!("{action_id}.action"),
        name,
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": action_id,
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["row"],
                        "properties": {"row": {"type": "string"}}
                    },
                    "input": {"type": "object", "additionalProperties": false, "properties": {}}
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"change": "modified", "entityKind": target_type}],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": action_id,
                            "actionVersion": "2",
                            "bindings": [
                                {"name": "row", "objectType": target_type, "mode": "pin"}
                            ]
                        },
                        "slice": [
                            {"name": "row", "objectType": target_type, "key": "triggerObject"}
                        ],
                        "inputSchema": {},
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": [
                            {"binding": "row", "objectType": target_type, "property": "amount", "rule": rule}
                        ]
                    }
                }
            }
        }),
    )
}

fn set_ptr(root: &mut Value, ptr: &str, value: Value) {
    let slot = root.pointer_mut(ptr);
    assert!(slot.is_some(), "missing {ptr}");
    if let Some(slot) = slot {
        *slot = value;
    }
}

fn insert_field(root: &mut Value, ptr: &str, key: &str, value: Value) {
    let obj = if ptr.is_empty() {
        root.as_object_mut()
    } else {
        root.pointer_mut(ptr).and_then(Value::as_object_mut)
    };
    assert!(obj.is_some(), "missing object at {ptr}");
    if let Some(obj) = obj {
        obj.insert(key.to_owned(), value);
    }
}

fn dotted_balanced_action() -> ArtifactEnvelope {
    let d = param_rule("acme.collide.d", "amt", int_ty(-1_000, 1_000), Vec::new());
    let c = neg_param_rule("acme.collide.c", "amt", int_ty(-1_000, 1_000), Vec::new());
    let mut act = post_pair_action("collide", &d, &c, "USD", "USD");
    mutate_payload(&mut act, |p| {
        set_ptr(
            p,
            "/inputSchema/properties/ids",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["e.event", "debit", "credit"],
                "properties": {
                    "e.event": {"type": "string"},
                    "debit": {"type": "string"},
                    "credit": {"type": "string"}
                }
            }),
        );
        set_ptr(
            p,
            "/extensions/norn.v2~11.0.0/action/contract/bindings/0/name",
            json!("e.event"),
        );
        set_ptr(
            p,
            "/extensions/norn.v2~11.0.0/action/linkWrites/0/targetBinding",
            json!("e.event"),
        );
        set_ptr(
            p,
            "/extensions/norn.v2~11.0.0/action/linkWrites/1/targetBinding",
            json!("e.event"),
        );
        set_ptr(
            p,
            "/extensions/norn.v2~11.0.0/action/writes/0/binding",
            json!("e.event"),
        );
    });
    act
}

fn colliding_partition_action(ev_mode: &str) -> ArtifactEnvelope {
    let sub_e = shift_amount_by_param_rule(
        "acme.collide.e_amt",
        "e",
        "acme.LedgerLine",
        "amt",
        BinOp::Sub,
    );
    let p_amt = param_rule(
        "acme.collide.p_amt",
        "amt",
        int_ty(-1_000, 1_000),
        Vec::new(),
    );
    let p_ccy = read_text_prop_rule("acme.collide.p_ccy", "e", "acme.LedgerLine", "currency");
    let ev_ccy = const_text_rule("acme.collide.ev_ccy", "USD");
    let mut slice = json!([{"name": "e", "objectType": "acme.LedgerLine", "key": "triggerObject"}]);
    if ev_mode == "pin"
        && let Some(arr) = slice.as_array_mut()
    {
        arr.push(json!({"name": "e.event", "objectType": "acme.Journal", "key": "triggerObject"}));
    }
    let mut writes = json!([
        {"binding": "e", "objectType": "acme.LedgerLine", "property": "amount", "rule": sub_e},
        {"binding": "p", "objectType": "acme.LedgerLine", "property": "amount", "rule": p_amt},
        {"binding": "p", "objectType": "acme.LedgerLine", "property": "currency", "rule": p_ccy}
    ]);
    if ev_mode == "produce"
        && let Some(arr) = writes.as_array_mut()
    {
        arr.push(json!({"binding": "e.event", "objectType": "acme.Journal", "property": "valuation_currency", "rule": ev_ccy}));
    }
    env(
        &ArtifactKind::Action,
        "acme.collide.action",
        "collide",
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": "acme.collide",
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["e", "e.event", "p"],
                        "properties": {
                            "e": {"type": "string"},
                            "e.event": {"type": "string"},
                            "p": {"type": "string"}
                        }
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["amt"],
                        "properties": {"amt": {"type": "integer"}}
                    }
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [
                {"change": "modified", "entityKind": "acme.LedgerLine"},
                {"change": "created", "entityKind": "acme.LedgerLine"}
            ],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": "acme.collide",
                            "actionVersion": "2",
                            "bindings": [
                                {"name": "e", "objectType": "acme.LedgerLine", "mode": "pin"},
                                {"name": "e.event", "objectType": "acme.Journal", "mode": ev_mode},
                                {"name": "p", "objectType": "acme.LedgerLine", "mode": "produce"}
                            ]
                        },
                        "slice": slice,
                        "inputSchema": {"amt": {"kind": "int", "lo": -1000, "hi": 1000}},
                        "linkWrites": [{"alias": "p", "link": "event", "targetBinding": "e.event"}],
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": writes
                    }
                }
            }
        }),
    )
}

#[test]
fn partition_namespace_collision_never_certifies_across_bound_and_pinned_events() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |mode| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let action = match mode {
            0 => colliding_partition_action("pin"),
            1 => colliding_partition_action("produce"),
            _ => dotted_balanced_action(),
        };
        artifacts.push(action);
        artifacts.push(access_policy(&["acme.collide"]));

        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(certified, mode == 2, "mode {mode}");
        if mode < 2 {
            let mut solver = LinearSolver;
            let grading = grade_rules_with_solver(
                &artifacts,
                &[],
                &BTreeSet::new(),
                &[],
                true,
                Some(&mut solver),
            );
            for entry in grading
                .grades
                .iter()
                .filter(|g| g.member == EFFECTS_BALANCE_LAW_ID)
            {
                assert_ne!(entry.evidence_kind, LawProofStatus::CheckedProof);
            }
            let has_cex = report
                .counterexample(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_some();
            assert_eq!(has_cex, mode == 1, "mode {mode} counterexample");
        }
    });
}

fn v2_sub_line_entity() -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        "acme.V2SubLine.entity",
        "V2SubLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {"name": "acme.V2SubLine", "properties": []},
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "acme.V2SubLine",
                        "extends": "acme.LedgerLine",
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "properties": {}
                    }
                }
            }
        }),
    )
}

fn retype_pair_action(name: &str, effect_type: &str, offset: i64) -> ArtifactEnvelope {
    let bad_d = affine_param_rule(&format!("acme.{name}.d"), "amt", 1, offset, Vec::new());
    let bad_c = neg_param_rule(
        &format!("acme.{name}.c"),
        "amt",
        int_ty(-1_000, 1_000),
        Vec::new(),
    );
    let mut act = post_pair_action(name, &bad_d, &bad_c, "USD", "USD");
    mutate_payload(&mut act, |p| {
        set_ptr(
            p,
            "/writes",
            json!([
                {"change": "created", "entityKind": "acme.Journal"},
                {"change": "created", "entityKind": effect_type}
            ]),
        );
        for ptr in [
            "/extensions/norn.v2~11.0.0/action/contract/bindings/1/objectType",
            "/extensions/norn.v2~11.0.0/action/contract/bindings/2/objectType",
            "/extensions/norn.v2~11.0.0/action/writes/1/objectType",
            "/extensions/norn.v2~11.0.0/action/writes/2/objectType",
            "/extensions/norn.v2~11.0.0/action/writes/3/objectType",
            "/extensions/norn.v2~11.0.0/action/writes/4/objectType",
        ] {
            set_ptr(p, ptr, json!(effect_type));
        }
    });
    act
}

#[test]
fn polymorphic_ancestor_and_v2_extends_writers_do_not_certify() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5], |mode| {
        let mut artifacts = valued_interfaces_and_law();
        let mut entities = journal_entities();
        if matches!(mode, 0 | 1 | 4) {
            artifacts.push(base_row_entity());
            if let Some(line) = entities
                .iter_mut()
                .find(|a| a.artifact_id == "acme.LedgerLine.entity")
            {
                mutate_payload(line, |p| {
                    let target = if mode == 4 {
                        "/extensions/norn.v2~11.0.0/object"
                    } else {
                        "/objectType"
                    };
                    insert_field(p, target, "extends", json!("acme.BaseRow"));
                });
            }
        }
        if mode == 5
            && let Some(line) = entities
                .iter_mut()
                .find(|a| a.artifact_id == "acme.LedgerLine.entity")
        {
            mutate_payload(line, |p| {
                insert_field(
                    p,
                    "/objectType/properties/0",
                    "computed",
                    json!({"ruleId": "acme.computed_amount"}),
                );
            });
        }
        artifacts.extend(entities);
        let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
        match mode {
            0 | 4 => {
                artifacts.push(tamper_target_action("tamper_base", "acme.BaseRow"));
                artifacts.push(access_policy(&["acme.post", "acme.tamper_base"]));
            }
            1 | 5 => artifacts.push(access_policy(&["acme.post"])),
            2 => {
                artifacts.push(tamper_target_action(
                    "tamper_iface",
                    "core.ValuedLedgerEffect",
                ));
                artifacts.push(access_policy(&["acme.post", "acme.tamper_iface"]));
            }
            _ => {
                artifacts.push(v2_sub_line_entity());
                artifacts.push(retype_pair_action("v2sub", "acme.V2SubLine", 5));
                artifacts.push(access_policy(&["acme.post", "acme.v2sub"]));
            }
        }
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(certified, mode == 1, "mode {mode}");
    });
}

fn plain_entity(name: &str, links: &Value) -> ArtifactEnvelope {
    let full = format!("acme.{name}");
    env(
        &ArtifactKind::Entity,
        &format!("{full}.entity"),
        name,
        json!({
            "entityVersion": "2.0",
            "objectType": {"name": full, "properties": [], "links": links},
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": full,
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "properties": {}
                    }
                }
            }
        }),
    )
}

fn link_only_action(bindings: &Value, slice: &Value, link_writes: &Value) -> ArtifactEnvelope {
    env(
        &ArtifactKind::Action,
        "acme.link_test.action",
        "link_test",
        json!({
            "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
            "actionId": "acme.link_test",
            "idempotent": false,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {"type": "object"},
                    "input": {"type": "object", "additionalProperties": false, "properties": {}}
                }
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "acme.read",
                        "contract": {
                            "actionId": "acme.link_test",
                            "actionVersion": "2",
                            "bindings": bindings
                        },
                        "slice": slice,
                        "inputSchema": {},
                        "linkWrites": link_writes,
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "writes": []
                    }
                }
            }
        }),
    )
}

fn link_test_shape(mode: u8) -> (Value, Value, Value) {
    let dyn_rule = const_text_rule("acme.link_test.target", "row-1");
    match mode {
        0 => (
            json!([{"name": "ev", "objectType": "acme.Journal", "mode": "pin"}]),
            json!([{"name": "ev", "objectType": "acme.Journal", "key": "triggerObject"}]),
            json!([{"alias": "ev", "link": "primary_line", "rule": dyn_rule}]),
        ),
        1 | 2 => (
            json!([{"name": "w", "objectType": "acme.Wrapper", "mode": "pin"}]),
            json!([{"name": "w", "objectType": "acme.Wrapper", "key": "triggerObject"}]),
            json!([{"alias": "w", "link": "ref_target", "rule": dyn_rule}]),
        ),
        3 => (
            json!([
                {"name": "e", "objectType": "acme.LedgerLine", "mode": "pin"},
                {"name": "w", "objectType": "acme.Wrapper", "mode": "pin"}
            ]),
            json!([
                {"name": "e", "objectType": "acme.LedgerLine", "key": "triggerObject"},
                {"name": "w", "objectType": "acme.Wrapper", "key": "triggerObject"}
            ]),
            json!([{"alias": "e", "link": "audit_ref", "targetBinding": "w"}]),
        ),
        4 => (
            json!([
                {"name": "ev", "objectType": "acme.Journal", "mode": "produce"},
                {"name": "e", "objectType": "acme.LedgerLine", "mode": "pin"}
            ]),
            json!([{"name": "e", "objectType": "acme.LedgerLine", "key": "triggerObject"}]),
            json!([]),
        ),
        7 => (
            json!([
                {"name": "e", "objectType": "acme.LedgerLine", "mode": "pin"},
                {"name": "ev", "objectType": "acme.Journal", "mode": "pin"}
            ]),
            json!([
                {"name": "e", "objectType": "acme.LedgerLine", "key": "triggerObject"},
                {"name": "ev", "objectType": "acme.Journal", "key": "triggerObject"}
            ]),
            json!([{"alias": "e", "link": "event", "targetBinding": "ev"}]),
        ),
        _ => (
            json!([
                {"name": "w", "objectType": "acme.Wrapper", "mode": "pin"},
                {"name": "h", "objectType": "acme.Holder", "mode": "pin"}
            ]),
            json!([
                {"name": "w", "objectType": "acme.Wrapper", "key": "triggerObject"},
                {"name": "h", "objectType": "acme.Holder", "key": "triggerObject"}
            ]),
            json!([{"alias": "w", "link": "ref_target", "targetBinding": "h"}]),
        ),
    }
}

#[test]
fn unsafe_link_writes_and_event_implicit_links_fail_closed() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5, 6, 7], |mode| {
        let mut artifacts = valued_interfaces_and_law();
        let mut entities = journal_entities();
        if mode == 2 {
            artifacts.push(base_row_entity());
            if let Some(line) = entities
                .iter_mut()
                .find(|a| a.artifact_id == "acme.LedgerLine.entity")
            {
                mutate_payload(line, |p| {
                    insert_field(p, "/objectType", "extends", json!("acme.BaseRow"));
                });
            }
        }
        if mode == 4
            && let Some(journal) = entities
                .iter_mut()
                .find(|a| a.artifact_id == "acme.Journal.entity")
        {
            mutate_payload(journal, |p| {
                insert_field(
                    p,
                    "/objectType",
                    "links",
                    json!([{"id": "effects", "target": "acme.LedgerLine", "cardinality": {"to": "one", "from": "many", "required": false}}]),
                );
            });
        }
        artifacts.extend(entities);
        if mode == 6 {
            let mut override_sub = sub_ledger_line_entity();
            mutate_payload(&mut override_sub, |p| {
                insert_field(
                    p,
                    "/objectType",
                    "links",
                    json!([{"id": "event", "target": "acme.Journal", "inverse": "entries", "cardinality": {"to": "one", "from": "many", "required": true}}]),
                );
            });
            artifacts.push(override_sub);
            artifacts.push(retype_pair_action("sub_post", "acme.SubLedgerLine", 0));
            artifacts.push(access_policy(&["acme.sub_post"]));
            let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
            assert!(
                report
                    .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                    .is_none()
            );
            return;
        }
        let wrapper_target = match mode {
            1 => "acme.LedgerLine",
            2 => "acme.BaseRow",
            _ => "acme.Holder",
        };
        let empty = json!([]);
        let wrapper_links = json!([{"id": "ref_target", "target": wrapper_target, "cardinality": {"to": "one", "from": "many", "required": false}}]);
        artifacts.push(plain_entity("Holder", &empty));
        artifacts.push(plain_entity("Wrapper", &wrapper_links));
        let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
        let (bindings, slice, link_writes) = link_test_shape(mode);
        artifacts.push(link_only_action(&bindings, &slice, &link_writes));
        artifacts.push(access_policy(&["acme.post", "acme.link_test"]));
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(certified, mode == 5, "mode {mode}");
    });
}

fn hybrid_v1_v2_action(mode: u8) -> ArtifactEnvelope {
    let bindings = json!([{"name": "h", "objectType": "acme.Holder", "mode": "pin"}]);
    let slice = json!([{"name": "h", "objectType": "acme.Holder", "key": "triggerObject"}]);
    let empty = json!([]);
    let mut act = link_only_action(&bindings, &slice, &empty);
    mutate_payload(&mut act, |p| match mode {
        0 => {
            insert_field(
                p,
                "",
                "effectProgram",
                json!({"effects": [{"kind": "mutate_parent_with_rows"}]}),
            );
        }
        1 => {
            insert_field(p, "", "synchronousRule", json!({"target": "acme.Journal"}));
        }
        _ => {
            insert_field(
                p,
                "",
                "effectProgram",
                json!({"effects": [{"kind": "set_property", "entity": "acme.Holder"}]}),
            );
        }
    });
    act
}

#[test]
fn hybrid_v1_v2_actions_with_effect_program_or_sync_rule_fail_closed() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |mode| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let empty = json!([]);
        artifacts.push(plain_entity("Holder", &empty));
        let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
        artifacts.push(hybrid_v1_v2_action(mode));
        artifacts.push(access_policy(&["acme.post", "acme.link_test"]));
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(certified, mode == 2, "mode {mode}");
    });
}

fn double_entry_entities() -> Vec<ArtifactEnvelope> {
    let mut entities = journal_entities();
    if let Some(ev) = entities
        .iter_mut()
        .find(|a| a.artifact_id == "acme.Journal.entity")
    {
        mutate_payload(ev, |p| {
            insert_field(
                p,
                "/objectType",
                "links",
                json!([
                    {"id": "period", "target": "acme.Cycle", "cardinality": {"to": "one", "from": "many", "required": true}},
                    {"id": "provider", "target": "acme.Counterparty", "cardinality": {"to": "one", "from": "many", "required": false}},
                    {"id": "receiver", "target": "acme.Counterparty", "cardinality": {"to": "one", "from": "many", "required": false}}
                ]),
            );
        });
    }
    if let Some(line) = entities
        .iter_mut()
        .find(|a| a.artifact_id == "acme.LedgerLine.entity")
    {
        mutate_payload(line, |p| {
            if let Some(links) = p
                .pointer_mut("/objectType/links")
                .and_then(Value::as_array_mut)
            {
                links.push(json!({
                    "id": "account",
                    "target": "acme.BookAccount",
                    "cardinality": {"to": "one", "from": "many", "required": true}
                }));
            }
        });
    }
    let empty = json!([]);
    entities.push(plain_entity("Cycle", &empty));
    entities.push(plain_entity("Counterparty", &empty));
    entities.push(plain_entity("BookAccount", &empty));
    entities
}

#[test]
fn double_entry_pack_with_declared_account_period_and_party_links_certifies() {
    norn_testkit::finite::check_property([false, true], |with_party_links| {
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(double_entry_entities());
        let d = param_rule("acme.entry.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.entry.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        let mut act = post_pair_action("entry", &d, &c, "USD", "USD");
        mutate_payload(&mut act, |p| {
            if let Some(b) = p
                .pointer_mut("/extensions/norn.v2~11.0.0/action/contract/bindings")
                .and_then(Value::as_array_mut)
            {
                b.push(json!({"name": "period", "objectType": "acme.Cycle", "mode": "pin"}));
                b.push(
                    json!({"name": "debit_acct", "objectType": "acme.BookAccount", "mode": "pin"}),
                );
                b.push(
                    json!({"name": "credit_acct", "objectType": "acme.BookAccount", "mode": "pin"}),
                );
                if with_party_links {
                    b.push(
                        json!({"name": "prov", "objectType": "acme.Counterparty", "mode": "pin"}),
                    );
                    b.push(
                        json!({"name": "recv", "objectType": "acme.Counterparty", "mode": "pin"}),
                    );
                }
            }
            if let Some(lw) = p
                .pointer_mut("/extensions/norn.v2~11.0.0/action/linkWrites")
                .and_then(Value::as_array_mut)
            {
                lw.push(json!({"alias": "ev", "link": "period", "targetBinding": "period"}));
                lw.push(
                    json!({"alias": "debit", "link": "account", "targetBinding": "debit_acct"}),
                );
                lw.push(
                    json!({"alias": "credit", "link": "account", "targetBinding": "credit_acct"}),
                );
                if with_party_links {
                    lw.push(json!({"alias": "ev", "link": "provider", "targetBinding": "prov"}));
                    lw.push(json!({"alias": "ev", "link": "receiver", "targetBinding": "recv"}));
                }
            }
        });
        artifacts.push(act);
        artifacts.push(access_policy(&["acme.entry"]));
        let report = prove_admitted_artifact_set(&artifacts, &[], &BTreeSet::new(), None);
        assert!(
            report
                .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
                .is_some(),
            "with_party_links={with_party_links}: valid double-entry pack must certify"
        );
    });
}

fn false_embedded_law() -> RulePayloadV3 {
    RulePayloadV3 {
        rule_id: EFFECTS_BALANCE_LAW_ID.to_owned(),
        rule_version: RuleVersionV3::V3,
        params: BTreeMap::new(),
        output: CoreType::Bool,
        slice: Vec::new(),
        program: CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Bool,
                    op: Op::Const {
                        value: Literal::Bool(false),
                    },
                }],
                result: ValueId::from_raw(0),
            },
        },
        bound: None,
        on_unknown: LawPolicy::default(),
    }
}

#[test]
fn hybrid_and_duplicate_balance_laws_never_promote_receipts() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3], |mode| {
        let mut base = Vec::new();
        let mut artifacts = valued_interfaces_and_law();
        artifacts.extend(journal_entities());
        let d = param_rule("acme.post.d", "amt", int_ty(-1_000, 1_000), Vec::new());
        let c = neg_param_rule("acme.post.c", "amt", int_ty(-1_000, 1_000), Vec::new());
        artifacts.push(post_pair_action("post", &d, &c, "USD", "USD"));
        artifacts.push(access_policy(&["acme.post"]));

        match mode {
            0 => {
                if let Some(law) = artifacts
                    .iter_mut()
                    .find(|a| a.artifact_id == BALANCE_LAW_ARTIFACT_ID)
                {
                    mutate_payload(law, |p| {
                        insert_field(
                            p,
                            "",
                            "extensions",
                            json!({"norn.v2/1.0.0": {"laws": [false_embedded_law()]}}),
                        );
                    });
                }
            }
            1 => {
                if let Some(law) = artifacts
                    .iter()
                    .find(|a| a.artifact_id == BALANCE_LAW_ARTIFACT_ID)
                    .cloned()
                {
                    base.push(law.clone());
                    artifacts.push(law);
                }
            }
            3 => {
                if let Some(law) = artifacts
                    .iter_mut()
                    .find(|a| a.artifact_id == BALANCE_LAW_ARTIFACT_ID)
                {
                    mutate_payload(law, |p| {
                        insert_field(
                            p,
                            "",
                            "objectType",
                            json!({"name": "acme.Fake", "invariants": []}),
                        );
                    });
                }
            }
            _ => {}
        }

        let report = prove_admitted_artifact_set(&artifacts, &base, &BTreeSet::new(), None);
        let certified = report
            .balance_certificate(BALANCE_LAW_ARTIFACT_ID, EFFECTS_BALANCE_LAW_ID)
            .is_some();
        assert_eq!(certified, mode == 2, "mode {mode}");
        let receipts = report.law_receipts(&artifacts);
        let promoted = receipts.iter().any(|entry| {
            entry.artifact_id == BALANCE_LAW_ARTIFACT_ID
                && entry.law_id == EFFECTS_BALANCE_LAW_ID
                && entry.proof == LawProofStatus::CheckedProof
        });
        assert_eq!(promoted, mode == 2, "mode {mode} receipt promotion");
    });
}
