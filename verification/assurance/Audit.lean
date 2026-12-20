import Composition
import Domains
import StorageLink
import CheckpointSwap
import VersionScan
import RankBridge
import Counterexamples
import CashProof
import Booking
import Frontier
import Subscription
import Delivery

open Norn.Assurance

section
open Norn.Assurance.Graph

example (states initial terminal : Nat → Prop) (step : Nat → Nat → Prop)
    (cert : Certificate states initial terminal step) :
    ReachesTerminal cert ↔ ∃ x y, initial x ∧ terminal y ∧ Relation.TransGen step x y :=
  terminal_verdict_iff_nonempty_path cert

example (states initial terminal : Nat → Prop) (step : Nat → Nat → Prop)
    (cert : Certificate states initial terminal step) :
    NegativeReport cert ↔ ¬ ∃ x y, initial x ∧ terminal y ∧ Relation.TransGen step x y :=
  negative_verdict_iff_no_nonempty_path cert

example (states initial terminal : Nat → Prop) (step : Nat → Nat → Prop)
    (cert : Certificate states initial terminal step) (bounds : Distances cert)
    {k x y} (start : initial x) (finish : terminal y) (path : PathLength step k x y)
    (minimum : ∀ t, terminal t → cert.positive t → k ≤ cert.rank t) :
    cert.rank y = k ∧ ∀ n a b, initial a → terminal b → PathLength step n a b → k ≤ n :=
  returned_terminal_witness_is_shortest cert bounds start finish path minimum

example (states initial terminal : Nat → Prop) (step : Nat → Nat → Prop)
    (a : RankAnalysis Nat states initial terminal step) (y : Nat) :
    a.rank y ≠ none ↔ ∃ x, initial x ∧ Relation.TransGen step x y :=
  a.positive_is_path y

example (states initial terminal : Nat → Prop) (step : Nat → Nat → Prop)
    (a : RankAnalysis Nat states initial terminal step) (y : Nat)
    (finish : terminal y) (member : a.rank y ≠ none)
    (minimum : ∀ t, terminal t → a.positive t → a.distance y ≤ a.distance t) :
    ∃ x, initial x ∧ PathLength step (a.distance y) x y ∧
      ∀ n u v, initial u → terminal v → PathLength step n u v → a.distance y ≤ n :=
  a.terminal_rank_gives_shortest_witness y finish member minimum

end

section
open Norn.Assurance.Counterexamples
example : ¬ admissionFault.AdmissionSoundness := malformed_admission_breaks_soundness
example : ¬ executionFault.ExecutionRefinement := lost_write_breaks_execution_refinement
example : ¬ privacyFault.ObserverNoninterference := balance_disclosure_breaks_noninterference
example : ¬ featureFault.FeatureCompleteness := missing_client_breaks_feature_completeness
example : ¬ progressFault.AcceptedProgress := lost_delivery_breaks_fair_progress
end

section
open Norn.Assurance.Capacity

example (submitted : List Objective) (chosen : Objective) :
    chosen ∈ frontier submitted ↔
      chosen ∈ submitted ∧ ∀ other, other ∈ submitted → ¬ dominates other chosen :=
  mem_frontier_iff submitted chosen

example (submitted : List Objective) (lost : Objective)
    (h : lost ∈ submitted) (drop : lost ∉ frontier submitted) :
    ∃ winner, winner ∈ frontier submitted ∧ dominates winner lost :=
  excluded_has_returned_dominator submitted lost h drop

example (submitted : List Objective) (first : Objective) (i : Nat)
    (h : first ∈ submitted) (tied : {first with index := i} ∈ submitted) :
    first ∈ frontier submitted ↔ {first with index := i} ∈ frontier submitted :=
  tied_scores_preserve_membership submitted first i h tied
end

section
open Norn.Assurance.Probes

example (n : Nat) (q : Strategy)
    (same : ∀ w, (run w q).1 = (run w (productionScan n 0)).1) (w : Host) :
    First w 0 n (run w (productionScan n 0)).1 ∧
      (run w (productionScan n 0)).2.length ≤ (run w q).2.length :=
  version_scan_probe_optimal n q same w

