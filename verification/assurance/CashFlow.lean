import CashShift

namespace Norn.Assurance.Cash

theorem cash_projection_equal (p : Policy) (x y : Disk) (i : Command)
    (current : x.current = y.current) (sameRelease : releases p x i = releases p y i) :
    specified p x.balance x.current i = specified p y.balance y.current i := by
  rw [← current]
  cases i with
  | reconcile n =>
      cases stage : x.current with
      | opened => rfl
      | closed _ _ _ => rfl
      | counting =>
          by_cases limit : n ≤ p.maximum
          · have bands : permittedBand p x.balance n = permittedBand p y.balance n := by
              simpa [releases, ← current, stage, limit] using sameRelease
            simp only [specified, bands]
          · simp [specified, limit]
  | _ =>
      cases x.current with
      | opened => rfl
      | counting => rfl
      | closed _ _ sent => cases sent <;> rfl

theorem privacyRules : ObserverNoninterferenceRules model := {
  protectedCase := ⟨compiled, (), ⟨rfl, rfl⟩, True.intro⟩
  contrast := by
    intro p admitted observer _
    cases observer
    have same : p = compiled := admitted.1
    subst p
    refine ⟨⟨0, []⟩, ⟨1, []⟩, [.beginCount], [.beginCount], .reconcile 3, .reconcile 3,
      ⟨Nat.zero_le _, rfl⟩, ⟨by decide, rfl⟩, ?_⟩
    exact ⟨by decide, rfl, rfl, by decide⟩
  authorize := by
    intro p admitted _ d _ i v member
    have same : p = compiled := admitted.1
    subst p
    exact release_authorized d i v member
  unwind := by
    intro p _ _ x y _ _ samePublic i j sameInput sameRelease
    change [Signal.publicStage x.current] = [Signal.publicStage y.current] at samePublic
    change [Signal.request i] = [Signal.request j] at sameInput
    have current := Signal.publicStage.inj (List.cons.inj samePublic).1
    have eq := Signal.request.inj (List.cons.inj sameInput).1
    subst j
    have projection := cash_projection_equal p x y i current sameRelease
    change Signal.result (execute p x i).2 = Signal.result (execute p y i).2 ∧
      [Signal.publicStage (execute p x i).1.current] = [Signal.publicStage (execute p y i).1.current]
    rw [reply_projection p x i, reply_projection p y i, stage_projection p x i, stage_projection p y i, projection]
    exact ⟨rfl, rfl⟩
}

end Norn.Assurance.Cash
