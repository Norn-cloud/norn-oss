#[cfg(test)]
mod suite {
    use serde_json::{Value, json};

    use super::super::*;

    #[allow(clippy::expect_used, reason = "test fixture envelope must decode")]
    fn envelope(namespace: &str, name: &str, kind: &str, payload: &Value) -> ArtifactEnvelope {
        let id = if kind == "action" {
            format!("{name}.action")
        } else {
            name.to_owned()
        };
        crate::decode_artifact_json(&json!({
            "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": namespace,
            "name": name, "version": "0.1.0", "lifecycle": "draft",
            "scope": {"orgId": "demo", "environmentId": "dev"}, "dependencies": [],
            "provenance": {"source": "authoring_sdk", "sourcePath": format!("{namespace}.ts")},
            "payload": payload
        }))
        .expect("structural fixture envelope")
    }

    fn entity(id: &str, kind: &str, props: &Value, immutable: bool) -> ArtifactEnvelope {
        let mut def = json!({"name": id, "properties": props});
        if immutable {
            def["immutable"] = json!(true);
        }
        let payload = json!({"entityVersion": "2.0", (kind): def});
        envelope("demo", id, "entity", &payload)
    }

    fn prop(id: &str, kind: &str) -> Value {
        json!({"id": id, "type": {"kind": kind}})
    }

