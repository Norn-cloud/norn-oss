//! ONTOLOGY-CORPUS-1: the frozen pass/refuse corpus for the ontology layering
//! (decision 2026-11-29, proof order step 1; #1450 item 9).
//!
//! Every admission scenario that existed over `registry/core` and
//! `registry/packs` on 2026-11-29 is replayed through [`check_artifact_set`]
//! and its verdict is compared with `corpus/ontology-v1.json`:
//!
//! - **registry rows:** `registry/core` on its own (recorded as it fails today),
//!   and each registry pack (`pass/pack/*`) over the curated core base plus the
//!   core namespaces and packs it names, transitively;
//! - **pass, refuse and unknown rows:** each scenario from the
//!   core-preservation, value-type, Supply Lab, data and analytics admission
//!   tests, copied here so that later edits to those tests cannot move the
//!   baseline. `pass/` rows have no error and `refuse/` rows have at least one;
//!   `unknown/` rows fail closed with a `*_unknown` finding, and `scoped/` rows
//!   are scenarios whose test asserted one property only (their full verdict
//!   is still frozen).
//!
//! A verdict is the sorted multiset of error and warning findings, each as
//! `severity|code|artifact|witness`, where `witness` names the structured
//! counterexample (link, weakened law or violated law). Messages are excluded.
//!
//! The corpus file is frozen: [`FROZEN_SHA256`] pins its bytes. Moving a
//! concept out of `core.*` (REA → a pinned profile, #1237) must not edit the
//! file. It adds the rename to [`RENAMES`] instead, and parity means every
//! frozen verdict, renamed, equals the replayed one.
//!
//! To print the replayed verdicts (for review, never written into the tree):
//! `NORN_ONTOLOGY_CORPUS_OUT=/abs/path.json cargo test -p norn-checker --test suites ontology_corpus::`.

#[allow(
    dead_code,
    reason = "the corpus reuses a subset of the shared core-preservation fixtures"
)]
#[path = "support/core_preservation_fixtures.rs"]
mod fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use fixtures::{
    boolean_entity_envelope, core_base_values, core_predicate_law, custom_widened_hold_interface,
    decode_envelopes, deontic_rule_json, find_mut, load_pack_values, pack_with_place_sync_rule,
    profile_pin, read_json, repo_root, zero_hold_literal_rule,
};
use norn_checker::{
    CounterexampleWitness, Diagnostic, DiagnosticSeverity, EntityArtifactSetContext,
    check_artifact_set,
};
use norn_ir::PropertyTypeName;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// SHA-256 of `tests/corpus/ontology-v2.json`. The corpus is frozen: a change
/// to this constant is a change to the baseline and needs its own review.
const FROZEN_SHA256: &str = "3c7ac6765874a27e9ef9a5ecdfdfdd75fb130afdbb1a291d35594cc29c1ee1ab";

/// Name moves applied to the frozen verdicts before comparison, as
/// `(old, new)` whole dotted names. Empty until a profile migration lands.
const RENAMES: &[(&str, &str)] = &[];

const CORPUS: &str = "tests/corpus/ontology-v2.json";

struct Scenario {
    id: String,
    base: Vec<Value>,
    candidates: Vec<Value>,
}

impl Scenario {
    fn new(id: &str, base: Vec<Value>, candidates: Vec<Value>) -> Self {
        Self {
            id: id.to_owned(),
            base,
            candidates,
        }
    }
}

