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
    LawWriter, RetainedLawMembership, check_law_local, check_law_set, codes, conservative_closure,
    effective_law_instances, retained_law_membership,
};
use norn_checker::{ArtifactRef, Diagnostic, EntityArtifactSetContext, EntityContext, EntityModel};
use norn_datalog::graph::Budget;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, CompositionPackRoot, LawIR, LawResponse,
    LawRoot, PackInstance, PackInstanceRef, ZenExpression,
};
use norn_testkit::hegel::{Hegel, generators};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const ORDER: &str = "commerce.SalesOrder.entity";
const CONTRACT: &str = "core.Order.interface";
const LAW: &str = "erpnext.no_unpaid_ship";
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

fn edit_law(law: &mut ArtifactEnvelope, edit: impl FnOnce(&mut LawIR)) {
    let mut definition = root(law);
    edit(&mut definition);
    law.payload = payload(&ArtifactKind::Law, &definition);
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
    let (parent, key) = pointer.rsplit_once('/').expect("field pointer");
    value.pointer_mut(parent).expect("wire parent")[key] =
        serde_json::to_value(replacement).expect("wire fixture");
    value
}

fn diagnostics(values: Vec<Value>, base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_set(&values.into_iter().map(decode).collect::<Vec<_>>(), base)
}

fn assert_law_code(law: Value, base: &[ArtifactEnvelope], code: &str) {
    assert_code(&diagnostics(vec![law], base), code);
}

fn has(findings: &[Diagnostic], code: &str) -> bool {
    findings.iter().any(|d| d.code == code)
}