end

section
open Norn.Assurance.Persistence

example (k : Nat) (log : Journal) (client : List Response → Option Command) (fuel : Nat) :
    (runAdaptive (connect journal authorize) client fuel (log, index (replay log)) []).outputs =
    (runAdaptive (connect (checkpoint k) authorize) client fuel
      (⟨replay log, []⟩, index (replay log)) []).outputs :=
  (checkpoint_replaces_journal k log ⟨replay log, []⟩ ⟨rfl, Nat.zero_le _⟩ client fuel []).1

example (left right : Journal) (queries : List Query)
    (hiddenLeft : ∀ q ∈ queries, Hidden (replay left) q)
    (hiddenRight : ∀ q ∈ queries, Hidden (replay right) q) :
    history (connect journal authorize) (left, index (replay left)) (queries.map Command.read) =
    history (connect journal authorize) (right, index (replay right)) (queries.map Command.read) :=
  journal_noninterference left right queries hiddenLeft hiddenRight

example (row : Row) (expected : Nat) (query : Query) (commands : List Command)
    (currentRevision : expected = revision (index (some row)))
    (oldEpoch : query.epoch = row.stamp.epoch) :
    disclose query (storageRun (storage (some row) (.revoke expected)).1 commands) = .missing :=
  successful_revocation_prevents_old_epoch_disclosure row expected query commands currentRevision oldEpoch

end

section
open Norn.Assurance.Booking

example (initial : Booking.State) (events : Nat → Booking.Event)
    (start : conserved initial) (no_posts : initial.posted = 0)
    (no_releases : initial.released = 0) (n : Nat) :
    (run initial events n).posted + (run initial events n).held +
      (run initial events n).released = initial.held :=
  resolution_conserves_initial_hold initial events start no_posts no_releases n

example (initial : Booking.State) (events : Nat → Booking.Event)
    (scheduled : fair initial events)
    (clock : ∃ n, initial.deadline ≤ (run initial events n).now) :
    ∃ n, terminal (run initial events n) :=
  expiry_finishes_fair_run initial events scheduled clock

end

example (events : List Subscription.Event) :
    Subscription.Isolated (Subscription.replay Subscription.initial events) :=
  Subscription.every_history_isolated events

example (events : List Subscription.Event) (value : Nat) :
    let s := Subscription.replay Subscription.initial events
    let received := Subscription.step (Subscription.step s .authorizedInstall) (.frame s.nextId value)
    received.cache = some (s.nextId, value) ∧
      (s.nextId, value) ∈ received.queued ∧ received.authorized = true :=
  Subscription.availability_after_any_history events value

example (s : Delivery.Session) (q : Persistence.Query) (row : Persistence.Row)
    (present : Persistence.replay s.log = some row) (wasCurrent : q.epoch = row.stamp.epoch)
    (events : List (Delivery.Event s.client.nextId)) :
    history (Delivery.watch q s.client.nextId) (Delivery.revoked s row.stamp.revision) events =
      List.replicate events.length (none, []) :=
  Delivery.no_old_values_after_revocation s q row present wasCurrent events

example (s : Delivery.Session) (q : Persistence.Query) (row : Persistence.Row)
    (present : Persistence.replay s.log = some row) (cleared : Persistence.Visible row q) :
    history (Delivery.watch q s.client.nextId) s [.reconnect, .lookup] =
      [(none, []), (some (s.client.nextId, row.value), [(s.client.nextId, row.value)])] :=
  Delivery.authorized_subscription_receives_value s q row present cleared

example : Cash.model.Guarantees := Cash.treasury_five_promises
example (actorGrant : Bool) (d : Cash.Disk) (amount : Nat) :
    Cash.dispatch Treasury.baseRelease actorGrant d (.reconcile amount) = (d, .denied) :=
  Cash.unmodified_treasury_refuses_release actorGrant d amount

