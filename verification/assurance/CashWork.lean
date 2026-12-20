import CashShift

namespace Norn.Assurance.Cash

def featureDistance (_p : Policy) (_amount : Nat) (d : Disk) : Nat :=
  if d.current = .opened then 1 else 0

theorem eligible_from_open (p : Policy) (amount : Nat) (d : Disk)
    (phase : d.current = .opened) (bounded : amount ≤ p.maximum)
    (band : permittedBand p d.balance amount ≠ .major) :
    Eligible p amount (execute p d .beginCount).1 := by
  have current := stage_projection p d .beginCount
  simp [Eligible, current, specified, phase, balance_preserved, bounded, band]

theorem success_from_counting (p : Policy) (amount : Nat) (d : Disk)
    (phase : d.current = .counting) (bounded : amount ≤ p.maximum)
    (band : permittedBand p d.balance amount ≠ .major) :
    Success amount d (.reconcile amount) (execute p d (.reconcile amount)).1
      (execute p d (.reconcile amount)).2 ∧
    ∃ _job : Unit, Accepted (execute p d (.reconcile amount)).1.current := by
  have current := stage_projection p d (.reconcile amount)
  have reply := reply_projection p d (.reconcile amount)
  cases value : permittedBand p d.balance amount with
  | exactCount =>
      constructor
      · simp [Success, current, reply, specified, phase, bounded, value]
      · exact ⟨(), by simp [Accepted, current, specified, phase, bounded, value]⟩
  | minor =>
      constructor
      · simp [Success, current, reply, specified, phase, bounded, value]
      · exact ⟨(), by simp [Accepted, current, specified, phase, bounded, value]⟩
  | major => exact False.elim (band value)

def featureRules : FeatureCompletenessRules model where
  exampleFeature := ⟨compiled, (0 : Nat), ⟨rfl, rfl⟩, Nat.zero_le _⟩
  seed := by
    intro p admitted amount promised
    have same : p = compiled := admitted.1
    subst p
    refine ⟨⟨amount, []⟩, Reachable.start ?_, ?_⟩
    · exact ⟨promised, rfl⟩
    · exact ⟨Or.inl rfl, promised, by simp [permittedBand]⟩
  distance := featureDistance
  advance := by
    intro p admitted amount promised d live eligible
    rcases eligible with ⟨phase | phase, bounded, band⟩
    · refine ⟨.beginCount, Or.inl rfl, Or.inr ⟨eligible_from_open p amount d phase bounded band, ?_⟩⟩
      change featureDistance p amount (execute p d .beginCount).1 < featureDistance p amount d
      have current := stage_projection p d .beginCount
      simp [featureDistance, current, specified, phase]
    · exact ⟨.reconcile amount, Or.inr rfl, Or.inl (success_from_counting p amount d phase bounded band)⟩

def remainingFuel (_p : Policy) (_d : Disk) (_i : Command) (n : Nat) : Nat :=
  if n = 0 then 1 else 0

def workRules : AcceptedProgressRules model where
  remaining := remainingFuel
  compute := by
    intro p admitted d live i n notDone
    cases n with
    | zero => exact Nat.zero_lt_one
    | succ n => simp [model] at notDone
  stable := by
    intro _ _ _ _ _ _ _
    rfl
  schedule _ _ _ := .deliver
  schedulerFair := by
    intro _ _ _ _ _ start _
    exact ⟨start, Nat.le_refl _, rfl⟩
  work _ _ _ := 1
  ready := by
    intro p admitted job d live accepted unfinished
    rcases accepted with ⟨amount, band, sent, phase⟩
    cases sent
    · change Pending d.current
      exact ⟨amount, band, phase⟩
    · change ¬ Final d.current at unfinished
      exact False.elim (unfinished ⟨amount, band, phase⟩)
  service := by
    intro p admitted job d live accepted unfinished i
    rcases accepted with ⟨amount, band, sent, phase⟩
    cases sent
    · have current := stage_projection p d i
      cases i <;> simp [model, Final, Accepted, specified, phase, current]
    · change ¬ Final d.current at unfinished
      exact False.elim (unfinished ⟨amount, band, phase⟩)

end Norn.Assurance.Cash
