import { createHash, randomBytes } from "node:crypto"
import { appendFileSync, closeSync, openSync, readFileSync, readdirSync, statfsSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  ensureDir,
  existsSync,
  isRegularFile,
  readFileText,
  removePath,
  runCapture,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import {
  ENCRYPTED_REPORT_ALG,
  ENCRYPTED_REPORT_FORMAT,
  REPO_REPORT_PUBLIC_KEY_FINGERPRINT,
  decryptPrivateReport,
  encryptPrivateReport,
  parseSpkiPublicKeyPem,
  sha256Hex,
} from "./mutants.ts"
import { prepareInterop } from "./task-env.ts"
import { buildRustNextestFilter, scanWorkspaceTests } from "./test-tiers.ts"

export const DEEP_PROPERTY_ENCRYPTED_FORMAT = "norn-deep-property-encrypted/v1"
export const PRIVATE_SHARD_FILENAME_PREFIX = "private-shard-"
export const DEFAULT_SHARD_COUNT = 10
export const MAX_PLANNED_SHARD_WALL_SECONDS = 3600
export const MAX_WARN_SHARD_WALL_SECONDS = 70 * 60
export const MAX_WARN_UNMEASURED_TEST_SECONDS = 15 * 60
export const MAX_NIGHTLY_CONCURRENT_MACHINES = 20
export const DEFAULT_HEAVY_CASES = 2000
export const DEFAULT_SLICE_CONCURRENCY = 4
export const DEFAULT_SOFT_TIMEOUT_MS = 80 * 60 * 1000
export const DEFAULT_INTERRUPT_GRACE_MS = 30 * 1000
export const DEFAULT_TERM_GRACE_MS = 10 * 1000
export const DEFAULT_KILL_GRACE_MS = 5 * 1000
export const NEXTEST_VERSION_PREFIX = "cargo-nextest 0.9.152"
const UNIT_STORE_REL_ROOT = "target/nextest-units"

export interface HeavyTestSliceSpec {
  readonly id: string
  readonly slices: number
  readonly totalCases: number
  readonly estTotalSec: number
}

export const HEAVY_TEST_SLICE_SPECS: readonly HeavyTestSliceSpec[] = [
  {
    id: "norn-api runtime::startup::tests::an_installed_pack_starts_with_a_marking_wherever_it_is_stated",
    slices: 50,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 53248,
  },
  {
    id: "norn-cli::bin/norn local::scenario_tests::oracle_batched_scenarios_match_isolated_cells",
    slices: 10,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 7858,
  },
  {
    id: "norn-api::suites carried_markings::a_marking_answers_the_same_wherever_it_is_stated",
    slices: 8,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 7798,
  },
  {
    id: "norn-api::suites later_markings::a_marked_action_record_hides_only_its_name_from_those_it_is_closed_to",
    slices: 4,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 3846,
  },
  {
    id: "norn-cell suites::kept_counts::a_kept_total_is_the_full_count_for_every_reader_after_every_change",
    slices: 8,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 6470,
  },
  {
    id: "norn-cell suites::kept_counts::a_portion_stops_after_slow_reads_and_moves_on_exactly_as_far_as_it_checked",
    slices: 4,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 1229,
  },
  {
    id: "norn-api::suites later_markings::the_feed_is_the_feeds_of_its_records_put_together",
    slices: 4,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 3021,
  },
  {
    id: "norn-api runtime::startup::tests::an_installed_pack_starts_and_a_change_is_checked_in_full",
    slices: 4,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 2751,
  },
  {
    id: "norn-api actions::timers::tests::laws::a_running_host_fires_on_time_and_sleeps_when_nothing_is_due",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 2690,
  },
  {
    id: "norn-api::suites carried_places::a_marked_value_changes_no_answer_for_a_reader_without_it",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 2314,
  },
  {
    id: "norn-api actions::timers::tests::laws::one_wrong_clock_reading_far_ahead_is_not_believed",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 2000,
  },
  {
    id: "norn-api runtime::set_limit::a_store_above_the_limit_opens_restores_starts_and_can_shrink",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 1915,
  },
  {
    id: "norn-cli::bin/norn authoring::base_packs::tests::foundation_shorthand_and_manifest_flag_load_standard_packs",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 1896,
  },
  {
    id: "norn-cell suites::recovery::out_of_band_ledger_and_receipt_edits_are_refused_on_reopen",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 1621,
  },
  {
    id: "norn-api::suites optional_links::sources::the_sources_of_a_result_are_judged_as_they_are_marked_now",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 1349,
  },
  {
    id: "norn-api runtime::activity::tests::a_feed_is_charged_for_every_version_it_walks_and_opens_a_record_once",
    slices: 2,
    totalCases: DEFAULT_HEAVY_CASES,
    estTotalSec: 875,
  },
]

export const DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS = 86

export const ESTIMATED_TEST_WEIGHT_SECONDS: Readonly<Record<string, number>> = {
  "norn-cell::suites cell_host::faulted_hosts_refine_the_cell_model": 1998.21,
  "norn-cell suites::quantity_reservations::projection_damage_refuses_without_repairing_the_file": 1212.67,
  "norn-cli::bin/norn introspect::command::tests::v2_drafts_mark_generated_identifiers_alike_from_csv_and_jsonl_and_check_clean": 1099.51,
  "norn-cell::suites fork_reopen::a_fork_answers_with_its_own_writes_and_reopens_from_its_file": 1031.12,
  "norn-cell suites::kept_counts::a_record_that_cannot_be_read_is_reported_and_every_other_one_is_checked": 968,
  "norn-api runtime::activity::tests::answers::a_page_that_asks_once_about_a_record_is_the_page_that_asks_each_time": 925,
  "norn-api::suites opened_reports::a_marking_on_one_field_closes_what_it_decides_and_tells_no_value": 759.98,
  "norn-cell multi_cell_commitment::quota_transfer_dedupes_reordered_messages_and_survives_restore": 715.43,
  "norn-api::suites outcome_choice::sources::a_result_opens_again_for_whoever_may_see_its_sources_now": 694.43,
  "norn-api::suites later_markings::a_type_comes_back_with_its_markings": 647.95,
  "norn-api::suites later_markings::a_later_marking_covers_reviews_and_repeated_reveals": 646.76,
  "norn-api::suites reveal_expected_version::review_evidence_is_shown_only_with_a_recorded_opening": 518.29,
  "norn-cell suites::kept_counts::markings_read_for_many_records_are_those_read_for_each_one": 506,
  "norn-api::suites reveal_expected_version::a_save_is_refused_exactly_when_a_shown_field_it_uses_changed": 457.36,
  "norn-api::suites reveal_expected_version::a_repeated_reveal_gives_the_first_answer_after_any_later_change": 424.21,
  "norn-cell::suites vopr::vopr_sabotage_and_ddmin_shrinker": 416.31,
  "norn-cell suites::kept_counts::every_record_from_before_an_install_is_checked_against_its_receipt": 408,
  "norn-api actions::timers::tests::laws::a_restored_store_verifies_and_keeps_one_receipt_and_one_firing": 397.72,
  "norn-cli::bin/norn pack_lock::tests::write_applies_only_the_reviewed_snapshot_and_continue_rechecks_upstream": 354.42,
  "norn-cell suites::companion::a_companion_restores_every_entry_or_is_refused": 353.56,
  "norn-cli::bin/norn local::tests::oracle_durable_serve_cell_bootstraps_by_staging_survives_restart_and_matches_dev_routes": 345.78,
  "norn-cell suites::kept_counts::a_record_check_finds_every_record_a_full_query_finds": 337.98,
  "norn-cell::suites cell_host::sqlite_and_durable_object_hosts_refine_the_cell_model": 330.76,
  "norn-cell suites::restore::a_cut_never_splits_a_group_of_commits": 327.09,
  "norn-api::suites opened_reports::a_report_opens_for_those_who_may_and_tells_nobody_else_of_a_hidden_record": 315.78,
  "norn-api::suites later_markings::a_failed_read_of_an_action_record_is_not_remembered": 278.21,
  "norn-cell suites::markings::malformed_marking_slots_refuse_without_rewriting_storage": 258.54,
  "norn-api::suites optional_links::sources::a_marking_declared_later_behind_an_empty_link_counts": 251.55,
  "norn-api actions::timers::tests::laws::held_timers_try_one_at_a_time_and_share_the_host_with_allowed_ones": 248.33,
  "norn-cli::bin/norn authoring::tests::typed_local_cancellation_vs_external_settlement_admission": 243.17,
  "norn-api runtime::set_limit::a_change_is_accepted_when_the_set_fits_or_does_not_grow": 236.84,
  "norn-api routes::tests::any_substituted_revised_duplicated_or_missing_base_artifact_refuses": 235.83,
  "norn-tests-runtime::suites marked_places::the_publish_check_reads_a_marking_the_same_wherever_it_is_stated": 234.6,
  "norn-cell suites::restore::a_restore_stops_at_the_first_link_change_that_used_marked_data": 233.66,
  "norn-cell suites::restore::a_tried_restore_works_only_if_the_whole_history_restores": 230.1,
  "norn-api actions::timers::tests::laws::an_action_without_permission_pauses_longer_never_stops_and_follows_a_change": 222.48,
  "norn-checker::suites sod_typed_paths::typed_sod_packs_admit_and_reject_bypasses": 201.94,
  "norn-cell::suites v2_connector_receipt::connector_function_refuses_mismatches_and_fences_unqualified_unknown_outcomes": 199.37,
  "norn-cell::suites definition_limit::combined_changes_to_a_large_type_are_accepted_only_if_every_stored_record_fits": 190.5,
  "norn-api actions::timers::tests::laws::a_due_action_runs_once_through_restarts_two_hosts_and_refusals": 189.09,
  "norn-cell suites::restore::a_restored_store_lists_exactly_the_records_its_laws_do_not_accept": 171.75,
  "norn-api::suites later_markings::links_are_counted_only_in_a_history_that_is_proven_in_full": 170.35,
  "norn-api actions::timers::tests::laws::a_timer_whose_record_is_gone_ends_with_one_receipt": 159.13,
  "norn-cell::suites cell_host::admission_canary_replay": 143.02,
  "norn-api::suites v2_actions::confidential_outcome::uncleared_caller_sees_identical_opaque_outcome_while_cleared_principals_observe_exact_state": 141.73,
  "norn-checker::suites incremental::generated_edits_equal_full_admission": 141.33,
  "norn-cell suites::restore::restore_reproduces_full_state_and_refuses_tampering_or_drift": 139.52,
  "norn-api runtime::activity::tests::a_remembered_access_answer_gives_the_activity_of_asking_each_time": 135.67,
  "norn-api actions::timers::tests::laws::a_host_follows_rules_another_process_installed": 128.75,
  "norn-cli::bin/norn pack_lock::tests::symlinked_state_target_or_ancestor_directories_are_refused": 127,
  "norn-cell suites::quantity_refusal_boundary::quantity_refusal_boundary_matrix_matches_discovery_and_admission": 126.2,
  "norn-api::suites v2_actions::confidential_outcome::a_change_names_its_action_only_when_everything_written_with_it_is_readable": 121.09,
  "norn-api kernel_set::accepted::tests::a_kept_result_is_the_full_check_of_exactly_that_input": 117.32,
  "norn-cell suites::kept_counts::a_type_with_an_unreadable_marking_has_no_kept_total": 112,
  "norn-api::suites later_markings::a_plan_names_the_fields_that_may_hold_marked_values": 109.44,
  "norn-cell suites::restore::only_a_store_with_an_opened_report_needs_the_engine_that_knows_it": 108.65,
  "norn-cell suites::ledger_export::ledger_export_preserves_original_event_bytes_and_chain": 104.21,
  "norn-cli::bin/norn local::scenario_tests::pack_json_manifest_scope_and_lazy_standalone_questions": 103.03,
  "norn-api::suites v2_actions::confidential_outcome::a_partial_history_is_a_function_of_the_visible_changes": 102.23,
  "norn-cell::suites v2_connector_receipt::connector_function_crash_recovery_dedup_and_single_use_commit": 96.95,
  "norn-api actions::timers::tests::laws::a_host_without_a_running_clock_refuses_definitions_with_timers": 95.86,
  "norn-api runtime::startup::tests::only_a_listed_request_installs_definitions": 95.06,
  "norn-cell suites::recovery::incremental_checkpoint_and_crash_point_recovery_hold": 92.81,
  "norn-cli::bin/norn authoring::check_artifacts::tests::oracle_admission_matches_artifact_scope_and_directory_contents": 92.22,
  "norn-cell suites::marked_links::a_returning_type_is_refused_exactly_when_it_lacks_a_marking_its_records_had": 86.26,
  "norn-cell dst_protocols::two_cell_protocols_survive_partition_and_handoff_interleavings": 83.67,
  "norn-api::suites v2_actions::confidential_outcome::a_name_needs_every_record_open_as_its_commit_left_it_and_now": 83.64,
  "norn-cell::suites cell_host::deterministic_replays_preserve_the_ledger_and_delivered_result_on_reopen": 83.06,
  "norn-cell suites::restore::link_changes_do_not_depend_on_their_order_and_restore_as_recorded": 81.97,
  "norn-api actions::timers::tests::laws::an_unreadable_authority_never_counts_as_a_refusal": 81.27,
  "norn-cell::suites read_envelope::cell_local_read_envelope_pins_authority_frontier_and_cell_identity": 80.53,
  "norn-cell suites::cell_identity::history_is_bound_to_one_identity": 78.45,
  "norn-tests-runtime::suites review_acceptance::an_acceptance_holds_exactly_while_what_it_shows_is_unchanged": 78.41,
  "norn-cell suites::marked_links::a_type_marked_as_a_whole_is_named_exactly_when_its_records_have_links": 77.48,
  "norn-api::suites v2_actions::confidential_outcome::an_action_over_marked_data_is_refused_or_leaves_its_link_unmarked": 73.66,
  "norn-cli::bin/norn pack_lock::tests::git_runs_only_in_a_private_cache_with_no_inherited_config": 72.37,
  "norn-api actions::timers::tests::laws::only_an_auditor_learns_that_an_action_is_overdue": 71.55,
  "norn-cell suites::restore::a_restore_keeps_exactly_the_commits_up_to_a_stated_cut": 71.41,
  "norn-api actions::timers::tests::laws::a_pending_timer_is_looked_at_within_the_hour": 70.14,
  "norn-api actions::timers::tests::laws::a_commit_wakes_the_driver_only_when_a_timer_can_wait": 67.5,
  "norn-api runtime::startup::tests::a_store_from_a_newer_engine_is_left_unchanged_and_names_both_versions": 64.29,
  "norn-cell suites::saved_input::a_fork_of_a_store_with_older_rows_protects_calls_like_main": 63.09,
  "norn-api::suites v2_actions::confidential_outcome::an_accepted_call_replays_after_its_source_gains_a_marking": 59.59,
  "norn-cell suites::restore::a_restore_repeats_every_deletion_an_earlier_release_recorded": 56.41,
  "norn-cell::suites sod_typed_paths::typed_sod_runtime_matches_single_and_two_object_prior_approval": 55.24,
  "norn-cell::suites v2_install_laws::an_install_adding_a_v2_law_a_live_row_breaks_is_refused": 48.78,
  "norn-cell suites::transparency::runtime_proofs_reject_tampering_forks_truncation_and_survive_reopen": 48.48,
  "norn-cell suites::value_commitments::historical_receipts_cutoff_and_tamper_refusals_hold": 47.77,
  "norn-cell suites::saved_input::a_call_has_the_same_protection_on_main_and_in_every_fork": 47.76,
  "norn-cell suites::markings::marking_masks_reveal_policies_and_batch_reads_fail_closed": 45.69,
  "norn-cell suites::restore::a_record_this_engine_cannot_read_stops_a_restore_before_it_writes": 45.01,
  "norn-cell::suites cell_host::nightly_host_refusals_are_atomic": 44.7,
  "norn-cell::suites cell_host::admission_across_hosts": 44.19,
  "norn-tests-runtime::suites prose_edits::a_protected_edit_without_the_release_is_refused_alike_for_any_text": 40.78,
  "norn-cell suites::exact_values::rounding_at_each_declared_site_survives_reopen": 39.52,
  "norn-cell suites::saved_input::protection_added_later_covers_calls_already_saved": 38.65,
  "norn-cli::bin/norn local::scenario_tests::confined_runs_compile_inside_the_workspace_and_refuse_escapes": 38.27,
  "norn-api store_share::laws::stores_share_a_fixed_number_of_workers": 37.4,
  "norn-api::suites v2_actions::declassify::a_view_answers_iff_reveal_or_a_granted_declassify_covers_every_salary_read": 37.21,
  "norn-cell suites::saved_input::a_source_is_judged_by_the_fields_it_lists_and_the_fields_its_call_filled": 28.46,
  "norn-cell suites::saved_input::reading_protection_changes_no_stored_row_or_receipt": 28.3,
  "norn-api declared_reads::shared_rules_tests::only_identical_rules_share_a_result_and_it_is_their_own": 27.26,
  "norn-cell suites::saved_input::an_input_used_only_for_an_open_field_stays_open": 25.94,
  "norn-cell::suites v2_blind_cashier::a_repeated_call_returns_its_receipt_and_no_other_call_does": 25.59,
  "norn-cell::suites v2_blind_cashier::blind_cashier_reconciles_without_spill_and_consumes_the_shift_once": 24.31,
  "norn-cell suites::saved_input::a_call_on_a_dropped_type_is_closed_to_everyone": 24.14,
  "norn-cell suites::saved_input::an_input_without_a_known_field_takes_every_touched_mark": 23.82,
  "norn-api::suites read_authority::host_reads_pass_only_the_joint_gate_and_deny_uniformly": 22.91,
  "norn-cell suites::reactive_query::reactive_registry_budgets_and_tombstones_hold": 22.4,
  "norn-authz projected_tests::a_decision_and_its_explanation_are_those_of_all_rules": 22.25,
  "norn-tests-runtime::suites review_acceptance::a_result_is_shown_exactly_when_nothing_marked_went_into_it": 22.2,
  "norn-checker::suites value_flows::earlier_actions_are_named_unless_they_save_their_input_only": 21.16,
  "norn-checker::suites value_flows::copies_are_listed_exactly_where_the_flow_check_would_refuse_them": 20.51,
  "norn-checker::suites v2_extension::confidential_outcome_admits_marked_exact_arithmetic_and_refuses_public_or_untrusted_leaks": 20.44,
  "norn-cell suites::saved_input::a_saved_input_keeps_the_protection_of_the_field_it_fills": 20,
  "norn-cell suites::markings::whether_a_record_is_surely_withheld_does_not_depend_on_the_records_asked_with_it": 19.11,
  "norn-cell suites::saved_input::a_mark_inherited_from_another_row_covers_the_input_that_fills_the_new_one": 18.1,
  "norn-api::suites catalog_counts::a_count_is_the_lists_total_and_an_unlistable_type_has_none": 17.03,
  "norn-cli::bin/norn authoring::base_packs::tests::manifest_base_packs_loads_ts_base_and_refuses_traversal": 16.8,
  "norn-cell suites::saved_input::a_call_without_its_definition_is_closed_to_everyone": 16.76,
  "norn-cli::bin/norn authoring::security_tests::atomic_writes_cannot_cross_links": 15.3,
  "norn-api::suites read_authority::denied_read_documents_do_not_reveal_the_physical_scope": 15.05,
  "norn-checker::suites v2_extension::marked_treasury_writes_require_a_reveal_grant": 14.07,
  "norn-api declared_reads::read_independence_tests::an_independent_type_answers_the_same_for_every_record": 13.46,
  "norn-cell suites::exact_values::a_decimal_beyond_the_engine_range_is_refused_never_rounded": 12.19,
  "norn-api actions::v2::interface_laws::a_generated_edit_stays_in_the_ledger_of_its_record_type": 10.32,
  "norn-api routes::tests::retained_receipt_verifies_iff_receipt_digest_and_sources_are_untouched": 9.85,
  "norn-checker::suites extension_scope::scope_controls_binding_composition_and_receipt": 9.17,
  "norn-cli::bin/norn mcp::tests::mcp_check_source_stops_norn_json_walk_at_workspace_root": 9.16,
  "norn-api store_share::laws::background_turns_take_their_place_and_their_share": 8.23,
  "norn-checker::suites core_units::val_unit_admission_preserves_case_and_system": 7.99,
  "norn-cli::bin/norn authoring::tests::fmt_check_and_write_for_ts": 7.79,
  "norn-api principal::tests::claim_limits_and_reserved_names_are_enforced": 7.31,
  "norn-api principal::tests::tampered_claims_and_signatures_are_indistinguishable": 6.45,
  "norn-cli::bin/norn mcp::tests::mcp_refuses_flag_injection_parent_traversal_and_escaping_paths": 6.01,
  "norn-cli::bin/norn mcp_tools::tests::confined_imports_fold_parent_dirs_within_the_root_and_the_fd_walker_refuses_them": 5,
  "norn-checker::suites carried_markings::an_unreadable_form_never_shows_more_and_only_its_own_change_is_refused": 3.73,
  "norn-api refusal_disclosure::tests::refusal_detail_discloses_only_the_exact_granted_operator_claim": 3.7,
  "norn-tests-core::suites norn_linkage::placeholder_and_oversized_values_are_refused": 3.68,
  "norn-cell suites::quantity_reservations::interleaved_lots_refine_a_scalar_reservation_model": 3.33,
  "norn-checker-wasm::parity writes_native_outputs_for_the_wasm_parity_run": 3.12,
  "norn-cli::bin/norn authoring::security_tests::compile_rejects_bad_manifest_sources_and_symlinks": 3.07,
  "norn-checker setting_dates::tests::a_setting_is_reported_exactly_when_its_rules_would_refuse": 3.06,
  "norn-cli::bin/norn red_team::tests::check_with_red_team_omits_refused_sets_and_enforces_read_policy_over_base_pool": 2.91,
  "norn-checker::suites value_flows::a_typed_value_that_has_to_equal_a_marked_one_is_listed_as_a_copy": 2.84,
  "norn-checker::suites carried_markings::a_marking_on_a_link_field_is_named_once_and_hides_nothing_else": 2.83,
  "norn-tests-runtime::suites norn_testkit::testkit_core_harness_smoke": 2.8,
  "norn-cli::bin/norn authoring::security_tests::typed_base_packs_preserve_receipt_across_relocation_and_source_order": 2.68,
  "norn-checker::suites core_units::val_unit_factor_and_dimension_cannot_be_substituted": 2.67,
  "norn-cli::bin/norn cell::tests::linked_or_oversized_packs_are_refused_not_followed": 2.55,
  "norn-cli::bin/norn introspect::command::tests::cli_out_allows_paths_outside_cwd_while_confined_mode_refuses_escapes": 2.09,
  "norn-checker::suites value_flows::copies_of_derived_fields_are_listed": 2.05,
  "norn-checker v2_ext::action_timers::tests::a_timer_is_refused_exactly_when_its_deadline_reads_a_marked_date": 2.02,
  "norn-api provision::tests::submission_fences_reserved_ids_scope_and_size": 1.71,
  "norn-cli::bin/norn authoring::security_tests::project_receipt_survives_relocation_and_matches_cell_compilation": 1.7,
  "norn-tests-core::suites norn_match::cases::dag_and_report_agree_with_first_match": 1.66,
  "norn-authz by_resource::tests::the_applicable_rules_answer_like_all_rules": 1.62,
  "norn-cli::bin/norn authoring::compile_scope::tests::compile_reads_ancestor_scope_and_emits_project_relative_source_paths": 1.28,
  "norn-kernel action_commit::v2_labels::tests::subtypes_inherit_supertype_laws_and_no_overlap_through_cycle_safe_extends": 1.27,
  "norn-cell::suites cell_host::rollback_and_result_mutants_violate_the_model": 1.1,
  "norn-cli::bin/norn tests::hidden_and_target_entries_are_skipped_while_visible_links_and_specials_refuse": 1.1,
  "norn-cli::bin/norn local::scenario_tests::declared_unique_key_conflict_rolls_back_and_allows_a_new_value": 1.05,
  "norn-cli::bin/norn authoring::security_tests::resting_paths_preserve_deadlocks_and_linear_discharges": 1.01,
  "norn-cli::bin/norn authoring::compile_scope::tests::domains_without_a_timezone_take_the_project_timezone": 0.98,
  "norn-cli::bin/norn mcp_tools::tests::every_advertised_argument_round_trips_through_its_clap_argument": 0.89,
  "norn-cli::bin/norn local::tests::load_packs_preserves_layers_refuses_duplicate_base_and_shares_budget": 0.85,
  "norn-checker::suites quantity_ledger_properties::generated_balanced_packs_match_independent_oracle": 0.81,
  "norn-cell suites::marked_links::entities_alone_state_the_same_markings": 0.72,
  "norn-checker::suites carried_markings::a_type_carries_every_marking_it_reaches_and_loses_none": 0.7,
  "norn-cell::suites vopr::vopr_seeded_simulation_meets_all_floors": 0.65,
  "norn-api::suites live_updates::a_waiting_page_reads_less_the_longer_it_waits": 0.63,
  "norn-checker::suites quantity_ledger_properties::coefficient_constant_unit_and_layer_mutations_fail_closed": 0.62,
  "norn-canonical direct_equivalence::arbitrary_values_agree": 0.61,
  "norn-cli::bin/norn authoring::security_tests::ancestor_search_fails_closed_on_depth_limit_and_non_regular_manifest": 0.58,
  "norn-tests-core::suites norn_core::soundness::admitted_programs_are_sound": 0.56,
  "norn-cli::bin/norn authoring::security_tests::project_layout_is_checked_before_source_and_artifact_admission": 0.54,
  "norn-api principal::tests::signed_tokens_match_the_role_and_accountability_model": 0.53,
  "norn-mc explore::generated::generated_models_agree_across_search_reference_and_reduction": 0.52,
  "norn-kernel action_commit::v2_labels::tests::declassify_respects_severity_and_role_less_reveals_grant_nothing": 0.51,
  "norn-cli::bin/norn cell_source::tests::resolves_manifest_targets_and_refuses_missing_fields_and_raw_secrets": 0.5,
  "norn-api::suites live_updates::a_waiting_page_hears_so_at_every_pulse_and_again_when_it_is_current": 0.49,
  "norn-api::suites marked_links::a_marked_type_is_named_with_every_link_it_can_have": 0.49,
  "norn-cli::bin/norn mcp::tests::serve_recovers_after_oversized_and_invalid_utf8_lines": 0.46,
  "norn-cli::bin/norn authoring::security_tests::project_qualified_pins_use_declared_fields_without_importing_locals": 0.41,
  "norn-cli::bin/norn authoring::security_tests::reversed_project_sources_preserve_receipt_and_shared_provenance": 0.4,
  "norn-authz access_analysis::tests::analysis_agrees_with_the_cedar_pdp_across_role_scope_relation_and_deny_matrices": 0.38,
  "norn-checker::suites quantity_ledger_properties::unsafe_parameter_bounds_that_overflow_the_oracle_are_refused": 0.37,
  "norn-cell suites::sql_engine::sql_engine_transactions_identifiers_and_limits_hold": 0.36,
  "norn-cli::bin/norn check_render::tests::rule_budget_warnings_include_actions_and_invariants_without_refusing_possible_inputs": 0.36,
  "norn-cli::bin/norn authoring::security_tests::invocation_budget_is_shared": 0.32,
  "norn-api::suites live_updates::a_read_that_keeps_moving_sends_nothing_and_loses_no_change": 0.3,
  "norn-api::suites live_updates::a_writer_is_caught_up_only_with_every_own_change_shown": 0.3,
  "norn-cell suites::markings::subject_keys_declassification_lineage_and_restore_hold": 0.29,
  "norn-cell shown_seal::tests::a_seal_opens_only_unchanged_for_the_same_purpose_and_binding": 0.28,
  "norn-api::suites live_updates::every_screen_equals_a_fresh_read_and_never_shows_a_hidden_value": 0.26,
  "norn-cli::bin/norn cell::tests::oracle_plan_and_apply_send_one_snapshot_with_exact_numbers": 0.26,
  "norn-authz projected_tests::synchronous_writer_schema_conjuncts_and_unbound_refusal": 0.24,
  "norn-cli::bin/norn authoring::security_tests::shared_imports_resolve_qualified_pins_before_lowering_actions": 0.23,
  "norn-cli::bin/norn cell::tests::directory_listing_memory_is_bounded_while_enumerating": 0.22,
  "norn-api::suites live_updates::a_screen_that_returns_during_a_moving_read_is_not_told_its_answer_is_current": 0.19,
  "norn-authoring compiler::v2::tests::fixtures_lower_to_golden_payloads_and_probes_under_any_tool_root": 0.19,
  "norn-api object_routes::lineage::tests::a_closed_result_is_listed_the_same_whatever_it_was": 0.18,
  "norn-canonical direct_equivalence::typed_shapes_take_the_direct_path_and_agree": 0.18,
  "norn-checker::suites quantity_ledger_properties::cross_leg_prefix_overflow_is_rejected_by_production_and_independent_oracle": 0.18,
  "norn-ir::suites v2_contracts::every_v2_contract_roundtrips_canonically_and_has_a_schema": 0.18,
  "norn-tests-core::suites norn_linkage::normalizers_are_idempotent_and_utf8_safe": 0.18,
  "norn-authz principal_inputs_tests::principal_inputs_resolve_by_scope_role_and_delegation": 0.17,
  "norn-tests-core::suites norn_linkage::score_is_deterministic": 0.17,
  "norn-api provision::tests::kernel_model_refuses_a_supertype_outside_the_subtype_scope": 0.14,
  "norn-api::suites live_updates::a_read_that_asks_for_marks_is_not_followed": 0.14,
  "norn-checker::suites quantity_ledger::shared_fixture_cases_enforce_unit_and_layer_partitioning": 0.14,
  "norn-cli::bin/norn local::tests::token_files_admit_only_owner_only_single_line_secrets": 0.14,
  "norn-checker posting::tests::permuting_postings_preserves_exact_state_and_verdict": 0.13,
  "norn-cli::bin/norn check_render::tests::grades_sidecar_rendering_reflects_refusal_counts_and_receipt": 0.13,
  "norn-tests-core::suites norn_linkage::iban_checksum_rejects_single_digit_tamper": 0.13,
  "norn-api authz::tests::host_read_grant_does_not_supply_kernel_action_or_disclosure_grants": 0.12,
  "norn-canonical::suites map_order::canonical_json_of_sorts_keys_regardless_of_insertion_order": 0.12,
  "norn-cell::suites dpor_cell_interleavings::dpor_matches_naive_dependency_orders": 0.12,
  "norn-cli::bin/norn local::tests::bind_auth_config_systemd_units_and_bare_dev_discovers_an_app_root": 0.12,
  "norn-tests-core::suites norn_linkage::edit_similarity_matches_the_recursive_definition": 0.12,
  "norn-tests-core::suites norn_linkage::invalid_needs_two_disclosed_values": 0.12,
  "norn-api::suites host_perimeter::unauthorized_reason_projection_is_independent_of_secret": 0.11,
  "norn-checker ifc::v2::lattice::tests::lattice_agrees_with_the_v1_label_order_and_joins_least_upper_bounds": 0.11,
  "norn-cli::bin/norn authoring::base_packs::tests::shadowed_v2_interface_stubs_are_stripped_iff_in_base_and_synthesized": 0.11,
  "norn-tests-core::suites norn_linkage::hidden_equals_missing": 0.11,
  "norn-api object_routes::lineage::tests::a_history_is_a_function_of_the_visible_values": 0.1,
  "norn-cell history_selection::tests::selection_equals_rebuild_and_later_knowledge_preserves_old_answer": 0.1,
  "norn-checker::suites carried_markings::a_change_is_excused_only_from_what_was_already_installed": 0.1,
  "norn-tests-core::suites norn_linkage::score_is_symmetric": 0.1,
  "norn-api kernel_set::accepted::tests::advice_of_an_unfinished_analysis_is_never_kept": 0.09,
  "norn-api::suites host_perimeter::scope_refusal_payload_is_independent_of_physical_scope": 0.09,
  "norn-api::suites live_updates::a_newcomer_waits_at_the_door_however_many_never_sign_in": 0.09,
  "norn-authz tests::pdp::wildcard_grants_and_requests_and_orgless_catalogs_refuse": 0.09,
  "norn-authz tests::relations_and_hostile_role_ids_enforce_projected_semantics": 0.09,
  "norn-canonical tests::parse_serialize_parse_is_stable": 0.09,
  "norn-tests-core::suites norn_datalog::contract::signed_recursion_agrees_with_cycle_model": 0.09,
  "norn-api authz::tests::result_authority_requires_policy_scope_and_identity": 0.08,
  "norn-api object_routes::activity::tests::every_round_takes_the_next_keys_with_their_newest_and_oldest_version": 0.08,
  "norn-cli::bin/norn cell::tests::credentials_and_proxy_follow_transport_policy": 0.08,
  "norn-cell outbox_generations::tests::outcome_match_property": 0.07,
  "norn-api::suites host_perimeter::scope_keys_are_injective": 0.06,
  "norn-cli::bin/norn local::tests::percent_decoding_keeps_literal_plus_in_paths_and_spaces_in_queries": 0.06,
  "norn-tests-core::suites norn_linkage::evidence_never_repeats_a_value": 0.06,
  "norn-tests-core::suites norn_linkage::unsound_profiles_are_refused": 0.06,
  "norn-api seen::tests::a_mark_reads_back_only_for_its_own_number_of_fields": 0.05,
  "norn-cell::suites dpor_cell_interleavings::dpor_link_cardinality_to_one_and_from_one_interleavings": 0.05,
  "norn-cli::bin/norn local::tests::scenario_assert_preserves_exact_decimals_and_distinguishes_numeric_strings": 0.05,
  "norn-tests-core::suites norn_linkage::arabic_latin_blocking_key_links_transliterations": 0.05,
  "norn-api actions::v2::native::review::tests::an_accepted_code_reads_back_whole_or_not_at_all": 0.04,
  "norn-api view_routes::opening::tests::tries_end_at_the_shared_limit_and_small_openings_keep_all_of_them": 0.04,
  "norn-api::suites live_updates::only_a_read_that_moved_is_held_back": 0.04,
  "norn-cell outbox_generations::tests::restore_fence_text_roundtrip_property": 0.04,
  "norn-cell suites::marked_links::held_storage_chains_are_the_ones_of_each_version": 0.04,
  "norn-checker entity_instance::declared_rounding_tests::val_round_materialization_is_idempotent_and_bounds_use_stored_value": 0.04,
  "norn-cli::bin/norn local::suggest::tests::suggestions_respect_distance_and_case": 0.04,
  "norn-kernel limits::tests::envelope_bytes_and_slice_meter_enforce_bounds_and_sticky_refusal": 0.04,
  "norn-tests-core::suites norn_datalog::exec::recursion_and_negation_agree_with_graph_search": 0.04,
  "norn-tests-core::suites norn_linkage::spelling_variants_normalize_alike": 0.04,
  "norn-authz projected_tests::entitlement_grantee_types_are_typed_and_distinct": 0.03,
  "norn-canonical direct_equivalence::strings_are_written_as_one_character_at_a_time": 0.03,
  "norn-canonical number::tests::accepts_exactly_the_finite_literals_serde_json_reads": 0.03,
  "norn-checker property_codec::tests::val_exact_decimal_codec_is_idempotent": 0.03,
  "norn-checker red_team::sod::shortest_sensitive_path_stays_in_its_lifecycle_and_terminates_on_cycles": 0.03,
  "norn-checker::suites weighted_goal::live_weights_stay_inside_their_bounds_and_score_exactly": 0.03,
  "norn-cli::bin/norn authoring::security_tests::bounded_json_matches_canonical_bytes": 0.03,
  "norn-ir labels::tests::later_layers_win_per_locale_and_no_locale_is_lost": 0.03,
  "norn-kernel limits::tests::admitted_engine_release_agrees_with_window_order": 0.03,
  "norn-cell suites::kept_counts::a_turn_does_more_portions_only_after_a_long_wait": 0.03,
  "norn-api actions::timers::tests::laws::only_a_missing_permission_is_held": 0.02,
  "norn-authoring compiler::canonical::tests::canonical_forms_agree_and_integers_admit_the_js_safe_range": 0.02,
  "norn-authoring compiler::v2::client::render_client_refuses_unsafe_names_renders_an_empty_module_and_types_refusals": 0.02,
  "norn-cell engine_release::tests::engine_release_admit_and_export_delegate_to_verified_kernel_gate": 0.02,
  "norn-cell engine_release::tests::engine_release_missing_version_and_stamp_format_parity": 0.02,
  "norn-cell::suites dpor_cell_interleavings::dpor_opposite_acyclic_edges_have_both_winners": 0.02,
  "norn-checker exact_rational::tests::exact_rational_matches_the_wide_integer_oracle": 0.02,
  "norn-checker red_team::sod::v2_guard::tests::only_a_matching_creator_comparison_that_refuses_equality_is_credited": 0.02,
  "norn-cli::bin/norn local::tests::nothing_arrives_after_signing_out_between_two_messages_of_a_batch": 0.02,
  "norn-ir::suites artifact_governance::every_authority_bearing_kind_requires_governed_approval_and_activation": 0.02,
  "norn-ir::suites limit_profile::value_limits_enforce_defaults_overrides_and_hard_ceilings": 0.02,
  "norn-kernel action_commit::replay_refuses_a_deleted_call_record": 0.02,
  "norn-kernel action_commit::v2_lcwa::tests::coverage_closes_only_native_or_fresh_matching_envelopes": 0.02,
  "norn-kernel::suites outbox_ledger::ledger_transitions_preserve_prior_generations_and_fences": 0.02,
  "norn-tests-core::suites norn_projections::sqlite_ddl::a_wide_type_overflows_into_one_json_column": 0.02,
  "norn-cert tests::farkas_verdict_matches_exact_rational_reference": 0.01,
  "norn-cert tests::finite_enumeration_matches_pointwise_reference": 0.01,
  "norn-cli::bin/norn authoring::security_tests::distinct_paths_with_one_display_name_never_silently_discard_a_source": 0.01,
  "norn-cli::bin/norn authoring::security_tests::project_layout_names_every_separate_stack_file": 0.01,
  "norn-ir exact_sum::tests::full_width_cancellation_and_minimum_result": 0.01,
  "norn-ir::suites runtime_values::binary_conversion_never_reparses_through_serde_json": 0.01,
  "norn-ir::suites runtime_values::fact_changes_decode_exactly_and_refuse_foreign_members_even_when_null": 0.01,
  "norn-ir::suites runtime_values::golden_decimals_are_exact_and_canonical": 0.01,
  "norn-ir::suites v2_contracts::exact_core_integer_roundtrips_through_the_envelope_tree": 0.01,
  "norn-ir::suites v2_contracts::idx_vec_hands_out_dense_ids_with_checked_reads": 0.01,
  "norn-kernel action_commit::v2_lcwa::tests::aggregates_are_exact_only_when_closed": 0.01,
  "norn-kernel action_commit::v2_lcwa::tests::kleene_tables_are_strong_k3_and_monotone_in_information": 0.01,
  "norn-kernel action_commit::v2_lcwa::tests::watermark_closes_iff_filter_matches_and_lag_is_within_bound": 0.01,
  "norn-kernel action_commit::v2_lcwa::tests::write_laws_admit_only_known_true": 0.01,
  "norn-kernel world::outbox::tests::reachable_rows_claim_each_generation_at_most_once_and_never_behind_a_fence": 0.01,
  "norn-projections::suites cedar::inheritance_catalog_refs_links_and_actions_project_deterministically": 0.01,
  "norn-projections::suites cedar::principal_attribute_projection_emits_only_safe_typed_actor_fields": 0.01,
  "norn-projections::suites sqlite_ddl::a_wide_type_overflows_into_one_json_column": 0.01,
  "norn-projections::suites sqlite_ddl::ascii_case_equivalent_physical_names_fail_closed": 0.01,
  "norn-projections::suites sqlite_ddl::property_columns_are_prefixed_and_the_logical_rendering_keeps_raw_ids": 0.01,
  "norn-tests-core::suites norn_datalog::exec::graph_reachability_refuses_exactly_past_the_walk_charge": 0.01,
  "norn-tests-core::suites norn_projections::cedar::inheritance_catalog_refs_links_and_actions_project_deterministically": 0.01,
  "norn-tests-core::suites norn_projections::cedar::principal_attribute_projection_emits_only_safe_typed_actor_fields": 0.01,
  "norn-tests-core::suites norn_projections::sqlite_ddl::ascii_case_equivalent_physical_names_fail_closed": 0.01,
  "norn-tests-core::suites norn_projections::sqlite_ddl::property_columns_are_prefixed_and_the_logical_rendering_keeps_raw_ids": 0.01,
  "norn-ir::suites runtime_values::a_pointer_selects_an_array_item_only_by_an_rfc_6901_index": 0,
  "norn-kernel world::outbox::tests::every_state_event_pair_keeps_the_step_laws": 0,
}

const CHILD_ENV_STRIP_PREFIXES = [
  "GITHUB_",
  "ACTIONS_",
  "RUNNER_",
  "AWS_",
  "NORN_MBX_",
  "NORN_SCCACHE_",
  "OIDC_",
  "NORN_MUTANTS_",
]

const CHILD_ENV_STRIP_EXACT = new Set([
  "GITHUB_TOKEN",
  "GH_TOKEN",
  "NODE_AUTH_TOKEN",
  "NPM_TOKEN",
  "CARGO_REGISTRY_TOKEN",
])

export interface CompiledHeavyTest {
  readonly id: string
  readonly binaryId: string
  readonly packageName: string
  readonly kind: "lib" | "bin" | "test" | "other"
  readonly binaryName: string
  readonly testName: string
  readonly declaredBaseCases: number | null
}

export interface PlannedTestSlice {
  readonly sliceId: string
  readonly testId: string
  readonly binaryId: string
  readonly packageName: string
  readonly kind: "lib" | "bin" | "test" | "other"
  readonly binaryName: string
  readonly testName: string
  readonly sliceIndex: number
  readonly sliceCount: number
  readonly plannedCases: number
  readonly totalCases: number
  readonly estSec: number
}

export interface ShardPlanEntry {
  readonly shard: number
  readonly unslicedTests: readonly CompiledHeavyTest[]
  readonly slices: readonly PlannedTestSlice[]
}

export interface DeepPropertyManifest {
  readonly schemaVersion: 2
  readonly commitSha: string
  readonly buildSeconds: number
  readonly buildWorkspaceDir: string
  readonly profile: string
  readonly debugAssertionsVerified: boolean
  readonly overflowChecksVerified: boolean
  readonly shardCount: number
  readonly totalTests: number
  readonly totalUnslicedTests: number
  readonly totalSlicedTests: number
  readonly totalSlices: number
  readonly shards: readonly ShardPlanEntry[]
}

export interface JunitTimingEntry {
  readonly id: string
  readonly status: "passed" | "failed" | "skipped"
  readonly durationSeconds: number | null
}

export interface PublicPassedTiming {
  readonly id: string
  readonly durationSeconds: number | null
  readonly declaredBaseCases: number | null
}

export interface PublicSliceResult {
  readonly sliceId: string
  readonly testId: string
  readonly sliceIndex: number
  readonly sliceCount: number
  readonly plannedCases: number
  readonly requestedCases: number
  readonly seedCommitment: string
  readonly matchedTests: number
  readonly exitCode: number
  readonly junitValid: boolean
  readonly softTimedOut: boolean
  readonly durationSeconds: number | null
}

export interface PrivateSliceRunRecord {
  readonly sliceId: string
  readonly testId: string
  readonly sliceIndex: number
  readonly sliceCount: number
  readonly plannedCases: number
  readonly requestedCases: number
  readonly seed: string
  readonly seedCommitment: string
  readonly matchedTests: number
  readonly exitCode: number
  readonly softTimedOut: boolean
  readonly cleanupFailed: boolean
  readonly junitValid: boolean
  readonly junitError: string | null
  readonly wallSeconds: number
  readonly outcomes: readonly JunitTimingEntry[]
  readonly junitXml: string | null
  readonly logTail: string
}

export interface PublicShardResult {
  readonly schemaVersion: 2
  readonly shard: number
  readonly shardCount: number
  readonly commitSha: string
  readonly runId: string
  readonly exitCode: number
  readonly softTimedOut: boolean
  readonly junitValid: boolean
  readonly wallSeconds: number
  readonly minFreeDiskMiB?: number | null
  readonly expectedBulkCount: number
  readonly executedBulkCount: number
  readonly passedBulkCount: number
  readonly failedBulkCount: number
  readonly skippedBulkCount: number
  readonly missingBulkCount: number
  readonly duplicateBulkCount: number
  readonly unexpectedBulkCount: number
  readonly expectedSliceCount: number
  readonly executedSliceCount: number
  readonly passedSliceCount: number
  readonly failedSliceCount: number
  readonly missingSliceCount: number
  readonly duplicateSliceCount: number
  readonly invalidSliceCount: number
  readonly recordedFailureCount: number
  readonly exactShardCoverageOk: boolean
  readonly timingsRedacted: boolean
  readonly passedTimings: readonly PublicPassedTiming[]
  readonly sliceResults: readonly PublicSliceResult[]
  readonly privateReport: {
    readonly filename: string
    readonly format: string
    readonly alg: string
    readonly keyFingerprint: string
    readonly sha256: string
    readonly bytes: number
  }
}

export interface PrivateShardReport {
  readonly schemaVersion: 2
  readonly shard: number
  readonly shardCount: number
  readonly commitSha: string
  readonly runId: string
  readonly exitCode: number
  readonly softTimedOut: boolean
  readonly cleanupFailed: boolean
  readonly junitValid: boolean
  readonly wallSeconds: number
  readonly bulk: {
    readonly expectedIds: readonly string[]
    readonly missingIds: readonly string[]
    readonly duplicateIds: readonly string[]
    readonly unexpectedIds: readonly string[]
    readonly exitCode: number
    readonly softTimedOut: boolean
    readonly cleanupFailed: boolean
    readonly junitValid: boolean
    readonly junitError: string | null
    readonly wallSeconds: number
    readonly outcomes: readonly JunitTimingEntry[]
    readonly junitXml: string | null
    readonly logTail: string
  }
  readonly slices: readonly PrivateSliceRunRecord[]
}

export interface ShardAttemptEntry {
  readonly attempt: number
  readonly result: PublicShardResult
  readonly privateReportError?: string | null
}

export interface VerifiedDeepPropertyReport {
  readonly ok: boolean
  readonly commitSha: string
  readonly runId: string
  readonly buildSeconds: number
  readonly maxShardWallSeconds: number
  readonly profile: string
  readonly debugAssertionsVerified: boolean
  readonly overflowChecksVerified: boolean
  readonly totalExpectedTests: number
  readonly totalExpectedBulk: number
  readonly totalExecutedBulk: number
  readonly totalPassedBulk: number
  readonly totalFailedBulk: number
  readonly totalSkippedBulk: number
  readonly totalMissingBulk: number
  readonly totalDuplicateBulk: number
  readonly totalUnexpectedBulk: number
  readonly totalExpectedSlices: number
  readonly totalExecutedSlices: number
  readonly totalPassedSlices: number
  readonly totalFailedSlices: number
  readonly redactedShards: readonly number[]
  readonly shards: readonly {
    readonly shard: number
    readonly attempt: number
    readonly priorAttemptsChecked: number
    readonly expectedBulkCount: number
    readonly executedBulkCount: number
    readonly passedBulkCount: number
    readonly failedBulkCount: number
    readonly expectedSliceCount: number
    readonly executedSliceCount: number
    readonly passedSliceCount: number
    readonly failedSliceCount: number
    readonly exactShardCoverageOk: boolean
    readonly timingsRedacted: boolean
    readonly softTimedOut: boolean
    readonly junitValid: boolean
    readonly wallSeconds: number
    readonly minFreeDiskMiB: number | null
    readonly exitCode: number
  }[]
  readonly passedRankedTests: readonly PublicPassedTiming[]
  readonly passedSliceTimings: readonly PublicSliceResult[]
  readonly errors: readonly string[]
}

export interface SoftTimeoutRunResult {
  readonly exitCode: number
  readonly softTimedOut: boolean
  readonly escalatedToTerm: boolean
  readonly escalatedToKill: boolean
  readonly cleanupFailed: boolean
}

export function sanitizeMeasurementChildEnv(
  env: Readonly<Record<string, string | undefined>>,
): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) continue
    if (CHILD_ENV_STRIP_EXACT.has(key)) continue
    if (CHILD_ENV_STRIP_PREFIXES.some(prefix => key.startsWith(prefix))) continue
    out[key] = value
  }
  return out
}

