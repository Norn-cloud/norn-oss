use super::{DatalogLaw, Evidence, Law};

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

pub(super) const DATALOG_LAWS: &[DatalogLaw] = &[
    DatalogLaw {
        id: "crate-acyclic",
        rule: "datalog-crate-cycle",
        predicate: "crate_cycle",
        statement: "No workspace crate may participate in a dependency cycle.",
        program: r#"reaches(A, B) :- crate_dep(A, B).
reaches(A, C) :- reaches(A, B), crate_dep(B, C).
crate_cycle(A) :- reaches(A, A).
"#,
    },
    DatalogLaw {
        id: "ring0-isolation",
        rule: "datalog-ring-inversion",
        predicate: "ring_inversion",
        statement: "No ring-Zero crate may transitively reach a non-Zero crate.",
        program: r#"reaches(A, B) :- crate_dep(A, B).
reaches(A, C) :- reaches(A, B), crate_dep(B, C).
ring_inversion(A, B) :- crate_ring(A, "Zero"), reaches(A, B), non_zero_ring(B).
"#,
    },
    DatalogLaw {
        id: "boundary-allowed-norn",
        rule: "datalog-undeclared-dep",
        predicate: "undeclared_norn_dep",
        statement: "Every direct norn-* crate dependency must be declared in boundary.toml allowed_norn.",
        program: r#"undeclared_norn_dep(A, B) :- crate_dep(A, B), norn_crate(B), !allowed_norn(A, B).
"#,
    },
    DatalogLaw {
        id: "state-machine-no-unreachable",
        rule: "datalog-sm-unreachable",
        predicate: "sm_unreachable",
        statement: "Every state variant of an auto-extracted Rust state-machine enum must be reachable from its initial state.",
        program: r#"sm_reachable(M, S) :- sm_initial(M, S).
sm_reachable(M, To) :- sm_reachable(M, From), sm_edge(M, From, To).
sm_unreachable(M, S) :- sm_state(M, S), !sm_reachable(M, S).
"#,
    },
    DatalogLaw {
        id: "state-machine-no-deadlock",
        rule: "datalog-sm-deadlock",
        predicate: "sm_deadlocked",
        statement: "Every reachable non-terminal state of an auto-extracted Rust state-machine enum must have at least one outgoing transition.",
        program: r#"sm_reachable(M, S) :- sm_initial(M, S).
sm_reachable(M, To) :- sm_reachable(M, From), sm_edge(M, From, To).
sm_has_exit(M, From) :- sm_edge(M, From, _).
sm_deadlocked(M, S) :- sm_reachable(M, S), !sm_terminal(M, S), !sm_has_exit(M, S).
"#,
    },
    DatalogLaw {
        id: "outbox-write-boundary",
        rule: "datalog-outbox-write-boundary",
        predicate: "unauthorized_outbox_write",
        statement: "Only the designated outbox projection writers and explicit queue backfill migration may execute SQL writes against _norn_outbox.",
        program: r#"allowed_outbox_writer("crates/norn-cell/src/write.rs").
allowed_outbox_writer("crates/norn-cell/src/outbox_generations.rs").
allowed_outbox_writer("crates/norn-cell/src/engine_release.rs").
unauthorized_outbox_write(File) :- outbox_sql_write(File), !allowed_outbox_writer(File).
"#,
    },
    DatalogLaw {
        id: "no-ambient-env",
        rule: "datalog-ambient-env",
        predicate: "unauthorized_env_read",
        statement: "Production Rust modules outside designated CLI/binary/config entry points must not read ambient environment variables via std::env::var*.",
        program: r#"allowed_env_reader("crates/norn-api/src/bin/norn-upload-worker.rs").
allowed_env_reader("crates/norn-cell-do/src/connections/mod.rs").
allowed_env_reader("crates/norn-cell-do/src/dev.rs").
allowed_env_reader("crates/norn-cell-do/src/olapd.rs").
allowed_env_reader("crates/norn-cell-rivet/src/bin/norn-cell-rivet.rs").
allowed_env_reader("crates/norn-cell-rivet/src/config.rs").
allowed_env_reader("crates/norn-cell-rivet/src/fork.rs").
allowed_env_reader("crates/norn-cli/src/cache.rs").
allowed_env_reader("crates/norn-cli/src/cell.rs").
allowed_env_reader("crates/norn-cli/src/cli_contract.rs").
allowed_env_reader("crates/norn-cli/src/intake_cmd.rs").
allowed_env_reader("crates/norn-cli/src/intelligence_cmd.rs").
allowed_env_reader("crates/norn-cli/src/local/dev_auth.rs").
allowed_env_reader("crates/norn-cli/src/pack_lock/upstream.rs").
allowed_env_reader("crates/norn-cli/src/remote.rs").
allowed_env_reader("crates/norn-cli/src/source.rs").
allowed_env_reader("crates/norn-testkit/src/runner.rs").
unauthorized_env_read(File) :- ambient_env_read(File), !allowed_env_reader(File).
"#,
    },
    DatalogLaw {
        id: "unused-crate-dep",
        rule: "datalog-unused-dep",
        predicate: "unused_crate_dep",
        statement: "Every direct [dependencies] entry in crates/*/Cargo.toml must be referenced in that crate's production sources or build.rs.",
        program: r#"dep_lib_alias("hegeltest", "hegel").
crate_dep_used(C, D) :- crate_ident_ref(C, D).
crate_dep_used(C, D) :- dep_lib_alias(D, Alias), crate_ident_ref(C, Alias).
unused_crate_dep(C, D) :- crate_normal_dep(C, D), !crate_dep_used(C, D).
"#,
    },
    DatalogLaw {
        id: "extension-slot-consumed",
        rule: "datalog-orphan-extension-slot",
        predicate: "orphan_extension_slot",
        statement: "Every versioned \"norn.<ident>/<x>.<y>.<z>\" extension slot a producer crate writes in production code must be read in production code by both norn-checker and norn-kernel; shrink-only ext_slot_consumer_waived facts name the known gaps.",
        program: r#"ext_slot_producer_crate("norn-authoring").
ext_slot_producer_crate("norn-ir").
ext_slot_producer_crate("norn-cli").
required_slot_consumer("norn-checker").
required_slot_consumer("norn-kernel").
ext_slot_producer(C, S) :- ext_slot_literal(C, S), ext_slot_producer_crate(C).
ext_slot_consumer(C, S) :- ext_slot_literal(C, S), required_slot_consumer(C).
orphan_extension_slot(S, C) :- ext_slot_producer(_, S), required_slot_consumer(C), !ext_slot_consumer(C, S), !ext_slot_consumer_waived(S, C).
"#,
    },
    DatalogLaw {
        id: "trait-hook-live-override",
        rule: "datalog-dead-trait-hook",
        predicate: "dead_trait_hook",
        statement: "A Ring-0 trait method with a trivial default body (None, false, Ok(trivial), Default::default(), an empty collection) that production code calls must have a production override outside test-support and tooling crates; shrink-only trait_hook_waived facts name the known gaps.",
        program: r#"non_runtime_support_crate(C) :- crate_ring(C, "Tooling").
non_runtime_support_crate(C) :- crate_ring(C, "TestSupport").
non_runtime_support_crate("norn-kpi-bench").
hook_called(M) :- trait_hook_called(C, M), !non_runtime_support_crate(C).
hook_overridden(T, M) :- trait_prod_override(C, T, M), !non_runtime_support_crate(C).
dead_trait_hook(T, M) :- trait_default_hook(C, T, M), crate_ring(C, "Zero"), hook_called(M), !hook_overridden(T, M), !trait_hook_waived(T, M).
"#,
    },
    DatalogLaw {
        id: "engine-crate-live-reachable",
        rule: "datalog-unreachable-engine-crate",
        predicate: "unreachable_engine_crate",
        statement: "Every workspace crate other than test-support, tooling and bench crates must be reachable from a runtime entry crate through production-code references (use, paths, macros), not Cargo.toml entries or test code; shrink-only shelfware_crate_waived facts name the known gaps.",
        program: r#"non_runtime_support_crate(C) :- crate_ring(C, "Tooling").
non_runtime_support_crate(C) :- crate_ring(C, "TestSupport").
non_runtime_support_crate("norn-kpi-bench").
prod_reachable(C) :- runtime_entry(C).
prod_reachable(To) :- prod_reachable(From), prod_code_uses_crate(From, To).
unreachable_engine_crate(C) :- norn_crate(C), !runtime_entry(C), !non_runtime_support_crate(C), !prod_reachable(C), !shelfware_crate_waived(C).
"#,
    },
    DatalogLaw {
        id: "v2-consumer-matrix",
        rule: "datalog-v2-consumer-matrix",
        predicate: "missing_v2_consumer",
        statement: "Every critical V2 consumer subsystem must consume the \"norn.v2/1.0.0\" extension slot in production code; shrink-only v2_consumer_waived facts name any known gaps.",
        program: r#"required_v2_consumer("norn-checker/src/v2_ext").
required_v2_consumer("norn-checker/src/structural").
required_v2_consumer("norn-checker/src/red_team").
required_v2_consumer("norn-checker/src/hygiene").
required_v2_consumer("norn-checker/src/cardinality").
required_v2_consumer("norn-checker/src/obligations").
required_v2_consumer("norn-ui-checker/src").
required_v2_consumer("norn-projections/src/cedar").
required_v2_consumer("norn-cell-do/src").
required_v2_consumer("norn-kernel/src/action_commit").
v2_slot_consumed(Subsystem) :- ext_slot_in_path(Subsystem, "norn.v2/1.0.0").
missing_v2_consumer(Subsystem) :- required_v2_consumer(Subsystem), !v2_slot_consumed(Subsystem), !v2_consumer_waived(Subsystem).
"#,
    },
    DatalogLaw {
        id: "no-shelfware-bypass",
        rule: "datalog-shelfware-bypass",
        predicate: "shelfware_bypass",
        statement: "Production Rust code must not use unused `let _... = std::mem::size_of::<...>()` reachability markers to bypass crate-reachability guards; shrink-only dummy_size_of_waived facts name existing debt.",
        program: r#"dummy_size_of_waived("crates/norn-cli/src/worker_cmd.rs").
shelfware_bypass(File) :- dummy_size_of_marker(File), !dummy_size_of_waived(File).
"#,
    },
    DatalogLaw {
        id: "kernel-record-registry-sync",
        rule: "datalog-kernel-record-registry-sync",
        predicate: "unreserved_kernel_system_type",
        statement: "Every pub const *_TYPE = \"norn.<Type>\" kernel system record type in norn-kernel or norn-cell must be reserved in norn-cell's is_reserved_kernel_name; shrink-only kernel_system_type_waived facts name existing gaps.",
        program: r#"unreserved_kernel_system_type(TypeName) :- kernel_system_type(TypeName), !reserved_kernel_type(TypeName), !kernel_system_type_waived(TypeName).
"#,
    },
    DatalogLaw {
        id: "no-silent-policy-degrade",
        rule: "datalog-silent-policy-degrade",
        predicate: "unwaived_silent_policy_degrade",
        statement: "Production norn-cell-do modules must not silently degrade policy via `install_actions(None, ...)` or `if let Ok(...) = ...write()` lock-poison swallowing; shrink-only silent_policy_degrade_waived facts name existing debt.",
        program: r#"unwaived_silent_policy_degrade(File) :- silent_policy_degrade(File), !silent_policy_degrade_waived(File).
"#,
    },
    DatalogLaw {
        id: "no-ambient-wall-clock",
        rule: "datalog-ambient-wall-clock",
        predicate: "unwaived_ambient_wall_clock",
        statement: "Production Rust modules outside designated host clock boundaries must not read ambient wall-clock time (SystemTime::now, Utc::now, Local::now, OffsetDateTime::now_utc/now_local, Timestamp::now, Zoned::now); shrink-only ambient_wall_clock_waived facts name the designated host clock boundaries.",
        program: r#"ambient_wall_clock_waived("crates/norn-api/src/bin/norn-upload-worker.rs").
ambient_wall_clock_waived("crates/norn-cell-do/src/dev.rs").
ambient_wall_clock_waived("crates/norn-cell-do/src/olapd.rs").
ambient_wall_clock_waived("crates/norn-cell-rivet/src/actor.rs").
ambient_wall_clock_waived("crates/norn-cli/src/local/dev_server.rs").
unwaived_ambient_wall_clock(File) :- ambient_wall_clock(File), !ambient_wall_clock_waived(File).
"#,
    },
    DatalogLaw {
        id: "no-ambient-rng",
        rule: "datalog-ambient-rng",
        predicate: "unwaived_ambient_rng",
        statement: "Production Rust modules outside designated host CSPRNG/entropy boundaries must not draw ambient randomness (rand::*, thread_rng, rng(), RandomState::new, getrandom, OsRng); shrink-only ambient_rng_waived facts name the designated crypto/secret/entropy boundaries.",
        program: r#"ambient_rng_waived("crates/norn-api/src/actions/v2.rs").
ambient_rng_waived("crates/norn-cell-do/src/connections/vault.rs").
ambient_rng_waived("crates/norn-cell-do/src/dev/checkpoint_key.rs").
ambient_rng_waived("crates/norn-cell-do/src/dev/state.rs").
ambient_rng_waived("crates/norn-cell-do/src/incident.rs").
ambient_rng_waived("crates/norn-cell-do/src/olapd.rs").
ambient_rng_waived("crates/norn-olap-datafusion/src/datafusion/catalog.rs").
unwaived_ambient_rng(File) :- ambient_rng(File), !ambient_rng_waived(File).
"#,
    },
];