fn at(findings: &[Diagnostic], code: &str, pointer: &str, message: &str) -> bool {
    findings.iter().any(|d| {
        d.code == code
            && d.message.contains(message)
            && d.span.as_ref().is_some_and(|s| s.pointer == pointer)
    })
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

fn subtype(parent: &ArtifactEnvelope, name: &str) -> ArtifactEnvelope {
    let mut artifact = json!(parent);
    artifact["artifactId"] = json!(format!("{name}.entity"));
    artifact["namespace"] = json!(name.split_once('.').expect("namespace").0);
    artifact["payload"]["objectType"] =
        json!({"name":name, "extends":artifact["payload"]["objectType"]["name"]});
    decode(artifact)
}

fn diamond_model(base: &mut Vec<ArtifactEnvelope>) {
    let template = json!(find(base, CONTRACT));
    for name in ["toy.Left", "toy.Right"] {
        let mut artifact = template.clone();
        artifact["artifactId"] = json!(format!("{name}.interface"));
        artifact["namespace"] = json!("toy");
        artifact["name"] = json!(name.strip_prefix("toy.").expect("short name"));
        artifact["payload"]["interface"] = json!({"name":name,"extends":["core.Order"]});
        base.push(decode(artifact));
    }
    let parent = find(base, ORDER);
    *parent = decode(mutate(
        &json!(parent),
        "/payload/objectType/implements",
        ["toy.Left", "toy.Right"],
    ));
    let child = subtype(parent, "toy.Child");
    base.push(child);
}

#[test]
fn law_transitive_diamond_is_one_instance_per_subject_with_all_paths() {
    let (law, mut base) = interface_case(true, "self.total_amount >= 0");
    diamond_model(&mut base);
    let instances = projected(&law, &base);
    assert_eq!(instances.len(), 2);
    let digest = ArtifactRef::of(&law).expect("pin").sha256;
    for instance in &instances {
        assert_eq!(instance.law.artifact_id, law.artifact_id);
        assert_eq!(instance.law_digest, digest);
        assert_eq!(instance.origin.artifact_id, CONTRACT);
        assert_eq!(instance.paths.len(), 2);
        assert_ne!(instance.paths[0], instance.paths[1]);
        assert!(
            instance
                .paths
                .iter()
                .all(|path| path.first() == Some(&instance.origin)
                    && path.last() == Some(&instance.subject))
        );
    }
    base.reverse();
    assert_eq!(projected(&law, &base), instances);
    let (empty, interfaces) = interface_case(false, "self.total_amount >= 0");
    assert_eq!(projected(&empty, &interfaces), []);
    assert!(
        project(
            &law,
            &base,
            Budget {
                max_nodes: 1,
                max_edges: 1,
                max_steps: 1
            }
        )
        .is_err()
    );
}

#[test]
fn law_diamond_generated_orderings_preserve_instances() {
    let (law, mut base) = interface_case(true, "self.total_amount >= 0");
    diamond_model(&mut base);
    let expected = projected(&law, &base);
    Hegel::new(|tc| {
        let reordered = tc.draw(generators::permutations(base.as_slice()));
        assert_eq!(projected(&law, &reordered), expected);
    })
    .run();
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

fn instance_ref(node: &PackInstance) -> PackInstanceRef {
    PackInstanceRef {
        instance_id: node.instance_id.clone(),
        pack: node.pack.clone(),
    }
}

fn membership_case() -> (ArtifactEnvelope, Vec<ArtifactEnvelope>) {
    let (mut law, mut base) = interface_case(true, "self.total_amount >= 0");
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
    let [app, left, right, leaf_ref] = [
        pack_ref("app-root", &root),
        pack_ref("left", &root),
        pack_ref("right", &root),
        pack_ref("leaf", &leaf),
    ];
    let node = |reference: PackInstanceRef, imports, instances| PackInstance {
        instance_id: reference.instance_id,
        scope: law.scope.clone(),
        pack: reference.pack,
        imports,
        instances,
    };
    let nodes = vec![
        node(
            app,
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
    edit_law(&mut law, |definition| {
        definition.scope.root = LawRoot::App("app-root".into())
    });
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

#[test]
fn law_contained_retains_graph_scope_origins_and_both_import_paths() {
    let (mut law, mut base) = membership_case();
    let owner: CompositionPackRoot = root(find(&mut base, "toy.instances"));
    let nodes = owner.instances.expect("pack instances");
    assert_eq!(nodes.len(), 4);
    assert!(nodes.iter().all(|node| node.scope == law.scope));
    assert_eq!(nodes[0].imports.len(), 2);
    let members = membership(&law, &base).expect("retained membership");
    assert_eq!(members.len(), 2);
    let paths = members
        .get(&norn_ir::definition_catalog::ArtifactKey {
            artifact_id: ORDER.into(),
            version: "0.1.0".into(),
        })
        .expect("contained order");
    assert_eq!(paths.len(), 2);
    assert!(
        paths
            .iter()
            .all(|path| path.first().expect("app").instance_id == "app-root"
                && path.last().expect("leaf").instance_id == "leaf")
    );
    let outside = subtype(find(&mut base, ORDER), "outside.Order");
    base.push(outside);
    let instances = projected(&law, &base);
    assert_eq!(instances.len(), 1);
    let instance = &instances[0];
    assert_eq!(instance.origin.artifact_id, CONTRACT);
    assert_eq!(instance.subject.artifact_id, ORDER);
    assert_eq!(instance.instance_paths.len(), 2);
    assert_ne!(instance.instance_paths[0], instance.instance_paths[1]);
    assert!(
        instance
            .instance_paths
            .iter()
            .all(|path| path.last().expect("leaf").instance_id == "leaf")
    );
    edit_law(&mut law, |definition| {
        definition.scope.root = LawRoot::Pack("app-root".into())
    });
    assert_eq!(projected(&law, &base)[0].instance_paths.len(), 2);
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
fn law_contained_pending_path_bytes_refuse_before_multiplying_large_identities() {
    let (mut law, mut base) = membership_case();
    let large_id = "r".repeat(1_600_000);
    edit_law(&mut law, |definition| {
        definition.scope.root = LawRoot::App(large_id.clone())
    });
    update_instances(find(&mut base, "toy.instances"), |nodes| {
        nodes[0].instance_id = large_id
    });
    assert!(membership(&law, &base).is_err());
}

#[test]
fn law_contained_generated_declaration_order_preserves_membership() {
    let (law, base) = membership_case();
    let expected = membership(&law, &base).expect("membership");
    Hegel::new(|tc| {
        let reordered = tc.draw(generators::permutations(base.as_slice()));
        assert_eq!(membership(&law, &reordered).expect("membership"), expected);
    })
    .run();
}

#[test]
fn law_contained_tightening_cannot_replace_retained_membership_or_law() {
    let (law, mut base) = membership_case();
    let mut owner = find(&mut base, "toy.instances").clone();
    update_instances(&mut owner, |nodes| nodes[0].imports.clear());
    assert_code(
        &check_set(&[law.clone(), owner], &base),
        "artifact_set.resolution.shadows_base",
    );
    base.push(law.clone());
    let mut tighter = law.clone();
    tighter.artifact_id = "toy.extra_bound.law".into();
    edit_law(&mut tighter, |definition| {
        definition.id = "toy.extra_bound".into();
        definition.response = LawResponse::Predicate {
            expression: ZenExpression("self.total_amount >= 1".into()),
        };
    });
    let all = projected(&tighter, &base);
    assert_eq!(all.len(), 2);
    assert!(
        all.iter()
            .any(|instance| instance.law.artifact_id == law.artifact_id)
    );
    edit_law(&mut tighter, |definition| {
        definition.id = root::<LawIR>(&law).id;
        definition.condition = Some(ZenExpression("self.total_amount >= 2".into()));
    });
    assert_code(&check_set(&[tighter], &base), codes::WEAKENS_INHERITED);
    base.retain(|a| a.artifact_id != ORDER && a.artifact_id != law.artifact_id);
    assert_code(
        &project(&law, &base, RETAINED_BUDGET).expect_err("removed retained member"),
        codes::UNRESOLVED_SCOPE,
    );
}

#[test]
fn law_contained_same_pack_instances_remain_distinct_applications() {
    let (law, mut base) = membership_case();
    update_instances(find(&mut base, "toy.instances"), |nodes| {
        let mut other = nodes[3].clone();
        other.instance_id = "other-leaf".into();
        nodes[1].instances = vec![instance_ref(&other)];
        nodes.push(other);
    });
    let instances = projected(&law, &base);
    assert_eq!(instances.len(), 2);
    assert_eq!(instances[0].subject, instances[1].subject);
    assert_ne!(instances[0].instance_paths, instances[1].instance_paths);
}

#[test]
fn law_contained_empty_scoped_implementation_is_vacuous() {
    let (mut law, mut base) = membership_case();
    update_instances(find(&mut base, "toy.instances"), |nodes| {
        let mut empty = nodes[0].clone();
        empty.instance_id = "empty-app".into();
        empty.imports.clear();
        empty.instances.clear();
        nodes.push(empty);
    });
    law.artifact_id = "toy.empty_scope.law".into();
    edit_law(&mut law, |definition| {
        definition.scope.root = LawRoot::App("empty-app".into());
        definition.id = "toy.empty_scope".into();
    });
    assert_eq!(projected(&law, &base), []);
    let budget = Budget {
        max_steps: 0,
        ..RETAINED_BUDGET
    };
    assert!(retained_law_membership(&law, &base, budget).is_err());
}

#[test]
fn law_contained_every_ordering_preserves_effective_instances() {
    let (law, base) = membership_case();
    let expected = projected(&law, &base);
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

fn interface_case(
    implemented: bool,
    expression: &str,
) -> (ArtifactEnvelope, Vec<ArtifactEnvelope>) {
    let mut base: Vec<ArtifactEnvelope> = [
        include_str!("fixtures/mapping/model/core.order.interface.json"),
        include_str!("fixtures/mapping/model/core.party.interface.json"),
        include_str!("fixtures/mapping/model/core.item.interface.json"),
    ]
    .into_iter()
    .map(|s| serde_json::from_str(s).expect("interface"))
    .collect();
    if implemented {
        base.extend(
            [
                include_str!("fixtures/mapping/model/commerce.sales-order.entity.json"),
                include_str!("fixtures/mapping/model/party.customer.entity.json"),
                include_str!("fixtures/mapping/model/fashion.style.entity.json"),
            ]
            .into_iter()
            .map(|s| serde_json::from_str::<ArtifactEnvelope>(s).expect("object")),
        );
    }
    let mut artifact = decode(laws().remove(0));
    let mut law: LawIR = root(&artifact);
    law.subject = "core.Order".to_owned();
    law.scope.root = norn_ir::LawRoot::Company("org_demo".to_owned());
    law.scope.object_types = vec![law.subject.clone()];
    law.condition = None;
    law.modality = norn_ir::LawModality::Always {};
    law.response = norn_ir::LawResponse::Predicate {
        expression: norn_ir::ZenExpression(expression.to_owned()),
    };
    artifact.dependencies = vec![norn_ir::ArtifactDependency {
        artifact_id: "core.Order.interface".to_owned(),
        kind: norn_ir::ArtifactKind::Entity,
        version: Some("0.1.0".to_owned()),
        required: true,
    }];
    artifact.payload = payload(&norn_ir::ArtifactKind::Law, &law);
    (artifact, base)
}

#[test]
fn interface_declaration_bounds_the_law_even_with_no_implementers() {
    Hegel::new(|tc| {
        let name = tc.draw(
            generators::text()
                .alphabet("abcdefghijklmnopqrstuvwxyz")
                .min_size(1)
                .max_size(12),
        );
        let missing = format!("self.{name}_missing >= 0");
        for implemented in [false, true] {
            for (expression, admitted) in [
                ("self.total_amount >= 0", true),
                ("self.implementation_only >= 0", false),
                (missing.as_str(), false),
            ] {
                let (law, base) = interface_case(implemented, expression);
                let wire = json!(law);
                let findings = diagnostics(vec![wire.clone()], &base);
                if admitted {
                    assert_eq!(findings, []);
                    assert_eq!(json!(law), wire);
                } else {
                    assert_code(&findings, codes::PREDICATE_TYPE);
                }
            }
        }
    })
    .run();
}

#[test]
fn erpnext_laws_admit_through_the_shared_set_checker() {
    let base = entities();
    assert_eq!(check_set(&base, &[]), []);
    assert_eq!(diagnostics(laws(), &base), []);
    let (mut law, interface) = interface_case(false, "self.total_amount >= 0");
    law.dependencies.clear();
    for artifacts in [interface.as_slice(), &[]] {
        assert_law_code(json!(law), artifacts, codes::UNKNOWN_BINDING);
    }
    let mut law = decode(laws().remove(0));
    edit_law(&mut law, |definition| {
        definition.scope.root = LawRoot::Pack("toy.unknown".into())
    });
    assert_code(
        &check_law_set(&[law], &base, &BTreeSet::new()),
        codes::UNRESOLVED_SCOPE,
    );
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
}

#[test]
fn law_link_reads_admit_one_to_one_hop_only() {
    let mut values: Vec<Value> = serde_json::from_str(RECORDS).expect("entities");
    values[0]["payload"]["objectType"]["links"] =
        json!([ir::link("ticket", "erpnext.Request", "one", "many")]);
    values[1]["payload"]["objectType"]["links"] = json!([
        ir::link("order", "erpnext.SalesOrder", "one", "many"),
        ir::link("requests", "erpnext.Request", "many", "many")
    ]);
    let base: Vec<_> = values.into_iter().map(decode).collect();
    let law = laws()[1].clone();
    let evaluate = |condition: Option<&str>, expression: &str, exception_case| {
        let mut candidate = law.clone();
        if let Some(condition) = condition {
            candidate["payload"]["condition"] = json!(condition);
        } else {
            candidate["payload"]
                .as_object_mut()
                .expect("law")
                .remove("condition");
        }
        if exception_case {
            candidate["payload"]["response"]["expression"] = json!("self.amount <= 100");
            candidate = with_exception(candidate, expression, "linked exception");
        } else {
            candidate["payload"]["response"]["expression"] = json!(expression);
        }
        diagnostics(vec![candidate], &base)
    };
    let guarded = Some("self.order != null");
    for exception_case in [false, true] {
        let admitted = evaluate(guarded, "self.order.paid == true", exception_case);
        assert!(
            !has(&admitted, codes::UNKNOWN_BINDING) && !has(&admitted, codes::PREDICATE_TYPE),
            "{admitted:?}"
        );
        let unguarded = evaluate(
            Some("self.status == 'approved'"),
            "self.order.paid == true",
            exception_case,
        );
        assert_code(&unguarded, codes::PREDICATE_TYPE);
        let second = evaluate(
            guarded,
            "self.order.ticket.status == 'accepted'",
            exception_case,
        );
        let text = "`self.order.ticket` is a second hop";
        if exception_case {
            assert!(
                at(
                    &second,
                    codes::UNKNOWN_BINDING,
                    "/payload/exceptions/0/condition",
                    text
                ),
                "{second:?}"
            );
        } else {
            assert!(
                second
                    .iter()
                    .any(|d| d.code == codes::UNKNOWN_BINDING && d.message.contains(text)),
                "{second:?}"
            );
        }
    }
    for expression in [
        "len(self.requests) == 0",
        "all(self.requests as r, r.status == 'accepted')",
        "sum(map(self.requests as r, 1)) > 0",
    ] {
        let errors = evaluate(None, expression, false);
        assert!(
            errors.iter().any(|d| d.code == codes::UNKNOWN_BINDING
                && d.message
                    .contains("`self.requests` is a to-many forward link")
                && d.message.contains("inverse role")),
            "{expression}: {errors:?}"
        );
    }
}

fn itemized() -> (Vec<Value>, Vec<ArtifactEnvelope>) {
    let read = |path: &str| -> Value {
        crate::core_preservation_fixtures::read_json(
            &crate::core_preservation_fixtures::repo_root().join(path),
        )
    };
    let base = [
        "registry/core/artifacts/norn.SourceDocument.interface.json",
        "registry/core/artifacts/norn.SourceEvidence.interface.json",
    ]
    .map(|path| serde_json::from_value(read(path)).expect("envelope"))
    .to_vec();
    let set = [
        "registry/packs/canon/artifacts/canon.ItemizedDocument.interface.json",
        "registry/packs/canon/artifacts/canon.LineItem.interface.json",
        "fixtures/packs/scans/artifacts/docs.SourceDocument.interface.json",
        "fixtures/packs/scans/artifacts/docs.SourceDocumentLine.interface.json",
        "fixtures/packs/scans/artifacts/docs.BookedEntry.interface.json",
        "fixtures/packs/scans/artifacts/docs.LedgerEntry.entity.json",
        "fixtures/packs/scans/artifacts/docs.ScannedDocument.entity.json",
        "fixtures/packs/scans/artifacts/docs.DocumentLine.entity.json",
        "registry/packs/canon/artifacts/canon.ItemizedDocument.total_matches_lines.law.json",
    ]
    .map(read)
    .to_vec();
    (set, base)
}

/// LAW-LINK-MANY-1 / LAW-INTERFACE-1: the concept owns the law. It is
/// declared once, on `canon.ItemizedDocument`, and reads the document's lines
/// through the concept's `lines`, which the scanned document meets with the
/// inverse role of its line type's link. An implementer cannot escape it by
/// leaving `lines` out, and another artifact cannot redeclare it weaker.
#[test]
fn a_concept_law_sums_its_lines_and_cannot_be_weakened() {
    let (set, base) = itemized();
    let admitted = diagnostics(set.clone(), &base);
    assert_eq!(admitted, [], "{admitted:?}");

    let entity = |name: &str, object: Value| {
        ir::Envelope::draft(&format!("{name}.entity"), "entity", "acme", name, "0.1.0")
            .active()
            .provenance(json!({"source": "system", "sourcePath": "law_ir.rs"}))
            .payload(ir::entity(json!(object)))
    };
    let money = json!({"kind": "decimal", "scale": 2, "currencySource": {"links": [], "property": "currency"}, "additivity": {"kind": "additive"}});
    let mut orders = set.clone();
    orders.push(entity("acme.Order", json!({"name": "acme.Order", "implements": ["canon.ItemizedDocument"],
        "identity": [ir::object_type("primary", json!(["id"]))],
        "properties": [ir::primitive_property("id", "text"), {"id": "currency", "type": ir::enum_type(&["EUR"])}, {"id": "total", "type": money}]})));
    orders.push(entity("acme.OrderLine", json!({"name": "acme.OrderLine", "implements": ["canon.LineItem"],
        "identity": [ir::object_type("primary", json!(["id"]))],
        "properties": [ir::primitive_property("id", "text"), {"id": "currency", "type": ir::enum_type(&["EUR"])}, {"id": "amount", "type": money}],
        "links": [{"id": "document", "target": "acme.Order", "cardinality": {"to": "one", "from": "many", "required": true}, "inverse": "lines"}]})));
    let admitted = diagnostics(orders, &base);
    assert_eq!(admitted, [], "{admitted:?}");

    let mut no_lines = set.clone();
    let line = no_lines
        .iter_mut()
        .find(|value| value["artifactId"] == "docs.DocumentLine.entity")
        .expect("line type");
    line["payload"]["objectType"]["links"][0]
        .as_object_mut()
        .expect("link")
        .remove("inverse");
    assert_code(
        &diagnostics(no_lines, &base),
        "object_type.validation.missing_interface_link",
    );

    let mut installed = base.clone();
    installed.extend(
        set.iter()
            .map(|value| serde_json::from_value(value.clone()).expect("envelope")),
    );
    let mut weaker = set.last().expect("law").clone();
    weaker["artifactId"] = json!("docs.ScannedDocument.total_matches_lines.law");
    weaker["dependencies"] = json!([ir::dependency(
        "docs.ScannedDocument.entity",
        "entity",
        "0.1.0"
    )]);
    weaker["payload"]["subject"] = json!("docs.ScannedDocument");
    weaker["payload"]["scope"] = json!({"root": {"kind": "entity", "id": "docs.ScannedDocument"}, "objectTypes": ["docs.ScannedDocument"]});
    weaker["payload"]["condition"] = json!("len(self.lines) > 3");
    assert_law_code(weaker, &installed, codes::WEAKENS_INHERITED);

    let mut hop = set.clone();
    let law = hop.last_mut().expect("law");
    law["payload"]["response"]["expression"] =
        json!("self.total == sum(map(self.lines, #.document.total))");
    let found = diagnostics(hop, &base);
    assert!(
        found
            .iter()
            .any(|found| found.code.as_str() == codes::UNKNOWN_BINDING
                && found.message.contains("is a second hop")),
        "{found:?}"
    );
}

#[test]
fn unsupported_temporal_combinations_are_stable_errors() {
    let definitions = laws();
    let base = entities();
    let law = mutate(
        &definitions[0],
        "/payload/timing",
        json!({"kind":"within","millis":"1"}),
    );
    let local = norn_checker::check_artifact_json(&law);
    assert!(
        at(&local, codes::UNSUPPORTED_TEMPORAL, "/payload/timing", ""),
        "{local:?}"
    );
    assert_law_code(law, &base, codes::UNSUPPORTED_TEMPORAL);
    for millis in ["0", "01", "-1", "1.0", "18446744073709551616"] {
        assert_law_code(
            mutate(&definitions[2], "/payload/timing/millis", millis),
            &base,
            codes::INVALID_DOCUMENT,
        );
    }
}

#[test]
fn existing_laws_survive_tightening_and_cannot_be_replaced() {
    let law = laws().remove(0);
    let mut base = entities();
    base.push(decode(law.clone()));
    let mut child = mutate(&law, "/artifactId", "erpnext.child.law");
    child["payload"]["modality"] = json!({"kind":"always"});
    assert_law_code(child.clone(), &base, codes::WEAKENS_INHERITED);
    child["payload"]["id"] = json!("erpnext.additional_safety");
    assert_eq!(diagnostics(vec![child], &base), []);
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

#[test]
fn closure_lists_inherited_and_registry_typed_transition_writers() {
    let law: ArtifactEnvelope = decode(laws().remove(0));
    let mut pool = entities();
    let mut child = json!(pool[0]);
    child["artifactId"] = json!("erpnext.SpecialOrder.entity");
    child["dependencies"] = json!([ir::dependency(
        "erpnext.SalesOrder.entity",
        "entity",
        "0.1.0"
    )]);
    child["payload"]["objectType"] =
        json!({"name":"erpnext.SpecialOrder","extends":"erpnext.SalesOrder"});
    pool.extend([law.clone(), decode(child)]);
    let empty = BTreeSet::new();
    let close = |pool: &[ArtifactEnvelope], registry| {
        conservative_closure(&law, pool, registry, CLOSURE_BUDGET)
    };
    assert!(
        close(&pool, &empty)
            .expect("inherited closure")
            .writers
            .contains(&shipped("erpnext.SpecialOrder"))
    );
    pool.pop();
    let mut entity = json!(pool[0]);
    entity["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(json!({
            "id":"currency", "type":{"kind":"ref","name":"iso4217.currency_code"}
        }));
    pool[0] = decode(entity);
    let registry = BTreeSet::from([norn_ir::PropertyTypeName("iso4217.currency_code".into())]);
    assert!(
        close(&pool, &registry)
            .expect("registry closure")
            .writers
            .contains(&shipped("erpnext.SalesOrder"))
    );
    assert_eq!(check_law_set(&pool, &[], &registry), []);
    assert!(close(&pool, &empty).is_err());
    assert_code(&check_law_set(&pool, &[], &empty), codes::CLOSURE_REFUSED);
}

#[test]
fn conditions_until_state_action_transition_and_deadline_slots_are_checked() {
    let definitions = laws();
    let mut base = entities();
    for (code, pointer, (index, value)) in diagnostic_cases! {
        codes::PREDICATE_TYPE, "/payload/condition" => (0,json!("self.missing == 0"));
        codes::PREDICATE_TYPE, "/payload/modality/predicate" => (3,json!("self.status"));
        codes::UNKNOWN_BINDING, "/payload/scope/lifecycleStates" => (0,json!([{"objectType":"erpnext.SalesOrder","property":"status","states":["absent"]}]));
        codes::UNKNOWN_BINDING, "/payload/response" => (0,json!({"kind":"action","artifactId":"absent.action"}));
    } {
        assert_law_code(mutate(&definitions[index], pointer, value), &base, code);
    }
    let transition = mutate(
        &definitions[0],
        "/payload/response",
        json!({
            "kind":"transition","objectType":"erpnext.SalesOrder","property":"status","transitionId":"shipped"
        }),
    );
    assert_eq!(diagnostics(vec![transition.clone()], &base), []);
    assert_law_code(
        mutate(&transition, "/payload/response/transitionId", "absent"),
        &base,
        codes::UNKNOWN_BINDING,
    );
    let deadline = |field| {
        mutate(
            &definitions[2],
            "/payload/timing",
            json!({"kind":"before_deadline","property":field}),
        )
    };
    assert_law_code(deadline("deadline"), &base, codes::UNKNOWN_BINDING);
    let mut request = json!(base[2]);
    for property in [
        json!({"id":"deadline","type":{"kind":"timestamp","timezone":"utc"}}),
        json!({"id":"computed_deadline","type":{"kind":"timestamp","timezone":"utc"},"computed":"self.deadline"}),
    ] {
        request["payload"]["objectType"]["properties"]
            .as_array_mut()
            .expect("properties")
            .push(property);
        base[2] = decode(request.clone());
        assert_eq!(diagnostics(vec![deadline("deadline")], &base), []);
    }
    assert_eq!(check_set(&base, &[]), []);
    assert_law_code(deadline("computed_deadline"), &base, codes::UNKNOWN_BINDING);
}

#[test]
fn composition_pack_member_kinds_follow_the_canonical_enum() {
    let mut values = laws();
    let mut pack: Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/retail-core.business_pack.json"
    ))
    .expect("pack");
    pack["artifactId"] = json!("erpnext.pack.core");
    pack["namespace"] = json!("erpnext");
    pack["payload"]["packId"] = json!("erpnext.pack.core");
    pack["payload"]["artifacts"] = Value::Array(
        values
            .iter()
            .map(|law| {
                json!({
                    "artifactId": law["artifactId"], "version": law["version"], "kind": "law"
                })
            })
            .collect(),
    );
    values.push(pack);
    let base = entities();
    assert_eq!(diagnostics(values.clone(), &base), []);
    for kind in [
        json!("derived"),
        json!("unknown"),
        json!({"law": null}),
        json!(null),
        json!(false),
        json!(0),
        json!([]),
    ] {
        let mut invalid = values.clone();
        invalid.last_mut().expect("pack")["payload"]["artifacts"][0]["kind"] = json!(kind);
        assert_code(
            &diagnostics(invalid, &base),
            "business_pack.validation.invalid_payload",
        );
    }
    values.last_mut().expect("pack")["payload"]["artifacts"][0]
        .as_object_mut()
        .expect("member")
        .remove("kind");
    assert_code(
        &diagnostics(values, &base),
        "business_pack.validation.invalid_payload",
    );
}

const AMOUNTS: [&str; 3] = ["input", "output", "loss"];
const UNIT_REQUIRED: &str = "core.values.unit_binding_required";
const UNIT_MISMATCH: &str = "core.values.unit_mismatch";

fn decimal_binding(id: &str) -> Value {
    json!({"id":id,"type":{"kind":"decimal-binding","group":"conversion"}})
}

fn decimal(id: &str, unit: Option<&str>, scale: u64, additivity: Option<&str>) -> Value {
    let mut kind = json!({"kind":"decimal","scale":scale});
    if let Some(unit) = unit {
        kind["unit"] = json!({"system":"ucum","code":unit});
    }
    if let Some(additivity) = additivity {
        kind["additivity"] = json!({"kind":additivity});
    }
    ir::property(id, kind)
}

fn conversion_findings(interface: Value, objects: Vec<Value>) -> Vec<Diagnostic> {
    norn_checker::check_entity_model(
        &EntityModel {
            interfaces: &[decode(interface)],
            object_types: &objects.into_iter().map(decode).collect::<Vec<_>>(),
            ..EntityModel::EMPTY
        },
        &EntityContext {
            catalog: &[],
            registry: &BTreeSet::new(),
            base: EntityModel::EMPTY,
            tenant: None,
        },
    )
}

fn decimal_findings(
    units: [Option<&str>; 3],
    scales: [u64; 3],
    additivity: Option<&str>,
) -> Vec<Diagnostic> {
    let contract = json!({
        "name":"core.Conversion","properties":AMOUNTS.map(decimal_binding),
        "invariants":[ir::invariant("conserve","self.input == self.output + self.loss","conserve")]
    });
    let properties: Vec<_> = AMOUNTS
        .into_iter()
        .zip(units)
        .zip(scales)
        .map(|((id, unit), scale)| decimal(id, unit, scale, additivity))
        .collect();
    conversion_findings(
        contract,
        vec![json!({"name":"toy.Melt","implements":["core.Conversion"],"properties":properties})],
    )
}

#[test]
fn interface_decimal_binding_resolves_concrete_units_and_scales_without_defaults() {
    for (units, scales, additivity, expected) in [
        ([Some("g"); 3], [3; 3], None, None),
        ([Some("kg"); 3], [3; 3], None, None),
        ([None; 3], [3; 3], None, Some(UNIT_REQUIRED)),
        ([Some("g"); 3], [3, 2, 3], None, Some(UNIT_MISMATCH)),
        (
            [Some("g"), Some("kg"), Some("g")],
            [3; 3],
            None,
            Some(UNIT_MISMATCH),
        ),
        ([Some("g"); 3], [3; 3], Some("additive"), None),
        ([Some("g"); 3], [3; 3], Some("semi_additive"), None),
        ([Some("g"); 3], [3; 3], Some("non_additive"), None),
    ] {
        let findings = decimal_findings(units, scales, additivity);
        if let Some(code) = expected {
            assert_code(&findings, code);
        } else {
            assert_eq!(findings, []);
        }
    }
    let object = decode(ir::object_type(
        "toy.Unbound",
        json!([{"id":"quantity","type":{"kind":"decimal-binding","group":"mass"}}]),
    ));
    assert_code(
        &norn_checker::check_object_type_local(&object),
        UNIT_REQUIRED,
    );
}

#[test]
fn interface_decimal_binding_generated_scales_are_identical_or_refused() {
    Hegel::new(|tc| {
        let scales = AMOUNTS.map(|_| tc.draw(generators::integers::<u64>().max_value(8)));
        let same_unit = tc.draw(generators::booleans());
        let findings = decimal_findings(
            [
                Some("g"),
                Some("g"),
                Some(if same_unit { "g" } else { "kg" }),
            ],
            scales,
            None,
        );
        assert_eq!(findings.is_empty(), scales == [scales[0]; 3] && same_unit);
    })
    .run();
}

#[test]
fn interface_decimal_binding_inherited_contract_rechecks_effective_members() {
    let requirements = json!({"name":"core.Conversion","properties":AMOUNTS.map(decimal_binding)});
    let properties = AMOUNTS.map(|id| decimal(id, Some("g"), 3, None));
    let findings = conversion_findings(
        requirements,
        vec![
            json!({"name":"toy.Conversion","implements":["core.Conversion"],"properties":properties}),
            json!({"name":"toy.Melt","extends":"toy.Conversion","properties":[decimal("output",Some("g"),2,None)]}),
        ],
    );
    assert_code(&findings, UNIT_MISMATCH);
}

fn exception(id: &str, overrides: &str, condition: &str) -> Value {
    json!({"id":id,"overrides":overrides,"condition":condition,"rationale":format!("{id} is exempt"),
        "source":{"artifactId":"erpnext.no_unpaid_ship.law","pointer":"/payload"}})
}

fn excepted(exceptions: Vec<Value>) -> Value {
    mutate(&laws()[0], "/payload/exceptions", exceptions)
}

fn with_exception(law: Value, condition: &str, rationale: &str) -> Value {
    mutate(
        &law,
        "/payload/exceptions",
        json!([{
            "id":"ex","overrides":law["payload"]["id"],"condition":condition,"rationale":rationale,
            "source":{"artifactId":law["artifactId"],"pointer":"/payload"}
        }]),
    )
}

#[test]
fn law_exception_tree_admits_nested_and_overlapping_siblings() {
    use norn_checker::law_exceptions::{check_tree, fold};
    let tree = vec![
        exception("open_order", LAW, "self.status == 'open'"),
        exception("unpaid", LAW, "self.paid == false"),
        exception("open_and_paid", "open_order", "self.paid == true"),
    ];
    assert_eq!(diagnostics(vec![excepted(tree.clone())], &entities()), []);
    let declared: Vec<norn_ir::LawException> = decode(json!(tree));
    assert_eq!(check_tree(LAW, &declared), Ok(()));
    for bits in 0_u8..8 {
        let matched: [bool; 3] = std::array::from_fn(|i| bits & (1 << i) != 0);
        let (lifted, applied) = fold(LAW, &declared, &matched);
        let open = matched[0] && !matched[2];
        let expected = [
            (open, "open_order"),
            (matched[1], "unpaid"),
            (matched[0] && matched[2], "open_and_paid"),
        ]
        .into_iter()
        .filter_map(|(matched, id)| matched.then_some(id))
        .collect();
        assert_eq!(applied, expected, "{matched:?}");
        assert_eq!(lifted, open || matched[1], "{matched:?}");
        let reversed: Vec<_> = declared.iter().rev().cloned().collect();
        assert_eq!(
            fold(LAW, &reversed, &[matched[2], matched[1], matched[0]]),
            (lifted, applied)
        );
    }
}

#[test]
fn law_exception_tree_shape_refusals_name_the_declaration() {
    use norn_checker::law_exceptions::{MAX_LAW_EXCEPTIONS, codes as exception_codes};
    let ex = |id, overrides| exception(id, overrides, "true");
    let invalid = exception_codes::INVALID_DECLARATION;
    for (code, suffix, tree) in diagnostic_cases! {
        exception_codes::DANGLING_OVERRIDE, "/0/overrides" => vec![ex("ghost","missing")];
        exception_codes::CYCLE, "/0/overrides" => vec![ex("self_loop","self_loop")];
        exception_codes::CYCLE, "/1/overrides" => vec![ex("root",LAW),ex("a","b"),ex("b","a")];
        invalid, "/1" => vec![ex("twice",LAW),ex("twice",LAW)];
        invalid, "/0" => vec![ex(LAW,LAW)];
        invalid, "/0" => vec![ex(" ",LAW)];
        invalid, "/0" => vec![mutate(&ex("blank",LAW),"/rationale"," ")];
        invalid, "/0" => vec![mutate(&ex("bad_source",LAW),"/source/pointer","payload")];
        exception_codes::LIMIT, "" => (0..=MAX_LAW_EXCEPTIONS).map(|i| exception(&format!("e{i}"),LAW,"true")).collect();
    } {
        let artifact = decode(excepted(tree));
        let local = check_law_local(&artifact);
        let pointer = format!("/payload/exceptions{suffix}");
        assert!(at(&local, code, &pointer, ""), "{local:?}");
        assert_code(&check_set(&[artifact], &entities()), code);
    }
}

#[test]
fn law_exception_conditions_type_check_and_invariant_laws_refuse_them() {
    let base = entities();
    for (condition, invalid) in [
        ("self.missing == true", true),
        ("self.paid", false),
        ("self.status", true),
    ] {
        let findings = diagnostics(vec![excepted(vec![exception("e", LAW, condition)])], &base);
        assert_eq!(
            has(&findings, codes::PREDICATE_TYPE),
            invalid,
            "{condition}: {findings:?}"
        );
    }
    let invariant = laws()[4].clone();
    let id = invariant["payload"]["id"].as_str().expect("law id");
    let invalid = mutate(
        &invariant,
        "/payload/exceptions",
        [exception("e", id, "true")],
    );
    assert_law_code(
        invalid,
        &base,
        norn_checker::law_exceptions::codes::UNSUPPORTED_RESPONSE,
    );
}

#[test]
fn installed_law_is_closed_to_exceptions_from_another_artifact() {
    let mut base = entities();
    base.push(decode(laws().remove(0)));
    let child = mutate(
        &excepted(vec![exception("exempt", LAW, "self.paid == false")]),
        "/artifactId",
        "downstream.no_unpaid_ship.law",
    );
    let findings = diagnostics(vec![child], &base);
    assert!(
        findings.iter().any(|d| d.code == codes::WEAKENS_INHERITED
            && d.message.contains("cannot add or change its exceptions")),
        "{findings:?}"
    );
}

#[test]
fn zero_implementor_interface_law_enforces_one_hop_link_bound_in_exceptions() {
    let (law, mut base) = interface_case(false, "self.total_amount >= 0");
    let party = find(&mut base, "core.Party.interface");
    let mut wire = json!(party.payload.to_json_value());
    wire["interface"]["links"] = json!([{"id":"parent","target":"core.Party","cardinality":{"to":"one","from":"many","required":true}}]);
    party.payload = payload(&ArtifactKind::Entity, &wire);
    let evaluate = |expression| {
        diagnostics(
            vec![with_exception(
                json!(law),
                expression,
                "interface linked exception",
            )],
            &base,
        )
    };
    let single = evaluate("self.counterparty.display_name == 'VIP'");
    assert!(
        !has(&single, codes::UNKNOWN_BINDING) && !has(&single, codes::PREDICATE_TYPE),
        "{single:?}"
    );
    let second = evaluate("self.counterparty.parent.display_name == 'VIP'");
    assert!(
        at(
            &second,
            codes::UNKNOWN_BINDING,
            "/payload/exceptions/0/condition",
            "`self.counterparty.parent` is a second hop"
        ),
        "{second:?}"
    );
}