export function buildBulkUnslicedChildEnv(
  baseEnv: Readonly<Record<string, string | undefined>>,
  fixtureDir: string,
  cases = DEFAULT_HEAVY_CASES,
): Record<string, string> {
  const clean = sanitizeMeasurementChildEnv(baseEnv)
  delete clean.HEGEL_SEED
  clean.NORN_UPSTREAM_FIXTURE_DIR = fixtureDir
  clean.NORN_TEST_TIER = "heavy"
  clean.HEGEL_TEST_CASES = String(cases)
  clean.PROPTEST_CASES = String(cases)
  clean.PROPTEST_DISABLE_FAILURE_PERSISTENCE = "1"
  return clean
}

export function buildSliceChildEnv(
  baseEnv: Readonly<Record<string, string | undefined>>,
  fixtureDir: string,
  plannedCases: number,
  seed: string,
): Record<string, string> {
  const clean = sanitizeMeasurementChildEnv(baseEnv)
  clean.NORN_UPSTREAM_FIXTURE_DIR = fixtureDir
  clean.NORN_TEST_TIER = "heavy"
  clean.HEGEL_TEST_CASES = String(plannedCases)
  clean.PROPTEST_CASES = String(plannedCases)
  clean.HEGEL_SEED = seed
  clean.PROPTEST_DISABLE_FAILURE_PERSISTENCE = "1"
  return clean
}

