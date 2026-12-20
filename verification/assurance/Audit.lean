import Adaptive
import Composition
import Counterexamples

open Norn.Assurance

section
open Norn.Assurance.Counterexamples
example : model.Guarantees := base_guarantees
example : ¬ admissionFault.AdmissionSoundness := malformed_admission_breaks_soundness
example : ¬ executionFault.ExecutionRefinement := lost_write_breaks_execution_refinement
example : ¬ privacyFault.ObserverNoninterference := balance_disclosure_breaks_noninterference
example : ¬ featureFault.FeatureCompleteness := missing_client_breaks_feature_completeness
example : ¬ progressFault.AcceptedProgress := lost_delivery_breaks_fair_progress
example : ¬ trivialFinishFault.AcceptedProgress := always_finished_breaks_pending_progress
end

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

#print axioms Norn.Assurance.reachable_invariant
#print axioms Norn.Assurance.closed_set_refutes_journey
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
#print axioms Norn.Assurance.Counterexamples.publicInput_injective
#print axioms Norn.Assurance.Counterexamples.base_guarantees
#print axioms Norn.Assurance.Counterexamples.malformed_admission_breaks_soundness
#print axioms Norn.Assurance.Counterexamples.lost_write_breaks_execution_refinement
#print axioms Norn.Assurance.Counterexamples.balance_disclosure_breaks_noninterference
#print axioms Norn.Assurance.Counterexamples.success_requires_a_client_step
#print axioms Norn.Assurance.Counterexamples.missing_client_breaks_feature_completeness
#print axioms Norn.Assurance.Counterexamples.lost_delivery_breaks_fair_progress
#print axioms Norn.Assurance.Counterexamples.always_finished_breaks_pending_progress
