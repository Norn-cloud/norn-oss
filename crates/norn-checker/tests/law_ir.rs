#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "law contract assertions"
)]

use crate::{
    checker_fixture::{assert_code, check_set, diagnostic_cases},
    ir_fixture as ir,
};
use norn_checker::verification::{
    LawWriter, RetainedLawMembership, codes, conservative_closure, effective_law_instances,
    retained_law_membership,
};
use norn_checker::{ArtifactRef, Diagnostic, EntityArtifactSetContext};
use norn_datalog::graph::Budget;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, CompositionPackRoot, LawIR, LawRoot,
    PackInstance, PackInstanceRef,
};
use norn_testkit::hegel::{Hegel, generators};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const ORDER: &str = "commerce.SalesOrder.entity";

const CONTRACT: &str = "core.Order.interface";

const RECORDS: &str = include_str!("../../../fixtures/law-ir/entities.json");

const LAWS: &str = include_str!("../../../fixtures/law-ir/laws.json");

const RETAINED_BUDGET: Budget = Budget {
    max_nodes: 128,
    max_edges: 1024,
    max_steps: 4096,
};

const CLOSURE_BUDGET: Budget = Budget {
    max_nodes: 100,
    max_edges: 100,
    max_steps: 1000,
};

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("fixture decodes")
}

fn laws() -> Vec<Value> {
    serde_json::from_str(LAWS).expect("law fixtures")
}

fn entities() -> Vec<ArtifactEnvelope> {
    serde_json::from_str(RECORDS).expect("entity fixtures")
}

fn root<T: serde::de::DeserializeOwned>(artifact: &ArtifactEnvelope) -> T {
    decode(json!(artifact.payload.to_json_value()))
}

fn payload(kind: &ArtifactKind, root: &impl serde::Serialize) -> ArtifactPayload {
    ArtifactPayload::from_kind_json(kind, decode(json!(root))).expect("payload")
}

fn find<'a>(base: &'a mut [ArtifactEnvelope], id: &str) -> &'a mut ArtifactEnvelope {
    base.iter_mut()
        .find(|artifact| artifact.artifact_id == id)
        .expect("fixture artifact")
}

fn mutate<T>(value: &Value, pointer: &str, replacement: T) -> Value
where
    T: serde::Serialize,
{
    let mut value = value.clone();
    ir::set_member(
        &mut value,
        pointer,
        serde_json::to_value(replacement).expect("wire fixture"),
    );
    value
}

fn diagnostics(values: Vec<Value>, base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_set(&values.into_iter().map(decode).collect::<Vec<_>>(), base)
}

fn assert_law_code(law: Value, base: &[ArtifactEnvelope], code: &str) {
    assert_code(&diagnostics(vec![law], base), code);
}

fn project(
    law: &ArtifactEnvelope,
    base: &[ArtifactEnvelope],
    budget: Budget,
) -> Result<Vec<norn_ir::verification::EffectiveLawInstance>, Vec<Diagnostic>> {
    effective_law_instances(
        std::slice::from_ref(law),
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base,
            tenant: None,
        },
        budget,
    )
}

fn projected(
    law: &ArtifactEnvelope,
    base: &[ArtifactEnvelope],
) -> Vec<norn_ir::verification::EffectiveLawInstance> {
    project(law, base, RETAINED_BUDGET).expect("complete projection")
}

fn pack_ref(id: &str, pack: &ArtifactEnvelope) -> PackInstanceRef {
    PackInstanceRef {
        instance_id: id.into(),
        pack: norn_ir::mapping::InterpretationEndpoint {
            artifact_id: pack.artifact_id.clone(),
            version: pack.version.clone(),
            sha256: ArtifactRef::of(pack).expect("pin").sha256,
        },
    }
}

