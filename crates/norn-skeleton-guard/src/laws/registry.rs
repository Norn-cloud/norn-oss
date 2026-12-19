use super::{Evidence, Law};

pub(crate) const REGISTRY_GENERATION: u32 = 2;

pub(crate) const ALLOWED_OUTBOX_WRITERS: &[&str] = &[
    "crates/norn-cell/src/write.rs",
    "crates/norn-cell/src/outbox_generations.rs",
    "crates/norn-cell/src/engine_release.rs",
];

pub(crate) const ALLOWED_ENV_READERS: &[&str] = &[
    "crates/norn-cell-rivet/src/bin/norn-cell-rivet.rs",
    "crates/norn-cli/src/cache.rs",
    "crates/norn-cli/src/cell.rs",
    "crates/norn-cli/src/cli_contract.rs",
    "crates/norn-cli/src/local/dev_auth.rs",
    "crates/norn-cli/src/pack_lock/upstream.rs",
    "crates/norn-testkit/src/runner.rs",
];

pub(crate) const ALLOWED_WALL_CLOCK_READERS: &[&str] = &[
    "crates/norn-api/src/http_server.rs",
    "crates/norn-cell-rivet/src/actor.rs",
    "crates/norn-cli/src/local/dev_server.rs",
];

pub(crate) const ALLOWED_RNG_READERS: &[&str] = &[
    "crates/norn-api/src/actions/v2.rs",
    "crates/norn-api/src/http_server.rs",
    "crates/norn-olap-datafusion/src/datafusion/catalog.rs",
];

pub(super) const LAWS: &[Law] = &[
    Law {
        id: "atomic-commit",
        statement: "HostStore commits all effects atomically, and each eligible input commits at most once.",
        production_symbol: "norn_cell::store::HostStore::commit_guarded_inner",
        production_path: "crates/norn-cell/src/store.rs",
        production_owner: Some("HostStore"),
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
        production_path: "crates/norn-testkit/src/dpor.rs",
        production_owner: Some("DporExplorer"),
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
        id: "quantity-conservation",
        statement: "Every posting balances within each unit and layer, holds remain funded, and retries cannot post a second time.",
        production_symbol: "norn_kernel::quantity::prepare_quantity",
        production_path: "crates/norn-kernel/src/quantity.rs",
        production_owner: None,
        enforced_by: &[
            Evidence {
                path: "crates/norn-checker/tests/quantity_ledger.rs",
                symbol: "shared_fixture_cases_enforce_unit_and_layer_partitioning",
            },
            Evidence {
                path: "crates/norn-cell/tests/quantity_reservations.rs",
                symbol: "interleaved_lots_refine_a_scalar_reservation_model",
            },
        ],
        max_escapes: 0,
    },
    Law {
        id: "trustworthy-reopen",
        statement: "A reopened cell serves only projections that match its verified immutable history.",
        production_symbol: "norn_cell::store::HostStore::open",
        production_path: "crates/norn-cell/src/store.rs",
        production_owner: Some("HostStore"),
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
        id: "evaluation-agreement",
        statement: "The checker and runtime interpreter agree on the result of a lowered expression, including when evaluation refuses.",
        production_symbol: "norn_checker_wasm::core_program::evaluate_core_program_json",
        production_path: "crates/norn-checker-wasm/src/core_program.rs",
        production_owner: None,
        enforced_by: &[Evidence {
            path: "crates/norn-checker-wasm/tests/parity.rs",
            symbol: "writes_native_outputs_for_the_wasm_parity_run",
        }],
        max_escapes: 0,
    },
    Law {
        id: "canonical-determinism",
        statement: "Identical Ring-0 inputs produce bit-identical canonical bytes and hashes on native and WebAssembly targets.",
        production_symbol: "norn_canonical::HashProfile::canonicalize_json",
        production_path: "crates/norn-canonical/src/lib.rs",
        production_owner: Some("HashProfile"),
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
