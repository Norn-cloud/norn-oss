//! Frozen ontology admission verdicts and protected-writer coverage.
//!
//! Set `NORN_ONTOLOGY_CORPUS_OUT` to print the replayed verdicts to a file.

use crate::core_preservation_fixtures::{
    boolean_entity_envelope, core_base_values, core_predicate_law, custom_widened_hold_interface,
    decode_envelopes, deontic_rule_json, find_mut, load_pack_values, pack_with_place_sync_rule,
    profile_pin, read_json, repo_root, zero_hold_literal_rule,
};
use crate::{checker_fixture::check_set, ir_fixture as ir};
use norn_checker::core_preservation::{Analyzer, CommitCheck, Grade, WriterCoverage};
use norn_checker::{
    CounterexampleWitness, Diagnostic, DiagnosticSeverity, EntityArtifactSetContext,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const FROZEN: &str = include_str!("corpus/ontology-v2.json");
const FROZEN_SHA256: &str = "dcfffd691bd05eaa1c9bbed281a208932eef5ae74cfbd496e6b11a0f77549132";
const RENAMES: &[(&str, &str)] = &[];

struct Scenario {
    id: String,
    base: Vec<Value>,
    candidates: Vec<Value>,
}

impl Scenario {
    fn new(id: impl Into<String>, base: Vec<Value>, candidates: Vec<Value>) -> Self {
        Self {
            id: id.into(),
            base,
            candidates,
        }
    }

    #[allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "invalid or absent corpus fixtures should fail loudly"
    )]
    fn replay(&self) -> Vec<String> {
        let mut ids = BTreeSet::new();
        for value in self.base.iter().chain(&self.candidates) {
            let id = value["artifactId"].as_str().expect("artifact id");
            assert!(ids.insert(id), "{}: {id} is installed twice", self.id);
        }
        let mut lines: Vec<_> = check_set(
            &decode_envelopes(self.candidates.clone()),
            &decode_envelopes(self.base.clone()),
        )
        .iter()
        .filter_map(verdict_line)
        .collect();
        lines.sort();
        lines
    }

    fn inventory(&self) -> Vec<WriterCoverage> {
        norn_checker::core_preservation::protected_writer_inventory(
            &decode_envelopes(self.candidates.clone()),
            &EntityArtifactSetContext {
                base: &decode_envelopes(self.base.clone()),
                registry: &BTreeSet::new(),
                tenant: None,
            },
        )
    }

    fn installed(mut self) -> Vec<Value> {
        self.base.extend(self.candidates);
        self.base
    }
}