export function generateRandomSliceSeed(): string {
  const buf = randomBytes(8)
  let value = buf.readBigUInt64BE(0)
  if (value === 0n) value = 1n
  return value.toString(10)
}

export function extractTestPackageOverrides(cargoToml: string): readonly string[] {
  return [...cargoToml.matchAll(/^\[profile\.test\.package\.([A-Za-z0-9_-]+)\]$/gm)].map(m => m[1]!)
}

export function verifyCargoTomlNightlyTestOverrides(cargoToml: string): readonly string[] {
  const errors: string[] = []
  const overrides = extractTestPackageOverrides(cargoToml)
  if (overrides.length === 0) {
    errors.push("Cargo.toml has no [profile.test.package.<pkg>] overrides to verify")
    return errors
  }
  for (const pkg of overrides) {
    const escaped = pkg.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
    const match = new RegExp(`^\\[profile\\.nightly-test\\.package\\.${escaped}\\]\\n([^\\[]*)`, "m").exec(cargoToml)
    if (!match) {
      errors.push(`Cargo.toml missing [profile.nightly-test.package.${pkg}] override`)
      continue
    }
    const body = match[1]!
    if (!/\bopt-level\s*=\s*2\b/.test(body)) {
      errors.push(`Cargo.toml [profile.nightly-test.package.${pkg}] must set opt-level = 2`)
    }
    if (/\bdebug-assertions\s*=\s*false\b/.test(body)) {
      errors.push(`Cargo.toml [profile.nightly-test.package.${pkg}] must not disable debug-assertions`)
    }
    if (/\boverflow-checks\s*=\s*false\b/.test(body)) {
      errors.push(`Cargo.toml [profile.nightly-test.package.${pkg}] must not disable overflow-checks`)
    }
  }
  return errors
}

export function verifyArchiveBuildProfileFlags(
  verboseOutput: string,
  overriddenPackages: readonly string[],
): readonly string[] {
  const errors: string[] = []
  const lines = verboseOutput.split("\n")
  for (const pkg of overriddenPackages) {
    const crateName = pkg.replaceAll("-", "_")
    const pattern = new RegExp(`Running \`.*rustc .*--crate-name ${crateName}(?: |$)`)
    const matching = lines.filter(line => pattern.test(line))
    if (matching.length === 0) {
      errors.push(`archive build verbose log missing rustc invocation for overridden workspace crate ${pkg}`)
      continue
    }
    for (const line of matching) {
      if (!line.includes("-C opt-level=2")) {
        errors.push(`archive build compiled ${pkg} without -C opt-level=2`)
      }
      if (!line.includes("-C debug-assertions=on")) {
        errors.push(`archive build compiled ${pkg} without -C debug-assertions=on`)
      }
      if (line.includes("-C overflow-checks=off") || line.includes("-C overflow-checks=n")) {
        errors.push(`archive build compiled ${pkg} with overflow-checks disabled`)
      }
    }
  }
  return errors
}

function maskCommentsAndStrings(source: string): string {
  const out: string[] = []
  let i = 0
  while (i < source.length) {
    const ch = source[i]!
    const next = i + 1 < source.length ? source[i + 1]! : ""
    if (ch === "/" && next === "/") {
      out.push("  ")
      i += 2
      while (i < source.length) {
        const cur = source[i]!
        if (cur === "\n") {
          out.push("\n")
          i += 1
          break
        }
        out.push(" ")
        i += 1
      }
      continue
    }
    if (ch === "/" && next === "*") {
      out.push("  ")
      i += 2
      while (i < source.length) {
        const cur = source[i]!
        if (cur === "*" && i + 1 < source.length && source[i + 1] === "/") {
          out.push("  ")
          i += 2
          break
        }
        out.push(cur === "\n" ? "\n" : " ")
        i += 1
      }
      continue
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      const quote = ch
      out.push(" ")
      i += 1
      while (i < source.length) {
        const cur = source[i]!
        if (cur === "\\" && i + 1 < source.length) {
          out.push(source[i + 1] === "\n" ? " \n" : "  ")
          i += 2
          continue
        }
        if (cur === quote) {
          out.push(" ")
          i += 1
          break
        }
        out.push(cur === "\n" ? "\n" : " ")
        i += 1
      }
      continue
    }
    out.push(ch)
    i += 1
  }
  return out.join("")
}

