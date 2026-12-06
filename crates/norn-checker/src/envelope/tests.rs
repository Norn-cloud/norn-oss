//! Unit tests for artifact-envelope and graph-load validation.

#[cfg(test)]
mod suite {

    use super::super::*;
    #[allow(
        clippy::wildcard_imports,
        reason = "unit test module covering all IR artifact types"
    )]
    use norn_ir::*;

    #[test]
    fn plans_bounded_graph_load_requests() {
        let request = GraphLoadRequest {
            request_id: "graph_req_1".to_string(),
            correlation_id: "corr_1".to_string(),
            scope: ScopeRef {
                org_id: Some("org_demo".to_string()),
                environment_id: Some("dev".to_string()),
                ..ScopeRef::default()
            },
            scope_required: vec!["orgId".to_string(), "environmentId".to_string()],
            shape: GraphReadShape {
                root_object_kind: "customer".to_string(),
                root_ids: vec!["customer_1".to_string(), "customer_2".to_string()],
                fields: vec!["name".to_string(), "email".to_string()],
                relations: vec![GraphRelationShape {
                    relation_kind: "customer_has_order".to_string(),
                    direction: GraphTraversalDirection::Outbound,
                    target_object_kind: "order".to_string(),
                    fields: vec!["orderNumber".to_string(), "total".to_string()],
                    include_relation_metadata: Some(true),
                    limit: 20,
                    relations: vec![GraphRelationShape {
                        relation_kind: "order_has_line_item".to_string(),
                        direction: GraphTraversalDirection::Outbound,
                        target_object_kind: "line_item".to_string(),
                        fields: vec!["sku".to_string(), "quantity".to_string()],
                        include_relation_metadata: None,
                        limit: 50,
                        relations: Vec::new(),
                    }],
                }],
            },
            budget: GraphQueryBudget {
                max_depth: 3,
                max_root_objects: 100,
                max_relation_shapes: 20,
                max_relation_batches: 20,
                max_rows: 10_000,
                allow_higher_risk_policy: None,
            },
        };

        let plan = plan_graph_load(&request);

        assert!(plan.can_execute);
        assert_eq!(
            plan.root_identity_keys,
            vec!["customer:customer_1", "customer:customer_2"]
        );
        assert_eq!(plan.evidence.depth, 2);
        assert_eq!(plan.evidence.relation_batch_count, 2);
        assert!(plan.relation_batches[0].include_relation_metadata);
    }

    #[test]
    fn reports_graph_load_scope_and_budget_diagnostics() {
        let request = GraphLoadRequest {
            request_id: "graph_req_2".to_string(),
            correlation_id: "corr_2".to_string(),
            scope: ScopeRef {
                environment_id: Some("dev".to_string()),
                ..ScopeRef::default()
            },
            scope_required: vec!["orgId".to_string(), "environmentId".to_string()],
            shape: GraphReadShape {
                root_object_kind: "customer".to_string(),
                root_ids: vec![
                    "customer_1".to_string(),
                    "customer_2".to_string(),
                    "customer_3".to_string(),
                ],
                fields: vec!["name".to_string()],
                relations: vec![GraphRelationShape {
                    relation_kind: "customer_has_order".to_string(),
                    direction: GraphTraversalDirection::Outbound,
                    target_object_kind: "order".to_string(),
                    fields: vec!["orderNumber".to_string()],
                    include_relation_metadata: None,
                    limit: 1000,
                    relations: Vec::new(),
                }],
            },
            budget: GraphQueryBudget {
                max_depth: 1,
                max_root_objects: 2,
                max_relation_shapes: 1,
                max_relation_batches: 1,
                max_rows: 100,
                allow_higher_risk_policy: None,
            },
        };

        let plan = plan_graph_load(&request);
        let codes = plan
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code.as_str())
            .collect::<Vec<_>>();

        assert!(!plan.can_execute);
        assert!(codes.contains(&"graph_load.validation.missing_scope"));
        assert!(codes.contains(&"graph_load.validation.over_budget"));
    }
}

mod catalog_protocol_tests {}