#[allow(
    clippy::expect_used,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn artifact_values(directory: &str) -> Vec<Value> {
    let mut paths: Vec<_> = fs::read_dir(repo_root().join(directory))
        .expect("artifact directory")
        .map(|entry| entry.expect("artifact entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths.iter().map(|path| read_json(path)).collect()
}

#[allow(
    clippy::expect_used,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn pack_names() -> Vec<String> {
    let mut packs: Vec<_> = fs::read_dir(repo_root().join("registry/packs"))
        .expect("pack directory")
        .map(|entry| entry.expect("pack entry").path())
        .filter(|path| path.join("artifacts").is_dir())
        .map(|path| {
            path.file_name()
                .expect("pack name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    packs.sort();
    packs
}

fn privacy_values(supplemental: bool) -> Vec<Value> {
    let mut markings = vec![
        ("pii.health", "Health PII"),
        ("confidential.finance", "Confidential finance"),
    ];
    if !supplemental {
        markings.splice(
            ..0,
            [
                ("pii.financial", "Financial PII"),
                ("pii.personal", "Personal PII"),
            ],
        );
    }
    let entity = ir::Envelope::draft(
        "corpus.markings.entity",
        "entity",
        "corpus",
        "Corpus markings",
        "0.1.0",
    )
    .active()
    .payload(
        json!({"entityVersion":"2.0", "markings": markings.into_iter().map(|(id,label)| json!({
            "id":id, "label":label, "severity":"high", "category":id, "mask":{"kind":"redacted"}
        })).collect::<Vec<_>>()}),
    );
    let mut privacy = if supplemental {
        vec![read_json(&repo_root().join(
            "registry/privacy/artifacts/privacy.reveal.policy.json",
        ))]
    } else {
        artifact_values("registry/privacy/artifacts")
    };
    privacy.push(entity);
    privacy
}

fn core_values() -> Vec<Value> {
    artifact_values("registry/core/artifacts")
}

fn core_file(name: &str) -> Value {
    let root = repo_root();
    let path = root.join("registry/core/artifacts").join(name);
    read_json(&if path.exists() {
        path
    } else {
        root.join("registry/packs/rea/artifacts").join(name)
    })
}

fn namespace(name: &str) -> Option<&str> {
    name.split_once('.').map(|(namespace, _)| namespace)
}

fn namespaces<'a>(value: &'a Value, out: &mut BTreeSet<&'a str>) {
    match value {
        Value::String(text) => out.extend(namespace(text)),
        Value::Array(items) => items.iter().for_each(|item| namespaces(item, out)),
        Value::Object(object) => object.values().for_each(|item| namespaces(item, out)),
        _ => {}
    }
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn pack_rows() -> Vec<Scenario> {
    let packs = pack_names();
    let mut units: BTreeMap<_, _> = packs
        .iter()
        .map(|name| (name.clone(), load_pack_values(name)))
        .collect();
    let core = core_values();
    for value in &core {
        let name = value["artifactId"]
            .as_str()
            .and_then(namespace)
            .expect("dotted id");
        if !matches!(name, "core" | "std") {
            units
                .entry(format!("core:{name}"))
                .or_default()
                .push(value.clone());
        }
    }
    let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (pack, values) in &units {
        for name in values
            .iter()
            .filter_map(|value| value["artifactId"].as_str().and_then(namespace))
        {
            owners.entry(name).or_default().insert(pack);
        }
    }
    let base = [privacy_values(false), core].concat();
    packs
        .iter()
        .map(|pack| {
            let mut pending = vec![pack.as_str()];
            let mut seen = BTreeSet::new();
            while let Some(current) = pending.pop() {
                let mut names = BTreeSet::new();
                for value in &units[current] {
                    namespaces(value, &mut names);
                }
                for dependency in names
                    .into_iter()
                    .filter_map(|name| owners.get(name))
                    .flatten()
                    .copied()
                {
                    if dependency != pack && seen.insert(dependency) {
                        pending.push(dependency);
                    }
                }
            }
            let mut installed = base.clone();
            for dependency in seen.into_iter().filter(|name| !name.starts_with("core:")) {
                installed.extend(units[dependency].iter().cloned());
            }
            Scenario::new(format!("pass/pack/{pack}"), installed, units[pack].clone())
        })
        .collect()
}

#[allow(
    clippy::expect_used,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn pack_row(name: &str) -> Scenario {
    let id = format!("pass/pack/{name}");
    pack_rows()
        .into_iter()
        .find(|row| row.id == id)
        .expect("registry pack")
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn patch(value: &mut Value, pointer: &str, replacement: Value) {
    let (parent, field) = pointer.rsplit_once('/').expect("field pointer");
    value.pointer_mut(parent).expect("parent object")[field] = replacement;
}

fn edited_pack(pack: &str, artifact: &str, changes: &[(&str, Value)]) -> Vec<Value> {
    let mut pack = load_pack_values(pack);
    let value = find_mut(&mut pack, artifact);
    for (pointer, replacement) in changes {
        patch(value, pointer, replacement.clone());
    }
    pack
}

#[allow(
    clippy::expect_used,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn members<'a>(value: &'a mut Value, path: &str) -> &'a mut Vec<Value> {
    value
        .pointer_mut(path)
        .and_then(Value::as_array_mut)
        .expect("member array")
}

macro_rules! scenario_rows {
    ($row:expr; $($id:literal => $candidates:expr;)*) => {
        vec![$($row($id, $candidates)),*]
    };
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn compute_rows() -> Vec<Scenario> {
    const PACK: &str = "compute-units";
    const HOLD: &str = "compute.QuotaHold.entity";
    const PLACE: &str = "compute.quota_hold.place.action";
    const CREATE: &str = "compute.capacity_commitment.create.action";
    const LINKS: &str = "/payload/objectType/links";
    let row = |id, candidates| Scenario::new(id, core_base_values(), candidates);
    let hold_links = |edit: fn(&mut Vec<Value>)| {
        let mut pack = load_pack_values(PACK);
        edit(members(find_mut(&mut pack, HOLD), LINKS));
        pack
    };
    let mut missing = load_pack_values(PACK);
    members(find_mut(&mut missing, PLACE), "/payload/createLinks")
        .retain(|binding| binding["link"] != "resource");
    let mut wrong = edited_pack(
        PACK,
        PLACE,
        &[(
            "/payload/inputSchema/properties/other_hold_id",
            json!({"type":"string"}),
        )],
    );
    for binding in members(find_mut(&mut wrong, PLACE), "/payload/createLinks") {
        if binding["link"] == "resource" {
            binding["source"] = json!({"objectType":"compute.QuotaHold","idField":"other_hold_id"});
        }
    }
    let derive = |field| json!([{"field":field,"expression":"0","inputRequired":false}]);
    let create = |changes: &[(&str, Value)]| edited_pack(PACK, CREATE, changes);
    let mut literal = load_pack_values(PACK);
    literal.push(zero_hold_literal_rule());
    let mut unknown = create(&[(
        "/payload/derive",
        json!([{"field":"unit","expression":"'not-a-timestamp'","inputRequired":false}]),
    )]);
    unknown.push(core_predicate_law(
        "core.Commitment.eval_unknown.law",
        "core.Commitment.eval_unknown",
        "core.Commitment",
        "core.Commitment.interface",
        "timestamp(self.unit ?? 'not-a-timestamp') > timestamp('2026-01-01T00:00:00Z')",
    ));
    let lifecycle = |suffix: &str, expression| {
        let id = format!("core.Hold.{suffix}");
        let mut pack = load_pack_values(PACK);
        pack.push(core_predicate_law(
            &format!("{id}.law"),
            &id,
            "core.Hold",
            "core.Hold.interface",
            expression,
        ));
        pack
    };
    let mut rows = scenario_rows!(row;
        "refuse/link/missing_required" => hold_links(|links| links.retain(|link| link["id"] != "resource"));
        "refuse/link/dangling_core_target" => hold_links(|links| links.push(json!({"id":"phantom_core_ref","target":"core.NonExistentConcept","cardinality":{"to":"one","from":"many","required":false}})));
        "refuse/link/transitive_interface_widening" => vec![custom_widened_hold_interface()];
        "refuse/binding/create_links_omit_required" => missing;
        "refuse/binding/create_links_wrong_source_field" => wrong;
        "pass/binding/compute_units_over_core" => load_pack_values(PACK);
        "refuse/binding/generic_sync_rule" => pack_with_place_sync_rule("compute.generic_links.rule", "compute.rule.generic_links", "[]", false);
        "scoped/binding/guaranteed_sync_rule_binds_resource" => pack_with_place_sync_rule("compute.bind_resource.rule", "compute.rule.bind_resource",
            "[{ op: 'add', sourceType: 'compute.QuotaHold', sourceKey: event.input.id, link: 'resource', targetType: 'compute.TokenPool', targetKey: event.input.resource_id }]", true);
        "refuse/writer/derive_zero_quantity" => create(&[("/payload/derive", derive("quantity"))]);
        "refuse/writer/set_fields_zero_quantity" => edited_pack(PACK, "compute.quota_hold.release.action", &[
            ("/payload/inputSchema/properties/bad_quantity", json!({"type":"number"})),
            ("/payload/derive", derive("bad_quantity")),
            ("/payload/effectProgram/setFields", json!({"quantity":"bad_quantity"}))
        ]);
        "refuse/writer/sync_rule_zero_literal" => literal;
        "unknown/writer/unevaluated_core_law" => unknown;
        "refuse/lifecycle/blocked_exit" => lifecycle("stay_open", "self.status == 'open'");
        "unknown/lifecycle/unevaluated_exit" => lifecycle("unevaluated_exit",
            "self.status == 'open' ? true : (timestamp(self.status) > timestamp('2026-01-01T00:00:00Z'))");
    );
    for (id, field, value) in [
        (
            "refuse/link/widened_cardinality",
            "cardinality",
            json!({"to":"many","from":"many","required":false}),
        ),
        (
            "refuse/link/incompatible_target",
            "target",
            json!("compute.Agent"),
        ),
    ] {
        let mut pack = load_pack_values(PACK);
        let links = members(find_mut(&mut pack, HOLD), LINKS);
        links
            .iter_mut()
            .find(|link| link["id"] == "resource")
            .expect("resource link")[field] = value;
        rows.push(row(id, pack));
    }
    for (id, precondition) in [
        (
            "unknown/writer/unchecked_external_precondition",
            "slice.provider.id != ''",
        ),
        (
            "pass/writer/refusing_input_precondition",
            "input.quantity > 0",
        ),
    ] {
        rows.push(row(
            id,
            create(&[
                ("/payload/derive", derive("quantity")),
                ("/payload/preconditions", json!([precondition])),
            ]),
        ));
    }
    rows
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn defeat_rows() -> Vec<Scenario> {
    let hold = "core.Hold.measure_matches_resource.law.json";
    let mut rows = Vec::new();
    for (id, file, law, payload) in [
        (
            "shadow_core_law_id",
            hold,
            "shadow_hold",
            json!({"response":{"kind":"predicate","expression":"true"}}),
        ),
        (
            "exception_overrides_core_law",
            hold,
            "relax_hold",
            json!({"id":"acme.relax_hold","exceptions":[{
                "id":"acme.allow_mismatch","overrides":"core.Hold.measure_matches_resource","condition":"true",
                "rationale":"attempt to bypass core measure law","source":{"artifactId":"acme.relax_hold.law","pointer":"/payload/exceptions/0"}
            }]}),
        ),
        (
            "contradicts_core_modality",
            "core.ReversibleEvent.reversal_flag_requires_link.law.json",
            "contradict_reversal",
            json!({"id":"acme.contradict_reversal","modality":{"kind":"never"}}),
        ),
    ] {
        let mut value = core_file(file);
        value["artifactId"] = json!(format!("acme.{law}.law"));
        value["namespace"] = json!("acme");
        value["payload"]["owner"] = json!("acme");
        value["payload"]
            .as_object_mut()
            .expect("law payload")
            .extend(payload.as_object().expect("payload edits").clone());
        rows.push(Scenario::new(
            format!("refuse/defeat/{id}"),
            core_base_values(),
            vec![value],
        ));
    }
    for (id, custom, yields, defeats) in [
        (
            "pass/normative/downstream_yields_to_core",
            "acme.sales_custom",
            &["core.sales_guard"][..],
            &[][..],
        ),
        (
            "refuse/normative/core_defeated_by_downstream",
            "acme.sales_override",
            &[][..],
            &["acme.sales_override"][..],
        ),
    ] {
        let (subject, entity) = ("core.SalesOrder", "core.SalesOrder.entity");
        let rules = json!([
            deontic_rule_json(custom, subject, entity, 0, "obligation", "always", yields),
            deontic_rule_json(
                "core.sales_guard",
                subject,
                entity,
                1,
                "prohibition",
                "never",
                defeats
            )
        ]);
        let entity = boolean_entity_envelope(entity, subject, &rules);
        let pin = profile_pin(
            "acme.core",
            std::slice::from_ref(&entity),
            &["core.sales_guard"],
        );
        rows.push(Scenario::new(id, vec![], vec![entity, pin]));
    }
    rows
}

#[allow(
    clippy::expect_used,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn interface_entity(name: &str, extends: &[&str]) -> Value {
    let short = name.rsplit('.').next().expect("short name");
    ir::Envelope::draft(
        &format!("{name}.interface"),
        "entity",
        "test",
        short,
        "0.1.0",
    )
    .active()
    .provenance(json!({ "source": "system", "sourcePath": "tests/ontology_corpus" }))
    .payload(ir::interface(json!({ "name": name, "extends": extends })))
}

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
    vec![Scenario::new(
        "refuse/disjoint/commitment_and_claim",
        rea_base,
        vec![
            interface_entity("test.Promise", &["core.Commitment"]),
            interface_entity("test.PromiseAndClaim", &["test.Promise", "core.Claim"]),
        ],
    )]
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
    base.extend(privacy_values(false));
    base
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn data_rows() -> Vec<Scenario> {
    let mut trapped = load_pack_values("data");
    find_mut(&mut trapped, "data.QualityCase.entity")["payload"]["objectType"]["lifecycles"][0]["transitions"] =
        json!([
            ir::transition("acknowledge", &["open", "quarantined"], "acknowledged"),
            ir::transition("quarantine", &["open", "acknowledged"], "quarantined"),
            ir::transition("resolve", &["open"], "resolved")
        ]);

    let mut weaker = load_pack_values("data");
    weaker.push(ir::Envelope::draft("data.CyclicSnapshotRecord.entity", "entity", "data", "Cyclic snapshot record", "0.1.0").active().authored(Some("tests/ontology_corpus.rs")).depending_on(json!([ ir::dependency("data.SnapshotRecord.entity", "entity", "0.1.0") ])).payload(ir::entity(json!({ "name": "data.CyclicSnapshotRecord", "extends": "data.SnapshotRecord", "role": "thing", "properties": [], "links": [{ "id": "supersedes", "target": "data.SnapshotRecord", "cardinality": { "to": "one", "from": "many" }, "acyclic": false }] }))));

    let mut second_hop = load_pack_values("data");
    find_mut(&mut second_hop, "data.Derivation.distinct_snapshots.law")["payload"]["response"]["expression"] =
        json!("self.input_snapshot.dataset.schema_uri != ''");

    let mut replacement = find_mut(
        &mut load_pack_values("data"),
        "data.Derivation.input_known_before_activity_end.law",
    )
    .clone();
    replacement["artifactId"] = json!("data.DerivationLink.input_known_before_activity_end.law");
    replacement["dependencies"] = json!([ir::dependency(
        "data.DerivationLink.entity",
        "entity",
        "0.1.0"
    )]);
    replacement["payload"]["subject"] = json!("data.DerivationLink");
    replacement["payload"]["scope"] = json!({ "root": { "kind": "entity", "id": "data.DerivationLink" }, "objectTypes": ["data.DerivationLink"] });
    replacement["payload"]["condition"] = json!("self.derivation_id != 'exempt'");
    let mut installed = data_base();
    installed.extend(load_pack_values("data"));

    let row = |id, candidates| Scenario::new(id, data_base(), candidates);
    vec![
        row("pass/data/over_core", load_pack_values("data")),
        row("refuse/data/quality_case_trap", trapped),
        row("refuse/data/supersedes_acyclic_weakened", weaker),
        row("refuse/data/second_hop_law_read", second_hop),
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
    base.extend(privacy_values(false));
    base
}

fn analytics_rows() -> Vec<Scenario> {
    let row = |id, candidates| Scenario::new(id, analytics_base(), candidates);
    let price = |path, value| {
        edited_pack(
            "compute-units",
            "compute.usage.price.action",
            &[(path, value)],
        )
    };
    let unit = "/payload/inputSchema/properties/token_quantity/nornType/unit/code";
    vec![
        row(
            "pass/analytics/compute_and_analytics",
            [
                load_pack_values("compute-units"),
                load_pack_values("analytics"),
            ]
            .concat(),
        ),
        row(
            "refuse/units/rate_dimension_mismatch",
            price(unit, json!("{GPU}.s")),
        ),
        row(
            "refuse/units/unpinned_catalog",
            price("/dependencies", json!([])),
        ),
        row(
            "refuse/units/unknown_unit_code",
            price(unit, json!("{bogus}")),
        ),
    ]
}

fn scenarios() -> Vec<Scenario> {
    [
        vec![Scenario::new(
            "registry/core",
            privacy_values(false),
            core_values(),
        )],
        pack_rows(),
        compute_rows(),
        defeat_rows(),
        disjointness_rows(),
        data_rows(),
        analytics_rows(),
    ]
    .into_iter()
    .flatten()
    .collect()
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

fn verdict_line(d: &Diagnostic) -> Option<String> {
    let severity = match d.severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => return None,
    };
    Some(format!(
        "{severity}|{}|{}|{}",
        d.code,
        d.artifact_id.as_deref().unwrap_or(""),
        witness_label(d)
    ))
}

fn rename(text: &str, prefix: impl Fn(&str) -> Option<String>) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(|c| !word(c)).unwrap_or(rest.len());
        let (token, tail) = rest.split_at(end);
        out.push_str(prefix(token).as_deref().unwrap_or(token));
        let next = tail.find(word).unwrap_or(tail.len());
        let (separator, tail) = tail.split_at(next);
        out.push_str(separator);
        rest = tail;
    }
    out
}

fn rename_prefix(token: &str, old: &str, new: &str) -> Option<String> {
    let suffix = token.strip_prefix(old)?;
    (suffix.is_empty() || suffix.starts_with('.')).then(|| format!("{new}{suffix}"))
}

#[allow(
    clippy::expect_used,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn frozen() -> BTreeMap<String, Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Corpus {
        verdicts: BTreeMap<String, Vec<String>>,
    }
    let mut corpus: Corpus = serde_json::from_str(FROZEN).expect("frozen ontology corpus");
    for line in corpus.verdicts.values_mut().flatten() {
        *line = rename(line, |token| {
            RENAMES
                .iter()
                .find_map(|(old, new)| rename_prefix(token, old, new))
        });
    }
    corpus.verdicts
}

#[test]
fn frozen_corpus_bytes_are_pinned() {
    assert_eq!(
        format!("{:x}", Sha256::digest(FROZEN.as_bytes())),
        FROZEN_SHA256
    );
}

#[test]
fn every_frozen_scenario_replays_to_its_verdict() {
    let mut actual: BTreeMap<_, _> = scenarios()
        .iter()
        .map(|row| (row.id.clone(), row.replay()))
        .collect();
    let expected = frozen();
    if let Some(out) = std::env::var_os("NORN_ONTOLOGY_CORPUS_OUT") {
        let document = json!({"corpus":"ontology-v2", "verdicts":actual});
        fs::write(
            out,
            format!(
                "{}\n",
                serde_json::to_string_pretty(&document).expect("verdicts")
            ),
        )
        .expect("write verdicts");
    }
    actual.retain(|id, lines| {
        if expected.contains_key(id) {
            return true;
        }
        assert!(id.starts_with("pass/pack/"), "unfrozen row {id}");
        assert!(!has_error(lines), "{id}: {lines:#?}");
        false
    });
    assert_eq!(actual, expected);
}

fn has_error(lines: &[String]) -> bool {
    lines.iter().any(|line| line.starts_with("error|"))
}

#[test]
fn row_prefixes_match_their_verdicts() {
    for (id, lines) in frozen() {
        match id.split('/').next().expect("row prefix") {
            "refuse" => assert!(has_error(&lines), "{id}: {lines:#?}"),
            "unknown" => assert!(
                lines.iter().any(|line| line.contains("_unknown|")),
                "{id}: {lines:#?}"
            ),
            "pass" => assert!(!has_error(&lines), "{id}: {lines:#?}"),
            _ => {}
        }
    }
}

#[test]
fn every_protected_writer_of_every_pack_closure_has_an_analyzer() {
    let mut mapped = BTreeSet::new();
    for row in pack_rows() {
        for coverage in row.inventory() {
            assert_ne!(
                coverage.analyzer,
                Analyzer::None,
                "{}: {coverage:#?}",
                row.id
            );
            assert!(
                coverage.laws.iter().all(|law| law.grade != Grade::Unknown),
                "{}: {coverage:#?}",
                row.id
            );
            if coverage.analyzer == Analyzer::Mapping {
                mapped.insert((coverage.artifact_id, coverage.target));
            }
        }
    }
    for (mapping, target) in [
        ("erpnext.three.mapping", "canon.Delivery"),
        ("erpnext.three.mapping", "canon.Posting"),
        ("erpnext.three.mapping", "canon.OrderLine"),
        ("shopify.three.mapping", "canon.Delivery"),
        ("odoo.three.mapping", "canon.Holding"),
    ] {
        assert!(
            mapped.contains(&(mapping.to_owned(), target.to_owned())),
            "{mapping} -> {target}: {mapped:#?}"
        );
    }
}

#[test]
fn a_mapped_law_is_commit_checked_until_the_mapping_fixes_its_value() {
    const VIOLATION: &str = "error|core.laws.preservation_violated|erpnext.three.mapping|violates:canon.Delivery>core.EconomicEvent.positive_quantity";
    for (fixed, grade) in [
        (None, Grade::CommitChecked(CommitCheck::Observed)),
        (Some("1"), Grade::Proved),
        (Some("0"), Grade::Refuted),
    ] {
        let mut row = pack_row("erpnext");
        if let Some(value) = fixed {
            let maps = members(
                find_mut(&mut row.candidates, "erpnext.three.mapping"),
                "/payload/maps",
            );
            let delivery = maps
                .iter_mut()
                .find(|map| map["id"] == "delivery")
                .expect("delivery map");
            let rules = members(delivery, "/properties");
            rules
                .iter_mut()
                .find(|rule| rule["property"] == "quantity")
                .expect("quantity rule")["value"] = json!(value);
        }
        let grades: Vec<_> = row
            .inventory()
            .into_iter()
            .filter(|c| c.artifact_id == "erpnext.three.mapping" && c.writer == "map:delivery")
            .flat_map(|c| c.laws)
            .filter(|law| law.law.ends_with("EconomicEvent.positive_quantity"))
            .map(|law| law.grade)
            .collect();
        assert_eq!(grades, [grade], "{fixed:?}");
        let lines = row.replay();
        if fixed == Some("1") {
            assert!(
                lines
                    .iter()
                    .all(|line| !line.starts_with("error|core.laws.")),
                "{lines:#?}"
            );
        }
        if fixed == Some("0") {
            assert!(lines.iter().any(|line| line == VIOLATION), "{lines:#?}");
        }
    }
}

#[test]
fn an_installed_mapping_broken_through_an_indirect_pin_is_refused() {
    let id = "acme.Delivery.priced";
    let mut law = core_predicate_law(
        "acme.Delivery.priced.law",
        id,
        "canon.Delivery",
        "canon.Delivery.entity",
        "self.currency != null",
    );
    law["namespace"] = json!("acme");
    law["dependencies"][0]["version"] = json!("0.1.0");
    law["payload"]["owner"] = json!("acme");
    law["payload"]["scope"]["root"] = json!({"kind":"entity","id":"canon.Delivery"});
    let pin = profile_pin("acme.strict", std::slice::from_ref(&law), &[id]);
    let candidates = vec![law, pin];
    let lines = Scenario::new(
        "indirect",
        pack_row("erpnext").installed(),
        candidates.clone(),
    )
    .replay();
    assert!(lines.iter().any(|line| line == "error|core.laws.preservation_violated|erpnext.three.mapping|violates:canon.Delivery>acme.Delivery.priced"), "{lines:#?}");
    let canon = [
        core_base_values(),
        privacy_values(true),
        load_pack_values("canon"),
    ]
    .concat();
    let lines = Scenario::new("indirect/no-writer", canon, candidates).replay();
    assert!(!has_error(&lines), "{lines:#?}");
}

#[test]
fn an_overlay_on_a_protected_type_fails_closed() {
    let overlay = ir::Envelope::draft("acme.delivery.overlay", "customization", "acme", "Delivery overlay", "0.1.0").active().payload(json!({
        "customizationVersion":"0.1", "customizationId":"acme.delivery.overlay",
        "intent":{"summary":"Relax delivery quantity","requestedBy":"user"},
        "targetArtifact":{"artifactId":"canon.Delivery.entity","kind":"entity","version":"0.1.0"},
        "overlay":{"kind":"field","operations":[{"op":"update_field","field":"quantity","definition":{}}]},
        "approval":{"required":true},"scopeRequired":[]
    }));
    let row = Scenario::new("overlay", pack_row("canon").installed(), vec![overlay]);
    let inventory = row.inventory();
    assert!(
        inventory
            .iter()
            .any(|c| c.artifact_id == "acme.delivery.overlay" && c.analyzer == Analyzer::None),
        "{inventory:#?}"
    );
    let lines = row.replay();
    assert!(
        lines
            .iter()
            .any(|line| line
                .starts_with("error|core.laws.preservation_unknown|acme.delivery.overlay|")),
        "{lines:#?}"
    );
}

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

fn rea_rename_text(text: &str) -> String {
    rename(text, |token| {
        REA_CONCEPTS.iter().find_map(|concept| {
            rename_prefix(token, &format!("core.{concept}"), &format!("rea.{concept}"))
        })
    })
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

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "invalid or absent corpus fixtures should fail loudly"
)]
fn repin(values: &mut [Value]) {
    use norn_checker::core_preservation::profile::{
        PROFILE_SLOT, PinnedMember, member_digest, profile_digest,
    };
    let digests: BTreeMap<_, _> = decode_envelopes(values.to_vec())
        .into_iter()
        .filter_map(|artifact| Some((artifact.artifact_id.clone(), member_digest(&artifact)?)))
        .collect();
    for value in values {
        let id = value["payload"]["packId"].clone();
        let version = value["payload"]["packVersion"].clone();
        let Some(slot) = value["payload"]
            .get_mut("extensions")
            .and_then(|extensions| extensions.get_mut(PROFILE_SLOT))
        else {
            continue;
        };
        let mut pinned = Vec::new();
        for member in members(slot, "/members") {
            let artifact_id = member["artifactId"].as_str().expect("member id").to_owned();
            if let Some(digest) = digests.get(&artifact_id) {
                member["digest"] = json!(digest);
            }
            pinned.push(PinnedMember {
                artifact_id,
                version: member["version"].as_str().expect("member version").into(),
                digest: member["digest"].as_str().expect("member digest").into(),
            });
        }
        let laws: Vec<String> = serde_json::from_value(slot["laws"].clone()).expect("pin laws");
        slot["digest"] = json!(
            profile_digest(
                id.as_str().expect("pack id"),
                version.as_str().expect("pack version"),
                &pinned,
                &laws
            )
            .expect("pin digest")
        );
    }
}

#[test]
fn refuse_rows_still_refuse_after_the_rea_rename() {
    let frozen = frozen();
    let rows: Vec<_> = scenarios()
        .into_iter()
        .filter(|row| row.id.starts_with("refuse/"))
        .collect();
    assert!(rows.len() > 10);
    for row in rows {
        let base_len = row.base.len();
        let id = row.id.clone();
        let mut values: Vec<_> = row.installed().iter().map(rea_rename_value).collect();
        repin(&mut values);
        let candidates = values.split_off(base_len);
        let expected: Vec<_> = frozen[&id]
            .iter()
            .map(|line| rea_rename_text(line))
            .collect();
        assert_eq!(
            Scenario::new(&id, values, candidates).replay(),
            expected,
            "{id}"
        );
    }
}
