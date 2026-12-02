module

public import Quint

quint_module "authorization-commit-boundary.qnt" (main := authorization_commit_boundary) (declared := false)
  (invariants := [typeOk, atMostOnce, acceptedOnlyWithExactBindings, acceptedOnlyWithFreshVersions,
    acceptedOnlyWithinValidityWindow, rejectionPreservesCommitAuthority])

#gen_steps

structure Inv (s : State FieldAbstractType) : Prop where
  pv : s.policyVersion ≥ 1
  ae : s.authorizationEpoch ≥ 1
  rv : s.resourceVersion ≥ 1
  lt : s.logicalTime ≥ 1
  done : s.committed = true → s.commitCount = 1
  fresh0 : s.committed = false → s.commitCount = 0
  bound : s.committed = true → s.committedWellFormed = true ∧ s.committedIdentityBound = true ∧
    s.committedScopeBound = true ∧ s.committedOperationBound = true ∧ s.committedPolicyIdentityBound = true ∧
    s.committedPolicyAllows = true ∧ s.committedPolicyActive = true ∧ s.committedGrantActive = true
  versions : s.committed = true → s.committedExpectedPolicyVersion = s.committedGrantPolicyVersion ∧
    s.committedExpectedPolicyVersion = s.committedEvidencePolicyVersion ∧
    s.committedExpectedResourceVersion = s.committedCurrentResourceVersion ∧
    s.committedExpectedResourceVersion = s.committedEvidenceResourceVersion ∧
    s.committedObservedEpoch = s.committedGrantEpoch ∧ s.committedObservedEpoch = s.committedEvidenceEpoch
  window : s.committed = true → s.committedPolicyEvaluatedAt = s.committedAt ∧
    s.committedNotBefore ≤ s.committedAt ∧ (s.committedHasExpiry = true → s.committedAt < s.committedExpiresAt)
  rejected : s.lastRejected = true → s.beforeCommitted = s.committed ∧ s.beforeCommitCount = s.commitCount

theorem inv_init {th : Theory} {s} (h : Initial th s) : Inv s := by
  cases h
  constructor <;> simp

set_option maxHeartbeats 4000000 in
theorem inv_step {th : Theory} {s s'} (h : Inv s) (hs : Step th s s') : Inv s' := by
  obtain ⟨hpv, hae, hrv, hlt, hdone, hzero, hbound, hver, hwin, hrej⟩ := h
  cases hs <;>
    simp -failIfUnchanged only [authorizes, getFrom, FieldRepresentation.get, Bool.and_eq_true, decide_eq_true_eq,
      Bool.not_eq_true, id] at * <;>
    constructor <;> dsimp only <;> grind

theorem typeOk_holds : holds% typeOk := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [typeOk, getFrom, FieldRepresentation.get, id]
  have := h.done
  have := h.fresh0
  refine ⟨⟨⟨⟨h.pv, h.ae⟩, h.rv⟩, h.lt⟩, ?_⟩
  cases hc : st.committed <;> simp_all

theorem atMostOnce_holds : holds% atMostOnce := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [atMostOnce, getFrom, FieldRepresentation.get, id]
  have := h.done
  have := h.fresh0
  cases hc : st.committed <;> simp_all

theorem acceptedOnlyWithExactBindings_holds : holds% acceptedOnlyWithExactBindings := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [acceptedOnlyWithExactBindings, getFrom, FieldRepresentation.get, id]
  have := h.bound
  exact ⟨fun hc => by grind, fun _ => trivial⟩

theorem acceptedOnlyWithFreshVersions_holds : holds% acceptedOnlyWithFreshVersions := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [acceptedOnlyWithFreshVersions, getFrom, FieldRepresentation.get, id]
  have := h.versions
  exact ⟨fun hc => by grind, fun _ => trivial⟩

theorem acceptedOnlyWithinValidityWindow_holds : holds% acceptedOnlyWithinValidityWindow := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [acceptedOnlyWithinValidityWindow, getFrom, FieldRepresentation.get, id]
  have := h.window
  exact ⟨fun hc => by grind, fun _ => trivial⟩

theorem rejectionPreservesCommitAuthority_holds : holds% rejectionPreservesCommitAuthority := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [rejectionPreservesCommitAuthority, getFrom, FieldRepresentation.get, id]
  have := h.rejected
  exact ⟨fun hc => by grind, fun _ => trivial⟩

end authorization_commit_boundary