export function findUnexecutedRunMainCallsInSource(filePath: string, source: string): readonly string[] {
  const masked = maskCommentsAndStrings(source)
  const errors: string[] = []
  const pattern = /\brunMain\s*\(/g
  for (const match of masked.matchAll(pattern)) {
    const idx = match.index ?? 0
    const before = masked.slice(Math.max(0, idx - 64), idx)
    if (/\bfunction\s+$/.test(before)) continue
    if (/\b(?:Effect\.runPromise|Effect\.runPromiseExit|Effect\.runFork)\s*\(\s*$/.test(before)) continue
    const line = masked.slice(0, idx).split("\n").length
    errors.push(`${filePath}:${line}: unexecuted runMain call (must be passed to Effect.runPromise)`)
  }
  return errors
}

export function findUnexecutedRunMainCallsInDir(scriptsDir: string): readonly string[] {
  const errors: string[] = []
  const stack = [scriptsDir]
  while (stack.length > 0) {
    const cur = stack.pop()!
    let entries
    try {
      entries = readdirSync(cur, { withFileTypes: true })
    } catch {
      continue
    }
    for (const entry of entries) {
      const full = join(cur, entry.name)
      if (entry.isDirectory()) {
        if (entry.name === "node_modules" || entry.name === ".git") continue
        stack.push(full)
      } else if (entry.isFile() && entry.name.endsWith(".ts") && !entry.name.endsWith(".test.ts")) {
        const src = readFileSync(full, "utf8")
        errors.push(...findUnexecutedRunMainCallsInSource(full, src))
      }
    }
  }
  return errors
}

export function sampleFreeDiskMiB(path: string): number | null {
  try {
    const st = statfsSync(path)
    return Math.floor((Number(st.bavail) * Number(st.bsize)) / (1024 * 1024))
  } catch {
    return null
  }
}

export function commitSliceSeed(seed: string): string {
  return createHash("sha256")
    .update(`norn-deep-property-seed-commit/v1:${seed}`, "utf8")
    .digest("hex")
}

export function buildUnitNextestConfig(baseNextestToml: string, storeRelDir: string): string {
  const lines = baseNextestToml.split("\n")
  const filtered: string[] = []
  let inStore = false
  for (const line of lines) {
    const trimmed = line.trim()
    if (/^\[/.test(trimmed)) {
      inStore = trimmed === "[store]"
      if (inStore) continue
    }
    if (inStore) continue
    filtered.push(line)
  }
  return `[store]\ndir = "${storeRelDir}"\n\n${filtered.join("\n")}`
}

export function findJunitXmlPath(cwd: string, storeRelDir: string, extractDir: string): string | null {
  const candidates = [
    join(cwd, storeRelDir, "ci", "junit.xml"),
    join(extractDir, storeRelDir, "ci", "junit.xml"),
    join(extractDir, "target", "nextest", "ci", "junit.xml"),
    join(extractDir, "nextest", "ci", "junit.xml"),
  ]
  for (const candidate of candidates) {
    if (isRegularFile(candidate)) return candidate
  }
  return null
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function quoteFilterValue(raw: string): string {
  return raw.replaceAll("\\", "\\\\").replaceAll(")", "\\)")
}

function singleTestPredicate(t: Pick<CompiledHeavyTest, "packageName" | "kind" | "binaryName" | "testName">): string {
  const pkg = `package(=${quoteFilterValue(t.packageName)})`
  const test = `test(=${quoteFilterValue(t.testName)})`
  if (t.kind === "lib") return `(${pkg} & kind(lib) & ${test})`
  if (t.kind === "bin") return `(${pkg} & kind(bin) & binary(=${quoteFilterValue(t.binaryName)}) & ${test})`
  if (t.kind === "test") return `(${pkg} & kind(test) & binary(=${quoteFilterValue(t.binaryName)}) & ${test})`
  return `(${pkg} & binary(=${quoteFilterValue(t.binaryName)}) & ${test})`
}

export function buildShardFilterExpr(
  tests: readonly Pick<CompiledHeavyTest, "packageName" | "kind" | "binaryName" | "testName">[],
): string {
  if (tests.length === 0) return "none()"
  return tests.map(singleTestPredicate).join(" | ")
}

export function parseNextestListJson(
  raw: unknown,
  declaredBudgets: ReadonlyMap<string, number>,
): readonly CompiledHeavyTest[] {
  if (!isPlainObject(raw) || !isPlainObject(raw["rust-suites"])) {
    throw new Error("nextest list JSON missing rust-suites object")
  }
  const suites = raw["rust-suites"] as Record<string, unknown>
  const out: CompiledHeavyTest[] = []
  for (const [suiteKey, suiteVal] of Object.entries(suites)) {
    if (!isPlainObject(suiteVal)) continue
    const binaryId = typeof suiteVal["binary-id"] === "string" ? suiteVal["binary-id"] : suiteKey
    const packageName = typeof suiteVal["package-name"] === "string" ? suiteVal["package-name"] : ""
    const binaryName = typeof suiteVal["binary-name"] === "string" ? suiteVal["binary-name"] : ""
    const rawKind = typeof suiteVal["kind"] === "string" ? suiteVal["kind"] : "other"
    const kind: CompiledHeavyTest["kind"] =
      rawKind === "lib" || rawKind === "bin" || rawKind === "test" ? rawKind : "other"
    const testcases = suiteVal["testcases"]
    if (!isPlainObject(testcases)) continue
    for (const [testName, meta] of Object.entries(testcases)) {
      if (!isPlainObject(meta)) continue
      if (meta.ignored === true) continue
      const matchObj = meta["filter-match"]
      if (isPlainObject(matchObj) && matchObj.status !== "matches") continue
      const id = `${binaryId} ${testName}`
      const declaredBaseCases =
        declaredBudgets.get(id) ?? declaredBudgets.get(`${packageName} ${testName}`) ?? null
      out.push({
        id,
        binaryId,
        packageName,
        kind,
        binaryName,
        testName,
        declaredBaseCases,
      })
    }
  }
  out.sort((a, b) => a.id.localeCompare(b.id))
  return out
}

function simulate4CoreMakespan(durationsSec: readonly number[]): number {
  const cores = [0, 0, 0, 0]
  for (const d of [...durationsSec].sort((a, b) => b - a)) {
    let best = 0
    for (let i = 1; i < cores.length; i++) {
      if (cores[i]! < cores[best]!) best = i
    }
    cores[best]! += d
  }
  return Math.max(...cores)
}

export function planShardsAndSlices(
  tests: readonly CompiledHeavyTest[],
  shardCount: number,
  sliceSpecs: readonly HeavyTestSliceSpec[] = HEAVY_TEST_SLICE_SPECS,
  weightByTestId: Readonly<Record<string, number>> = ESTIMATED_TEST_WEIGHT_SECONDS,
): readonly ShardPlanEntry[] {
  if (shardCount < 1) throw new Error(`shardCount must be >= 1, got ${shardCount}`)
  const byId = new Map<string, CompiledHeavyTest>()
  for (const t of tests) {
    if (byId.has(t.id)) throw new Error(`duplicate compiled test id: ${t.id}`)
    byId.set(t.id, t)
  }

  const sliceSpecById = new Map<string, HeavyTestSliceSpec>()
  for (const spec of sliceSpecs) {
    if (sliceSpecById.has(spec.id)) {
      throw new Error(`duplicate slice spec for test: ${spec.id}`)
    }
    if (!byId.has(spec.id)) {
      throw new Error(`configured sliced test not found in compiled heavy inventory: ${spec.id}`)
    }
    if (!Number.isInteger(spec.slices) || spec.slices < 2) {
      throw new Error(`slice spec ${spec.id} must have slices >= 2, got ${spec.slices}`)
    }
    if (!Number.isInteger(spec.totalCases) || spec.totalCases <= 0 || spec.totalCases % spec.slices !== 0) {
      throw new Error(`slice spec ${spec.id} totalCases (${spec.totalCases}) must divide evenly by slices (${spec.slices})`)
    }
    sliceSpecById.set(spec.id, spec)
  }

  const shardSlices: PlannedTestSlice[][] = Array.from({ length: shardCount }, () => [])
  const shardBulk: CompiledHeavyTest[][] = Array.from({ length: shardCount }, () => [])
  const shardBulkWeights: number[][] = Array.from({ length: shardCount }, () => [])

  const fullWidthSpecs = sliceSpecs.filter(s => s.slices >= shardCount)
  const partialSpecs = sliceSpecs.filter(s => s.slices < shardCount)

  for (const spec of fullWidthSpecs) {
    const compiled = byId.get(spec.id)!
    const perSliceCases = spec.totalCases / spec.slices
    const perSliceEst = spec.estTotalSec / spec.slices
    for (let idx = 0; idx < spec.slices; idx++) {
      const targetShard = idx % shardCount
      shardSlices[targetShard]!.push({
        sliceId: `${compiled.id}#slice-${idx}/${spec.slices}`,
        testId: compiled.id,
        binaryId: compiled.binaryId,
        packageName: compiled.packageName,
        kind: compiled.kind,
        binaryName: compiled.binaryName,
        testName: compiled.testName,
        sliceIndex: idx,
        sliceCount: spec.slices,
        plannedCases: perSliceCases,
        totalCases: spec.totalCases,
        estSec: perSliceEst,
      })
    }
  }

  const partialSliceUnits: PlannedTestSlice[] = []
  for (const spec of partialSpecs) {
    const compiled = byId.get(spec.id)!
    const perSliceCases = spec.totalCases / spec.slices
    const perSliceEst = spec.estTotalSec / spec.slices
    for (let idx = 0; idx < spec.slices; idx++) {
      partialSliceUnits.push({
        sliceId: `${compiled.id}#slice-${idx}/${spec.slices}`,
        testId: compiled.id,
        binaryId: compiled.binaryId,
        packageName: compiled.packageName,
        kind: compiled.kind,
        binaryName: compiled.binaryName,
        testName: compiled.testName,
        sliceIndex: idx,
        sliceCount: spec.slices,
        plannedCases: perSliceCases,
        totalCases: spec.totalCases,
        estSec: perSliceEst,
      })
    }
  }
  partialSliceUnits.sort((a, b) => b.estSec - a.estSec || a.sliceId.localeCompare(b.sliceId))
  for (const unit of partialSliceUnits) {
    let bestShard = 0
    let bestWall = Number.POSITIVE_INFINITY
    let bestSum = Number.POSITIVE_INFINITY
    for (let i = 0; i < shardCount; i++) {
      const candidateDurs = [...shardSlices[i]!.map(s => s.estSec), unit.estSec]
      const wall = simulate4CoreMakespan(candidateDurs)
      const sum = candidateDurs.reduce((a, b) => a + b, 0)
      if (wall < bestWall || (wall === bestWall && sum < bestSum)) {
        bestWall = wall
        bestSum = sum
        bestShard = i
      }
    }
    shardSlices[bestShard]!.push(unit)
  }

  const unsliced = tests
    .filter(t => !sliceSpecById.has(t.id))
    .map(t => ({ test: t, weight: weightByTestId[t.id] ?? DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS }))
    .sort((a, b) => b.weight - a.weight || a.test.id.localeCompare(b.test.id))

  for (const item of unsliced) {
    let bestShard = 0
    let bestTotalWall = Number.POSITIVE_INFINITY
    let bestBulkSum = Number.POSITIVE_INFINITY
    let bestTotalCpu = Number.POSITIVE_INFINITY
    let bestBulkCount = Number.POSITIVE_INFINITY
    for (let i = 0; i < shardCount; i++) {
      const bulkSum = shardBulkWeights[i]!.reduce((a, b) => a + b, 0) + item.weight
      const sliceEsts = shardSlices[i]!.map(s => s.estSec)
      const totalWall = simulate4CoreMakespan([...sliceEsts, bulkSum])
      const totalCpu = sliceEsts.reduce((a, b) => a + b, 0) + bulkSum
      const count = shardBulk[i]!.length
      if (
        totalWall < bestTotalWall ||
        (totalWall === bestTotalWall && bulkSum < bestBulkSum) ||
        (totalWall === bestTotalWall && bulkSum === bestBulkSum && totalCpu < bestTotalCpu) ||
        (totalWall === bestTotalWall && bulkSum === bestBulkSum && totalCpu === bestTotalCpu && count < bestBulkCount)
      ) {
        bestTotalWall = totalWall
        bestBulkSum = bulkSum
        bestTotalCpu = totalCpu
        bestBulkCount = count
        bestShard = i
      }
    }
    shardBulk[bestShard]!.push(item.test)
    shardBulkWeights[bestShard]!.push(item.weight)
  }

  return Array.from({ length: shardCount }, (_, shard) => ({
    shard,
    unslicedTests: shardBulk[shard]!.sort((a, b) => a.id.localeCompare(b.id)),
    slices: shardSlices[shard]!.sort((a, b) => b.estSec - a.estSec || a.sliceId.localeCompare(b.sliceId)),
  }))
}

export function estimateShardWallSeconds(
  shard: ShardPlanEntry,
  weightByTestId: Readonly<Record<string, number>> = ESTIMATED_TEST_WEIGHT_SECONDS,
): number {
  const bulkSum = shard.unslicedTests.reduce(
    (sum, t) => sum + (weightByTestId[t.id] ?? DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS),
    0,
  )
  const units = [...shard.slices.map(s => s.estSec), ...(bulkSum > 0 ? [bulkSum] : [])]
  return simulate4CoreMakespan(units)
}

export function buildPlannedWallWarning(
  shards: readonly ShardPlanEntry[],
  weightByTestId: Readonly<Record<string, number>> = ESTIMATED_TEST_WEIGHT_SECONDS,
  maxPlannedWallSeconds = MAX_PLANNED_SHARD_WALL_SECONDS,
): string | null {
  if (shards.length === 0) return null
  let maxWall = 0
  let maxShard = shards[0]!.shard
  let unmeasuredBulkCount = 0
  for (const s of shards) {
    const wall = estimateShardWallSeconds(s, weightByTestId)
    if (wall > maxWall) {
      maxWall = wall
      maxShard = s.shard
    }
    for (const t of s.unslicedTests) {
      if (weightByTestId[t.id] === undefined) unmeasuredBulkCount += 1
    }
  }
  if (maxWall <= maxPlannedWallSeconds) return null
  return `::warning::deep-property planned max shard wall ${maxWall.toFixed(0)}s (${(maxWall / 60).toFixed(1)}m, shard ${maxShard}) exceeds ${(maxPlannedWallSeconds / 60).toFixed(0)}m target across ${shards.length} shards (unmeasured bulk tests: ${unmeasuredBulkCount})`
}

export function buildMeasuredRuntimeWarnings(
  report: VerifiedDeepPropertyReport,
  weightByTestId: Readonly<Record<string, number>> = ESTIMATED_TEST_WEIGHT_SECONDS,
  maxShardWallSeconds = MAX_WARN_SHARD_WALL_SECONDS,
  maxUnmeasuredTestSeconds = MAX_WARN_UNMEASURED_TEST_SECONDS,
): readonly string[] {
  const warnings: string[] = []
  if (report.maxShardWallSeconds > maxShardWallSeconds) {
    warnings.push(
      `::warning::deep-property slowest shard took ${report.maxShardWallSeconds.toFixed(0)}s (${(report.maxShardWallSeconds / 60).toFixed(1)}m), exceeding ${(maxShardWallSeconds / 60).toFixed(0)}m threshold`,
    )
  }
  let slowUnmeasuredCount = 0
  for (const t of report.passedRankedTests) {
    if (
      weightByTestId[t.id] === undefined &&
      t.durationSeconds !== null &&
      t.durationSeconds > maxUnmeasuredTestSeconds
    ) {
      slowUnmeasuredCount += 1
    }
  }
  if (slowUnmeasuredCount > 0) {
    warnings.push(
      `::warning::deep-property observed ${slowUnmeasuredCount} unmeasured bulk test(s) exceeding ${(maxUnmeasuredTestSeconds / 60).toFixed(0)}m`,
    )
  }
  return warnings
}

export interface WorkflowConcurrencyAnalysis {
  readonly maxConcurrentJobs: number
  readonly criticalJobs: readonly string[]
  readonly jobWidths: Readonly<Record<string, number>>
}

function estimateMatrixJobWidth(job: unknown): number {
  if (!isPlainObject(job)) return 1
  const strategy = job.strategy
  if (!isPlainObject(strategy)) return 1
  const rawMaxParallel = strategy["max-parallel"]
  const maxParallel =
    typeof rawMaxParallel === "number" && Number.isFinite(rawMaxParallel) && rawMaxParallel > 0
      ? Math.floor(rawMaxParallel)
      : null
  const matrix = strategy.matrix
  if (matrix === undefined) return maxParallel ?? 1
  if (!isPlainObject(matrix)) {
    return maxParallel ?? Number.POSITIVE_INFINITY
  }
  let dynamic = false
  let hasDimensions = false
  let product = 1
  for (const [key, val] of Object.entries(matrix)) {
    if (key === "include" || key === "exclude") continue
    hasDimensions = true
    if (Array.isArray(val)) {
      product *= val.length
    } else {
      dynamic = true
    }
  }
  const include = matrix.include
  const exclude = matrix.exclude
  if (include !== undefined && !Array.isArray(include)) dynamic = true
  if (exclude !== undefined && !Array.isArray(exclude)) dynamic = true
  if (dynamic) {
    return maxParallel ?? Number.POSITIVE_INFINITY
  }
  let total = hasDimensions ? product : 0
  if (Array.isArray(exclude)) {
    total = Math.max(0, total - exclude.length)
  }
  if (Array.isArray(include)) {
    total += include.length
  }
  if (!hasDimensions && !Array.isArray(include)) total = 1
  return maxParallel !== null ? Math.min(total, maxParallel) : total
}

export function computeWorkflowMaxConcurrency(workflowYaml: string): WorkflowConcurrencyAnalysis {
  const parsed = Bun.YAML.parse(workflowYaml)
  if (!isPlainObject(parsed) || !isPlainObject(parsed.jobs)) {
    throw new Error("workflow YAML missing jobs map")
  }
  const jobsMap = parsed.jobs as Record<string, unknown>
  const jobIds = Object.keys(jobsMap)
  const jobWidths: Record<string, number> = {}
  const directNeeds = new Map<string, readonly string[]>()

  for (const id of jobIds) {
    const job = jobsMap[id]
    jobWidths[id] = estimateMatrixJobWidth(job)
    let needs: string[] = []
    if (isPlainObject(job)) {
      if (typeof job.needs === "string") needs = [job.needs]
      else if (Array.isArray(job.needs)) needs = job.needs.filter((n): n is string => typeof n === "string")
    }
    directNeeds.set(id, needs)
  }

  const ancestors = new Map<string, Set<string>>()
  const visit = (id: string, visiting: Set<string>): Set<string> => {
    const cached = ancestors.get(id)
    if (cached) return cached
    if (visiting.has(id)) throw new Error(`cyclic job dependency involving ${id}`)
    visiting.add(id)
    const set = new Set<string>()
    for (const dep of directNeeds.get(id) ?? []) {
      set.add(dep)
      if (directNeeds.has(dep)) {
        for (const a of visit(dep, visiting)) set.add(a)
      }
    }
    visiting.delete(id)
    ancestors.set(id, set)
    return set
  }
  for (const id of jobIds) visit(id, new Set())

  const isOrdered = (a: string, b: string) =>
    (ancestors.get(a)?.has(b) ?? false) || (ancestors.get(b)?.has(a) ?? false)

  let bestWeight = 0
  let bestSet: string[] = []
  const chosen: string[] = []

  const search = (idx: number, currentWeight: number): void => {
    if (currentWeight > bestWeight) {
      bestWeight = currentWeight
      bestSet = [...chosen]
    }
    if (idx >= jobIds.length) return
    let optimistic = currentWeight
    for (let j = idx; j < jobIds.length; j++) {
      const cand = jobIds[j]!
      if (chosen.every(prev => !isOrdered(prev, cand))) {
        optimistic += jobWidths[cand]!
      }
    }
    if (optimistic <= bestWeight) return

    const id = jobIds[idx]!
    if (chosen.every(prev => !isOrdered(prev, id))) {
      chosen.push(id)
      search(idx + 1, currentWeight + jobWidths[id]!)
      chosen.pop()
    }
    search(idx + 1, currentWeight)
  }

  search(0, 0)
  return {
    maxConcurrentJobs: bestWeight,
    criticalJobs: bestSet,
    jobWidths,
  }
}

export function replanManifest(
  existing: DeepPropertyManifest,
  shardCount: number = existing.shardCount,
  sliceSpecs: readonly HeavyTestSliceSpec[] = HEAVY_TEST_SLICE_SPECS,
  weightByTestId: Readonly<Record<string, number>> = ESTIMATED_TEST_WEIGHT_SECONDS,
): DeepPropertyManifest {
  const byId = new Map<string, CompiledHeavyTest>()
  for (const shard of existing.shards) {
    for (const t of shard.unslicedTests) {
      byId.set(t.id, t)
    }
    for (const sl of shard.slices) {
      if (!byId.has(sl.testId)) {
        byId.set(sl.testId, {
          id: sl.testId,
          binaryId: sl.binaryId,
          packageName: sl.packageName,
          kind: sl.kind,
          binaryName: sl.binaryName,
          testName: sl.testName,
          declaredBaseCases: null,
        })
      }
    }
  }
  const compiledTests = [...byId.values()].sort((a, b) => a.id.localeCompare(b.id))
  if (compiledTests.length !== existing.totalTests) {
    throw new Error(
      `replan manifest test count mismatch: extracted ${compiledTests.length} unique tests, expected ${existing.totalTests}`,
    )
  }
  const shards = planShardsAndSlices(compiledTests, shardCount, sliceSpecs, weightByTestId)
  const totalUnslicedTests = shards.reduce((sum, s) => sum + s.unslicedTests.length, 0)
  const totalSlices = shards.reduce((sum, s) => sum + s.slices.length, 0)
  const totalSlicedTests = new Set(shards.flatMap(s => s.slices.map(sl => sl.testId))).size
  return {
    ...existing,
    shardCount,
    totalTests: compiledTests.length,
    totalUnslicedTests,
    totalSlicedTests,
    totalSlices,
    shards,
  }
}

function decodeXmlEntities(raw: string): string {
  return raw
    .replaceAll("&quot;", '"')
    .replaceAll("&apos;", "'")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&amp;", "&")
}

function parseXmlAttributes(raw: string): { readonly attrs: ReadonlyMap<string, string>; readonly error: string | null } {
  const attrs = new Map<string, string>()
  let i = 0
  while (i < raw.length) {
    while (i < raw.length && /\s/.test(raw[i]!)) i += 1
    if (i >= raw.length) break
    const nameStart = i
    while (i < raw.length && /[A-Za-z0-9_.:-]/.test(raw[i]!)) i += 1
    if (i === nameStart) return { attrs, error: "invalid XML attribute name" }
    const name = raw.slice(nameStart, i)
    while (i < raw.length && /\s/.test(raw[i]!)) i += 1
    if (raw[i] !== "=") return { attrs, error: `XML attribute ${name} missing '='` }
    i += 1
    while (i < raw.length && /\s/.test(raw[i]!)) i += 1
    const quote = raw[i]
    if (quote !== '"' && quote !== "'") return { attrs, error: `XML attribute ${name} missing quote` }
    i += 1
    const valStart = i
    while (i < raw.length && raw[i] !== quote) i += 1
    if (i >= raw.length) return { attrs, error: `unterminated XML attribute ${name}` }
    const value = decodeXmlEntities(raw.slice(valStart, i))
    i += 1
    attrs.set(name, value)
  }
  return { attrs, error: null }
}

function findTagEnd(text: string, from: number): number {
  let quote: string | null = null
  for (let i = from; i < text.length; i++) {
    const ch = text[i]!
    if (quote !== null) {
      if (ch === quote) quote = null
    } else if (ch === '"' || ch === "'") {
      quote = ch
    } else if (ch === ">") {
      return i
    }
  }
  return -1
}

export function parseJunitTimings(xml: string): { readonly outcomes: readonly JunitTimingEntry[]; readonly error: string | null } {
  const text = xml.startsWith("\uFEFF") ? xml.slice(1) : xml
  const outcomes: JunitTimingEntry[] = []
  const stack: string[] = []
  let rootName: string | null = null
  let rootCount = 0
  let suiteCount = 0
  let activeCase: {
    readonly id: string
    readonly durationSeconds: number | null
    status: JunitTimingEntry["status"]
    readonly depth: number
  } | null = null

  let i = 0
  while (i < text.length) {
    const lt = text.indexOf("<", i)
    if (lt === -1) break
    if (text.startsWith("<!--", lt)) {
      const end = text.indexOf("-->", lt + 4)
      if (end === -1) return { outcomes: [], error: "unclosed XML comment in junit.xml" }
      i = end + 3
      continue
    }
    if (text.startsWith("<![CDATA[", lt)) {
      const end = text.indexOf("]]>", lt + 9)
      if (end === -1) return { outcomes: [], error: "unclosed XML CDATA in junit.xml" }
      i = end + 3
      continue
    }
    if (text.startsWith("<?", lt)) {
      const end = text.indexOf("?>", lt + 2)
      if (end === -1) return { outcomes: [], error: "unclosed XML processing instruction in junit.xml" }
      i = end + 2
      continue
    }
    if (text.startsWith("<!", lt)) {
      const end = findTagEnd(text, lt + 2)
      if (end === -1) return { outcomes: [], error: "unclosed XML declaration in junit.xml" }
      i = end + 1
      continue
    }
    const gt = findTagEnd(text, lt + 1)
    if (gt === -1) return { outcomes: [], error: "unclosed XML tag in junit.xml" }
    const inner = text.slice(lt + 1, gt).trim()
    i = gt + 1
    if (inner === "") return { outcomes: [], error: "empty XML tag in junit.xml" }
    if (inner.startsWith("/")) {
      const closeName = inner.slice(1).trim()
      const popped = stack.pop()
      if (popped !== closeName) {
        return { outcomes: [], error: `mismatched XML closing tag </${closeName}> for <${popped ?? "EOF"}>` }
      }
      if (activeCase !== null && closeName === "testcase" && stack.length === activeCase.depth) {
        outcomes.push({
          id: activeCase.id,
          status: activeCase.status,
          durationSeconds: activeCase.durationSeconds,
        })
        activeCase = null
      }
      continue
    }
    const selfClosing = inner.endsWith("/")
    const body = selfClosing ? inner.slice(0, -1).trimEnd() : inner
    const nameMatch = /^([a-z_:][\w:.-]*)/i.exec(body)
    if (!nameMatch) return { outcomes: [], error: "invalid XML opening tag" }
    const tagName = nameMatch[1]!
    const parsedAttrs = parseXmlAttributes(body.slice(tagName.length).trimStart())
    if (parsedAttrs.error !== null) return { outcomes: [], error: parsedAttrs.error }
    if (stack.length === 0) {
      rootCount += 1
      rootName = tagName
    }
    const parentTag = stack.at(-1) ?? null
    if (tagName === "testsuite") {
      suiteCount += 1
    } else if (tagName === "testcase") {
      if (parentTag !== "testsuite" || activeCase !== null) {
        return { outcomes: [], error: "unexpected <testcase> nesting in junit.xml" }
      }
      const classname = parsedAttrs.attrs.get("classname") ?? ""
      const name = parsedAttrs.attrs.get("name") ?? ""
      if (!classname || !name) {
        return { outcomes: [], error: "testcase missing classname or name in junit.xml" }
      }
      const timeRaw = parsedAttrs.attrs.get("time") ?? ""
      const durationSeconds = timeRaw !== "" && Number.isFinite(Number(timeRaw)) ? Number(timeRaw) : null
      if (selfClosing) {
        outcomes.push({ id: `${classname} ${name}`, status: "passed", durationSeconds })
      } else {
        activeCase = { id: `${classname} ${name}`, status: "passed", durationSeconds, depth: stack.length }
      }
    } else if (activeCase !== null && stack.length === activeCase.depth + 1) {
      if (tagName === "failure" || tagName === "error") {
        activeCase.status = "failed"
      } else if (tagName === "skipped" && activeCase.status !== "failed") {
        activeCase.status = "skipped"
      }
    }
    if (!selfClosing) stack.push(tagName)
  }

  if (stack.length !== 0) return { outcomes: [], error: `unclosed XML tags: ${stack.join(" > ")}` }
  if (rootCount !== 1 || (rootName !== "testsuites" && rootName !== "testsuite")) {
    return { outcomes: [], error: "junit.xml root must be <testsuites> or <testsuite>" }
  }
  if (suiteCount === 0) return { outcomes: [], error: "junit.xml has no <testsuite> elements" }
  return { outcomes, error: null }
}

export function extractDeclaredBudgetsFromSource(source: string): ReadonlyMap<string, number> {
  const out = new Map<string, number>()
  const lines = source.split("\n")
  let pendingCases: number | null = null
  for (const line of lines) {
    const attrMatch = /hegel_cases\s*\(\s*(\d+)\s*\)|hegel_settings\s*\(\s*(\d+)\s*\)/.exec(line)
    if (attrMatch) {
      const raw = attrMatch[1] ?? attrMatch[2]
      if (raw) pendingCases = Number.parseInt(raw, 10)
    }
    const fnMatch = /^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(/.exec(line)
    if (fnMatch) {
      if (pendingCases !== null) {
        out.set(fnMatch[1]!, pendingCases)
        pendingCases = null
      }
    } else if (/^\s*$/.test(line)) {
      pendingCases = null
    }
  }
  return out
}

export function scanDeclaredCaseBudgets(cwd: string): Effect.Effect<ReadonlyMap<string, number>, AppError> {
  return Effect.gen(function* () {
    const inv = yield* scanWorkspaceTests(cwd)
    const fileCache = new Map<string, ReadonlyMap<string, number>>()
    const out = new Map<string, number>()
    for (const tc of inv.rustTests) {
      if (tc.ignored) continue
      let perFile = fileCache.get(tc.file)
      if (!perFile) {
        const abs = join(cwd, tc.file)
        if (isRegularFile(abs)) {
          const text = yield* readFileText(abs)
          perFile = extractDeclaredBudgetsFromSource(text)
        } else {
          perFile = new Map()
        }
        fileCache.set(tc.file, perFile)
      }
      const cases = perFile.get(tc.name)
      if (cases !== undefined) {
        out.set(`${tc.package} ${tc.fullName}`, cases)
        if (tc.targetKind === "test") {
          out.set(`${tc.package}::${tc.targetName} ${tc.fullName}`, cases)
        }
      }
    }
    return out
  })
}

export function buildPublicShardProjection(opts: {
  readonly shard: number
  readonly shardCount: number
  readonly commitSha: string
  readonly runId: string
  readonly expectedBulk: readonly CompiledHeavyTest[]
  readonly bulkOutcomes: readonly JunitTimingEntry[]
  readonly bulkExitCode: number
  readonly bulkSoftTimedOut: boolean
  readonly bulkJunitValid: boolean
  readonly expectedSlices: readonly PlannedTestSlice[]
  readonly sliceRecords: readonly PrivateSliceRunRecord[]
  readonly wallSeconds: number
  readonly minFreeDiskMiB?: number | null
  readonly privateMeta: PublicShardResult["privateReport"]
}): {
  readonly publicResult: PublicShardResult
  readonly missingBulkIds: readonly string[]
  readonly duplicateBulkIds: readonly string[]
  readonly unexpectedBulkIds: readonly string[]
} {
  const expectedById = new Map(opts.expectedBulk.map(t => [t.id, t]))
  const seenBulk = new Map<string, number>()
  const unexpectedBulkIds: string[] = []
  let passedBulkCount = 0
  let failedBulkCount = 0
  let skippedBulkCount = 0
  const passedById = new Map<string, PublicPassedTiming>()

  for (const o of opts.bulkOutcomes) {
    seenBulk.set(o.id, (seenBulk.get(o.id) ?? 0) + 1)
    const spec = expectedById.get(o.id)
    if (!spec) unexpectedBulkIds.push(o.id)
    if (o.status === "passed") {
      passedBulkCount += 1
      if (spec && !passedById.has(o.id)) {
        passedById.set(o.id, {
          id: o.id,
          durationSeconds: o.durationSeconds,
          declaredBaseCases: spec.declaredBaseCases,
        })
      }
    } else if (o.status === "failed") {
      failedBulkCount += 1
    } else {
      skippedBulkCount += 1
    }
  }

  const missingBulkIds = [...expectedById.keys()].filter(id => !seenBulk.has(id)).sort()
  const duplicateBulkIds = [...seenBulk.entries()].filter(([, c]) => c > 1).map(([id]) => id).sort()
  unexpectedBulkIds.sort()

  const bulkExpectedOk =
    opts.expectedBulk.length === 0 ||
    (opts.bulkJunitValid &&
      !opts.bulkSoftTimedOut &&
      opts.bulkExitCode === 0 &&
      missingBulkIds.length === 0 &&
      duplicateBulkIds.length === 0 &&
      unexpectedBulkIds.length === 0 &&
      opts.bulkOutcomes.length === opts.expectedBulk.length &&
      failedBulkCount === 0 &&
      skippedBulkCount === 0)

  const expectedSliceById = new Map(opts.expectedSlices.map(s => [s.sliceId, s]))
  const seenSlices = new Map<string, number>()
  let passedSliceCount = 0
  let failedSliceCount = 0
  let invalidSliceCount = 0
  let recordedSliceFailureCount = 0
  const publicSlices: PublicSliceResult[] = []

  for (const rec of opts.sliceRecords) {
    seenSlices.set(rec.sliceId, (seenSlices.get(rec.sliceId) ?? 0) + 1)
    const spec = expectedSliceById.get(rec.sliceId)
    const singleOutcome = rec.outcomes.length === 1 ? rec.outcomes[0]! : null
    const sliceClean =
      spec !== undefined &&
      rec.exitCode === 0 &&
      !rec.softTimedOut &&
      !rec.cleanupFailed &&
      rec.junitValid &&
      rec.matchedTests === 1 &&
      singleOutcome !== null &&
      singleOutcome.id === spec.testId &&
      singleOutcome.status === "passed" &&
      rec.requestedCases >= spec.plannedCases &&
      /^[0-9a-f]{64}$/.test(rec.seedCommitment)
    if (sliceClean) {
      passedSliceCount += 1
    } else {
      failedSliceCount += 1
      const sliceFailedWithoutOwnTimeout =
        !rec.softTimedOut &&
        (rec.exitCode === 100 ||
          rec.outcomes.some(o => o.status === "failed") ||
          (rec.exitCode !== 0 && rec.junitValid && rec.matchedTests === 1))
      if (sliceFailedWithoutOwnTimeout) {
        recordedSliceFailureCount += 1
      }
      if (
        !rec.junitValid ||
        rec.matchedTests !== 1 ||
        spec === undefined ||
        rec.requestedCases < spec.plannedCases ||
        !/^[0-9a-f]{64}$/.test(rec.seedCommitment)
      ) {
        invalidSliceCount += 1
      }
    }
    publicSlices.push({
      sliceId: rec.sliceId,
      testId: rec.testId,
      sliceIndex: rec.sliceIndex,
      sliceCount: rec.sliceCount,
      plannedCases: rec.plannedCases,
      requestedCases: rec.requestedCases,
      seedCommitment: rec.seedCommitment,
      matchedTests: rec.matchedTests,
      exitCode: rec.exitCode,
      junitValid: rec.junitValid,
      softTimedOut: rec.softTimedOut,
      durationSeconds: singleOutcome?.durationSeconds ?? rec.wallSeconds,
    })
  }

  const missingSliceCount = [...expectedSliceById.keys()].filter(id => !seenSlices.has(id)).length
  const duplicateSliceCount = [...seenSlices.values()].filter(c => c > 1).length
  const unexpectedSliceCount = opts.sliceRecords.filter(r => !expectedSliceById.has(r.sliceId)).length

  const allSlicesValid =
    missingSliceCount === 0 &&
    duplicateSliceCount === 0 &&
    unexpectedSliceCount === 0 &&
    failedSliceCount === 0 &&
    invalidSliceCount === 0 &&
    passedSliceCount === opts.expectedSlices.length

  const anySoftTimedOut = opts.bulkSoftTimedOut || opts.sliceRecords.some(r => r.softTimedOut)
  const allJunitValid =
    (opts.expectedBulk.length === 0 || opts.bulkJunitValid) && opts.sliceRecords.every(r => r.junitValid)

  const firstNonZeroSlice = opts.sliceRecords.find(r => r.exitCode !== 0)?.exitCode ?? 0
  const combinedExitCode = opts.bulkExitCode !== 0 ? opts.bulkExitCode : firstNonZeroSlice

  const recordedBulkFailureCount =
    failedBulkCount > 0 ? failedBulkCount : !opts.bulkSoftTimedOut && opts.bulkExitCode === 100 ? 1 : 0
  const recordedFailureCount = recordedBulkFailureCount + recordedSliceFailureCount
  const exactShardCoverageOk = bulkExpectedOk && allSlicesValid && allJunitValid && !anySoftTimedOut
  const timingsRedacted = !exactShardCoverageOk || combinedExitCode !== 0

  const passedTimings = timingsRedacted
    ? []
    : [...passedById.values()].sort(
        (a, b) => (b.durationSeconds ?? -1) - (a.durationSeconds ?? -1) || a.id.localeCompare(b.id),
      )

  return {
    publicResult: {
      schemaVersion: 2,
      shard: opts.shard,
      shardCount: opts.shardCount,
      commitSha: opts.commitSha,
      runId: opts.runId,
      exitCode: combinedExitCode,
      softTimedOut: anySoftTimedOut,
      junitValid: allJunitValid,
      wallSeconds: opts.wallSeconds,
      minFreeDiskMiB: opts.minFreeDiskMiB ?? null,
      expectedBulkCount: opts.expectedBulk.length,
      executedBulkCount: opts.bulkOutcomes.length,
      passedBulkCount,
      failedBulkCount,
      skippedBulkCount,
      missingBulkCount: missingBulkIds.length,
      duplicateBulkCount: duplicateBulkIds.length,
      unexpectedBulkCount: unexpectedBulkIds.length,
      expectedSliceCount: opts.expectedSlices.length,
      executedSliceCount: opts.sliceRecords.length,
      passedSliceCount,
      failedSliceCount,
      missingSliceCount,
      duplicateSliceCount,
      invalidSliceCount,
      recordedFailureCount,
      exactShardCoverageOk,
      timingsRedacted,
      passedTimings,
      sliceResults: timingsRedacted
        ? []
        : publicSlices.sort((a, b) => a.sliceId.localeCompare(b.sliceId)),
      privateReport: opts.privateMeta,
    },
    missingBulkIds,
    duplicateBulkIds,
    unexpectedBulkIds,
  }
}

export function verifyDeepPropertyResults(
  manifest: DeepPropertyManifest,
  attemptsByShard: ReadonlyMap<number, readonly ShardAttemptEntry[]>,
  expectedRunId: string,
): VerifiedDeepPropertyReport {
  const errors: string[] = []
  if (!manifest.debugAssertionsVerified) errors.push("debug_assertions proof was not verified")
  if (!manifest.overflowChecksVerified) errors.push("overflow_checks proof was not verified")
  if (!expectedRunId.trim()) errors.push("expected runId is empty")

  let totalExpectedBulk = 0
  let totalExecutedBulk = 0
  let totalPassedBulk = 0
  let totalFailedBulk = 0
  let totalSkippedBulk = 0
  let totalMissingBulk = 0
  let totalDuplicateBulk = 0
  let totalUnexpectedBulk = 0
  let totalExpectedSlices = 0
  let totalExecutedSlices = 0
  let totalPassedSlices = 0
  let totalFailedSlices = 0
  let maxShardWallSeconds = 0

  const redactedShards: number[] = []
  const shardsOut: VerifiedDeepPropertyReport["shards"][number][] = []
  const passedRanked: PublicPassedTiming[] = []
  const passedSlicesAll: PublicSliceResult[] = []

  const expectedSliceById = new Map<string, PlannedTestSlice>()
  const plannedTotalCasesByTest = new Map<string, number>()
  const plannedSliceCountByTest = new Map<string, number>()

  for (const entry of manifest.shards) {
    for (const s of entry.slices) {
      expectedSliceById.set(s.sliceId, s)
      plannedTotalCasesByTest.set(s.testId, s.totalCases)
      plannedSliceCountByTest.set(s.testId, s.sliceCount)
    }
  }

  const seenSliceIds = new Set<string>()
  const requestedCasesByTest = new Map<string, number>()
  const seedCommitmentsByTest = new Map<string, Map<string, number>>()
  const executedSlicesByTest = new Map<string, number>()

  for (const entry of manifest.shards) {
    totalExpectedBulk += entry.unslicedTests.length
    totalExpectedSlices += entry.slices.length

    const rawAttempts = attemptsByShard.get(entry.shard) ?? []
    if (rawAttempts.length === 0) {
      errors.push(`missing result for shard ${entry.shard}`)
      totalMissingBulk += entry.unslicedTests.length
      redactedShards.push(entry.shard)
      continue
    }

    const attempts = [...rawAttempts].sort((a, b) => a.attempt - b.attempt)
    const seenAttemptNumbers = new Set<number>()
    for (const att of attempts) {
      if (seenAttemptNumbers.has(att.attempt)) {
        errors.push(`duplicate attempt ${att.attempt} for shard ${entry.shard}`)
      }
      seenAttemptNumbers.add(att.attempt)
    }

    const priorAttempts = attempts.slice(0, -1)
    for (const prior of priorAttempts) {
      if (prior.privateReportError) {
        errors.push(`shard ${entry.shard} attempt ${prior.attempt}: ${prior.privateReportError}`)
      }
      if (prior.result.commitSha !== manifest.commitSha) {
        errors.push(`shard ${entry.shard} attempt ${prior.attempt}: commitSha mismatch`)
      }
      if (prior.result.runId !== expectedRunId) {
        errors.push(`shard ${entry.shard} attempt ${prior.attempt}: runId mismatch`)
      }
      if (prior.result.recordedFailureCount > 0) {
        if (!prior.result.timingsRedacted || prior.result.passedTimings.length > 0 || prior.result.sliceResults.length > 0) {
          errors.push(`shard ${entry.shard} attempt ${prior.attempt}: failing attempt leaked unredacted timings`)
        }
        errors.push(
          `shard ${entry.shard}: earlier attempt ${prior.attempt} recorded ${prior.result.recordedFailureCount} test/slice failure(s); a passing re-run cannot clear a recorded failure (details encrypted in private shard report)`,
        )
      }
    }

    const latest = attempts[attempts.length - 1]!
    const res = latest.result
    if (latest.privateReportError) errors.push(`shard ${entry.shard}: ${latest.privateReportError}`)
    if (res.commitSha !== manifest.commitSha) {
      errors.push(`shard ${entry.shard}: commitSha mismatch`)
    }
    if (res.runId !== expectedRunId) {
      errors.push(`shard ${entry.shard}: runId mismatch`)
    }
    if (res.shardCount !== manifest.shardCount) {
      errors.push(`shard ${entry.shard}: shardCount mismatch`)
    }
    if (res.expectedBulkCount !== entry.unslicedTests.length) {
      errors.push(`shard ${entry.shard}: expectedBulkCount ${res.expectedBulkCount} != ${entry.unslicedTests.length}`)
    }
    if (res.expectedSliceCount !== entry.slices.length) {
      errors.push(`shard ${entry.shard}: expectedSliceCount ${res.expectedSliceCount} != ${entry.slices.length}`)
    }

    if (res.wallSeconds > maxShardWallSeconds) maxShardWallSeconds = res.wallSeconds

    totalExecutedBulk += res.executedBulkCount
    totalPassedBulk += res.passedBulkCount
    totalFailedBulk += res.failedBulkCount
    totalSkippedBulk += res.skippedBulkCount
    totalMissingBulk += res.missingBulkCount
    totalDuplicateBulk += res.duplicateBulkCount
    totalUnexpectedBulk += res.unexpectedBulkCount
    totalExecutedSlices += res.executedSliceCount
    totalPassedSlices += res.passedSliceCount
    totalFailedSlices += res.failedSliceCount

    const shardHasFailureOrGap =
      res.failedBulkCount > 0 ||
      res.skippedBulkCount > 0 ||
      res.failedSliceCount > 0 ||
      res.missingSliceCount > 0 ||
      res.duplicateSliceCount > 0 ||
      res.invalidSliceCount > 0 ||
      !res.exactShardCoverageOk ||
      res.exitCode !== 0 ||
      res.softTimedOut ||
      !res.junitValid

    if (shardHasFailureOrGap) {
      if (!res.timingsRedacted || res.passedTimings.length > 0 || res.sliceResults.length > 0) {
        errors.push(`shard ${entry.shard}: failing or incomplete shard leaked unredacted timings`)
      }
      if (res.softTimedOut) {
        errors.push(`shard ${entry.shard}: reached soft timeout before completion (partial results encrypted)`)
      }
      if (!res.junitValid) {
        errors.push(`shard ${entry.shard}: junit report missing or unreadable (log preserved in encrypted private report)`)
      }
      if (!res.exactShardCoverageOk) {
        errors.push(`shard ${entry.shard}: incomplete or duplicate test coverage`)
      }
      if (
        res.exitCode !== 0 &&
        res.failedBulkCount === 0 &&
        res.failedSliceCount === 0 &&
        !res.softTimedOut &&
        res.junitValid
      ) {
        errors.push(`shard ${entry.shard}: runner exited with code ${res.exitCode} (details encrypted in private shard report)`)
      }
    }

    if (res.timingsRedacted) {
      redactedShards.push(entry.shard)
    } else {
      if (res.passedTimings.length !== entry.unslicedTests.length) {
        errors.push(
          `shard ${entry.shard}: unredacted passedTimings count ${res.passedTimings.length} != ${entry.unslicedTests.length}`,
        )
      }
      if (res.sliceResults.length !== entry.slices.length) {
        errors.push(
          `shard ${entry.shard}: unredacted sliceResults count ${res.sliceResults.length} != ${entry.slices.length}`,
        )
      }
      passedRanked.push(...res.passedTimings)
      for (const sr of res.sliceResults) {
        passedSlicesAll.push(sr)
        if (seenSliceIds.has(sr.sliceId)) {
          errors.push(`duplicate slice result for ${sr.sliceId}`)
          continue
        }
        seenSliceIds.add(sr.sliceId)
        const spec = expectedSliceById.get(sr.sliceId)
        if (!spec) {
          errors.push(`unexpected slice result on shard ${entry.shard}`)
          continue
        }
        if (sr.matchedTests !== 1) {
          errors.push(`shard ${entry.shard}: slice ${sr.sliceIndex}/${sr.sliceCount} matched ${sr.matchedTests} tests (expected 1)`)
        }
        if (!sr.junitValid || sr.exitCode !== 0 || sr.softTimedOut) {
          errors.push(`shard ${entry.shard}: slice ${sr.sliceIndex}/${sr.sliceCount} did not finish cleanly`)
        }
        if (sr.requestedCases < spec.plannedCases) {
          errors.push(
            `shard ${entry.shard}: slice ${sr.sliceIndex}/${sr.sliceCount} requested ${sr.requestedCases} cases < planned ${spec.plannedCases}`,
          )
        }
        if (!/^[0-9a-f]{64}$/.test(sr.seedCommitment)) {
          errors.push(`shard ${entry.shard}: slice ${sr.sliceIndex}/${sr.sliceCount} missing valid seed commitment`)
        } else {
          let bySeed = seedCommitmentsByTest.get(sr.testId)
          if (!bySeed) {
            bySeed = new Map()
            seedCommitmentsByTest.set(sr.testId, bySeed)
          }
          const prevSlice = bySeed.get(sr.seedCommitment)
          if (prevSlice !== undefined) {
            errors.push(
              `duplicate slice seed detected across slices ${prevSlice} and ${sr.sliceIndex} of a split test`,
            )
          } else {
            bySeed.set(sr.seedCommitment, sr.sliceIndex)
          }
        }
        requestedCasesByTest.set(sr.testId, (requestedCasesByTest.get(sr.testId) ?? 0) + sr.requestedCases)
        executedSlicesByTest.set(sr.testId, (executedSlicesByTest.get(sr.testId) ?? 0) + 1)
      }
    }

    shardsOut.push({
      shard: entry.shard,
      attempt: latest.attempt,
      priorAttemptsChecked: priorAttempts.length,
      expectedBulkCount: entry.unslicedTests.length,
      executedBulkCount: res.executedBulkCount,
      passedBulkCount: res.passedBulkCount,
      failedBulkCount: res.failedBulkCount,
      expectedSliceCount: entry.slices.length,
      executedSliceCount: res.executedSliceCount,
      passedSliceCount: res.passedSliceCount,
      failedSliceCount: res.failedSliceCount,
      exactShardCoverageOk: res.exactShardCoverageOk,
      timingsRedacted: res.timingsRedacted,
      softTimedOut: res.softTimedOut,
      junitValid: res.junitValid,
      wallSeconds: res.wallSeconds,
      minFreeDiskMiB: res.minFreeDiskMiB ?? null,
      exitCode: res.exitCode,
    })
  }

  if (redactedShards.length === 0) {
    for (const [testId, plannedTotal] of plannedTotalCasesByTest.entries()) {
      const requestedTotal = requestedCasesByTest.get(testId) ?? 0
      const expectedSlices = plannedSliceCountByTest.get(testId) ?? 0
      const actualSlices = executedSlicesByTest.get(testId) ?? 0
      if (actualSlices !== expectedSlices) {
        errors.push(`split test slice count mismatch: ${actualSlices}/${expectedSlices}`)
      }
      if (requestedTotal < plannedTotal) {
        errors.push(`split test total requested cases ${requestedTotal} < planned ${plannedTotal}`)
      }
    }
  }

  if (totalMissingBulk > 0) errors.push(`${totalMissingBulk} expected bulk heavy test(s) did not execute`)
  if (totalDuplicateBulk > 0) errors.push(`${totalDuplicateBulk} duplicate bulk heavy test execution(s) detected`)
  if (totalUnexpectedBulk > 0) errors.push(`${totalUnexpectedBulk} unexpected bulk test(s) executed`)
  if (totalFailedBulk > 0) errors.push(`${totalFailedBulk} bulk heavy test(s) failed (details encrypted in private shard reports)`)
  if (totalFailedSlices > 0) errors.push(`${totalFailedSlices} heavy test slice(s) failed (details encrypted in private shard reports)`)
  if (totalSkippedBulk > 0) errors.push(`${totalSkippedBulk} bulk heavy test(s) were skipped`)
  if (totalExpectedBulk + manifest.totalSlicedTests !== manifest.totalTests) {
    errors.push(`manifest test total mismatch: ${totalExpectedBulk} + ${manifest.totalSlicedTests} != ${manifest.totalTests}`)
  }

  passedRanked.sort((a, b) => (b.durationSeconds ?? -1) - (a.durationSeconds ?? -1) || a.id.localeCompare(b.id))
  passedSlicesAll.sort((a, b) => (b.durationSeconds ?? -1) - (a.durationSeconds ?? -1) || a.sliceId.localeCompare(b.sliceId))

  return {
    ok: errors.length === 0,
    commitSha: manifest.commitSha,
    runId: expectedRunId,
    buildSeconds: manifest.buildSeconds,
    maxShardWallSeconds,
    profile: manifest.profile,
    debugAssertionsVerified: manifest.debugAssertionsVerified,
    overflowChecksVerified: manifest.overflowChecksVerified,
    totalExpectedTests: manifest.totalTests,
    totalExpectedBulk,
    totalExecutedBulk,
    totalPassedBulk,
    totalFailedBulk,
    totalSkippedBulk,
    totalMissingBulk,
    totalDuplicateBulk,
    totalUnexpectedBulk,
    totalExpectedSlices,
    totalExecutedSlices,
    totalPassedSlices,
    totalFailedSlices,
    redactedShards,
    shards: shardsOut,
    passedRankedTests: passedRanked,
    passedSliceTimings: passedSlicesAll,
    errors,
  }
}

export function renderDeepPropertyMarkdown(report: VerifiedDeepPropertyReport): string {
  const lines = [
    "## Nightly Deep-Property Sharded Verification Summary",
    "",
    `- **Status:** ${report.ok ? "PASS" : "FAIL"}`,
    `- **Profile:** \`${report.profile}\` (debug_assertions=${report.debugAssertionsVerified}, overflow_checks=${report.overflowChecksVerified})`,
    `- **Single archive build time:** ${report.buildSeconds.toFixed(1)}s`,
    `- **Longest shard wall time:** ${report.maxShardWallSeconds.toFixed(1)}s (soft limit ${(DEFAULT_SOFT_TIMEOUT_MS / 1000).toFixed(0)}s)`,
    `- **Bulk coverage:** ${report.totalExecutedBulk}/${report.totalExpectedBulk} executed (${report.totalPassedBulk} passed, ${report.totalFailedBulk} failed, ${report.totalSkippedBulk} skipped, ${report.totalMissingBulk} missing, ${report.totalDuplicateBulk} duplicate)`,
    `- **Sliced coverage:** ${report.totalExecutedSlices}/${report.totalExpectedSlices} slices executed (${report.totalPassedSlices} passed, ${report.totalFailedSlices} failed)`,
    "- **Failure privacy:** failing or incomplete shards omit all test names and slice seeds from public output; raw random seeds, JUnit traces, and logs are stored only in encrypted `private-shard-<k>.enc.json` artifacts.",
    "",
    "| Shard | Attempt | Bulk Pass/Exp | Slices Pass/Exp | Timed Out | JUnit | Exact Coverage | Min Free Disk (MiB) | Wall (s) |",
    "|---:|---:|---:|---:|---|---|---|---:|---:|",
  ]
  for (const s of report.shards) {
    const disk = s.minFreeDiskMiB === null ? "n/a" : String(s.minFreeDiskMiB)
    lines.push(
      `| ${s.shard} | ${s.attempt} | ${s.passedBulkCount}/${s.expectedBulkCount} | ${s.passedSliceCount}/${s.expectedSliceCount} | ${s.softTimedOut ? "yes" : "no"} | ${s.junitValid ? "ok" : "invalid"} | ${s.exactShardCoverageOk ? "yes" : "no"} | ${disk} | ${s.wallSeconds.toFixed(1)} |`,
    )
  }
  if (report.redactedShards.length > 0) {
    lines.push(
      "",
      `Per-test and per-slice timings for shard(s) ${report.redactedShards.join(", ")} are withheld from public output; decrypt \`private-shard-<k>.enc.json\` offline for full details.`,
    )
  }
  if (report.passedSliceTimings.length > 0) {
    lines.push(
      "",
      "### Passing Split-Test Slices (Top 25 Slowest)",
      "",
      "| Rank | Duration (s) | Requested Cases | Slice |",
      "|---:|---:|---:|---|",
    )
    for (const [idx, s] of report.passedSliceTimings.slice(0, 25).entries()) {
      const dur = s.durationSeconds === null ? "n/a" : s.durationSeconds.toFixed(2)
      lines.push(`| ${idx + 1} | ${dur} | ${s.requestedCases} | \`${s.sliceId}\` |`)
    }
  }
  if (report.passedRankedTests.length > 0) {
    lines.push(
      "",
      "### Passing Bulk Heavy Tests (Top 25 Slowest)",
      "",
      "| Rank | Duration (s) | Declared Base Cases | Test |",
      "|---:|---:|---:|---|",
    )
    for (const [idx, t] of report.passedRankedTests.slice(0, 25).entries()) {
      const dur = t.durationSeconds === null ? "n/a" : t.durationSeconds.toFixed(2)
      const base = t.declaredBaseCases === null ? "n/a" : String(t.declaredBaseCases)
      lines.push(`| ${idx + 1} | ${dur} | ${base} | \`${t.id}\` |`)
    }
  }
  if (report.errors.length > 0) {
    lines.push("", "### Verification Errors", "")
    for (const e of report.errors) {
      lines.push(`- ${e}`)
    }
  }
  return `${lines.join("\n")}\n`
}

export function collectShardAttemptDirs(
  shardsDir: string,
): ReadonlyMap<number, readonly { readonly dir: string; readonly attempt: number }[]> {
  const byShard = new Map<number, { readonly dir: string; readonly attempt: number }[]>()
  let entries
  try {
    entries = readdirSync(shardsDir, { withFileTypes: true })
  } catch {
    return byShard
  }
  for (const entry of entries) {
    if (!entry.isDirectory()) continue
    const withAttempt = /^deep-property-shard-(\d+)-attempt-(\d+)$/.exec(entry.name)
    if (withAttempt) {
      const shard = Number.parseInt(withAttempt[1]!, 10)
      const attempt = Number.parseInt(withAttempt[2]!, 10)
      const list = byShard.get(shard) ?? []
      list.push({ dir: join(shardsDir, entry.name), attempt })
      byShard.set(shard, list)
      continue
    }
    const plain = /^deep-property-shard-(\d+)$/.exec(entry.name)
    if (plain) {
      const shard = Number.parseInt(plain[1]!, 10)
      const list = byShard.get(shard) ?? []
      list.push({ dir: join(shardsDir, entry.name), attempt: 1 })
      byShard.set(shard, list)
    }
  }
  for (const list of byShard.values()) {
    list.sort((a, b) => a.attempt - b.attempt)
  }
  return byShard
}

function parseFlag(argv: readonly string[], flag: string): string | undefined {
  const idx = argv.indexOf(flag)
  if (idx === -1 || idx + 1 >= argv.length) return undefined
  return argv[idx + 1]
}

function waitForExitOrTimeout(
  exited: Promise<number>,
  ms: number,
): Promise<{ readonly exited: true; readonly code: number } | { readonly exited: false }> {
  return new Promise(resolvePromise => {
    let settled = false
    const timer = setTimeout(() => {
      if (settled) return
      settled = true
      resolvePromise({ exited: false })
    }, ms)
    void exited.then(code => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolvePromise({ exited: true, code })
    })
  })
}

export function runToPrivateLogFileWithSoftTimeout(
  cmd: readonly string[],
  cwd: string,
  env: Readonly<Record<string, string | undefined>>,
  logPath: string,
  options?: {
    readonly softTimeoutMs?: number
    readonly interruptGraceMs?: number
    readonly termGraceMs?: number
    readonly killGraceMs?: number
  },
): Effect.Effect<SoftTimeoutRunResult, AppError> {
  const softTimeoutMs = Math.max(100, options?.softTimeoutMs ?? DEFAULT_SOFT_TIMEOUT_MS)
  const interruptGraceMs = options?.interruptGraceMs ?? DEFAULT_INTERRUPT_GRACE_MS
  const termGraceMs = options?.termGraceMs ?? DEFAULT_TERM_GRACE_MS
  const killGraceMs = options?.killGraceMs ?? DEFAULT_KILL_GRACE_MS
  return Effect.tryPromise({
    try: async () => {
      const fd = openSync(logPath, "w", 0o600)
      const childEnv = sanitizeMeasurementChildEnv(env)
      let proc: Bun.Subprocess
      try {
        proc = Bun.spawn([...cmd], {
          cwd,
          env: childEnv,
          stdin: "ignore",
          stdout: fd,
          stderr: fd,
        })
      } finally {
        closeSync(fd)
      }

      const sendSignal = (sig: NodeJS.Signals) => {
        try {
          proc.kill(sig)
        } catch {}
      }

      const first = await waitForExitOrTimeout(proc.exited, softTimeoutMs)
      if (first.exited) {
        return {
          exitCode: first.code,
          softTimedOut: false,
          escalatedToTerm: false,
          escalatedToKill: false,
          cleanupFailed: false,
        }
      }

      sendSignal("SIGINT")
      const afterInt = await waitForExitOrTimeout(proc.exited, interruptGraceMs)
      if (afterInt.exited) {
        return {
          exitCode: afterInt.code === 0 ? 124 : afterInt.code,
          softTimedOut: true,
          escalatedToTerm: false,
          escalatedToKill: false,
          cleanupFailed: false,
        }
      }

      sendSignal("SIGTERM")
      const afterTerm = await waitForExitOrTimeout(proc.exited, termGraceMs)
      if (afterTerm.exited) {
        return {
          exitCode: afterTerm.code === 0 ? 124 : afterTerm.code,
          softTimedOut: true,
          escalatedToTerm: true,
          escalatedToKill: false,
          cleanupFailed: false,
        }
      }

      sendSignal("SIGKILL")
      const afterKill = await waitForExitOrTimeout(proc.exited, killGraceMs)
      return {
        exitCode: afterKill.exited && afterKill.code !== 0 ? afterKill.code : 124,
        softTimedOut: true,
        escalatedToTerm: true,
        escalatedToKill: true,
        cleanupFailed: !afterKill.exited,
      }
    },
    catch: cause => new ScriptError({ message: `failed to run ${cmd[0] ?? "command"}: ${String(cause)}`, exitCode: 1 }),
  })
}

function verifyEncryptedEnvelope(
  shardIndex: number,
  expectedSha: string,
  expectedBytes: number,
  expectedKeyFingerprint: string,
  commitSha: string,
  runId: string,
  path: string,
): string | null {
  if (!isRegularFile(path)) return `missing encrypted private report ${PRIVATE_SHARD_FILENAME_PREFIX}${shardIndex}.enc.json`
  let raw: string
  try {
    raw = readFileSync(path, "utf8")
  } catch {
    return "unreadable encrypted private report"
  }
  const actualBytes = Buffer.byteLength(raw, "utf8")
  const actualSha = sha256Hex(raw)
  if (actualBytes !== expectedBytes) return `encrypted report byte size mismatch (${actualBytes} != ${expectedBytes})`
  if (actualSha !== expectedSha) return "encrypted report sha256 mismatch"
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return "encrypted report is not valid JSON"
  }
  if (!isPlainObject(parsed)) return "encrypted report is not a JSON object"
  if (parsed.format !== DEEP_PROPERTY_ENCRYPTED_FORMAT) return "encrypted report format mismatch"
  if (parsed.alg !== ENCRYPTED_REPORT_ALG) return "encrypted report algorithm mismatch"
  if (parsed.keyFingerprint !== expectedKeyFingerprint) return "encrypted report keyFingerprint mismatch"
  const expectedAad = `${DEEP_PROPERTY_ENCRYPTED_FORMAT}:shard-${shardIndex}:${commitSha}:${runId}`
  if (parsed.aad !== expectedAad) return "encrypted report AAD mismatch"
  for (const field of ["wrappedKey", "iv", "ciphertext"] as const) {
    if (typeof parsed[field] !== "string" || parsed[field].length === 0) {
      return `encrypted report missing ${field}`
    }
  }
  return null
}

function readNextestJunit(
  cwd: string,
  storeRelDir: string,
  extractDir: string,
): {
  readonly outcomes: readonly JunitTimingEntry[]
  readonly junitXml: string | null
  readonly junitValid: boolean
  readonly junitError: string | null
} {
  const junitPath = findJunitXmlPath(cwd, storeRelDir, extractDir)
  if (junitPath === null) {
    return {
      outcomes: [],
      junitXml: null,
      junitValid: false,
      junitError: "junit.xml was not produced",
    }
  }
  let rawXml: string
  try {
    rawXml = readFileSync(junitPath, "utf8")
  } catch {
    return {
      outcomes: [],
      junitXml: null,
      junitValid: false,
      junitError: "failed to read junit.xml",
    }
  }
  const parsed = parseJunitTimings(rawXml)
  if (parsed.error !== null) {
    return {
      outcomes: [],
      junitXml: rawXml,
      junitValid: false,
      junitError: parsed.error,
    }
  }
  return {
    outcomes: parsed.outcomes,
    junitXml: rawXml,
    junitValid: true,
    junitError: null,
  }
}

function readLogTail(logPath: string, maxBytes = 131_072): string {
  if (!isRegularFile(logPath)) return ""
  try {
    return readFileSync(logPath, "utf8").slice(-maxBytes)
  } catch {
    return ""
  }
}

async function runWithConcurrency<T, R>(
  items: readonly T[],
  limit: number,
  worker: (item: T, idx: number) => Promise<R>,
): Promise<R[]> {
  const out: R[] = new Array(items.length)
  let nextIdx = 0
  const runners = Array.from({ length: Math.min(Math.max(1, limit), items.length) }, async () => {
    while (true) {
      const cur = nextIdx
      if (cur >= items.length) break
      nextIdx += 1
      out[cur] = await worker(items[cur]!, cur)
    }
  })
  await Promise.all(runners)
  return out
}

export function runDeepPropertyCli(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const sub = argv[0]
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()

    if (sub === "build") {
      const outDir = parseFlag(argv, "--out-dir")
      const profile = parseFlag(argv, "--profile") ?? "nightly-test"
      const shardCount = Number.parseInt(parseFlag(argv, "--shards") ?? String(DEFAULT_SHARD_COUNT), 10)
      const debugVerified = parseFlag(argv, "--debug-assertions-verified") === "true"
      const overflowVerified = parseFlag(argv, "--overflow-checks-verified") === "true"
      if (!outDir) {
        return yield* Effect.fail(new ScriptError({ message: "build requires --out-dir", exitCode: 2 }))
      }
      if (!Number.isInteger(shardCount) || shardCount < 1) {
        return yield* Effect.fail(new ScriptError({ message: "build requires --shards >= 1", exitCode: 2 }))
      }
      if (!debugVerified || !overflowVerified) {
        return yield* Effect.fail(
          new ScriptError({
            message: "build refuses to proceed without verified debug_assertions and overflow_checks proofs",
            exitCode: 1,
          }),
        )
      }

      const ver = yield* runCapture(["cargo-nextest", "--version"], { cwd, env: baseEnv })
      const verLine = ver.stdout.trim()
      if (ver.exitCode !== 0 || !verLine.startsWith(NEXTEST_VERSION_PREFIX)) {
        return yield* Effect.fail(
          new ScriptError({ message: `expected ${NEXTEST_VERSION_PREFIX}, got '${verLine}'`, exitCode: 1 }),
        )
      }

      const rev = yield* runCapture(["git", "rev-parse", "HEAD"], { cwd, env: baseEnv })
      const commitSha = rev.stdout.trim()
      if (rev.exitCode !== 0 || !/^[0-9a-f]{40}$/.test(commitSha)) {
        return yield* Effect.fail(new ScriptError({ message: "failed to resolve git HEAD sha", exitCode: 1 }))
      }

      const inv = yield* scanWorkspaceTests(cwd)
      const heavyFilter = buildRustNextestFilter(inv, "heavy")
      if (!heavyFilter) {
        return yield* Effect.fail(new ScriptError({ message: "heavy nextest filter is empty", exitCode: 1 }))
      }
      const cargoToml = yield* readFileText(join(cwd, "Cargo.toml"))
      const overrideErrors = verifyCargoTomlNightlyTestOverrides(cargoToml)
      if (overrideErrors.length > 0) {
        return yield* Effect.fail(new ScriptError({ message: overrideErrors.join("; "), exitCode: 1 }))
      }
      const workspacePkgSet = new Set(inv.rustPackages)
      const overriddenWorkspacePkgs = extractTestPackageOverrides(cargoToml).filter(pkg => workspacePkgSet.has(pkg))
      if (overriddenWorkspacePkgs.length === 0) {
        return yield* Effect.fail(
          new ScriptError({ message: "no workspace [profile.test.package.*] overrides found in Cargo.toml", exitCode: 1 }),
        )
      }
      const declaredBudgets = yield* scanDeclaredCaseBudgets(cwd)

      const absOutDir = resolve(cwd, outDir)
      yield* ensureDir(absOutDir)
      const archivePath = join(absOutDir, "deep-property-archive.tar.zst")

      const started = performance.now()
      const archiveRes = yield* runCapture(
        [
          "cargo-nextest",
          "nextest",
          "archive",
          "--locked",
          "--workspace",
          "--all-targets",
          "--cargo-profile",
          profile,
          "--cargo-verbose",
          "--archive-file",
          archivePath,
        ],
        { cwd, env: baseEnv },
      )
      const buildSeconds = (performance.now() - started) / 1000
      if (archiveRes.exitCode !== 0) {
        yield* writeLine(archiveRes.stderr.slice(-4000))
        return yield* Effect.fail(
          new ScriptError({ message: `nextest archive build failed with exit ${archiveRes.exitCode}`, exitCode: 1 }),
        )
      }
      const profileFlagErrors = verifyArchiveBuildProfileFlags(
        `${archiveRes.stdout}\n${archiveRes.stderr}`,
        overriddenWorkspacePkgs,
      )
      if (profileFlagErrors.length > 0) {
        return yield* Effect.fail(new ScriptError({ message: profileFlagErrors.join("; "), exitCode: 1 }))
      }
      yield* writeLine(
        `deep-property profile verified from actual archive build across ${overriddenWorkspacePkgs.length} overridden workspace crates: ${overriddenWorkspacePkgs.join(", ")}`,
      )

      const listRes = yield* runCapture(
        [
          "cargo-nextest",
          "nextest",
          "list",
          "--archive-file",
          archivePath,
          "--workspace-remap",
          cwd,
          "--message-format",
          "json",
          "-E",
          heavyFilter,
        ],
        { cwd, env: baseEnv },
      )
      if (listRes.exitCode !== 0) {
        return yield* Effect.fail(
          new ScriptError({ message: `nextest list from archive failed with exit ${listRes.exitCode}`, exitCode: 1 }),
        )
      }

      const compiledTests = parseNextestListJson(JSON.parse(listRes.stdout) as unknown, declaredBudgets)
      const shards = planShardsAndSlices(compiledTests, shardCount)
      const totalUnslicedTests = shards.reduce((sum, s) => sum + s.unslicedTests.length, 0)
      const totalSlices = shards.reduce((sum, s) => sum + s.slices.length, 0)
      const totalSlicedTests = new Set(shards.flatMap(s => s.slices.map(sl => sl.testId))).size

      const manifest: DeepPropertyManifest = {
        schemaVersion: 2,
        commitSha,
        buildSeconds,
        buildWorkspaceDir: cwd,
        profile,
        debugAssertionsVerified: debugVerified,
        overflowChecksVerified: overflowVerified,
        shardCount,
        totalTests: compiledTests.length,
        totalUnslicedTests,
        totalSlicedTests,
        totalSlices,
        shards,
      }
      yield* writeFileText(join(absOutDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`)
      const maxEstWall = Math.max(...shards.map(s => estimateShardWallSeconds(s)))
      const wallWarning = buildPlannedWallWarning(shards)
      if (wallWarning !== null) yield* writeLine(wallWarning)
      yield* writeLine(
        `deep-property build complete: ${compiledTests.length} heavy tests (${totalUnslicedTests} bulk + ${totalSlicedTests} split into ${totalSlices} slices) across ${shardCount} shards (max planned wall ${maxEstWall.toFixed(0)}s) in ${buildSeconds.toFixed(1)}s`,
      )
      return 0
    }

    if (sub === "replan") {
      const inManifestPath = parseFlag(argv, "--in-manifest")
      const outDir = parseFlag(argv, "--out-dir")
      const shardsRaw = parseFlag(argv, "--shards")
      if (!inManifestPath || !outDir) {
        return yield* Effect.fail(new ScriptError({ message: "replan requires --in-manifest and --out-dir", exitCode: 2 }))
      }
      const existing = JSON.parse(yield* readFileText(resolve(cwd, inManifestPath))) as DeepPropertyManifest
      const shardCount = shardsRaw !== undefined ? Number.parseInt(shardsRaw, 10) : existing.shardCount
      if (!Number.isInteger(shardCount) || shardCount < 1) {
        return yield* Effect.fail(new ScriptError({ message: "replan requires --shards >= 1", exitCode: 2 }))
      }
      const replanned = yield* Effect.try({
        try: () => replanManifest(existing, shardCount),
        catch: cause => new ScriptError({ message: `failed to replan manifest: ${String(cause)}`, exitCode: 1 }),
      })
      const absOutDir = resolve(cwd, outDir)
      yield* ensureDir(absOutDir)
      yield* writeFileText(join(absOutDir, "manifest.json"), `${JSON.stringify(replanned, null, 2)}\n`)
      const maxEstWall = Math.max(...replanned.shards.map(s => estimateShardWallSeconds(s)))
      const wallWarning = buildPlannedWallWarning(replanned.shards)
      if (wallWarning !== null) yield* writeLine(wallWarning)
      yield* writeLine(
        `deep-property replan complete: ${replanned.totalTests} heavy tests (${replanned.totalUnslicedTests} bulk + ${replanned.totalSlicedTests} split into ${replanned.totalSlices} slices) across ${shardCount} shards (max planned wall ${maxEstWall.toFixed(0)}s) for archive commit ${replanned.commitSha}`,
      )
      return 0
    }

    if (sub === "run") {
      const shardRaw = parseFlag(argv, "--shard")
      const manifestPath = parseFlag(argv, "--manifest")
      const archivePath = parseFlag(argv, "--archive")
      const pubKeyPath = parseFlag(argv, "--public-key")
      const outDir = parseFlag(argv, "--out-dir")
      const runId = parseFlag(argv, "--run-id") ?? baseEnv.GITHUB_RUN_ID ?? ""
      const softTimeoutMsRaw = parseFlag(argv, "--soft-timeout-ms")
      const softTimeoutMs =
        softTimeoutMsRaw !== undefined ? Number.parseInt(softTimeoutMsRaw, 10) : DEFAULT_SOFT_TIMEOUT_MS
      const sliceConcurrencyRaw = parseFlag(argv, "--slice-concurrency")
      const sliceConcurrency =
        sliceConcurrencyRaw !== undefined
          ? Number.parseInt(sliceConcurrencyRaw, 10)
          : DEFAULT_SLICE_CONCURRENCY
      if (!shardRaw || !manifestPath || !archivePath || !pubKeyPath || !outDir || !runId.trim()) {
        return yield* Effect.fail(
          new ScriptError({
            message: "run requires --shard, --manifest, --archive, --public-key, --out-dir, and --run-id",
            exitCode: 2,
          }),
        )
      }
      if (!Number.isInteger(softTimeoutMs) || softTimeoutMs < 1000) {
        return yield* Effect.fail(new ScriptError({ message: "--soft-timeout-ms must be >= 1000", exitCode: 2 }))
      }
      if (!Number.isInteger(sliceConcurrency) || sliceConcurrency < 1) {
        return yield* Effect.fail(new ScriptError({ message: "--slice-concurrency must be >= 1", exitCode: 2 }))
      }

      const shardIndex = Number.parseInt(shardRaw, 10)
      const manifest = JSON.parse(yield* readFileText(resolve(cwd, manifestPath))) as DeepPropertyManifest
      const shardEntry = manifest.shards.find(s => s.shard === shardIndex)
      if (!shardEntry) {
        return yield* Effect.fail(new ScriptError({ message: `shard ${shardIndex} not found in manifest`, exitCode: 2 }))
      }
      const pubKeyPem = yield* readFileText(resolve(cwd, pubKeyPath))
      const parsedKey = yield* Effect.tryPromise({
        try: () => parseSpkiPublicKeyPem(pubKeyPem),
        catch: cause => new ScriptError({ message: `invalid public key PEM: ${String(cause)}`, exitCode: 1 }),
      })
      const baseNextestToml = yield* readFileText(join(cwd, ".config", "nextest.toml"))

      const ver = yield* runCapture(["cargo-nextest", "--version"], { cwd, env: baseEnv })
      const verLine = ver.stdout.trim()
      if (ver.exitCode !== 0 || !verLine.startsWith(NEXTEST_VERSION_PREFIX)) {
        return yield* Effect.fail(
          new ScriptError({ message: `expected ${NEXTEST_VERSION_PREFIX}, got '${verLine}'`, exitCode: 1 }),
        )
      }

      const absArchive = resolve(cwd, archivePath)
      return yield* withTempDir("norn-deep-property.", tempDir =>
        Effect.gen(function* () {
          const fixtureDir =
            baseEnv.NORN_UPSTREAM_FIXTURE_DIR && existsSync(baseEnv.NORN_UPSTREAM_FIXTURE_DIR)
              ? baseEnv.NORN_UPSTREAM_FIXTURE_DIR
              : yield* prepareInterop(tempDir, { cwd, env: baseEnv })
          const startedAt = performance.now()
          const deadlineMs = startedAt + softTimeoutMs
          const remainingMs = () => Math.max(100, Math.floor(deadlineMs - performance.now()))
          let minFreeDiskMiB: number | null = sampleFreeDiskMiB(tempDir)
          const recordFreeDisk = () => {
            const cur = sampleFreeDiskMiB(tempDir)
            if (cur !== null && (minFreeDiskMiB === null || cur < minFreeDiskMiB)) {
              minFreeDiskMiB = cur
            }
          }
          const diskTimer = setInterval(recordFreeDisk, 5_000)

          const sliceRecords: PrivateSliceRunRecord[] = new Array(shardEntry.slices.length)
          let bulkExitCode = 0
          let bulkSoftTimedOut = false
          let bulkCleanupFailed = false
          let bulkWallSeconds = 0
          let bulkJunit: ReturnType<typeof readNextestJunit> = {
            outcomes: [],
            junitXml: null,
            junitValid: shardEntry.unslicedTests.length === 0,
            junitError: null,
          }
          let bulkLogTail = ""

          const bulkEstSec = shardEntry.unslicedTests.reduce(
            (sum, t) => sum + (ESTIMATED_TEST_WEIGHT_SECONDS[t.id] ?? DEFAULT_UNMEASURED_BULK_WEIGHT_SECONDS),
            0,
          )
          type ShardWorkUnit =
            | { readonly kind: "slice"; readonly slice: PlannedTestSlice; readonly slicePos: number; readonly estSec: number }
            | { readonly kind: "bulk"; readonly estSec: number }

          const workUnits: ShardWorkUnit[] = shardEntry.slices.map((slice, slicePos) => ({
            kind: "slice",
            slice,
            slicePos,
            estSec: slice.estSec,
          }))
          if (shardEntry.unslicedTests.length > 0) {
            workUnits.push({ kind: "bulk", estSec: bulkEstSec })
          }
          workUnits.sort((a, b) => {
            if (b.estSec !== a.estSec) return b.estSec - a.estSec
            if (a.kind !== b.kind) return a.kind === "bulk" ? -1 : 1
            return 0
          })

          yield* Effect.ensuring(
            Effect.tryPromise({
              try: () =>
                runWithConcurrency(workUnits, sliceConcurrency, async unit => {
                  if (unit.kind === "slice") {
                    const { slice, slicePos } = unit
                    const unitId = `shard-${shardIndex}-slice-${slicePos}`
                    const storeRelDir = `${UNIT_STORE_REL_ROOT}/${unitId}`
                    const storeAbsDir = join(cwd, storeRelDir)
                    const cfgPath = join(tempDir, `${unitId}-nextest.toml`)
                    const unitExtract = join(tempDir, `${unitId}-extract`)
                    const logPath = join(tempDir, `${unitId}.log`)
                    const seed = generateRandomSliceSeed()
                    const seedCommitment = commitSliceSeed(seed)
                    const unitStart = performance.now()

                    await Effect.runPromise(ensureDir(unitExtract))
                    await Effect.runPromise(removePath(storeAbsDir))
                    await Effect.runPromise(writeFileText(cfgPath, buildUnitNextestConfig(baseNextestToml, storeRelDir)))

                    const sliceEnv = buildSliceChildEnv(baseEnv, fixtureDir, slice.plannedCases, seed)
                    const requestedCases = Number.parseInt(sliceEnv.HEGEL_TEST_CASES ?? "0", 10)
                    const filterExpr = buildShardFilterExpr([slice])
                    if (deadlineMs - performance.now() <= 5_000) {
                      sliceRecords[slicePos] = {
                        sliceId: slice.sliceId,
                        testId: slice.testId,
                        sliceIndex: slice.sliceIndex,
                        sliceCount: slice.sliceCount,
                        plannedCases: slice.plannedCases,
                        requestedCases,
                        seed,
                        seedCommitment,
                        matchedTests: 0,
                        exitCode: 124,
                        softTimedOut: true,
                        cleanupFailed: false,
                        junitValid: false,
                        junitError: "shard soft timeout exhausted before slice started",
                        wallSeconds: 0,
                        outcomes: [],
                        junitXml: null,
                        logTail: "",
                      }
                      return
                    }

                    try {
                      const res = await Effect.runPromise(
                        runToPrivateLogFileWithSoftTimeout(
                          [
                            "cargo-nextest",
                            "nextest",
                            "run",
                            "--profile",
                            "ci",
                            "--config-file",
                            cfgPath,
                            "--no-fail-fast",
                            "--archive-file",
                            absArchive,
                            "--workspace-remap",
                            cwd,
                            "--extract-to",
                            unitExtract,
                            "--no-tests",
                            "fail",
                            "-E",
                            filterExpr,
                          ],
                          cwd,
                          sliceEnv,
                          logPath,
                          { softTimeoutMs: remainingMs() },
                        ),
                      )
                      recordFreeDisk()
                      const wallSeconds = (performance.now() - unitStart) / 1000
                      const junit = readNextestJunit(cwd, storeRelDir, unitExtract)
                      const matchedTests = junit.outcomes.filter(o => o.id === slice.testId).length
                      sliceRecords[slicePos] = {
                        sliceId: slice.sliceId,
                        testId: slice.testId,
                        sliceIndex: slice.sliceIndex,
                        sliceCount: slice.sliceCount,
                        plannedCases: slice.plannedCases,
                        requestedCases,
                        seed,
                        seedCommitment,
                        matchedTests,
                        exitCode: res.exitCode,
                        softTimedOut: res.softTimedOut,
                        cleanupFailed: res.cleanupFailed,
                        junitValid: junit.junitValid,
                        junitError: junit.junitError,
                        wallSeconds,
                        outcomes: junit.outcomes,
                        junitXml: junit.junitXml,
                        logTail: readLogTail(logPath),
                      }
                    } finally {
                      await Effect.runPromise(removePath(unitExtract))
                      await Effect.runPromise(removePath(storeAbsDir))
                    }
                    return
                  }

                  if (deadlineMs - performance.now() <= 5_000) {
                    bulkExitCode = 124
                    bulkSoftTimedOut = true
                    bulkJunit = {
                      outcomes: [],
                      junitXml: null,
                      junitValid: false,
                      junitError: "shard soft timeout exhausted before bulk run started",
                    }
                    return
                  }
                  const unitId = `shard-${shardIndex}-bulk`
                  const storeRelDir = `${UNIT_STORE_REL_ROOT}/${unitId}`
                  const storeAbsDir = join(cwd, storeRelDir)
                  const cfgPath = join(tempDir, `${unitId}-nextest.toml`)
                  const unitExtract = join(tempDir, `${unitId}-extract`)
                  const logPath = join(tempDir, `${unitId}.log`)

                  await Effect.runPromise(ensureDir(unitExtract))
                  await Effect.runPromise(removePath(storeAbsDir))
                  await Effect.runPromise(writeFileText(cfgPath, buildUnitNextestConfig(baseNextestToml, storeRelDir)))

                  const bulkEnv = buildBulkUnslicedChildEnv(baseEnv, fixtureDir, DEFAULT_HEAVY_CASES)
                  const filterExpr = buildShardFilterExpr(shardEntry.unslicedTests)
                  const bulkStart = performance.now()
                  const bulkArgs: string[] = [
                    "cargo-nextest",
                    "nextest",
                    "run",
                    "--profile",
                    "ci",
                    "--config-file",
                    cfgPath,
                    "--no-fail-fast",
                  ]
                  if (shardEntry.slices.length > 0 && sliceConcurrency > 1) {
                    bulkArgs.push("--test-threads", "1")
                  }
                  bulkArgs.push(
                    "--archive-file",
                    absArchive,
                    "--workspace-remap",
                    cwd,
                    "--extract-to",
                    unitExtract,
                    "--no-tests",
                    "fail",
                    "-E",
                    filterExpr,
                  )
                  try {
                    const res = await Effect.runPromise(
                      runToPrivateLogFileWithSoftTimeout(bulkArgs, cwd, bulkEnv, logPath, {
                        softTimeoutMs: remainingMs(),
                      }),
                    )
                    recordFreeDisk()
                    bulkWallSeconds = (performance.now() - bulkStart) / 1000
                    bulkExitCode = res.exitCode
                    bulkSoftTimedOut = res.softTimedOut
                    bulkCleanupFailed = res.cleanupFailed
                    bulkJunit = readNextestJunit(cwd, storeRelDir, unitExtract)
                    bulkLogTail = readLogTail(logPath)
                  } finally {
                    await Effect.runPromise(removePath(unitExtract))
                    await Effect.runPromise(removePath(storeAbsDir))
                  }
                }),
              catch: cause => new ScriptError({ message: `failed executing heavy test shard: ${String(cause)}`, exitCode: 1 }),
            }),
            Effect.sync(() => {
              recordFreeDisk()
              clearInterval(diskTimer)
            }),
          )

          const totalWallSeconds = (performance.now() - startedAt) / 1000
          const privateFilename = `${PRIVATE_SHARD_FILENAME_PREFIX}${shardIndex}.enc.json`
          const placeholderMeta: PublicShardResult["privateReport"] = {
            filename: privateFilename,
            format: DEEP_PROPERTY_ENCRYPTED_FORMAT,
            alg: ENCRYPTED_REPORT_ALG,
            keyFingerprint: parsedKey.keyFingerprint,
            sha256: "",
            bytes: 0,
          }

          const projected = buildPublicShardProjection({
            shard: shardIndex,
            shardCount: manifest.shardCount,
            commitSha: manifest.commitSha,
            runId,
            expectedBulk: shardEntry.unslicedTests,
            bulkOutcomes: bulkJunit.outcomes,
            bulkExitCode,
            bulkSoftTimedOut,
            bulkJunitValid: bulkJunit.junitValid,
            expectedSlices: shardEntry.slices,
            sliceRecords,
            wallSeconds: totalWallSeconds,
            minFreeDiskMiB,
            privateMeta: placeholderMeta,
          })

          const privatePayload: PrivateShardReport = {
            schemaVersion: 2,
            shard: shardIndex,
            shardCount: manifest.shardCount,
            commitSha: manifest.commitSha,
            runId,
            exitCode: projected.publicResult.exitCode,
            softTimedOut: projected.publicResult.softTimedOut,
            cleanupFailed: bulkCleanupFailed || sliceRecords.some(r => r.cleanupFailed),
            junitValid: projected.publicResult.junitValid,
            wallSeconds: totalWallSeconds,
            bulk: {
              expectedIds: shardEntry.unslicedTests.map(t => t.id),
              missingIds: projected.missingBulkIds,
              duplicateIds: projected.duplicateBulkIds,
              unexpectedIds: projected.unexpectedBulkIds,
              exitCode: bulkExitCode,
              softTimedOut: bulkSoftTimedOut,
              cleanupFailed: bulkCleanupFailed,
              junitValid: bulkJunit.junitValid,
              junitError: bulkJunit.junitError,
              wallSeconds: bulkWallSeconds,
              outcomes: bulkJunit.outcomes,
              junitXml: bulkJunit.junitXml,
              logTail: bulkLogTail,
            },
            slices: sliceRecords,
          }

          const aad = `${DEEP_PROPERTY_ENCRYPTED_FORMAT}:shard-${shardIndex}:${manifest.commitSha}:${runId}`
          const encrypted = yield* Effect.tryPromise({
            try: () => encryptPrivateReport(privatePayload, pubKeyPem, aad),
            catch: cause => new ScriptError({ message: `failed to encrypt private shard report: ${String(cause)}`, exitCode: 1 }),
          })
          const envelopeJson = `${JSON.stringify({ ...encrypted.envelope, format: DEEP_PROPERTY_ENCRYPTED_FORMAT }, null, 2)}\n`
          const envSha = sha256Hex(envelopeJson)
          const envBytes = Buffer.byteLength(envelopeJson, "utf8")

          const finalPublic: PublicShardResult = {
            ...projected.publicResult,
            privateReport: {
              ...placeholderMeta,
              sha256: envSha,
              bytes: envBytes,
            },
          }

          const absOut = resolve(cwd, outDir)
          yield* ensureDir(absOut)
          yield* writeFileText(join(absOut, privateFilename), envelopeJson)
          yield* writeFileText(join(absOut, `shard-${shardIndex}.json`), `${JSON.stringify(finalPublic, null, 2)}\n`)

          yield* writeLine(
            `::notice::deep-property shard ${shardIndex}: bulk=${finalPublic.passedBulkCount}/${finalPublic.expectedBulkCount} slices=${finalPublic.passedSliceCount}/${finalPublic.expectedSliceCount} timedOut=${finalPublic.softTimedOut} junitValid=${finalPublic.junitValid} minFreeDiskMiB=${minFreeDiskMiB ?? "n/a"} wall=${totalWallSeconds.toFixed(1)}s`,
          )
          return finalPublic.exactShardCoverageOk && finalPublic.exitCode === 0 ? 0 : 1
        }),
      )
    }

    if (sub === "verify") {
      const manifestPath = parseFlag(argv, "--manifest")
      const shardsDir = parseFlag(argv, "--shards-dir")
      const pubKeyPath = parseFlag(argv, "--public-key")
      const outPath = parseFlag(argv, "--out")
      const runId = parseFlag(argv, "--run-id") ?? baseEnv.GITHUB_RUN_ID ?? ""
      const summaryPath = parseFlag(argv, "--summary") ?? baseEnv.GITHUB_STEP_SUMMARY
      if (!manifestPath || !shardsDir || !outPath || !runId.trim()) {
        return yield* Effect.fail(
          new ScriptError({ message: "verify requires --manifest, --shards-dir, --out, and --run-id", exitCode: 2 }),
        )
      }

      const manifest = JSON.parse(yield* readFileText(resolve(cwd, manifestPath))) as DeepPropertyManifest
      const expectedKeyFingerprint = pubKeyPath
        ? (yield* Effect.tryPromise({
            try: async () => (await parseSpkiPublicKeyPem(readFileSync(resolve(cwd, pubKeyPath), "utf8"))).keyFingerprint,
            catch: cause => new ScriptError({ message: `invalid --public-key PEM: ${String(cause)}`, exitCode: 1 }),
          }))
        : REPO_REPORT_PUBLIC_KEY_FINGERPRINT

      const absShardsDir = resolve(cwd, shardsDir)
      const attemptDirsByShard = collectShardAttemptDirs(absShardsDir)
      const attemptsByShard = new Map<number, ShardAttemptEntry[]>()

      for (const entry of manifest.shards) {
        const dirs = attemptDirsByShard.get(entry.shard) ?? []
        const list: ShardAttemptEntry[] = []
        for (const item of dirs) {
          const shardJsonPath = join(item.dir, `shard-${entry.shard}.json`)
          if (!isRegularFile(shardJsonPath)) continue
          const res = JSON.parse(yield* readFileText(shardJsonPath)) as PublicShardResult
          const privPath = join(item.dir, `${PRIVATE_SHARD_FILENAME_PREFIX}${entry.shard}.enc.json`)
          const err = verifyEncryptedEnvelope(
            entry.shard,
            res.privateReport?.sha256 ?? "",
            res.privateReport?.bytes ?? -1,
            expectedKeyFingerprint,
            manifest.commitSha,
            runId,
            privPath,
          )
          list.push({ attempt: item.attempt, result: res, privateReportError: err })
        }
        if (list.length > 0) attemptsByShard.set(entry.shard, list)
      }

      const verified = verifyDeepPropertyResults(manifest, attemptsByShard, runId)
      const absOut = resolve(cwd, outPath)
      yield* ensureDir(dirname(absOut))
      yield* writeFileText(absOut, `${JSON.stringify(verified, null, 2)}\n`)
      const md = renderDeepPropertyMarkdown(verified)
      if (summaryPath) appendFileSync(summaryPath, md, "utf8")
      for (const warning of buildMeasuredRuntimeWarnings(verified)) {
        yield* writeLine(warning)
      }
      yield* writeLine(md)
      return verified.ok ? 0 : 1
    }

    if (sub === "decrypt") {
      if (baseEnv.GITHUB_ACTIONS === "true") {
        yield* writeLine("::error::refusing to decrypt private deep-property report inside GitHub Actions")
        return 1
      }
      const inPath = parseFlag(argv, "--in")
      const keyPath = parseFlag(argv, "--key")
      if (!inPath || !keyPath) {
        return yield* Effect.fail(new ScriptError({ message: "decrypt requires --in and --key", exitCode: 2 }))
      }
      const raw = yield* readFileText(resolve(cwd, inPath))
      const parsed = JSON.parse(raw) as unknown
      if (!isPlainObject(parsed) || parsed.format !== DEEP_PROPERTY_ENCRYPTED_FORMAT) {
        return yield* Effect.fail(new ScriptError({ message: "unsupported deep-property encrypted report format", exitCode: 1 }))
      }
      const keyPem = yield* readFileText(resolve(cwd, keyPath))
      const envelope = {
        ...parsed,
        format: ENCRYPTED_REPORT_FORMAT,
      } as Parameters<typeof decryptPrivateReport>[0]
      const decrypted = yield* Effect.tryPromise({
        try: () => decryptPrivateReport(envelope, keyPem),
        catch: cause => new ScriptError({ message: `failed to decrypt private report: ${String(cause)}`, exitCode: 1 }),
      })
      yield* writeLine(JSON.stringify(decrypted, null, 2))
      return 0
    }

    return yield* Effect.fail(
      new ScriptError({ message: "usage: deep-property.ts <build|replan|run|verify|decrypt> [flags]", exitCode: 2 }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runDeepPropertyCli(currentProcess().argv.slice(2))))
}