fn manifest_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "frozen corpus fixtures panic with full context"
)]
fn artifact_values(dir: &Path) -> Vec<Value> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{} should exist: {error}", dir.display()))
        .map(|entry| entry.expect("artifact entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths.iter().map(|path| read_json(path)).collect()
}

#[allow(
    clippy::expect_used,
    reason = "frozen corpus fixtures panic with full context"
)]
fn pack_names() -> Vec<String> {
    let root = repo_root().join("registry/packs");
    let mut names: Vec<String> = fs::read_dir(&root)
        .expect("registry/packs exists")
        .map(|entry| entry.expect("pack entry").path())
        .filter(|path| path.join("artifacts").is_dir())
        .map(|path| {
            path.file_name()
                .expect("pack name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// The markings the current tests stand in for, unioned so one base serves
/// every pack.
fn corpus_markings() -> Value {
    markings_entity(&[
        ("pii.financial", "Financial PII"),
        ("pii.personal", "Personal PII"),
        ("pii.health", "Health PII"),
        ("confidential.finance", "Confidential finance"),
    ])
}

/// The markings the curated core base lacks; it already carries
/// `privacy.markings.entity`, `pii.financial` and `pii.personal`.
fn supplemental_markings() -> Value {
    markings_entity(&[
        ("pii.health", "Health PII"),
        ("confidential.finance", "Confidential finance"),
    ])
}

fn markings_entity(markings: &[(&str, &str)]) -> Value {
    let marking = |id: &str, label: &str| {
        json!({
            "id": id,
            "label": label,
            "severity": "high",
            "category": id,
            "mask": { "kind": "redacted" }
        })
    };
    json!({
        "irVersion": "0.1",
        "artifactId": "corpus.markings.entity",
        "kind": "entity",
        "namespace": "corpus",
        "name": "Corpus markings",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "markings": markings
                .iter()
                .map(|(id, label)| marking(id, label))
                .collect::<Vec<_>>()
        }
    })
}

fn privacy_values() -> Vec<Value> {
    let mut values = artifact_values(&repo_root().join("registry/privacy/artifacts"));
    values.push(corpus_markings());
    values
}

fn core_values() -> Vec<Value> {
    artifact_values(&repo_root().join("registry/core/artifacts"))
}

fn namespace_of(name: &str) -> Option<&str> {
    name.split_once('.').map(|(namespace, _)| namespace)
}

fn collect_strings<'a>(value: &'a Value, out: &mut BTreeSet<&'a str>) {
    match value {
        Value::String(text) => {
            out.insert(text);
        }
        Value::Array(items) => items.iter().for_each(|item| collect_strings(item, out)),
        Value::Object(fields) => fields.values().for_each(|item| collect_strings(item, out)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// The packs `pack` reaches by naming another pack's namespace, transitively.
#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn pack_closure(pack: &str, packs: &BTreeMap<String, Vec<Value>>) -> BTreeSet<String> {
    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, values) in packs {
        for value in values {
            if let Some(namespace) = value["artifactId"].as_str().and_then(namespace_of) {
                owners
                    .entry(namespace.to_owned())
                    .or_default()
                    .insert(name.clone());
            }
        }
    }
    let mut closure = BTreeSet::new();
    let mut stack = vec![pack.to_owned()];
    while let Some(current) = stack.pop() {
        let mut strings = BTreeSet::new();
        for value in &packs[&current] {
            collect_strings(value, &mut strings);
        }
        for namespace in strings.into_iter().filter_map(namespace_of) {
            for owner in owners.get(namespace).into_iter().flatten() {
                if owner != pack && closure.insert(owner.clone()) {
                    stack.push(owner.clone());
                }
            }
        }
    }
    closure
}

/// The base every pack installs: domain-neutral L1 `registry/core` (which now
/// admits standalone with zero errors), privacy markings/policy, plus every
/// pack in `pack`'s transitive namespace closure (including `rea` when a pack
/// implements REA interfaces).
#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn installed_for(pack: &str, units: &BTreeMap<String, Vec<Value>>) -> Vec<Value> {
    let mut values = privacy_values();
    values.extend(core_values());
    for dependency in pack_closure(pack, units) {
        if dependency.starts_with("core:") {
            continue;
        }
        values.extend(units[&dependency].iter().cloned());
    }
    values
}

/// Every registry pack, plus each non-`core`, non-`std` namespace of
/// `registry/core` as its own unit `core:<namespace>`.
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn closure_units() -> BTreeMap<String, Vec<Value>> {
    let mut units: BTreeMap<String, Vec<Value>> = pack_names()
        .into_iter()
        .map(|pack| {
            let values = load_pack_values(&pack);
            (pack, values)
        })
        .collect();
    for value in core_values() {
        let namespace = value["artifactId"]
            .as_str()
            .and_then(namespace_of)
            .expect("core artifact id is dotted")
            .to_owned();
        if namespace != "core" && namespace != "std" {
            units
                .entry(format!("core:{namespace}"))
                .or_default()
                .push(value);
        }
    }
    units
}

fn core_file(name: &str) -> Value {
    let core_path = repo_root().join("registry/core/artifacts").join(name);
    if core_path.exists() {
        read_json(&core_path)
    } else {
        read_json(&repo_root().join("registry/packs/rea/artifacts").join(name))
    }
}

fn pack_file(pack: &str, name: &str) -> Value {
    read_json(
        &repo_root()
            .join("registry/packs")
            .join(pack)
            .join("artifacts")
            .join(name),
    )
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn set_link(pack: &mut [Value], artifact: &str, link: &str, field: &str, value: &Value) {
    let entity = find_mut(pack, artifact);
    for entry in entity["payload"]["objectType"]["links"]
        .as_array_mut()
        .expect("links array")
    {
        if entry["id"] == link {
            entry[field] = value.clone();
        }
    }
}

fn zero_quantity_derive(field: &str) -> Value {
    json!([{ "field": field, "expression": "0", "inputRequired": false }])
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn pass_rows() -> Vec<Scenario> {
    let mut rows = vec![Scenario::new(
        "registry/core",
        privacy_values(),
        core_values(),
    )];
    let units = closure_units();
    for pack in pack_names() {
        rows.push(Scenario::new(
            &format!("pass/pack/{pack}"),
            installed_for(&pack, &units),
            units[&pack].clone(),
        ));
    }
    rows
}

/// The entity and a profile pin protecting its `core.sales_guard` rule (the
/// rule was protected by its `core.` name before PROFILE-PIN-1).
fn pinned_entity(entity: Value) -> Vec<Value> {
    let pin = profile_pin(
        "acme.core",
        std::slice::from_ref(&entity),
        &["core.sales_guard"],
    );
    vec![entity, pin]
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn core_link_rows() -> Vec<Scenario> {
    let base = core_base_values;
    let hold = "compute.QuotaHold.entity";

    let mut missing = load_pack_values("compute-units");
    find_mut(&mut missing, hold)["payload"]["objectType"]["links"]
        .as_array_mut()
        .expect("links array")
        .retain(|link| link["id"] != "resource");

    let mut widened = load_pack_values("compute-units");
    set_link(
        &mut widened,
        hold,
        "resource",
        "cardinality",
        &json!({ "to": "many", "from": "many", "required": false }),
    );

    let mut mismatch = load_pack_values("compute-units");
    set_link(
        &mut mismatch,
        hold,
        "resource",
        "target",
        &json!("compute.Agent"),
    );

    let mut dangling = load_pack_values("compute-units");
    find_mut(&mut dangling, hold)["payload"]["objectType"]["links"]
        .as_array_mut()
        .expect("links array")
        .push(json!({
            "id": "phantom_core_ref",
            "target": "core.NonExistentConcept",
            "cardinality": { "to": "one", "from": "many", "required": false }
        }));

    vec![
        Scenario::new("refuse/link/missing_required", base(), missing),
        Scenario::new("refuse/link/widened_cardinality", base(), widened),
        Scenario::new("refuse/link/incompatible_target", base(), mismatch),
        Scenario::new("refuse/link/dangling_core_target", base(), dangling),
        Scenario::new(
            "refuse/link/transitive_interface_widening",
            base(),
            vec![custom_widened_hold_interface()],
        ),
    ]
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn defeat_rows() -> Vec<Scenario> {
    let hold_law = "core.Hold.measure_matches_resource.law.json";

    let mut shadow = core_file(hold_law);
    shadow["artifactId"] = json!("acme.shadow_hold.law");
    shadow["namespace"] = json!("acme");
    shadow["payload"]["owner"] = json!("acme");
    shadow["payload"]["response"]["expression"] = json!("true");

    let mut except_core = core_file(hold_law);
    except_core["artifactId"] = json!("acme.relax_hold.law");
    except_core["namespace"] = json!("acme");
    except_core["payload"]["id"] = json!("acme.relax_hold");
    except_core["payload"]["owner"] = json!("acme");
    except_core["payload"]["exceptions"] = json!([{
        "id": "acme.allow_mismatch",
        "overrides": "core.Hold.measure_matches_resource",
        "condition": "true",
        "rationale": "attempt to bypass core measure law",
        "source": { "artifactId": "acme.relax_hold.law", "pointer": "/payload/exceptions/0" }
    }]);

    let mut contradict = core_file("core.ReversibleEvent.reversal_flag_requires_link.law.json");
    contradict["artifactId"] = json!("acme.contradict_reversal.law");
    contradict["namespace"] = json!("acme");
    contradict["payload"]["id"] = json!("acme.contradict_reversal");
    contradict["payload"]["owner"] = json!("acme");
    contradict["payload"]["modality"] = json!({ "kind": "never" });

    let entity_id = "core.SalesOrder.entity";
    let subject = "core.SalesOrder";
    let yielding = json!([
        deontic_rule_json(
            "acme.sales_custom",
            subject,
            entity_id,
            0,
            "obligation",
            "always",
            &["core.sales_guard"]
        ),
        deontic_rule_json(
            "core.sales_guard",
            subject,
            entity_id,
            1,
            "prohibition",
            "never",
            &[]
        ),
    ]);
    let defeating = json!([
        deontic_rule_json(
            "acme.sales_override",
            subject,
            entity_id,
            0,
            "obligation",
            "always",
            &[]
        ),
        deontic_rule_json(
            "core.sales_guard",
            subject,
            entity_id,
            1,
            "prohibition",
            "never",
            &["acme.sales_override"]
        ),
    ]);

    vec![
        Scenario::new(
            "refuse/defeat/shadow_core_law_id",
            core_base_values(),
            vec![shadow],
        ),
        Scenario::new(
            "refuse/defeat/exception_overrides_core_law",
            core_base_values(),
            vec![except_core],
        ),
        Scenario::new(
            "refuse/defeat/contradicts_core_modality",
            core_base_values(),
            vec![contradict],
        ),
        Scenario::new(
            "pass/normative/downstream_yields_to_core",
            Vec::new(),
            pinned_entity(boolean_entity_envelope(entity_id, subject, &yielding)),
        ),
        Scenario::new(
            "refuse/normative/core_defeated_by_downstream",
            Vec::new(),
            pinned_entity(boolean_entity_envelope(entity_id, subject, &defeating)),
        ),
    ]
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn binding_rows() -> Vec<Scenario> {
    let place = "compute.quota_hold.place.action";

    let mut missing = load_pack_values("compute-units");
    find_mut(&mut missing, place)["payload"]["createLinks"]
        .as_array_mut()
        .expect("createLinks array")
        .retain(|binding| binding["link"] != "resource");

    let mut wrong_source = load_pack_values("compute-units");
    let action = find_mut(&mut wrong_source, place);
    action["payload"]["inputSchema"]["properties"]["other_hold_id"] = json!({ "type": "string" });
    for binding in action["payload"]["createLinks"]
        .as_array_mut()
        .expect("createLinks array")
    {
        if binding["link"] == "resource" {
            binding["source"] = json!({
                "objectType": "compute.QuotaHold",
                "idField": "other_hold_id"
            });
        }
    }

    vec![
        Scenario::new(
            "refuse/binding/create_links_omit_required",
            core_base_values(),
            missing,
        ),
        Scenario::new(
            "refuse/binding/generic_sync_rule",
            core_base_values(),
            pack_with_place_sync_rule(
                "compute.generic_links.rule",
                "compute.rule.generic_links",
                "[]",
                false,
            ),
        ),
        Scenario::new(
            "refuse/binding/create_links_wrong_source_field",
            core_base_values(),
            wrong_source,
        ),
        Scenario::new(
            "pass/binding/compute_units_over_core",
            core_base_values(),
            load_pack_values("compute-units"),
        ),
        Scenario::new(
            "scoped/binding/guaranteed_sync_rule_binds_resource",
            core_base_values(),
            pack_with_place_sync_rule(
                "compute.bind_resource.rule",
                "compute.rule.bind_resource",
                "[{ op: 'add', sourceType: 'compute.QuotaHold', sourceKey: event.input.id, link: 'resource', targetType: 'compute.TokenPool', targetKey: event.input.resource_id }]",
                true,
            ),
        ),
    ]
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn writer_rows() -> Vec<Scenario> {
    let create = "compute.capacity_commitment.create.action";

    let mut derive_zero = load_pack_values("compute-units");
    find_mut(&mut derive_zero, create)["payload"]["derive"] = zero_quantity_derive("quantity");

    let mut set_fields_zero = load_pack_values("compute-units");
    let release = find_mut(&mut set_fields_zero, "compute.quota_hold.release.action");
    release["payload"]["inputSchema"]["properties"]["bad_quantity"] = json!({ "type": "number" });
    release["payload"]["derive"] = zero_quantity_derive("bad_quantity");
    release["payload"]["effectProgram"]["setFields"] = json!({ "quantity": "bad_quantity" });

    let mut sync_zero = load_pack_values("compute-units");
    sync_zero.push(zero_hold_literal_rule());

    let mut eval_unknown = load_pack_values("compute-units");
    find_mut(&mut eval_unknown, create)["payload"]["derive"] =
        json!([{ "field": "unit", "expression": "'not-a-timestamp'", "inputRequired": false }]);
    eval_unknown.push(core_predicate_law(
        "core.Commitment.eval_unknown.law",
        "core.Commitment.eval_unknown",
        "core.Commitment",
        "core.Commitment.interface",
        "timestamp(self.unit ?? 'not-a-timestamp') > timestamp('2026-01-01T00:00:00Z')",
    ));

    let with_precondition = |precondition: &str| {
        let mut pack = load_pack_values("compute-units");
        let action = find_mut(&mut pack, create);
        action["payload"]["derive"] = zero_quantity_derive("quantity");
        action["payload"]["preconditions"] = json!([precondition]);
        pack
    };

    vec![
        Scenario::new(
            "refuse/writer/derive_zero_quantity",
            core_base_values(),
            derive_zero,
        ),
        Scenario::new(
            "refuse/writer/set_fields_zero_quantity",
            core_base_values(),
            set_fields_zero,
        ),
        Scenario::new(
            "refuse/writer/sync_rule_zero_literal",
            core_base_values(),
            sync_zero,
        ),
        Scenario::new(
            "unknown/writer/unevaluated_core_law",
            core_base_values(),
            eval_unknown,
        ),
        Scenario::new(
            "unknown/writer/unchecked_external_precondition",
            core_base_values(),
            with_precondition("slice.provider.id != ''"),
        ),
        Scenario::new(
            "pass/writer/refusing_input_precondition",
            core_base_values(),
            with_precondition("input.quantity > 0"),
        ),
    ]
}

fn lifecycle_rows() -> Vec<Scenario> {
    let mut blocked = load_pack_values("compute-units");
    blocked.push(core_predicate_law(
        "core.Hold.stay_open.law",
        "core.Hold.stay_open",
        "core.Hold",
        "core.Hold.interface",
        "self.status == 'open'",
    ));
    let mut unevaluated = load_pack_values("compute-units");
    unevaluated.push(core_predicate_law(
        "core.Hold.unevaluated_exit.law",
        "core.Hold.unevaluated_exit",
        "core.Hold",
        "core.Hold.interface",
        "self.status == 'open' ? true : (timestamp(self.status) > timestamp('2026-01-01T00:00:00Z'))",
    ));
    vec![
        Scenario::new("refuse/lifecycle/blocked_exit", core_base_values(), blocked),
        Scenario::new(
            "unknown/lifecycle/unevaluated_exit",
            core_base_values(),
            unevaluated,
        ),
    ]
}

#[allow(
    clippy::expect_used,
    reason = "frozen corpus fixtures panic with full context"
)]
fn interface_entity(name: &str, extends: &[&str]) -> Value {
    let short = name.rsplit('.').next().expect("short name");
    json!({
        "irVersion": "0.1",
        "kind": "entity",
        "artifactId": format!("{name}.interface"),
        "version": "0.1.0",
        "namespace": "test",
        "name": short,
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system", "sourcePath": "tests/ontology_corpus" },
        "payload": {
            "entityVersion": "2.0",
            "interface": { "name": name, "extends": extends }
        }
    })
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn disjointness_rows() -> Vec<Scenario> {
    let rea_base = vec![
        core_file("core.value_types.entity.json"),
        core_file("std.value_types.entity.json"),
        core_file("core.Agent.interface.json"),
        core_file("core.Resource.interface.json"),
        core_file("core.Commitment.interface.json"),
        core_file("core.Claim.interface.json"),
        core_file("core.profile.json"),
    ];
    let mut rows = vec![Scenario::new(
        "refuse/disjoint/commitment_and_claim",
        rea_base,
        vec![
            interface_entity("test.Promise", &["core.Commitment"]),
            interface_entity("test.PromiseAndClaim", &["test.Promise", "core.Claim"]),
        ],
    )];

    let supply_base = || {
        vec![
            core_file("core.value_types.entity.json"),
            core_file("std.value_types.entity.json"),
            core_file("core.units.json"),
            core_file("core.time.json"),
            core_file("core.profile.json"),
        ]
    };
    let supply = |po: Value| {
        vec![
            pack_file("supply-lab", "supply.CountEvidence.interface.json"),
            pack_file("supply-lab", "supply.OrderLifecycle.interface.json"),
            pack_file("supply-lab", "supply.ReceiptEvidence.interface.json"),
            po,
        ]
    };
    let po = || pack_file("supply-lab", "supply.PurchaseOrder.entity.json");
    rows.push(Scenario::new(
        "pass/supply/interfaces_and_purchase_order",
        supply_base(),
        supply(po()),
    ));
    for (id, pair) in [
        (
            "order_lifecycle_and_count",
            ["supply.OrderLifecycle", "supply.CountEvidence"],
        ),
        (
            "order_lifecycle_and_receipt",
            ["supply.OrderLifecycle", "supply.ReceiptEvidence"],
        ),
        (
            "count_and_receipt",
            ["supply.CountEvidence", "supply.ReceiptEvidence"],
        ),
    ] {
        let mut mixed = po();
        mixed["payload"]["objectType"]["implements"] = json!(pair);
        rows.push(Scenario::new(
            &format!("refuse/disjoint/supply_{id}"),
            supply_base(),
            supply(mixed),
        ));
    }
    let mut widened = po();
    widened["payload"]["objectType"]["lifecycles"][0]["transitions"]
        .as_array_mut()
        .expect("transitions array")
        .push(json!({ "id": "reopen", "from": ["submitted"], "to": "draft" }));
    rows.push(Scenario::new(
        "refuse/lifecycle/supply_order_widened_transition",
        supply_base(),
        supply(widened),
    ));
    rows
}

fn data_base() -> Vec<Value> {
    let mut base: Vec<Value> = [
        "core.Agent.interface.json",
        "core.TimeInterval.interface.json",
        "core.value_types.entity.json",
        "core.time.json",
        "core.profile.json",
    ]
    .iter()
    .map(|name| core_file(name))
    .collect();
    base.extend(privacy_values());
    base
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn data_rows() -> Vec<Scenario> {
    let mut trapped = load_pack_values("data");
    find_mut(&mut trapped, "data.QualityCase.entity")["payload"]["objectType"]["lifecycles"][0]["transitions"] = json!([
        { "id": "acknowledge", "from": ["open", "quarantined"], "to": "acknowledged" },
        { "id": "quarantine", "from": ["open", "acknowledged"], "to": "quarantined" },
        { "id": "resolve", "from": ["open"], "to": "resolved" }
    ]);

    let mut weaker = load_pack_values("data");
    weaker.push(json!({
        "irVersion": "0.1",
        "artifactId": "data.CyclicSnapshotRecord.entity",
        "kind": "entity",
        "namespace": "data",
        "name": "Cyclic snapshot record",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [
            { "artifactId": "data.SnapshotRecord.entity", "kind": "entity", "version": "0.1.0", "required": true }
        ],
        "provenance": { "source": "authoring_sdk", "sourcePath": "tests/ontology_corpus.rs" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "data.CyclicSnapshotRecord",
                "extends": "data.SnapshotRecord",
                "role": "thing",
                "properties": [],
                "links": [{
                    "id": "supersedes",
                    "target": "data.SnapshotRecord",
                    "cardinality": { "to": "one", "from": "many" },
                    "acyclic": false
                }]
            }
        }
    }));

    let mut second_hop = load_pack_values("data");
    find_mut(&mut second_hop, "data.Derivation.distinct_snapshots.law")["payload"]["response"]["expression"] =
        json!("self.input_snapshot.dataset.schema_uri != ''");

    let mut replacement = find_mut(
        &mut load_pack_values("data"),
        "data.Derivation.input_known_before_activity_end.law",
    )
    .clone();
    replacement["artifactId"] = json!("data.DerivationLink.input_known_before_activity_end.law");
    replacement["dependencies"] = json!([
        { "artifactId": "data.DerivationLink.entity", "kind": "entity", "version": "0.1.0", "required": true }
    ]);
    replacement["payload"]["subject"] = json!("data.DerivationLink");
    replacement["payload"]["scope"] = json!({
        "root": { "kind": "entity", "id": "data.DerivationLink" },
        "objectTypes": ["data.DerivationLink"]
    });
    replacement["payload"]["condition"] = json!("self.derivation_id != 'exempt'");
    let mut installed = data_base();
    installed.extend(load_pack_values("data"));

    vec![
        Scenario::new("pass/data/over_core", data_base(), load_pack_values("data")),
        Scenario::new("refuse/data/quality_case_trap", data_base(), trapped),
        Scenario::new(
            "refuse/data/supersedes_acyclic_weakened",
            data_base(),
            weaker,
        ),
        Scenario::new("refuse/data/second_hop_law_read", data_base(), second_hop),
        Scenario::new(
            "refuse/data/installed_law_replaced",
            installed,
            vec![replacement],
        ),
    ]
}

fn analytics_base() -> Vec<Value> {
    let mut base: Vec<Value> = [
        "core.Agent.interface.json",
        "core.AgentRole.interface.json",
        "core.Resource.interface.json",
        "core.Commitment.interface.json",
        "core.Hold.interface.json",
        "core.EconomicEvent.interface.json",
        "core.LedgerEffect.interface.json",
        "core.Claim.interface.json",
        "core.value_types.entity.json",
        "std.value_types.entity.json",
        "core.units.json",
        "core.time.json",
        "core.profile.json",
    ]
    .iter()
    .map(|name| core_file(name))
    .collect();
    base.extend(privacy_values());
    base
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn analytics_rows() -> Vec<Scenario> {
    let mut both = load_pack_values("compute-units");
    both.extend(load_pack_values("analytics"));
    let price = |mutate: &dyn Fn(&mut Value)| {
        let mut pack = load_pack_values("compute-units");
        mutate(find_mut(&mut pack, "compute.usage.price.action"));
        pack
    };
    let unit_code = |code: &'static str| {
        move |action: &mut Value| {
            action["payload"]["inputSchema"]["properties"]["token_quantity"]["nornType"]["unit"]
                ["code"] = json!(code);
        }
    };
    vec![
        Scenario::new(
            "pass/analytics/compute_and_analytics",
            analytics_base(),
            both,
        ),
        Scenario::new(
            "refuse/units/rate_dimension_mismatch",
            analytics_base(),
            price(&unit_code("{GPU}.s")),
        ),
        Scenario::new(
            "refuse/units/unpinned_catalog",
            analytics_base(),
            price(&|action: &mut Value| action["dependencies"] = json!([])),
        ),
        Scenario::new(
            "refuse/units/unknown_unit_code",
            analytics_base(),
            price(&unit_code("{bogus}")),
        ),
    ]
}

fn scenarios() -> Vec<Scenario> {
    let mut all = pass_rows();
    all.extend(core_link_rows());
    all.extend(defeat_rows());
    all.extend(binding_rows());
    all.extend(writer_rows());
    all.extend(lifecycle_rows());
    all.extend(disjointness_rows());
    all.extend(data_rows());
    all.extend(analytics_rows());
    all
}

fn witness_label(diagnostic: &Diagnostic) -> String {
    match diagnostic
        .witness
        .as_ref()
        .and_then(|w| w.counterexample.as_deref())
    {
        Some(CounterexampleWitness::CoreLink {
            child_concept,
            parent_interface,
            link_id,
            ..
        }) => format!("link:{child_concept}>{parent_interface}#{link_id}"),
        Some(CounterexampleWitness::CoreLawWeakening {
            offending_law_id,
            core_law_id,
            ..
        }) => format!("weakens:{offending_law_id}>{core_law_id}"),
        Some(CounterexampleWitness::CoreLawViolation {
            subject_type,
            core_law_id,
            ..
        }) => format!("violates:{subject_type}>{core_law_id}"),
        None => String::new(),
    }
}

fn verdict(findings: &[Diagnostic]) -> Vec<String> {
    let mut lines: Vec<String> = findings
        .iter()
        .filter_map(|d| {
            let severity = match d.severity {
                DiagnosticSeverity::Error => "error",
                DiagnosticSeverity::Warning => "warning",
                DiagnosticSeverity::Info => return None,
            };
            Some(format!(
                "{severity}|{}|{}|{}",
                d.code.as_str(),
                d.artifact_id.as_deref().unwrap_or(""),
                witness_label(d)
            ))
        })
        .collect();
    lines.sort();
    lines
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn replay(scenario: &Scenario) -> Vec<String> {
    // A duplicated artifact makes whole-set law closure refuse on its own, so
    // a scenario must never install one twice.
    let mut ids = BTreeSet::new();
    for value in scenario.base.iter().chain(&scenario.candidates) {
        let id = value["artifactId"].as_str().expect("artifact id");
        assert!(ids.insert(id), "{}: {id} is installed twice", scenario.id);
    }
    let registry = BTreeSet::<PropertyTypeName>::new();
    let base = decode_envelopes(scenario.base.clone());
    let candidates = decode_envelopes(scenario.candidates.clone());
    verdict(&check_artifact_set(
        &candidates,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant: None,
        },
    ))
}

/// Applies [`RENAMES`] to every dotted name in `line`: a name equal to `old`,
/// or starting with `old.`, has that prefix replaced by `new`.
fn rename(line: &str) -> String {
    let is_name_char = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let rename_token = |token: &str| -> String {
        for (old, new) in RENAMES {
            if token == *old {
                return (*new).to_owned();
            }
            if let Some(rest) = token.strip_prefix(old)
                && rest.starts_with('.')
            {
                return format!("{new}{rest}");
            }
        }
        token.to_owned()
    };
    let mut out = String::with_capacity(line.len());
    let mut token = String::new();
    for c in line.chars() {
        if is_name_char(c) {
            token.push(c);
        } else {
            out.push_str(&rename_token(&token));
            token.clear();
            out.push(c);
        }
    }
    out.push_str(&rename_token(&token));
    out
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn frozen() -> (String, BTreeMap<String, Vec<String>>) {
    let text = fs::read_to_string(manifest_dir().join(CORPUS)).expect("frozen corpus readable");
    let parsed: Value = serde_json::from_str(&text).expect("frozen corpus is JSON");
    let verdicts = parsed["verdicts"]
        .as_object()
        .expect("verdicts object")
        .iter()
        .map(|(id, lines)| {
            let lines: Vec<String> = lines
                .as_array()
                .expect("verdict lines")
                .iter()
                .map(|line| rename(line.as_str().expect("verdict line")))
                .collect();
            (id.clone(), lines)
        })
        .collect();
    (text, verdicts)
}

#[allow(
    clippy::expect_used,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn frozen_corpus_bytes_are_pinned() {
    let (text, _) = frozen();
    let digest = Sha256::digest(text.as_bytes());
    let hex = digest.iter().fold(String::new(), |mut hex, byte| {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
        hex
    });
    assert_eq!(
        hex, FROZEN_SHA256,
        "{CORPUS} is frozen; renames go in RENAMES, not in the file"
    );
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn every_frozen_scenario_replays_to_its_verdict() {
    let replayed: BTreeMap<String, Vec<String>> = scenarios()
        .iter()
        .map(|scenario| (scenario.id.clone(), replay(scenario)))
        .collect();
    if let Some(out) = std::env::var_os("NORN_ONTOLOGY_CORPUS_OUT") {
        let document = json!({ "corpus": "ontology-v2", "verdicts": replayed });
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&document).expect("verdicts serialize")
        );
        fs::write(&out, text).expect("write replayed verdicts");
    }
    let (_, frozen) = frozen();

    // Every frozen row still exists. A pack added after the freeze is not part
    // of the baseline, but it must admit cleanly like every pack row.
    let missing: Vec<&String> = frozen
        .keys()
        .filter(|id| !replayed.contains_key(*id))
        .collect();
    assert!(
        missing.is_empty(),
        "frozen scenarios no longer replayed: {missing:#?}"
    );
    for (id, lines) in &replayed {
        if frozen.contains_key(id) {
            continue;
        }
        assert!(
            id.starts_with("pass/pack/"),
            "{id} is not frozen; only packs added after the freeze may be"
        );
        assert!(
            lines.iter().all(|line| !line.starts_with("error|")),
            "{id} is a pack added after the freeze and must admit cleanly: {lines:#?}"
        );
    }
    let drift: Vec<(&String, &Vec<String>, &Vec<String>)> = frozen
        .iter()
        .filter_map(|(id, expected)| {
            let actual = &replayed[id];
            (actual != expected).then_some((id, expected, actual))
        })
        .collect();
    assert!(
        drift.is_empty(),
        "frozen verdicts drifted (id, frozen, replayed): {drift:#?}"
    );
}

#[test]
fn row_prefixes_match_their_verdicts() {
    let (_, frozen) = frozen();
    for (id, lines) in &frozen {
        let errors = lines
            .iter()
            .filter(|line| line.starts_with("error|"))
            .count();
        if id.starts_with("refuse/") {
            assert!(errors > 0, "{id} is a refuse row but has no error");
        }
        if id.starts_with("unknown/") {
            assert!(
                lines.iter().any(|line| line.contains("_unknown|")),
                "{id} is an unknown row but fails closed with no *_unknown finding: {lines:#?}"
            );
        }
        if id.starts_with("pass/") {
            assert_eq!(errors, 0, "{id} is a pass row but has errors: {lines:#?}");
        }
    }
}

// PINNED-PRESERVATION-1 (#1450 item 9, 4b): writer coverage, non-vacuity and
// the rename test.

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn pack_row(pack: &str) -> Scenario {
    let units = closure_units();
    Scenario::new(
        &format!("pass/pack/{pack}"),
        installed_for(pack, &units),
        units[pack].clone(),
    )
}

fn inventory_of(scenario: &Scenario) -> Vec<norn_checker::core_preservation::WriterCoverage> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    let base = decode_envelopes(scenario.base.clone());
    let candidates = decode_envelopes(scenario.candidates.clone());
    norn_checker::core_preservation::protected_writer_inventory(
        &candidates,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant: None,
        },
    )
}

#[test]
fn every_protected_writer_of_every_pack_closure_has_an_analyzer() {
    use norn_checker::core_preservation::Analyzer;
    let mut mapped: BTreeSet<(String, String)> = BTreeSet::new();
    for pack in pack_names() {
        let inventory = inventory_of(&pack_row(&pack));
        let uncovered: Vec<_> = inventory
            .iter()
            .filter(|coverage| coverage.analyzer == Analyzer::None)
            .collect();
        assert!(
            uncovered.is_empty(),
            "{pack}: protected writers with no analyzer: {uncovered:#?}"
        );
        for coverage in inventory {
            if coverage.analyzer == Analyzer::Mapping {
                mapped.insert((coverage.artifact_id, coverage.target));
            }
        }
    }
    // The mappings that write types implementing protected core interfaces
    // are decided by the mapping analyzer, not skipped.
    for (mapping, target) in [
        ("erpnext.three.mapping", "canon.Delivery"),
        ("erpnext.three.mapping", "canon.Posting"),
        ("erpnext.three.mapping", "canon.OrderLine"),
        ("shopify.three.mapping", "canon.Delivery"),
        ("odoo.three.mapping", "canon.Holding"),
    ] {
        assert!(
            mapped.contains(&(mapping.to_owned(), target.to_owned())),
            "{mapping} -> {target} is not covered by the mapping analyzer: {mapped:#?}"
        );
    }
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn set_map_property(
    scenario: &mut Scenario,
    mapping: &str,
    map: &str,
    property: &str,
    value: &str,
) {
    let artifact = find_mut(&mut scenario.candidates, mapping);
    for entry in artifact["payload"]["maps"].as_array_mut().expect("maps") {
        if entry["id"] == map {
            for rule in entry["properties"].as_array_mut().expect("properties") {
                if rule["property"] == property {
                    rule["value"] = json!(value);
                }
            }
        }
    }
}

fn preservation_lines(lines: &[String]) -> Vec<&String> {
    lines
        .iter()
        .filter(|line| line.starts_with("error|core.laws."))
        .collect()
}

#[test]
fn a_mapping_that_fixes_a_violating_value_is_refused() {
    let violation = "error|core.laws.preservation_violated|erpnext.three.mapping|violates:canon.Delivery>core.EconomicEvent.positive_quantity";

    // Non-vacuity: a mapped delivery with a fixed positive quantity reaches
    // the law, which holds.
    let mut holds = pack_row("erpnext");
    set_map_property(
        &mut holds,
        "erpnext.three.mapping",
        "delivery",
        "quantity",
        "1",
    );
    let lines = replay(&holds);
    assert!(
        preservation_lines(&lines).is_empty(),
        "a positive fixed quantity preserves the law: {lines:#?}"
    );

    let mut breaks = pack_row("erpnext");
    set_map_property(
        &mut breaks,
        "erpnext.three.mapping",
        "delivery",
        "quantity",
        "0",
    );
    let lines = replay(&breaks);
    assert!(
        lines.iter().any(|line| line == violation),
        "a mapped zero quantity must be refused: {lines:#?}"
    );
}

fn delivery_quantity_grade(scenario: &Scenario) -> Vec<norn_checker::core_preservation::Grade> {
    inventory_of(scenario)
        .into_iter()
        .filter(|coverage| {
            coverage.artifact_id == "erpnext.three.mapping" && coverage.writer == "map:delivery"
        })
        .flat_map(|coverage| coverage.laws)
        .filter(|law| law.law.ends_with("EconomicEvent.positive_quantity"))
        .map(|law| law.grade)
        .collect()
}

/// Grades: a mapped quantity taken from the source is decided when it
/// commits (the observed-commit check); fixed to `1` by the mapping, the
/// analyzer decides it at admission and the pair is proved; fixed to `0`, the
/// pair is refuted, and admission refuses the same pair.
#[test]
fn a_mapped_law_is_commit_checked_until_the_mapping_fixes_its_value() {
    use norn_checker::core_preservation::{CommitCheck, Grade};
    assert_eq!(
        delivery_quantity_grade(&pack_row("erpnext")),
        [Grade::CommitChecked(CommitCheck::Observed)]
    );
    let mut fixed = pack_row("erpnext");
    set_map_property(
        &mut fixed,
        "erpnext.three.mapping",
        "delivery",
        "quantity",
        "1",
    );
    assert_eq!(delivery_quantity_grade(&fixed), [Grade::Proved]);
    let mut zero = pack_row("erpnext");
    set_map_property(
        &mut zero,
        "erpnext.three.mapping",
        "delivery",
        "quantity",
        "0",
    );
    assert_eq!(delivery_quantity_grade(&zero), [Grade::Refuted]);
    let lines = replay(&zero);
    assert!(
        lines.iter().any(|line| {
            line.starts_with("error|core.laws.preservation_violated|erpnext.three.mapping|")
                && line.ends_with("positive_quantity")
        }),
        "the refuted pair is the violation admission refuses: {lines:#?}"
    );
    for pack in pack_names() {
        for coverage in inventory_of(&pack_row(&pack)) {
            assert!(
                coverage.laws.iter().all(|law| law.grade != Grade::Unknown),
                "{pack}: an admitted pack has no unknown pair: {coverage:#?}"
            );
        }
    }
}

/// A pack's own law on `subject`, protected by the pack's own pin.
#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn pinned_pack_law(
    namespace: &str,
    law_id: &str,
    subject: &str,
    dep: &str,
    expression: &str,
) -> Vec<Value> {
    let mut law = core_predicate_law(&format!("{law_id}.law"), law_id, subject, dep, expression);
    law["namespace"] = json!(namespace);
    law["dependencies"][0]["version"] = json!("0.1.0");
    law["payload"]["owner"] = json!(namespace);
    law["payload"]["scope"]["root"] = json!({ "kind": "entity", "id": subject });
    let pin = profile_pin(
        &format!("{namespace}.strict"),
        std::slice::from_ref(&law),
        &[law_id],
    );
    vec![law, pin]
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn an_installed_mapping_broken_through_an_indirect_pin_is_refused() {
    // `acme` depends on canon (and through it on core) but not on erpnext. Its
    // pinned law reads the currency the installed erpnext mapping fixes to
    // null, so installing it breaks that mapping and must be refused.
    let law = pinned_pack_law(
        "acme",
        "acme.Delivery.priced",
        "canon.Delivery",
        "canon.Delivery.entity",
        "self.currency != null",
    );
    let units = closure_units();
    let mut installed = installed_for("erpnext", &units);
    installed.extend(units["erpnext"].iter().cloned());
    let lines = replay(&Scenario::new("indirect", installed, law.clone()));
    let violation = "error|core.laws.preservation_violated|erpnext.three.mapping|violates:canon.Delivery>acme.Delivery.priced";
    assert!(
        lines.iter().any(|line| line == violation),
        "the installed mapping must be re-checked against the new pinned law: {lines:#?}"
    );

    // Without an installed mapping, the same pack admits.
    let mut canon_only = core_base_values();
    canon_only.push(read_json(
        &repo_root().join("registry/privacy/artifacts/privacy.reveal.policy.json"),
    ));
    canon_only.push(supplemental_markings());
    canon_only.extend(units["canon"].iter().cloned());
    let lines = replay(&Scenario::new("indirect/no-writer", canon_only, law));
    assert!(
        lines.iter().all(|line| !line.starts_with("error|")),
        "the law alone breaks nothing: {lines:#?}"
    );
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn an_overlay_on_a_protected_type_fails_closed() {
    let overlay = json!({
        "irVersion": "0.1",
        "artifactId": "acme.delivery.overlay",
        "kind": "customization",
        "namespace": "acme",
        "name": "Delivery overlay",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "customizationVersion": "0.1",
            "customizationId": "acme.delivery.overlay",
            "intent": { "summary": "Relax delivery quantity", "requestedBy": "user" },
            "targetArtifact": { "artifactId": "canon.Delivery.entity", "kind": "entity", "version": "0.1.0" },
            "overlay": {
                "kind": "field",
                "operations": [{ "op": "update_field", "field": "quantity", "definition": {} }]
            },
            "approval": { "required": true },
            "scopeRequired": []
        }
    });
    let units = closure_units();
    let mut installed = installed_for("canon", &units);
    installed.extend(units["canon"].iter().cloned());
    let scenario = Scenario::new("overlay", installed, vec![overlay]);
    let inventory = inventory_of(&scenario);
    assert!(
        inventory
            .iter()
            .any(|coverage| coverage.artifact_id == "acme.delivery.overlay"
                && coverage.analyzer == norn_checker::core_preservation::Analyzer::None),
        "the overlay is a protected writer with no analyzer: {inventory:#?}"
    );
    let lines = replay(&scenario);
    assert!(
        lines
            .iter()
            .any(|line| line
                .starts_with("error|core.laws.preservation_unknown|acme.delivery.overlay|")),
        "a writer with no analyzer must fail closed: {lines:#?}"
    );
}

/// The REA concepts the REA profile migration (#1237) moves from `core.*` to
/// `rea.*`.
const REA_CONCEPTS: &[&str] = &[
    "Agent",
    "AgentRole",
    "Claim",
    "Commitment",
    "Conversion",
    "EconomicEvent",
    "Exchange",
    "Hold",
    "HoldableResource",
    "LedgerEffect",
    "Process",
    "Resource",
    "ReversibleEvent",
    "ValuedEvent",
    "ValuedLedgerEffect",
];

fn rea_rename_token(token: &str) -> String {
    for concept in REA_CONCEPTS {
        let old = format!("core.{concept}");
        if token == old {
            return format!("rea.{concept}");
        }
        if let Some(rest) = token.strip_prefix(&old)
            && rest.starts_with('.')
        {
            return format!("rea.{concept}{rest}");
        }
    }
    token.to_owned()
}

fn rea_rename_text(text: &str) -> String {
    let is_name_char = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    for c in text.chars() {
        if is_name_char(c) {
            token.push(c);
        } else {
            out.push_str(&rea_rename_token(&token));
            token.clear();
            out.push(c);
        }
    }
    out.push_str(&rea_rename_token(&token));
    out
}

fn rea_rename_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(rea_rename_text(text)),
        Value::Array(items) => Value::Array(items.iter().map(rea_rename_value).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| (rea_rename_text(key), rea_rename_value(item)))
                .collect(),
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

/// Re-pin every profile pin of `values` over the renamed members it names.
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
fn repin(values: &mut [Value]) {
    use norn_checker::core_preservation::profile::{
        PROFILE_SLOT, PinnedMember, member_digest, profile_digest,
    };
    let envelopes = decode_envelopes(values.to_vec());
    let digests: BTreeMap<String, String> = envelopes
        .iter()
        .filter_map(|artifact| {
            member_digest(artifact).map(|digest| (artifact.artifact_id.clone(), digest))
        })
        .collect();
    for value in values.iter_mut() {
        let id = value["payload"]["packId"].as_str().map(str::to_owned);
        let version = value["payload"]["packVersion"].as_str().map(str::to_owned);
        let Some(slot) = value["payload"]
            .get_mut("extensions")
            .and_then(|extensions| extensions.get_mut(PROFILE_SLOT))
        else {
            continue;
        };
        let mut members = Vec::new();
        for member in slot["members"].as_array_mut().expect("pin members") {
            let artifact_id = member["artifactId"].as_str().expect("member id").to_owned();
            if let Some(digest) = digests.get(&artifact_id) {
                member["digest"] = json!(digest);
            }
            members.push(PinnedMember {
                artifact_id,
                version: member["version"]
                    .as_str()
                    .expect("member version")
                    .to_owned(),
                digest: member["digest"].as_str().expect("member digest").to_owned(),
            });
        }
        let laws: Vec<String> = slot["laws"]
            .as_array()
            .expect("pin laws")
            .iter()
            .map(|law| law.as_str().expect("law id").to_owned())
            .collect();
        slot["digest"] = json!(
            profile_digest(
                id.as_deref().expect("pack id"),
                version.as_deref().expect("pack version"),
                &members,
                &laws
            )
            .expect("pin digest")
        );
    }
}

#[allow(
    clippy::indexing_slicing,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn refuse_rows_still_refuse_after_the_rea_rename() {
    let (_, frozen) = frozen();
    let mut checked = 0usize;
    for scenario in scenarios() {
        if !scenario.id.starts_with("refuse/") {
            continue;
        }
        let mut base: Vec<Value> = scenario.base.iter().map(rea_rename_value).collect();
        let mut candidates: Vec<Value> = scenario.candidates.iter().map(rea_rename_value).collect();
        let mut all: Vec<Value> = base.iter().chain(&candidates).cloned().collect();
        repin(&mut all);
        let (repinned_base, repinned_candidates) = all.split_at(base.len());
        base = repinned_base.to_vec();
        candidates = repinned_candidates.to_vec();
        let renamed = Scenario::new(&scenario.id, base, candidates);
        let lines = replay(&renamed);
        let expected: Vec<String> = frozen[&scenario.id]
            .iter()
            .map(|line| rea_rename_text(line))
            .collect();
        assert_eq!(
            lines, expected,
            "{}: protection follows the pin, so the renamed row keeps its verdict",
            scenario.id
        );
        checked = checked.saturating_add(1);
    }
    assert!(
        checked > 10,
        "the rename test replays the refuse rows ({checked})"
    );
}

/// The REA artifacts as `registry/core` shipped them before they moved to the
/// L2 profile: file and SHA-256 of the exact bytes.
const SHIPPED_REA: [(&str, &str); 22] = [
    (
        "core.Agent.interface.json",
        "cd623421a249741ba753c18c10d83f9df5b9bcd1b82d6005d110188b7b700106",
    ),
    (
        "core.AgentRole.interface.json",
        "ab56757a6e1cee749abc6f9a35a9cd44767dfffb27af853a6162cffce323f3b2",
    ),
    (
        "core.Claim.interface.json",
        "6a8a6a1e984b4e2e16f76942ae33583610b8ad8534e62fa79c00817b27b24e49",
    ),
    (
        "core.Commitment.interface.json",
        "2bb50c4a9d465d77f6d296e8566570f6ddc50edac419b8b2d8b662ab2793b962",
    ),
    (
        "core.Conversion.interface.json",
        "e5c6c5584112e48f13a79201dfcd5c25c165ccf2f424b8d3faea75fb7e8a07ce",
    ),
    (
        "core.EconomicEvent.interface.json",
        "6ffaf6db86c51931c1f6923f4326b6b4f022058e53985740a5c3c889d107a778",
    ),
    (
        "core.EconomicEvent.reversal_matches_original.law.json",
        "206417ec2e0ab1e0a1ef8b9b353ccbda287fb7684d410b6b125ca06552156f1a",
    ),
    (
        "core.Exchange.interface.json",
        "bdd82194d06499245bb76e82555a0b45ecb8ec0178d877c14a0dafe94bf48b0f",
    ),
    (
        "core.Hold.interface.json",
        "3638839ec39442048ae58008cd61ea47263b2b5ae5a8f6d27552f378727f9616",
    ),
    (
        "core.Hold.measure_matches_resource.law.json",
        "5c4b7fd4c497b28ad3511530f6d0a6ee7d477b579cdf6c94a1c9c593d563f448",
    ),
    (
        "core.HoldableResource.interface.json",
        "fbbaa28e90734caff3fa4b54051749d09773b28cfe9e200aff257f35fd77edd3",
    ),
    (
        "core.HoldableResource.open_holds_within_quantity.law.json",
        "d45386688930af24687bc0b0c7ce26f91ae9b874b7c28504c5958d0a5713c71f",
    ),
    (
        "core.LedgerEffect.interface.json",
        "bf51dc6c741ba61d3d45a1bf3bf028e0e3abee921961182158392606fff05ba5",
    ),
    (
        "core.Process.interface.json",
        "303e4bb0a7480fdc4e509759da83ecda5b380e20ca511458c6a36f0fea3448e4",
    ),
    (
        "core.Resource.interface.json",
        "7bd552af39833574a4addae40598d3ea92cbfb383f892e8c527dee7a668a0480",
    ),
    (
        "core.ReversibleEvent.interface.json",
        "400097bb3412b4ad2fea1eae06c602a0dc5c4a43398b7f947c62cb9f24ece1ea",
    ),
    (
        "core.ReversibleEvent.no_reversal_of_reversal.law.json",
        "5ad312d159eaeb79c5d549281a9cae711204391bff218409eb57163e3554e4f1",
    ),
    (
        "core.ReversibleEvent.reversal_flag_requires_link.law.json",
        "7a494bbf195cb2813bf9403ce766dfeeffbaee088a64592bd67485a84443170c",
    ),
    (
        "core.ValuedEvent.effects_balance.law.json",
        "469009913e59648e1c9457f6e6f7caa841b82af05f74526d9dfeee382067da73",
    ),
    (
        "core.ValuedEvent.interface.json",
        "69a237b36acc497cd0a560fde94db1e3a7be09857db7af64459fb5de5b0347b6",
    ),
    (
        "core.ValuedLedgerEffect.currency_matches_event.law.json",
        "1ff4cc1d27d8069132b46340038d1cd165d4378e816dc6f261895271ca0af6f1",
    ),
    (
        "core.ValuedLedgerEffect.interface.json",
        "77fefd81f49c9667b52fadd6e5f3032df203271cbc40bc97b49fe877ec0692b7",
    ),
];

#[allow(
    clippy::expect_used,
    reason = "frozen corpus fixtures panic with full context"
)]
fn rea_envelope(file: &str) -> (Vec<u8>, norn_ir::ArtifactEnvelope) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../registry/packs/rea/artifacts")
        .join(file);
    let bytes = std::fs::read(&path).expect("shipped REA artifact");
    let envelope = serde_json::from_slice(&bytes).expect("REA envelope");
    (bytes, envelope)
}

/// Moving REA out of `registry/core` changes no artifact identity: every
/// moved file keeps its shipped bytes, and the definitions a cell stored
/// before the move (`mapping-bundle-main-definitions.json`) still match the
/// shipped envelopes by receipt reference and by the exact digest proof
/// approvals commit to.
#[allow(
    clippy::expect_used,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn moved_rea_artifacts_keep_receipt_and_proof_identity() {
    for (file, sha256) in SHIPPED_REA {
        let (bytes, _) = rea_envelope(file);
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            sha256,
            "{file} must keep the bytes registry/core shipped"
        );
    }
    let stored: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../norn-cell/tests/fixtures/mapping-bundle-main-definitions.json"),
        )
        .expect("stored definitions"),
    )
    .expect("stored envelopes");
    let mut matched = 0_usize;
    for artifact in &stored {
        let file = format!("{}.json", artifact.artifact_id);
        if !SHIPPED_REA.iter().any(|(shipped, _)| *shipped == file) {
            continue;
        }
        let (_, shipped) = rea_envelope(&file);
        assert_eq!(
            norn_checker::receipt::ArtifactRef::of(artifact).expect("stored ref"),
            norn_checker::receipt::ArtifactRef::of(&shipped).expect("shipped ref"),
            "{file}: receipt reference"
        );
        assert_eq!(
            norn_checker::core_preservation::profile::member_digest(artifact),
            norn_checker::core_preservation::profile::member_digest(&shipped),
            "{file}: exact digest"
        );
        matched = matched.saturating_add(1);
    }
    assert!(
        matched >= 11,
        "the stored set holds the moved REA interfaces: {matched}"
    );
}