example (m : Engine) : AdmissionSoundnessRules m → m.AdmissionSoundness := admission_soundness
example (m : Engine) : ExecutionRefinementRules m → m.ExecutionRefinement := execution_refinement
example (m : Engine) : ObserverNoninterferenceRules m → m.ObserverNoninterference := observer_noninterference
example (m : Engine) : FeatureCompletenessRules m → m.FeatureCompleteness := feature_completeness
example (m : Engine) : AcceptedProgressRules m → m.AcceptedProgress := accepted_progress
example (m : Engine) : Rules m → m.Guarantees := compose_engine


example (a b c : Machine Nat Nat Nat) (r q : Nat → Nat → Prop)
    (left : Refines a b r) (right : Refines b c q) :
    Refines a c (fun x z => ∃ y, r x y ∧ q y z) :=
  refinements_compose left right

example (machine : Machine Nat Nat Nat) (low : Nat → Nat → Prop)
    (step : Refines machine machine low) (inputs : List Nat)
    (x y : Nat) (init : low x y) :
    history machine x inputs = history machine y inputs :=
  relational_noninterference step inputs init

example (s : Storage) (tx : Commit) (fresh : tx.right ∉ rights s.durable) :
    (recover (stage s tx)).durable = s.durable ∧
    (recover (flush (stage s tx))).durable = tx :: s.durable ∧
    tx ∈ (recover (flush (stage s tx))).durable :=
  atomic_commit_across_crash s tx fresh

example (d : Document) (r : Request) (v : Nat) (hidden : d.confidential = true)
    (seen : disclose d r = some v) : d.release = some ⟨r, d.row, d.revision⟩ :=
  confidential_version_requires_matching_release hidden seen

example (a e f term : Nat → Prop) (fair : WeakFair e f)
    (enabled : ∀ n t, a n → n ≤ t → (∀ k, n ≤ k → k ≤ t → ¬ term k) → e t)
    (finish : ∀ t, f t → term (t + 1)) (n : Nat) (accepted : a n) :
    ∃ t, n ≤ t ∧ term t :=
  progress_under_weak_fairness fair enabled finish accepted

example (t : Nat → Prop) (rank : Nat → Nat)
    (decreases : ∀ n, ¬ t n → rank (n + 1) < rank n) (start : Nat) :
    ∃ n, start ≤ n ∧ t n := progress_by_decreasing_rank rank t decreases start

example : HasSuccessfulWitness treasuryStep (fun s => s ∈ Treasury.initial)
    (fun s => s ∈ Treasury.terminal) := treasury_declared_reachability

