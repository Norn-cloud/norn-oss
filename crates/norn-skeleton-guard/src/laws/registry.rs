use super::{Evidence, Law};

pub(crate) const ALLOWED_OUTBOX_WRITERS: &[&str] = &[
    "crates/norn-cell/src/write.rs",
    "crates/norn-cell/src/outbox_generations.rs",
    "crates/norn-cell/src/engine_release.rs",
];

pub(crate) const ALLOWED_ENV_READERS: &[&str] = &[
    "crates/norn-api/src/bin/norn-upload-worker.rs",
    "crates/norn-cell-do/src/connections/mod.rs",
    "crates/norn-cell-do/src/dev.rs",
    "crates/norn-cell-do/src/olapd.rs",
    "crates/norn-cell-rivet/src/bin/norn-cell-rivet.rs",
    "crates/norn-cell-rivet/src/config.rs",
    "crates/norn-cell-rivet/src/fork.rs",
    "crates/norn-cli/src/cache.rs",
    "crates/norn-cli/src/cell.rs",
    "crates/norn-cli/src/cli_contract.rs",
    "crates/norn-cli/src/intake_cmd.rs",
    "crates/norn-cli/src/intelligence_cmd.rs",
    "crates/norn-cli/src/local/dev_auth.rs",
    "crates/norn-cli/src/pack_lock/upstream.rs",
    "crates/norn-cli/src/remote.rs",
    "crates/norn-cli/src/source.rs",
    "crates/norn-testkit/src/runner.rs",
];

pub(crate) const ALLOWED_WALL_CLOCK_READERS: &[&str] = &[
    "crates/norn-api/src/bin/norn-upload-worker.rs",
    "crates/norn-cell-do/src/dev.rs",
    "crates/norn-cell-do/src/olapd.rs",
    "crates/norn-cell-rivet/src/actor.rs",
    "crates/norn-cli/src/local/dev_server.rs",
];

pub(crate) const ALLOWED_RNG_READERS: &[&str] = &[
    "crates/norn-api/src/actions/v2.rs",
    "crates/norn-cell-do/src/connections/vault.rs",
    "crates/norn-cell-do/src/dev/checkpoint_key.rs",
    "crates/norn-cell-do/src/dev/state.rs",
    "crates/norn-cell-do/src/incident.rs",
    "crates/norn-cell-do/src/olapd.rs",
    "crates/norn-olap-datafusion/src/datafusion/catalog.rs",
];

