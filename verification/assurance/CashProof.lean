import Composition
import Inputs
import CashFlow
import CashWork

namespace Norn.Assurance.Cash

theorem compiled_well_formed : WellFormed compiled := by
  unfold WellFormed
  decide

theorem valid_transition (p : Policy) (balance : Nat) (s : Stage)
    (before : ValidStage p balance s) (i : Command) :
    ValidStage p balance (specified p balance s i).1 := by
  cases s with
  | opened => cases i <;> exact True.intro
  | counting =>
      cases i with
      | reconcile n =>
          by_cases limit : n ≤ p.maximum
          · cases b : permittedBand p balance n <;> simp [specified, limit, b, ValidStage]
          · simp [specified, limit, ValidStage]
      | _ => exact True.intro
  | closed amount band sent => cases sent <;> cases i <;> exact before

theorem closed_persists (p : Policy) (d : Disk) (i : Command) (amount : Nat) (band : Band)
    (sent : Bool) (closed : d.current = .closed amount band sent) :
    ∃ later, (execute p d i).1.current = .closed amount band later ∧ (sent = true → later = true) := by
  rw [stage_projection, closed]
  cases sent <;> cases i <;> simp [specified]

theorem initial_current (d : Disk) (start : d.journal = []) : d.current = .opened := by
  simp [Disk.current, start]

theorem admissionRules : AdmissionSoundnessRules model := {
  exampleProgram := ⟨compiled, rfl, rfl⟩
  check := by
    intro p admitted
    have same : p = compiled := admitted.1
    subst p
    exact ⟨compiled_well_formed, ⟨0, []⟩, Nat.zero_le _, rfl⟩
  init := by
    intro p _ d initial
    change Valid p d
    refine ⟨initial.1, ?_⟩
    rw [initial_current d initial.2]
    exact True.intro
  preserve := by
    intro p _ d inv i
    refine ⟨?_, execution_projection p d i, closed_persists p d i⟩
    change Valid p (execute p d i).1
    unfold Valid
    rw [balance_preserved, stage_projection]
    exact ⟨inv.1, valid_transition p d.balance d.current inv.2 i⟩
}

theorem refinementRules : ExecutionRefinementRules model := {
  beginSpec := by
    intro _ _ d initial
    exact ⟨view d, rfl, initial.1, initial_current d initial.2⟩
  simulate := by
    intro p _ d a represents i
    change view d = a at represents
    subst a
    have same := execution_projection p d i
    exact ⟨congrArg Prod.snd same, congrArg Prod.fst same⟩
}

def cashRules : Rules model :=
  ⟨admissionRules, refinementRules, privacyRules, featureRules, workRules⟩

theorem treasury_five_promises : model.Guarantees := compose_engine cashRules

theorem recorded_only_once (p : Policy) (amount : Nat) (band : Band)
    (inputs : List Command) (d : Disk) (sent : Bool) (closed : d.current = .closed amount band sent) :
    ∀ b, Reply.recorded b ∉ history (execute p) d inputs := by
  induction inputs generalizing d sent with
  | nil => simp [history]
  | cons i rest ih =>
      obtain ⟨later, remains, _⟩ := closed_persists p d i amount band sent closed
      intro b
      have noNext : Reply.recorded b ≠ (execute p d i).2 := by
        rw [reply_projection, closed]
        cases sent <;> cases i <;> simp [specified]
      rw [history]
      intro member
      exact (List.mem_cons.mp member).elim noNext (ih _ later remains b)

theorem exact_release_identifies_balance (p : Policy) (d : Disk) (amount : Nat)
    (counting : d.current = .counting) (bound : amount ≤ p.maximum) :
    Signal.release .exactCount ∈ releases p d (.reconcile amount) ↔ amount = d.balance := by
  have permitted : d.current = .counting ∧ amount ≤ p.maximum := ⟨counting, bound⟩
  rw [releases, ite_eq_left permitted, List.mem_singleton]
  unfold permittedBand
  split
  · exact iff_of_true rfl ‹amount = d.balance›
  · rename_i different
    split <;> exact iff_of_false (by decide) different

end Norn.Assurance.Cash

namespace Norn.Assurance

def treasuryStep (s t : String) : Prop := ∃ action, (s, action, t) ∈ Treasury.edges

theorem treasury_declared_reachability :
    HasSuccessfulWitness treasuryStep (fun s => s ∈ Treasury.initial)
      (fun s => s ∈ Treasury.terminal) := by
  have first : treasuryStep "open" "counting" := ⟨"begin_count", by decide⟩
  have last : treasuryStep "counting" "closed" := ⟨"reconcile_count", by decide⟩
  exact ⟨"open", "closed", by decide, by decide, .tail (.single first) last⟩

end Norn.Assurance