#print axioms Norn.Assurance.reachable_invariant
#print axioms Norn.Assurance.closed_set_refutes_journey
#print axioms Norn.Assurance.treasury_declared_reachability
#print axioms Norn.Assurance.concrete_history_noninterference
#print axioms Norn.Assurance.progress_by_decreasing_rank
#print axioms Norn.Assurance.admitted_journey
#print axioms Norn.Assurance.simulation_iff_steps
#print axioms Norn.Assurance.enabled_trace
#print axioms Norn.Assurance.trace_result
#print axioms Norn.Assurance.matched_run
#print axioms Norn.Assurance.input_only_simulation_can_change_the_answer
#print axioms Norn.Assurance.refinement_iff_simulation
#print axioms Norn.Assurance.refinement_preserves_run
#print axioms Norn.Assurance.aligned_histories
#print axioms Norn.Assurance.observation_simulation
#print axioms Norn.Assurance.refinements_compose
#print axioms Norn.Assurance.refinement_preserves_history
#print axioms Norn.Assurance.relational_noninterference
#print axioms Norn.Assurance.progress_under_weak_fairness
#print axioms Norn.Assurance.publish_preserves_affine_ownership
#print axioms Norn.Assurance.replay_does_not_consume_twice
#print axioms Norn.Assurance.refusal_has_no_state_effect
#print axioms Norn.Assurance.atomic_commit_across_crash
#print axioms Norn.Assurance.durable_step_retains_receipt
#print axioms Norn.Assurance.multi_stage_recovery_retains_receipt
#print axioms Norn.Assurance.successful_read_binds_version_and_scope
#print axioms Norn.Assurance.confidential_version_requires_matching_release
#print axioms Norn.Assurance.hidden_matches_absent
#print axioms Norn.Assurance.Controls.secret_changes_preserve_public_observation
#print axioms Norn.Assurance.Controls.hidden_count_breaks_noninterference
#print axioms Norn.Assurance.Controls.dropped_confidential_label_is_detected
#print axioms Norn.Assurance.Controls.stale_revision_is_not_a_release
#print axioms Norn.Assurance.Controls.revoked_grant_cannot_be_replayed
#print axioms Norn.Assurance.Controls.current_grant_is_usable
#print axioms Norn.Assurance.Controls.advertised_action_has_positive_witness
#print axioms Norn.Assurance.Controls.missing_feature_witness_is_detected
#print axioms Norn.Assurance.Controls.fair_run_exists
#print axioms Norn.Assurance.Controls.fair_run_completes
#print axioms Norn.Assurance.Controls.safety_does_not_imply_progress
#print axioms Norn.Assurance.Controls.early_ack_is_lost_on_crash
#print axioms Norn.Assurance.Controls.dropping_outbox_invalidates_the_commit
#print axioms Norn.Assurance.Controls.duplicate_right_violates_ownership
#print axioms Norn.Assurance.Controls.impossible_initial_state_prevents_witness
#print axioms Norn.Assurance.Controls.hidden_row_cannot_change_count_or_order
#print axioms Norn.Assurance.Controls.missing_index_filter_is_detected
#print axioms Norn.Assurance.Controls.retained_subscription_after_revocation_is_detected
#print axioms Norn.Assurance.domain_history
#print axioms Norn.Assurance.adaptive_implementation_replacement
#print axioms Norn.Assurance.Persistence.checkpointAdvance_represents
#print axioms Norn.Assurance.Persistence.checkpoint_implements_storage
#print axioms Norn.Assurance.Persistence.dropped_acknowledged_write_makes_later_read_refused
#print axioms Norn.Assurance.Persistence.all_interactions_legal
#print axioms Norn.Assurance.Persistence.checkpoint_replaces_journal
#print axioms Norn.Assurance.Persistence.compact_every_write_preserves_read_but_lost_write_is_observable
#print axioms Norn.Assurance.connect_domains
#print axioms Norn.Assurance.replace_private_implementation
#print axioms Norn.Assurance.reachable_after_inputs
#print axioms Norn.Assurance.reachable_next
#print axioms Norn.Assurance.admission_soundness
#print axioms Norn.Assurance.refinement_preserves_final_state
#print axioms Norn.Assurance.execution_refinement
#print axioms Norn.Assurance.observer_noninterference
#print axioms Norn.Assurance.feature_completeness
#print axioms Norn.Assurance.fair_descent
#print axioms Norn.Assurance.accepted_progress
#print axioms Norn.Assurance.compose_engine
#print axioms Norn.Assurance.Persistence.publication_preserves_stamp
#print axioms Norn.Assurance.Persistence.handoff_matches_published_revision
#print axioms Norn.Assurance.Persistence.storage_policy_compatible
#print axioms Norn.Assurance.Persistence.journal_implements_storage
#print axioms Norn.Assurance.Persistence.api_models_itself
#print axioms Norn.Assurance.Persistence.every_command_history_is_legal
#print axioms Norn.Assurance.Persistence.journal_preserves_authorized_history
#print axioms Norn.Assurance.Persistence.hidden_row_is_indistinguishable_from_absence
#print axioms Norn.Assurance.Persistence.hidden_lookup_history
#print axioms Norn.Assurance.Persistence.journal_noninterference
#print axioms Norn.Assurance.Persistence.stale_handoff_is_refused
#print axioms Norn.Assurance.Persistence.authorized_publication_then_revocation
#print axioms Norn.Assurance.Persistence.dropping_marking_check_changes_result
#print axioms Norn.Assurance.Capacity.dominates_iff_lt
#print axioms Norn.Assurance.Capacity.dominates_irrefl
#print axioms Norn.Assurance.Capacity.dominates_trans
#print axioms Norn.Assurance.Capacity.mem_frontier_iff
#print axioms Norn.Assurance.Capacity.tied_scores_preserve_membership
#print axioms Norn.Assurance.Capacity.frontier_cover
#print axioms Norn.Assurance.Capacity.returned_is_nondominated
#print axioms Norn.Assurance.Capacity.excluded_has_returned_dominator
#print axioms Norn.Assurance.Probes.prepend_equal_probe
#print axioms Norn.Assurance.Probes.version_scan_exact_cost
#print axioms Norn.Assurance.Probes.unqueried_response_is_irrelevant
#print axioms Norn.Assurance.Probes.same_answer_determines_prefix
#print axioms Norn.Assurance.Probes.all_decisive_rows_must_be_queried
#print axioms Norn.Assurance.Probes.probes_covering_prefix
#print axioms Norn.Assurance.Probes.version_scan_probe_optimal
#print axioms Norn.Assurance.Probes.all_matching_requires_every_probe
#print axioms Norn.Assurance.Probes.repeated_key_can_save_a_probe
#print axioms Norn.Assurance.Graph.path_target_in_states
#print axioms Norn.Assurance.Graph.path_enters_positive
#print axioms Norn.Assurance.Graph.positive_has_path
#print axioms Norn.Assurance.Graph.positive_is_exact
#print axioms Norn.Assurance.Graph.certificate_positive_is_exact
#print axioms Norn.Assurance.Graph.certificate_positive_is_in_states
#print axioms Norn.Assurance.Graph.terminal_verdict_iff_nonempty_path
#print axioms Norn.Assurance.Graph.negative_verdict_iff_no_nonempty_path
#print axioms Norn.Assurance.Graph.unreachable_is_exact_complement
#print axioms Norn.Assurance.Graph.path_length_bounds_rank
#print axioms Norn.Assurance.Graph.returned_terminal_witness_is_shortest
#print axioms Norn.Assurance.Graph.RankAnalysis.ranked_edge
#print axioms Norn.Assurance.Graph.RankAnalysis.initial_edge
#print axioms Norn.Assurance.Graph.RankAnalysis.positive_edge
#print axioms Norn.Assurance.Graph.RankAnalysis.ranked_predecessor
#print axioms Norn.Assurance.Graph.RankAnalysis.distances
#print axioms Norn.Assurance.Graph.RankAnalysis.positive_is_path
#print axioms Norn.Assurance.Graph.RankAnalysis.no_terminal_path_is_exact
#print axioms Norn.Assurance.Graph.RankAnalysis.positive_has_path_of_rank
#print axioms Norn.Assurance.Graph.RankAnalysis.terminal_rank_gives_shortest_witness
#print axioms Norn.Assurance.Counterexamples.malformed_admission_breaks_soundness
#print axioms Norn.Assurance.Counterexamples.lost_write_breaks_execution_refinement
#print axioms Norn.Assurance.Counterexamples.balance_disclosure_breaks_noninterference
#print axioms Norn.Assurance.Counterexamples.success_requires_a_client_step
#print axioms Norn.Assurance.Counterexamples.missing_client_breaks_feature_completeness
#print axioms Norn.Assurance.Counterexamples.lost_delivery_breaks_fair_progress
#print axioms Norn.Assurance.Cash.absent_grant_fails_closed
#print axioms Norn.Assurance.Cash.unmodified_treasury_refuses_release
#print axioms Norn.Assurance.Cash.band_correct
#print axioms Norn.Assurance.Cash.decision_refinement
#print axioms Norn.Assurance.Cash.append_projection
#print axioms Norn.Assurance.Cash.execution_projection
#print axioms Norn.Assurance.Cash.stage_projection
#print axioms Norn.Assurance.Cash.reply_projection
#print axioms Norn.Assurance.Cash.balance_preserved
#print axioms Norn.Assurance.Cash.release_authorized
#print axioms Norn.Assurance.Cash.cash_projection_equal
#print axioms Norn.Assurance.Cash.eligible_from_open
#print axioms Norn.Assurance.Cash.success_from_counting
#print axioms Norn.Assurance.Cash.compiled_well_formed
#print axioms Norn.Assurance.Cash.valid_transition
#print axioms Norn.Assurance.Cash.closed_persists
#print axioms Norn.Assurance.Cash.initial_current
#print axioms Norn.Assurance.Cash.treasury_five_promises
#print axioms Norn.Assurance.Cash.recorded_only_once
#print axioms Norn.Assurance.Cash.exact_release_identifies_balance
#print axioms Norn.Assurance.Booking.tick_conserves
#print axioms Norn.Assurance.Booking.run_conserves
#print axioms Norn.Assurance.Booking.tick_total
#print axioms Norn.Assurance.Booking.run_total
#print axioms Norn.Assurance.Booking.history_conserves_initial_hold
#print axioms Norn.Assurance.Booking.resolution_conserves_initial_hold
#print axioms Norn.Assurance.Booking.tick_deadline
#print axioms Norn.Assurance.Booking.tick_capacity
#print axioms Norn.Assurance.Booking.run_capacity
#print axioms Norn.Assurance.Booking.run_within_capacity
#print axioms Norn.Assurance.Booking.run_deadline
#print axioms Norn.Assurance.Booking.tick_time_monotone
#print axioms Norn.Assurance.Booking.run_time_monotone
#print axioms Norn.Assurance.Booking.terminal_stays_terminal
#print axioms Norn.Assurance.Booking.terminal_step_unchanged
#print axioms Norn.Assurance.Booking.run_time_nondecreasing
#print axioms Norn.Assurance.Booking.expiry_finishes_fair_run
#print axioms Norn.Assurance.Booking.partial_post_stays_pending
#print axioms Norn.Assurance.Booking.partial_void_stays_pending
#print axioms Norn.Assurance.Booking.nonvacuous_fair_expiry
#print axioms Norn.Assurance.Persistence.write_never_decreases_epoch
#print axioms Norn.Assurance.Persistence.storage_never_decreases_epoch
#print axioms Norn.Assurance.Persistence.successful_revocation_advances_epoch
#print axioms Norn.Assurance.Persistence.command_history_never_decreases_epoch
#print axioms Norn.Assurance.Persistence.stale_epoch_disclosure_is_missing
#print axioms Norn.Assurance.Persistence.revoked_epoch_cannot_be_restored_by_commands
#print axioms Norn.Assurance.Persistence.successful_revocation_prevents_old_epoch_disclosure
#print axioms Norn.Assurance.Persistence.stale_read_after_history_is_missing
#print axioms Norn.Assurance.Persistence.rollback_would_restore_old_authority_without_epoch_guard
#print axioms Norn.Assurance.Persistence.publication_cannot_roll_back_revocation_epoch
#print axioms Norn.Assurance.Persistence.fresh_authority_remains_available_after_revocation
#print axioms Norn.Assurance.Cash.admissionRules
#print axioms Norn.Assurance.Cash.refinementRules
#print axioms Norn.Assurance.Cash.privacyRules
#print axioms Norn.Assurance.Subscription.step_preserves_isolation
#print axioms Norn.Assurance.Subscription.replay_preserves_isolation
#print axioms Norn.Assurance.Subscription.initial_isolated
#print axioms Norn.Assurance.Subscription.every_history_isolated
#print axioms Norn.Assurance.Subscription.stale_frame_is_ignored
#print axioms Norn.Assurance.Subscription.queued_frame_matches_live_authority
#print axioms Norn.Assurance.Subscription.step_next_id_monotone
#print axioms Norn.Assurance.Subscription.replay_next_id_monotone
#print axioms Norn.Assurance.Subscription.reauthorization_after_revocation_is_fresh
#print axioms Norn.Assurance.Subscription.reauthorization_after_disconnect_is_fresh
#print axioms Norn.Assurance.Subscription.availability_after_any_history
#print axioms Norn.Assurance.Subscription.omitting_only_identifier_match_leaks_stale_frame
#print axioms Norn.Assurance.Delivery.fetch_uses_replayed_row
#print axioms Norn.Assurance.Delivery.revocation_starts_separation
#print axioms Norn.Assurance.Delivery.separation_preserved
#print axioms Norn.Assurance.Delivery.empty_observations
#print axioms Norn.Assurance.Delivery.no_old_values_after_revocation
#print axioms Norn.Assurance.Delivery.revoked_observations_independent_of_stored_and_inflight_values
#print axioms Norn.Assurance.Delivery.authorized_subscription_receives_value