    #[test]
    #[allow(clippy::expect_used, reason = "test asserts expected structural match")]
    fn root_attributes_and_directed_edge_sources_change_advisory_similarity() {
        let artifacts = [
            entity("demo.A", "objectType", &json!([prop("item", "text")]), true),
            entity(
                "demo.B",
                "objectType",
                &json!([prop("item", "text")]),
                false,
            ),
        ];
        let mut index = StructuralIndex::with_entity_shapes(entity::shapes(&artifacts));
        adapters::index_artifacts(
            &artifacts,
            &[],
            &mut index,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let matches = index.near_duplicates(1);
        assert!(matches.first().expect("shared property").similarity_bps < 10_000);
        assert_eq!(index.exact_clusters(), []);

        let mut left = StructuralGraph::default();
        let source = left.add_node("first");
        let other = left.add_node("second");
        let target = left.add_node("target");
        let mut right = left.clone();
        left.add_edge(source, target, "writes");
        right.add_edge(other, target, "writes");
        let mut index = StructuralIndex::new();
        index.insert(IrSurface::Trace, "left", &left);
        index.insert(IrSurface::Trace, "right", &right);
        let matches = index.near_duplicates(1);
        let found = matches.first().expect("shared nodes");
        assert_eq!(found.similarity_bps, 6_000);
        assert_eq!(
            found
                .diff
                .missing_features
                .first()
                .expect("missing edge")
                .feature,
            "first -[writes]-> target"
        );
    }

    #[test]
    #[allow(clippy::expect_used, reason = "test asserts expected exact cluster")]
    fn equal_wl_histograms_require_a_bijection() {
        let graph = |targets: [usize; 6]| {
            let mut graph = StructuralGraph::default();
            for _ in 0..6 {
                graph.add_node("vertex");
            }
            for (from, to) in targets.into_iter().enumerate() {
                graph.add_edge(from, to, "next");
            }
            graph
        };
        let mut index = StructuralIndex::new();
        index.insert(IrSurface::Trace, "cycle", &graph([1, 2, 3, 4, 5, 0]));
        index.insert(IrSurface::Trace, "triangles", &graph([1, 2, 0, 4, 5, 3]));
        index.insert(IrSurface::Trace, "renamed", &graph([2, 0, 4, 1, 5, 3]));
        let exact = index.exact_clusters();
        assert_eq!(
            exact.first().expect("cycle cluster").members,
            ["cycle", "renamed"]
        );
        let near = index.near_duplicates(7_000);
        assert_eq!(near.len(), 2);
        assert!(near.iter().all(|matched| matched.similarity_bps < 10_000));
    }

    #[test]
    #[allow(clippy::expect_used, reason = "test asserts expected base match")]
    fn containment_finds_specializations_and_checks_interface_reuse() {
        let base = entity(
            "demo.Contract",
            "interface",
            &json!([prop("code", "text")]),
            false,
        );
        let candidate = entity(
            "demo.Record",
            "objectType",
            &json!([prop("code", "text"), prop("amount", "integer")]),
            false,
        );
        let report = analyze_structural_with_base(&[candidate], &[base]);
        let matched = report.base_matches.first().expect("contained interface");
        assert_eq!(
            (matched.base_coverage_bps, matched.similarity_bps),
            (10_000, 5_000)
        );
        assert_eq!(matched.diff.missing_features, []);
        assert_eq!(matched.diff.extra_features.len(), 1);
        assert!(
            matched
                .diff
                .extra_features
                .first()
                .expect("extra property")
                .feature
                .contains("amount")
        );
        assert!(matched.suggestion.contains("`implements`"));
        assert_eq!(
            report
                .to_json_value()
                .pointer("/baseMatches/0/baseCoverage"),
            Some(&json!(1.0))
        );
    }

    #[test]
    fn reuse_suggestion_requires_a_compatible_named_contract() {
        let candidate = entity(
            "demo.Record",
            "objectType",
            &json!([prop("one", "text"), prop("two", "integer")]),
            false,
        );
        let incompatible = entity(
            "demo.Contract",
            "interface",
            &json!([
                prop("one", "text"),
                prop("two", "integer"),
                prop("missing", "boolean")
            ]),
            false,
        );
        let parent = entity(
            "demo.Parent",
            "objectType",
            &json!([prop("one", "text")]),
            false,
        );
        let report = analyze_structural_with_base(&[candidate], &[incompatible, parent]);
        assert!(
            report
                .base_matches
                .iter()
                .any(|m| m.base_id == "demo.Parent" && m.suggestion.contains("`extends`"))
        );
        assert!(
            report
                .base_matches
                .iter()
                .any(|m| m.base_id == "demo.Contract"
                    && m.suggestion.starts_with("Structurally overlaps"))
        );
    }

    #[test]
    #[allow(
        clippy::expect_used,
        reason = "test asserts expected near-duplicate match"
    )]
    fn similar_candidate_entities_report_both_sides_of_the_diff() {
        let with_extra = |extra| {
            let mut props: Vec<_> = (0..6)
                .map(|i| prop(&format!("field_{i}"), "integer"))
                .collect();
            props.push(prop("extra", extra));
            json!(props)
        };
        let report = analyze_structural(&[
            entity("demo.Left", "objectType", &with_extra("text"), false),
            entity("demo.Right", "objectType", &with_extra("boolean"), false),
        ]);
        let matched = report.near_duplicates.first().expect("similar entities");
        let weights = |features: &[FeatureCount]| features.iter().map(|f| f.count).sum::<usize>();
        assert_eq!(weights(&matched.diff.shared_features), 13);
        assert_eq!(weights(&matched.diff.extra_features), 2);
        assert_eq!(weights(&matched.diff.missing_features), 2);
        assert!(
            matched
                .diff
                .extra_features
                .iter()
                .all(|f| f.feature.contains("boolean"))
        );
        assert!(
            matched
                .diff
                .missing_features
                .iter()
                .all(|f| f.feature.contains("text"))
        );
    }

    #[test]
    fn posting_and_result_budget_omissions_are_visible() {
        let mut index = StructuralIndex::new();
        for i in 0..128 {
            let mut graph = StructuralGraph::default();
            for _ in 0..8 {
                graph.add_node("shared");
            }
            graph.add_node(format!("unique_{i}"));
            index.insert(IrSurface::Trace, &format!("unit_{i}"), &graph);
        }
        let (near_duplicates, near_duplicate_stats) = matching::peer_matches(&index, &[], 7_000);
        let retained = near_duplicates.len();
        let report = StructuralReport {
            near_duplicates,
            near_duplicate_stats,
            ..StructuralReport::default()
        };
        let value = report.to_json_value();
        let stats = &value["comparisonStats"]["nearDuplicates"];
        assert_eq!(stats["compared"], matching::PAIR_BUDGET);
        assert_eq!(
            stats["omitted"],
            8_128_usize.saturating_sub(matching::PAIR_BUDGET)
        );
        assert_eq!(
            stats["truncated"],
            matching::PAIR_BUDGET.saturating_sub(retained)
        );
        assert_eq!(stats["budgetExhausted"], true);
    }

    #[test]
    #[allow(
        clippy::expect_used,
        reason = "test asserts near-identical entities are scored and matched"
    )]
    fn near_identical_entities_with_header_link_and_lifecycle_differences_are_not_pruned() {
        let make = |name: &str, immutable: bool, mid: &str, inv_role: &str, extra: bool| {
            let mut props = vec![
                prop("id", "text"),
                prop("account_code", "text"),
                prop("run_date", "date"),
                prop("currency", "text"),
                json!({"id": "total_amount", "type": {"kind": "decimal", "scale": 2}}),
                json!({"id": "status", "type": {"kind": "enum", "values": [{"value": "draft"}, {"value": mid}, {"value": "completed"}]}}),
            ];
            if extra {
                props.push(prop("source_run_id", "text"));
            }
            let def = json!({
                "name": name, "immutable": immutable, "properties": props,
                "identity": [{"name": "primary", "properties": ["id"]}],
                "links": [{"id": "account", "target": "cash.Account",
                    "cardinality": {"to": "one", "from": "many"}, "inverse": inv_role}],
                "invariants": [{"id": "non_neg", "expression": "self.total_amount >= 0", "message": "non-negative"}],
                "lifecycles": [{
                    "property": "status", "initial": ["draft"], "terminal": ["completed"],
                    "endings": [{"state": "completed", "outcome": "completed"}],
                    "transitions": [
                        {"id": "start", "from": ["draft"], "to": mid},
                        {"id": "finish", "from": [mid], "to": "completed"}
                    ]
                }]
            });
            let payload = json!({"entityVersion": "2.0", "objectType": def});
            envelope("cash", name, "entity", &payload)
        };
        let run = make("cash.CashRun", false, "running", "cash_runs", false);
        let replay = make("cash.CashReplay", true, "replaying", "cash_replays", true);
        let report = analyze_structural(&[run, replay]);
        assert!(report.is_complete(), "{:?}", report.decode_errors);
        assert_eq!(report.near_duplicate_stats.compared, 1);
        let matched = report
            .near_duplicates
            .first()
            .expect("CashRun and CashReplay must not be pruned");
        assert!(
            matched.similarity_bps >= DEFAULT_NEAR_DUPLICATE_BPS && matched.similarity_bps < 10_000,
            "{matched:?}"
        );
    }

    #[test]
    fn unrelated_lifecycle_and_upsert_actions_on_distinct_entities_do_not_score_10000_bps() {
        let action_env = |id: &str, payload: &Value| envelope("demo", id, "action", payload);
        let transition = |id: &str, kind: &str, lc: &str, tr: &str| {
            action_env(
                id,
                &json!({
                    "actionId": id, "scopeRequired": ["orgId"], "idempotent": true, "ledgered": true,
                    "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]},
                    "outputSchema": {"type": "object", "properties": {}},
                    "writes": [{"entityKind": kind, "change": "modified"}],
                    "effectProgram": {"kind": "fire_transition", "objectKind": kind, "objectIdField": "id",
                        "entityArtifactId": format!("{kind}.entity"), "entityArtifactVersion": "0.1.0",
                        "lifecycle": lc, "transition": tr}
                }),
            )
        };
        let create = |id: &str, kind: &str| {
            action_env(
                id,
                &json!({
                    "actionId": id, "scopeRequired": ["orgId"], "idempotent": true, "ledgered": true,
                    "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}, "code": {"type": "string"}}, "required": ["id", "code"]},
                    "outputSchema": {"type": "object", "properties": {}},
                    "writes": [{"entityKind": kind, "change": "created"}],
                    "effectProgram": {"kind": "upsert_input_object", "objectKind": kind, "objectIdField": "id",
                        "entityArtifactId": format!("{kind}.entity"), "entityArtifactVersion": "0.1.0",
                        "writeMode": {"kind": "create_only"}}
                }),
            )
        };
        let base = [
            transition(
                "warehouse.shipment.close",
                "warehouse.Shipment",
                "status",
                "close",
            ),
            create("warehouse.shipment.create", "warehouse.Shipment"),
        ];
        let candidate = [
            transition(
                "payroll.run.approve",
                "payroll.PayrollRun",
                "state",
                "approve",
            ),
            create("payroll.run.create", "payroll.PayrollRun"),
            transition(
                "warehouse.shipment.close_copy",
                "warehouse.Shipment",
                "status",
                "close",
            ),
        ];
        let report = analyze_structural_with_base(&candidate, &base);
        assert!(report.is_complete(), "{:?}", report.decode_errors);
        assert!(
            !report
                .base_matches
                .iter()
                .any(|m| m.candidate_id.starts_with("payroll.") && m.similarity_bps == 10_000),
            "unrelated actions must never score 10,000 bps: {:?}",
            report.base_matches
        );
        assert!(
            report.base_matches.iter().any(|m| {
                m.candidate_id == "warehouse.shipment.close_copy"
                    && m.base_id == "warehouse.shipment.close"
                    && m.similarity_bps == 10_000
            }),
            "genuine duplicate on same entity must still score 10,000 bps: {:?}",
            report.base_matches
        );
    }

    fn mk(id: &str, props: &Value, waivers: Value) -> ArtifactEnvelope {
        let mut def = json!({"name": id, "properties": props});
        if waivers.as_array().is_some_and(|a| !a.is_empty()) {
            def["distinctFrom"] = waivers;
        }
        let payload = json!({"entityVersion": "2.0", "objectType": def});
        envelope("demo", id, "entity", &payload)
    }

    #[test]
    fn non_trivial_duplicate_classification_and_distinct_from_waivers() {
        use NonTrivialDuplicateKind as K;
        let lk = json!([prop("id", "text"), prop("name", "text")]);
        let lr = analyze_structural_with_base(
            &[
                mk("demo.TaxCategory", &lk, json!([])),
                mk("demo.Season", &lk, json!([])),
            ],
            &[mk("base.Currency", &lk, json!([]))],
        );
        assert_eq!(
            (
                lr.fingerprints.len(),
                lr.exact_clusters.len(),
                lr.non_trivial_duplicates.len()
            ),
            (2, 1, 0)
        );
        assert_eq!(
            lr.to_json_value().get("nonTrivialDuplicates"),
            Some(&json!([]))
        );

        let bp = json!(
            (0..10)
                .map(|i| prop(&format!("f{i}"), if i == 0 { "text" } else { "integer" }))
                .collect::<Vec<_>>()
        );
        let mut np = bp.as_array().cloned().unwrap_or_default();
        np.push(prop("extra_note", "text"));
        let np = Value::Array(np);
        let rep = analyze_structural_with_base(
            &[
                mk("demo.PayA", &bp, json!([])),
                mk("demo.PayB", &bp, json!([])),
                mk("demo.PayNear", &np, json!([])),
            ],
            &[mk("base.Payment", &bp, json!([]))],
        );
        for (k, l, r, min) in [
            (K::CandidateExact, "demo.PayA", "demo.PayB", 10_000),
            (
                K::CandidateNear,
                "demo.PayA",
                "demo.PayNear",
                NON_TRIVIAL_NEAR_DUPLICATE_BPS,
            ),
            (K::BaseDuplicate, "demo.PayA", "base.Payment", 10_000),
            (
                K::BaseDuplicate,
                "demo.PayNear",
                "base.Payment",
                NON_TRIVIAL_NEAR_DUPLICATE_BPS,
            ),
        ] {
            assert!(rep.non_trivial_duplicates.iter().any(|x| x.kind == k
                && x.left_id == l
                && x.right_id == r
                && x.similarity_bps >= min
                && !x.waived));
        }

        let wa = json!([{"target": "demo.PayA", "reason": "self"}, {"target": "demo.PayB", "reason": "   "}, {"target": "base.Payment", "reason": "  Settlement ledger  "}]);
        let wb = json!([{"target": "demo.PayA", "reason": "Regulatory boundary"}]);
        let waived = analyze_structural_with_base(
            &[mk("demo.PayA", &bp, wa), mk("demo.PayB", &bp, wb)],
            &[mk("base.Payment", &bp, json!([]))],
        );
        assert_eq!(waived.exact_clusters.len(), 1);
        for (k, want) in [
            (K::CandidateExact, "Regulatory boundary"),
            (K::BaseDuplicate, "Settlement ledger"),
        ] {
            let found = waived
                .non_trivial_duplicates
                .iter()
                .find(|x| x.kind == k && x.left_id == "demo.PayA")
                .map(|x| (x.waived, x.waiver_reason.as_deref()));
            assert_eq!(found, Some((true, Some(want))));
        }

        let blank = analyze_structural(&[
            mk(
                "demo.PayA",
                &bp,
                json!([{"target": "demo.PayB", "reason": " \t "}]),
            ),
            mk("demo.PayB", &bp, json!([])),
        ]);
        assert_eq!(
            blank
                .non_trivial_duplicates
                .first()
                .map(|x| (x.waived, x.waiver_reason.as_deref())),
            Some((false, None))
        );
    }

    #[test]
    fn distinct_schemas_and_contracts_do_not_false_positive_against_foundation_base() {
        let obj =
            |id: &str, role: Option<&str>, imm: bool, ifaces: &[&str], props: Value, pk: bool| {
                let mut def = json!({"name": id, "properties": props});
                if let Some(r) = role {
                    def["role"] = json!(r);
                }
                if imm {
                    def["immutable"] = json!(true);
                }
                if !ifaces.is_empty() {
                    def["implements"] = json!(ifaces);
                }
                if pk {
                    def["identity"] = json!([{"name": "primary", "properties": ["id"]}]);
                }
                envelope(
                    "demo",
                    id,
                    "entity",
                    &json!({"entityVersion": "2.0", "objectType": def}),
                )
            };
        let ntext = |id: &str| json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}});
        let attestation = obj(
            "gov.Attestation",
            Some("thing"),
            false,
            &[],
            json!([
                prop("id", "text"),
                prop("subject_ref", "text"),
                prop("attestor_principal", "text"),
                prop("evidence_digest", "text")
            ]),
            true,
        );
        let link_claim = obj(
            "norn.ObservedLinkClaim",
            None,
            false,
            &[],
            json!([
                prop("observation_id", "text"),
                prop("source_scope", "text"),
                prop("source_type", "text"),
                prop("source_key", "text"),
                prop("role", "text"),
                ntext("target_type"),
                ntext("target_key"),
                prop("evidence", "text")
            ]),
            false,
        );
        let employee = obj(
            "erp.Employee",
            Some("thing"),
            false,
            &[],
            json!([
                prop("id", "text"),
                prop("code", "text"),
                prop("full_name", "text"),
                prop("email", "text"),
                prop("dept", "text"),
                prop("hire_date", "date"),
                json!({"id": "salary", "type": {"kind": "decimal", "scale": 2}}),
                prop("currency", "text"),
                prop("active", "boolean")
            ]),
            true,
        );
        let measure_posting = obj(
            "erp.CostPosting",
            Some("happening"),
            true,
            &["core.Measure"],
            json!([
                prop("p1", "text"),
                prop("p2", "text"),
                prop("p3", "text"),
                prop("p4", "text"),
                prop("p5", "text"),
                ntext("o1"),
                ntext("o2"),
                prop("p6", "text")
            ]),
            false,
        );
        let attestation_clone = obj(
            "erp.SignedProof",
            Some("thing"),
            false,
            &[],
            json!([
                prop("id", "text"),
                prop("target_ref", "text"),
                prop("signer", "text"),
                prop("digest", "text")
            ]),
            true,
        );
        let base = [attestation, link_claim];
        let report =
            analyze_structural_with_base(&[employee, measure_posting, attestation_clone], &base);
        for (cand, target, expect_dup, expect_bps) in [
            ("erp.Employee", "gov.Attestation", false, 0),
            ("erp.CostPosting", "norn.ObservedLinkClaim", false, 0),
            ("erp.SignedProof", "gov.Attestation", true, 10_000),
        ] {
            let found = report.non_trivial_duplicates.iter().find(|d| {
                d.kind == NonTrivialDuplicateKind::BaseDuplicate
                    && d.left_id == cand
                    && d.right_id == target
            });
            assert_eq!(found.is_some(), expect_dup, "{cand} vs {target}: {found:?}");
            if let Some(dup) = found {
                assert_eq!(dup.similarity_bps, expect_bps, "{dup:?}");
            }
        }
    }
}
