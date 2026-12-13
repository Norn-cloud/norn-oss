#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "law contract assertions"
)]

use crate::{
    checker_fixture::{assert_code, check_set},
    ir_fixture as ir,
};
use norn_checker::verification::{
    RetainedLawMembership, codes, effective_law_instances, retained_law_membership,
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

fn diagnostics(values: Vec<Value>, base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_set(&values.into_iter().map(decode).collect::<Vec<_>>(), base)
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
        expression: serde_json::from_value(json!({
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "decimal", "scale": 6, "lo": "-79228162514264337593543.950335", "hi": "79228162514264337593543.950335"}, "op": {"kind": "read", "path": {"alias": "self", "property": "total_amount"}}},
                    {"id": 1, "ty": {"kind": "decimal", "scale": 6, "lo": "0.000000", "hi": "0.000000"}, "op": {"kind": "const", "value": {"kind": "decimal", "value": "0.000000"}}},
                    {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }))
        .expect("core predicate"),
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
}

proptest::proptest! {

    #[test]
    fn law_types_and_absent_bindings_fail_closed(
        bound in proptest::bool::ANY,
        unknown in proptest::bool::ANY,
        suffix in "[a-z]{1,14}",
    ) {
        let mut definitions = laws();
        if !bound {
            definitions[0]["dependencies"] = json!([]);
        }
        if unknown {
            definitions[1]["payload"]["response"]["expression"] =
                json!(format!("self.missing_{suffix} == 1"));
        }
        let findings = diagnostics(definitions, &entities());
        let has = |code: &str| findings.iter().any(|d| d.code.as_str() == code);
        assert_eq!(has(codes::UNKNOWN_BINDING), !bound);
        assert_eq!(has(codes::PREDICATE_TYPE), unknown);
        assert_eq!(findings.iter().any(Diagnostic::is_error), unknown || !bound);
    }
    #[test]
    fn retained_law_membership_requires_complete_pins(
        missing in proptest::bool::ANY,
        stale in proptest::bool::ANY,
        cycle in proptest::bool::ANY,
        budget in proptest::bool::ANY,
    ) {
        let (law, mut base) = membership_case();
        update_instances(find(&mut base, "toy.instances"), |nodes| {
            if stale {
                nodes[3].pack.sha256 = "0".repeat(64);
            }
            if cycle {
                nodes[3].instances = vec![instance_ref(&nodes[0])];
            }
        });
        if missing {
            base.retain(|a| a.artifact_id != ORDER);
        }
        let limits = if budget {
            Budget {
                max_steps: 1,
                ..RETAINED_BUDGET
            }
        } else {
            RETAINED_BUDGET
        };
        let actual = retained_law_membership(&law, &base, limits);
        assert_eq!(actual.is_err(), missing || stale || cycle || budget);
        if let Err(errors) = actual {
            assert_code(&errors, codes::UNRESOLVED_SCOPE);
        }
    }
}