pub(super) const LAWS: &[Law] = &[
    Law {
        id: "atomic-commit",
        statement: "HostStore commits all effects atomically, and each eligible input commits at most once.",
        production_symbol: "norn_cell::HostStore::commit_guarded_inner",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "faulted_hosts_refine_the_cell_model",
            },
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "sqlite_and_durable_object_hosts_refine_the_cell_model",
            },
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "nightly_host_refusals_are_atomic",
            },
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "rollback_and_result_mutants_violate_the_model",
            },
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "admission_across_hosts",
            },
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "admission_canary_replay",
            },
            Evidence {
                path: "crates/norn-cell/tests/cell_host.rs",
                symbol: "deterministic_replays_preserve_the_ledger_and_delivered_result_on_reopen",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "dpor-frontier",
        statement: "For the six-event read/write domain, reduced schedules cover the same dependency orders as naive enumeration and signal truncation below the required budget. Opposite acyclic writes retain both winners.",
        production_symbol: "norn_testkit::dpor::DporExplorer::explore",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell/tests/dpor_cell_interleavings.rs",
                symbol: "dpor_matches_naive_dependency_orders",
            },
            Evidence {
                path: "crates/norn-cell/tests/dpor_cell_interleavings.rs",
                symbol: "dpor_opposite_acyclic_edges_have_both_winners",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "typed-fork-evidence",
        statement: "Persisted decision cards preserve valid cell identity and reject malformed identities on the card and its commit evidence.",
        production_symbol: "norn_cell::SimulatedDecisionCardEvidence::from_runtime_value",
        enforced_by: &[Evidence {
            path: "crates/norn-cell/tests/fork_evidence.rs",
            symbol: "simulated_decision_card_evidence_persists_on_main_and_outlives_discarded_fork",
        }],
        max_escapes: 0,
    },
    Law {
        id: "current-authority",
        statement: "A parked action runs only under a still-valid approval for the exact call and definition revisions.",
        production_symbol: "norn_api::actions::call_action_bound",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell-do/tests/independent_approval.rs",
                symbol: "an_approval_runs_only_the_commit_it_was_granted_for",
            },
            Evidence {
                path: "crates/norn-cell-do/tests/independent_approval.rs",
                symbol: "a_requester_revoked_after_the_approval_commits_nothing",
            },
            Evidence {
                path: "crates/norn-cell-do/tests/approvals.rs",
                symbol: "a_revision_racing_the_approved_dispatch_is_fenced",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "tenant-isolation",
        statement: "A caller can neither observe nor mutate another tenant's state.",
        production_symbol: "norn_cell_do::tenant::Tenant::serve",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell-do/tests/tenant_isolation.rs",
                symbol: "another_tenants_principal_at_b_learns_nothing",
            },
            Evidence {
                path: "crates/norn-cell-do/tests/tenant_isolation.rs",
                symbol: "a_member_naming_another_tenant_in_its_own_cell_learns_nothing",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "quantity-conservation",
        statement: "Every posting balances within each unit and layer, holds remain funded, and retries cannot post a second time.",
        production_symbol: "norn_kernel::quantity::prepare_quantity",
        enforced_by: &[
            Evidence {
                path: "crates/norn-checker/tests/quantity_ledger.rs",
                symbol: "shared_fixture_cases_enforce_unit_and_layer_partitioning",
            },
            Evidence {
                path: "crates/norn-cell/tests/quantity_reservations.rs",
                symbol: "interleaved_lots_refine_a_scalar_reservation_model",
            },
            Evidence {
                path: "crates/norn-checker/tests/quantity_ledger_boundary.rs",
                symbol: "idempotency_replay_returns_stable_result_and_changed_input_conflicts",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "trustworthy-reopen",
        statement: "A reopened cell serves only projections that match its verified immutable history.",
        production_symbol: "norn_cell::HostStore::open",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell/tests/recovery.rs",
                symbol: "out_of_band_ledger_and_receipt_edits_are_refused_on_reopen",
            },
            Evidence {
                path: "crates/norn-cell/tests/quantity_reservations.rs",
                symbol: "projection_damage_refuses_without_repairing_the_file",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "federation-conservation",
        statement: "Signed delivery, retry and recovery conserve the sum of local allocations and outstanding transfer rights.",
        production_symbol: "norn_cell_do::federation::HostedActor::dispatch",
        enforced_by: &[Evidence {
            path: "crates/norn-cell-do/tests/federation.rs",
            symbol: "signed_inbox_survives_crash_reordering_lost_replies_and_restore",
        }],
        max_escapes: 0,
    },
    Law {
        id: "recoverable-timers",
        statement: "A due, healthy timer runs its pinned rule or reaches the prescribed terminal outcome, including after a restart.",
        production_symbol: "norn_cell_do::runs::run_due_with_runtime",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell-do/tests/timers.rs",
                symbol: "a_flow_timer_runs_under_its_runs_pinned_rule",
            },
            Evidence {
                path: "crates/norn-cell-do/tests/timers.rs",
                symbol: "a_deadline_missed_while_down_runs_once_after_a_restart",
            },
            Evidence {
                path: "crates/norn-cell-do/tests/timers.rs",
                symbol: "a_failed_expiry_commit_is_resumed_after_a_reopen",
            },
            Evidence {
                path: "crates/norn-cell-do/tests/timers.rs",
                symbol: "failing_items_never_starve_a_healthy_one",
            },
            Evidence {
                path: "crates/norn-kernel/tests/host_parity.rs",
                symbol: "timer_selection_matches_host_after_cancellation_and_reschedule",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "atomic-source-cursor",
        statement: "A source cursor advances if and only if its observations and receipt become durable with it.",
        production_symbol: "norn_cell::HostStore::commit_source_page_cursor",
        enforced_by: &[
            Evidence {
                path: "crates/norn-api/tests/source_capture_atomicity.rs",
                symbol: "cursor_commit_fault_matrix_rolls_back_or_recovers_pending_rows",
            },
            Evidence {
                path: "crates/norn-api/tests/source_capture_atomicity.rs",
                symbol: "empty_terminal_page_advances_cursor_atomically",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "evaluation-agreement",
        statement: "The checker and runtime interpreter agree on the result of a lowered expression, including when evaluation refuses.",
        production_symbol: "norn_checker_wasm::evaluate_core_program_json",
        enforced_by: &[
            Evidence {
                path: "crates/norn-checker/tests/transform_sql.rs",
                symbol: "a_declared_link_join_grouped_by_week_lowers_admits_and_evaluates",
            },
            Evidence {
                path: "crates/norn-checker-wasm/tests/parity.rs",
                symbol: "writes_native_outputs_for_the_wasm_parity_run",
            },
            Evidence {
                path: "crates/norn-expr/tests/check.rs",
                symbol: "exact_arithmetic_rates_temporal_ternary_and_guards",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "incremental-equals-full",
        statement: "Incremental queries, projections, and restatements give the same results as a full recomputation from the same history.",
        production_symbol: "norn_cell::HostStore::prepare_restatement",
        enforced_by: &[
            Evidence {
                path: "crates/norn-cell/tests/restatement_activation.rs",
                symbol: "clock_ahead_cutoff_survives_lower_receipts_and_failed_preparation_restart",
            },
            Evidence {
                path: "crates/norn-cell/tests/incremental_question.rs",
                symbol: "same_frontier_untrusted_source_evidence_refuses_atomically_like_recompute",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "canonical-determinism",
        statement: "Identical Ring-0 inputs produce bit-identical canonical bytes and hashes on native and WebAssembly targets.",
        production_symbol: "norn_canonical::HashProfile::canonicalize_json",
        enforced_by: &[
            Evidence {
                path: "crates/norn-checker-wasm/tests/parity.rs",
                symbol: "writes_native_outputs_for_the_wasm_parity_run",
            },
            Evidence {
                path: "crates/norn-canonical/tests/map_order.rs",
                symbol: "canonical_json_of_sorts_keys_regardless_of_insertion_order",
            },
            Evidence {
                path: "crates/norn-canonical/tests/map_order.rs",
                symbol: "domain_hash_is_pinned",
            },
        ],
        max_escapes: 0,
    },
];