/// Place changed `location.Region` and `location.Space` when they left
/// `registry/core`, so the profile ships them as new versions; the versions
/// registry/core shipped stay available, byte for byte, for consumers that
/// retained them (`fixtures/ir/legacy-core`).
#[allow(
    clippy::expect_used,
    reason = "frozen corpus fixtures panic with full context"
)]
#[test]
fn place_ships_new_versions_and_keeps_the_retained_ones() {
    for (file, retained_version, retained_sha256, shipped_version) in [
        (
            "location.Region.entity.json",
            "0.1.0",
            "1c1f263c11a2e31410f3407762a928fed1ce9d044f01744090b1b6048ab283c8",
            "0.2.0",
        ),
        (
            "location.Space.entity.json",
            "0.3.0",
            "23bb3792e99a7a29c6eb80985d9b122f69fda8074de2cacccaedf9cb83befa13",
            "0.4.0",
        ),
    ] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let retained =
            fs::read(root.join("fixtures/ir/legacy-core").join(file)).expect("retained definition");
        assert_eq!(
            format!("{:x}", Sha256::digest(&retained)),
            retained_sha256,
            "{file}"
        );
        let retained: Value = serde_json::from_slice(&retained).expect("retained JSON");
        assert_eq!(retained["version"], retained_version, "{file}");
        let shipped: Value = serde_json::from_slice(
            &fs::read(root.join("registry/packs/place/artifacts").join(file))
                .expect("shipped definition"),
        )
        .expect("shipped JSON");
        assert_eq!(shipped["version"], shipped_version, "{file}");
        assert_eq!(shipped["artifactId"], retained["artifactId"], "{file}");
    }
}