fn membership_case() -> (ArtifactEnvelope, Vec<ArtifactEnvelope>) {
    let mut base: Vec<ArtifactEnvelope> = [
        include_str!("fixtures/mapping/model/core.order.interface.json"),
        include_str!("fixtures/mapping/model/core.party.interface.json"),
        include_str!("fixtures/mapping/model/core.item.interface.json"),
        include_str!("fixtures/mapping/model/commerce.sales-order.entity.json"),
        include_str!("fixtures/mapping/model/party.customer.entity.json"),
        include_str!("fixtures/mapping/model/fashion.style.entity.json"),
    ]
    .into_iter()
    .map(|fixture| serde_json::from_str(fixture).expect("membership fixture"))
    .collect();
    let mut law: ArtifactEnvelope = decode(laws().remove(0));
    let mut definition: LawIR = root(&law);
    definition.subject = "core.Order".into();
    definition.scope.root = LawRoot::App("app-root".into());
    definition.scope.object_types = vec![definition.subject.clone()];
    definition.condition = None;
    definition.modality = norn_ir::LawModality::Always {};
    definition.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression("self.total_amount >= 0".into()),
    };
    law.dependencies = vec![decode(ir::dependency(CONTRACT, "entity", "0.1.0"))];
    law.payload = payload(&ArtifactKind::Law, &definition);
    let pack = |id: &str, member: &str, nodes: Option<Vec<PackInstance>>| {
        let mut artifact = law.clone();
        artifact.artifact_id = id.into();
        artifact.namespace = "toy".into();
        artifact.dependencies.clear();
        let mut wire = json!({"packId":id, "packVersion":artifact.version,
            "artifacts":[{"artifactId":member,"version":"0.1.0","kind":"entity"}]
        });
        if let Some(nodes) = nodes {
            wire["instances"] = json!(nodes);
        }
        artifact.payload = payload(&ArtifactKind::BusinessPack, &wire);
        artifact
    };
    let root = pack("toy.root", CONTRACT, None);
    let leaf = pack("toy.leaf", ORDER, None);
    let node = |reference: PackInstanceRef, imports, instances| PackInstance {
        instance_id: reference.instance_id,
        scope: law.scope.clone(),
        pack: reference.pack,
        imports,
        instances,
    };
    let [left, right] = ["left", "right"].map(|id| pack_ref(id, &root));
    let leaf_ref = pack_ref("leaf", &leaf);
    let nodes = vec![
        node(
            pack_ref("app-root", &root),
            BTreeMap::from([
                ("left".into(), left.clone()),
                ("right".into(), right.clone()),
            ]),
            vec![],
        ),
        node(left, BTreeMap::new(), vec![leaf_ref.clone()]),
        node(right, BTreeMap::new(), vec![leaf_ref.clone()]),
        node(leaf_ref, BTreeMap::new(), vec![]),
    ];
    base.extend([pack("toy.instances", CONTRACT, Some(nodes)), root, leaf]);
    assert_eq!(check_set(&base, &[]), [], "retained fixture admission");
    (law, base)
}

fn membership(
    law: &ArtifactEnvelope,
    base: &[ArtifactEnvelope],
) -> Result<RetainedLawMembership, Vec<Diagnostic>> {
    retained_law_membership(law, base, RETAINED_BUDGET)
}

fn update_instances(owner: &mut ArtifactEnvelope, edit: impl FnOnce(&mut Vec<PackInstance>)) {
    let mut definition: CompositionPackRoot = root(owner);
    edit(definition.instances.as_mut().expect("pack instances"));
    owner.payload = payload(&ArtifactKind::BusinessPack, &definition);
}

fn instance_ref(node: &PackInstance) -> PackInstanceRef {
    PackInstanceRef {
        instance_id: node.instance_id.clone(),
        pack: node.pack.clone(),
    }
}

