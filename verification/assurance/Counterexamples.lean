import CashProof

namespace Norn.Assurance.Counterexamples

open Norn.Assurance.Cash

abbrev malformed : Policy := { compiled with maximum := 0 }

abbrev admissionFault : Engine :=
  { model with admitted := fun p => p = compiled ∨ p = malformed }

theorem malformed_admission_breaks_soundness :
    ¬ admissionFault.AdmissionSoundness := by
  intro sound
  have wrongMaximum : (0 : Nat) = 100000000 := (sound.2 malformed (Or.inr rfl)).1.1
  exact (by decide : (0 : Nat) ≠ 100000000) wrongMaximum

abbrev executionFault : Engine :=
  { model with execute := fun p disk i => (disk, (execute p disk i).2) }

theorem lost_write_breaks_execution_refinement :
    ¬ executionFault.ExecutionRefinement := by
  intro refined
  have live : executionFault.reachable compiled ⟨0, []⟩ :=
    Reachable.start ⟨Nat.zero_le _, rfl⟩
  obtain ⟨account, represented, _, histories⟩ := refined compiled ⟨rfl, rfl⟩ _ live
  have chosen : (0, Stage.opened) = account := represented
  have agreement := (histories [.beginCount, .read]).1
  rw [← chosen] at agreement
  change [Reply.started, .stage .opened] = [.started, .stage .counting] at agreement
  cases agreement

abbrev privacyFault : Engine :=
  { model with execute := fun p disk i =>
      match i with
      | .read => (disk, .recorded (if disk.balance = 0 then .exactCount else .major))
      | _ => execute p disk i }

theorem balance_disclosure_breaks_noninterference :
    ¬ privacyFault.ObserverNoninterference := by
  intro secure
  have liveZero : privacyFault.reachable compiled ⟨0, []⟩ := Reachable.start ⟨Nat.zero_le _, rfl⟩
  have liveOne : privacyFault.reachable compiled ⟨1, []⟩ := Reachable.start ⟨by decide, rfl⟩
  have observed := secure.2.2.2 compiled ⟨rfl, rfl⟩ () _ _ liveZero liveOne rfl
    [(.read, .read)] ⟨rfl, rfl, True.intro⟩
  change [Signal.result (.recorded .exactCount)] = [.result (.recorded .major)] at observed
  cases observed

abbrev featureFault : Engine :=
  { model with client := fun _ _ _ _ => False }

theorem success_requires_a_client_step {m : Engine} {p : m.Program} {f : m.Feature} {x : m.State}
    (path : m.Succeeds p f x) : ∃ i, m.client p f x i := by
  cases path with
  | finish client _ _ => exact ⟨_, client⟩
  | more client _ => exact ⟨_, client⟩

theorem missing_client_breaks_feature_completeness :
    ¬ featureFault.FeatureCompleteness := by
  intro complete
  have live : featureFault.reachable compiled ⟨0, []⟩ := Reachable.start ⟨Nat.zero_le _, rfl⟩
  have eligible : featureFault.eligible compiled 0 ⟨0, []⟩ :=
    ⟨Or.inl rfl, Nat.zero_le _, by decide⟩
  have path := (complete.2 compiled ⟨rfl, rfl⟩ 0 (Nat.zero_le _)).2 _ live eligible
  obtain ⟨_, impossible⟩ := success_requires_a_client_step path
  exact impossible

abbrev progressFault : Engine :=
  { model with execute := fun p disk i =>
      match i with
      | .deliver => (disk, .delivered)
      | _ => execute p disk i }

abbrev pending : Disk := ⟨0, [.closed 0 .exactCount false, .counting]⟩

theorem lost_delivery_breaks_fair_progress :
    ¬ progressFault.AcceptedProgress := by
  intro progress
  have start : progressFault.reachable compiled ⟨0, []⟩ := Reachable.start ⟨Nat.zero_le _, rfl⟩
  have counting : progressFault.reachable compiled ⟨0, [.counting]⟩ :=
    Reachable.next start ⟨.beginCount, rfl⟩
  have live : progressFault.reachable compiled pending :=
    Reachable.next counting ⟨.reconcile 0, rfl⟩
  let events : Nat → Command := fun _ => .deliver
  have fair : progressFault.fair compiled pending events := by
    intro _ time _
    exact ⟨time, Nat.le_refl _, rfl⟩
  have stuck (n : Nat) : progressFault.stream compiled pending events n = pending := by
    induction n with
    | zero => rfl
    | succ n ih => rw [Engine.stream, ih]
  have accepted : progressFault.accepted compiled () (progressFault.stream compiled pending events 0) :=
    ⟨0, .exactCount, false, rfl⟩
  obtain ⟨time, _, finished⟩ :=
    (progress compiled ⟨rfl, rfl⟩ pending live).2.2 events fair () 0 accepted
  rw [stuck time] at finished
  obtain ⟨amount, band, contradiction⟩ := finished
  change Stage.closed 0 .exactCount false = .closed amount band true at contradiction
  cases contradiction

end Norn.Assurance.Counterexamples