#[test]
fn law_contained_unknown_stale_missing_duplicate_cycle_and_budget_refuse() {
    let (law, original) = membership_case();
    type EditInstances = fn(&mut Vec<PackInstance>);
    let mutations: [(&str, EditInstances); 6] = [
        ("unknown", |nodes| nodes[0].instance_id = "unknown".into()),
        ("stale", |nodes| nodes[3].pack.sha256 = "0".repeat(64)),
        ("duplicate", |nodes| nodes.push(nodes[0].clone())),
        ("cycle", |nodes| {
            nodes[3].instances = vec![instance_ref(&nodes[0])]
        }),
        ("scope", |nodes| {
            nodes[0].scope.org_id = Some("other".into())
        }),
        ("missing", |nodes| {
            let mut reference = instance_ref(&nodes[0]);
            reference.instance_id = "missing".into();
            nodes[0].imports.clear();
            nodes[0].instances = vec![reference];
        }),
    ];
    for (name, mutation) in mutations {
        let mut base = original.clone();
        update_instances(find(&mut base, "toy.instances"), mutation);
        let errors = membership(&law, &base).expect_err(name);
        assert_eq!(errors[0].code, codes::UNRESOLVED_SCOPE, "{name}");
    }
    for budget in [
        Budget {
            max_nodes: 1,
            ..RETAINED_BUDGET
        },
        Budget {
            max_edges: 1,
            ..RETAINED_BUDGET
        },
        Budget {
            max_steps: 1,
            ..RETAINED_BUDGET
        },
    ] {
        let errors =
            retained_law_membership(&law, &original, budget).expect_err("budget exhaustion");
        assert_code(&errors, codes::UNRESOLVED_SCOPE);
    }
    let mut missing = original;
    missing.retain(|a| a.artifact_id != ORDER);
    assert!(membership(&law, &missing).is_err());
}

#[test]
fn law_contained_every_ordering_preserves_effective_instances() {
    let (law, base) = membership_case();
    let expected = projected(&law, &base);
    let members = membership(&law, &base).expect("membership");
    Hegel::new(|tc| {
        let reordered = tc.draw(generators::permutations(base.as_slice()));
        assert_eq!(membership(&law, &reordered).expect("membership"), members);
        assert_eq!(projected(&law, &reordered), expected);
    })
    .run();
    for reverse in [false, true] {
        for rotation in 0usize..12 {
            let mut ordered = base.clone();
            if reverse {
                ordered.reverse();
            }
            let count = rotation.checked_rem(ordered.len()).expect("nonempty");
            ordered.rotate_left(count);
            assert_eq!(
                projected(&law, &ordered),
                expected,
                "reverse {reverse} rotation {rotation}"
            );
        }
    }
}

#[test]
fn law_types_and_absent_bindings_fail_closed() {
    let definitions = laws();
    let base = entities();
    for expr in [
        "self.missing == 1",
        "self.amount",
        "self.amount == 'wrong'",
        "self.amount == 9007199254740993.00000000000000000000000000001",
    ] {
        assert_law_code(
            mutate(&definitions[1], "/payload/response/expression", expr),
            &base,
            codes::PREDICATE_TYPE,
        );
    }
    for (code, pointer, value) in diagnostic_cases! {
        codes::UNKNOWN_BINDING, "/dependencies" => json!([]);
        codes::INVALID_DOCUMENT, "/payload/modality" => json!({"kind":"next"});
    } {
        assert_law_code(mutate(&definitions[0], pointer, value), &base, code);
    }
    let own = "self.amount != self.approved_amount";
    let (status, response) = (
        "self.request.status == 'requested'",
        "/payload/response/expression",
    );
    let stop = "/payload/modality/predicate";
    for (target, to, read, until, warns) in [
        ("erpnext.Request", "one", status, false, Some(response)),
        ("erpnext.Request", "one", status, true, Some(stop)),
        ("erpnext.Request", "one", own, false, None),
        (
            "erpnext.SalesOrder",
            "one",
            "self.request.paid == true",
            false,
            None,
        ),
        ("erpnext.Request", "many", status, false, None),
    ] {
        let mut linked = base.clone();
        let link = json!([{"id": "request", "target": target,
            "cardinality": {"to": to, "from": "many", "required": true}}]);
        linked[1] = decode(mutate(&json!(linked[1]), "/payload/objectType/links", link));
        let law = if until {
            let modality = json!({"kind": "until", "predicate": read});
            let law = mutate(&definitions[1], "/payload/modality", modality);
            mutate(&law, "/payload/response/expression", own)
        } else {
            mutate(&definitions[1], "/payload/response/expression", read)
        };
        let found = diagnostics(vec![law], &linked);
        let deadlock = found
            .iter()
            .find(|d| d.code == codes::CROSS_ENTITY_DEADLOCK)
            .and_then(|d| d.span.as_ref().map(|span| format!("{span:?}")));
        let at = warns.map(|pointer| deadlock.as_deref().is_some_and(|s| s.contains(pointer)));
        assert!(
            at.unwrap_or_else(|| deadlock.is_none()),
            "{target} {to} {read}: {found:#?}"
        );
    }
}

/// An interface law's own warnings keep its inherited per-subject checks (a
/// nullable interface `note` an implementor requires stays comparable to
/// null); its errors still refuse it.
#[test]
fn interface_law_deadlock_warnings_keep_errors() {
    let (law, mut base) = membership_case();
    let state = json!({"id": "status", "type": {"kind": "enum", "values": [{"value": "draft"}, {"value": "active"}]}});
    let note = json!({"id": "note", "type": {"kind": "text"}, "constraints": {"nullable": true}});
    let lifecycle = json!([{"property": "status", "initial": ["draft"], "terminal": ["active"],
        "transitions": [{"id": "activate", "from": ["draft"], "to": "active"}]}]);
    let (interface, object) = ("/payload/interface", "/payload/objectType");
    for (index, at, property) in [
        (1, interface, state.clone()),
        (4, object, state),
        (0, interface, note),
        (3, object, json!({"id": "note", "type": {"kind": "text"}})),
    ] {
        let mut value = json!(base[index]);
        let properties = value.pointer_mut(&format!("{at}/properties"));
        properties
            .and_then(Value::as_array_mut)
            .expect("properties")
            .push(property);
        if index == 4 {
            value.pointer_mut(at).expect("object type")["lifecycles"] = lifecycle.clone();
        }
        base[index] = decode(value);
    }
    let definition: LawIR = root(&law);
    for (read, refused) in [
        ("self.counterparty.status == 'active'", false),
        ("self.counterparty.status == 1", true),
    ] {
        let mut changed = definition.clone();
        changed.condition = Some(norn_ir::ZenExpression("self.note != null".into()));
        changed.response = norn_ir::LawResponse::Predicate {
            expression: norn_ir::ZenExpression(read.into()),
        };
        let mut artifact = law.clone();
        artifact.payload = payload(&ArtifactKind::Law, &changed);
        let found = check_set(&[artifact], &base);
        let error = |d: &&Diagnostic| d.severity == norn_ir::DiagnosticSeverity::Error;
        assert!(
            found.iter().any(|d| d.code == codes::CROSS_ENTITY_DEADLOCK),
            "{found:#?}"
        );
        assert_eq!(
            found.iter().any(|d| error(&d)),
            refused,
            "{read}: {found:#?}"
        );
    }
}

fn shipped(object_type: &str) -> LawWriter {
    LawWriter::Transition {
        object_type: object_type.into(),
        property: "status".into(),
        transition: "shipped".into(),
    }
}

#[test]
fn whole_set_closure_includes_hidden_new_writers_and_refuses_missing_dependencies() {
    let law: ArtifactEnvelope = decode(laws().remove(0));
    let mut pool = entities();
    pool.push(law.clone());
    let empty = BTreeSet::new();
    let close =
        |pool: &[ArtifactEnvelope]| conservative_closure(&law, pool, &empty, CLOSURE_BUDGET);
    let before = close(&pool).expect("initial closure");
    let mut hidden = json!(pool[0]);
    hidden["artifactId"] = json!("erpnext.hidden.rule");
    hidden["kind"] = json!("rule");
    hidden["payload"] = json!({"ruleId":"hidden","ruleVersion":"2.0","graph":{}});
    pool.push(decode(hidden));
    let after = close(&pool).expect("closure with hidden writer");
    assert!(after.artifacts.is_superset(&before.artifacts));
    assert!(after.writers.contains(&LawWriter::Artifact {
        artifact_id: "erpnext.hidden.rule".into()
    }));
    assert!(after.writers.contains(&shipped("erpnext.SalesOrder")));
    assert!(after.open_boundaries.contains("restore"));
    let mut edited = pool.clone();
    edited[0] = decode(mutate(
        &json!(edited[0]),
        "/payload/objectType/description",
        "same-version changed meaning",
    ));
    assert_ne!(
        close(&edited).expect("edited closure").content_digests,
        after.content_digests
    );
    let missing = ir::dependency("absent", "entity", "0.1.0");
    pool[0].dependencies.push(decode(missing));
    assert!(close(&pool).is_err());
    let budget = Budget {
        max_nodes: 0,
        ..CLOSURE_BUDGET
    };
    assert!(conservative_closure(&law, &pool, &empty, budget).is_err());
}
