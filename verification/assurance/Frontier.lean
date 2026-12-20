import Mathlib.Order.Preorder.Finite

namespace Norn.Assurance.Capacity

structure Objective where
  index : Nat
  cost : Nat
  changes : Nat
  uncovered : Nat
  worstShortfall : Nat
  coveredPaths : Nat
  deriving DecidableEq

def dominates (candidate other : Objective) : Prop :=
  candidate.cost ≤ other.cost ∧
  candidate.changes ≤ other.changes ∧
  candidate.uncovered ≤ other.uncovered ∧
  candidate.worstShortfall ≤ other.worstShortfall ∧
  other.coveredPaths ≤ candidate.coveredPaths ∧
  (candidate.cost < other.cost ∨
    candidate.changes < other.changes ∨
    candidate.uncovered < other.uncovered ∨
    candidate.worstShortfall < other.worstShortfall ∨
    other.coveredPaths < candidate.coveredPaths)

def score (objective : Objective) :
    OrderDual Nat × OrderDual Nat × OrderDual Nat × OrderDual Nat × Nat :=
  (OrderDual.toDual objective.cost,
    OrderDual.toDual objective.changes,
    OrderDual.toDual objective.uncovered,
    OrderDual.toDual objective.worstShortfall,
    objective.coveredPaths)

instance : Preorder Objective :=
  Preorder.lift score

theorem dominates_iff_lt (candidate other : Objective) :
    dominates candidate other ↔ other < candidate := by
  have scoreLe : ∀ a b : Objective, a ≤ b ↔
      b.cost ≤ a.cost ∧
      b.changes ≤ a.changes ∧
      b.uncovered ≤ a.uncovered ∧
      b.worstShortfall ≤ a.worstShortfall ∧
      a.coveredPaths ≤ b.coveredPaths := fun _ _ => Iff.rfl
  rw [lt_iff_le_not_ge, scoreLe, scoreLe]
  unfold dominates
  constructor
  · intro h
    rcases h with ⟨c, d, u, s, p, better⟩
    refine ⟨⟨c, d, u, s, p⟩, ?_⟩
    intro hge
    rcases hge with ⟨c', d', u', s', p'⟩
    rcases better with h | h | h | h | h
    · exact Nat.not_lt.2 c' h
    · exact Nat.not_lt.2 d' h
    · exact Nat.not_lt.2 u' h
    · exact Nat.not_lt.2 s' h
    · exact Nat.not_lt.2 p' h
  · intro h
    rcases h with ⟨⟨c, d, u, s, p⟩, notGe⟩
    refine ⟨c, d, u, s, p, ?_⟩
    exact Decidable.byContradiction fun notBetter =>
      notGe
        ⟨Nat.le_of_not_lt fun h => notBetter (Or.inl h),
         Nat.le_of_not_lt fun h => notBetter (Or.inr (Or.inl h)),
         Nat.le_of_not_lt fun h => notBetter (Or.inr (Or.inr (Or.inl h))),
         Nat.le_of_not_lt fun h => notBetter (Or.inr (Or.inr (Or.inr (Or.inl h)))),
         Nat.le_of_not_lt fun h => notBetter (Or.inr (Or.inr (Or.inr (Or.inr h))))⟩

def isMaximal (objectives : List Objective) (target : Objective) : Prop :=
  ∀ other, other ∈ objectives → ¬ dominates other target

noncomputable def frontier (objectives : List Objective) : List Objective := by
  classical
  exact objectives.filter (fun target => decide (isMaximal objectives target))

theorem dominates_irrefl (objective : Objective) : ¬ dominates objective objective :=
  fun h => lt_irrefl objective ((dominates_iff_lt objective objective).1 h)

theorem dominates_trans {first second third : Objective}
    (firstSecond : dominates first second) (secondThird : dominates second third) :
    dominates first third :=
  (dominates_iff_lt first third).2
    (lt_trans ((dominates_iff_lt second third).1 secondThird)
      ((dominates_iff_lt first second).1 firstSecond))

theorem mem_frontier_iff (objectives : List Objective) (target : Objective) :
    target ∈ frontier objectives ↔ target ∈ objectives ∧ isMaximal objectives target := by
  classical
  simp [frontier]

theorem tied_scores_preserve_membership (objectives : List Objective) (target : Objective)
    (index : Nat) (first : target ∈ objectives) (second : {target with index := index} ∈ objectives) :
    target ∈ frontier objectives ↔ {target with index := index} ∈ frontier objectives := by
  rw [mem_frontier_iff, mem_frontier_iff]
  exact ⟨fun h => ⟨second, h.2⟩, fun h => ⟨first, h.2⟩⟩

theorem frontier_cover (objectives : List Objective)
    (target : Objective) (targetMember : target ∈ objectives) :
    ∃ returned, returned ∈ frontier objectives ∧
      (returned = target ∨ dominates returned target) := by
  obtain ⟨best, targetLeBest, bestMaximal⟩ :=
    Finset.exists_le_maximal objectives.toFinset (List.mem_toFinset.2 targetMember)
  have bestMember : best ∈ objectives := List.mem_toFinset.1 bestMaximal.prop
  have bestIsMaximal : isMaximal objectives best := fun other otherMember otherDominates =>
    bestMaximal.not_gt (List.mem_toFinset.2 otherMember)
      ((dominates_iff_lt other best).1 otherDominates)
  by_cases bestLeTarget : best ≤ target
  · refine ⟨target, (mem_frontier_iff objectives target).2 ⟨targetMember, ?_⟩, Or.inl rfl⟩
    intro other otherMember otherDominates
    exact bestIsMaximal other otherMember
      ((dominates_iff_lt other best).2
        (lt_of_le_of_lt bestLeTarget ((dominates_iff_lt other target).1 otherDominates)))
  · exact ⟨best, (mem_frontier_iff objectives best).2 ⟨bestMember, bestIsMaximal⟩,
      Or.inr ((dominates_iff_lt best target).2 (lt_of_le_not_ge targetLeBest bestLeTarget))⟩

theorem returned_is_nondominated (objectives : List Objective) (target : Objective)
    (returned : target ∈ frontier objectives) :
    isMaximal objectives target :=
  (mem_frontier_iff objectives target).mp returned |>.2

theorem excluded_has_returned_dominator (objectives : List Objective)
    (target : Objective)
    (targetMember : target ∈ objectives) (excluded : target ∉ frontier objectives) :
    ∃ returned, returned ∈ frontier objectives ∧ dominates returned target := by
  obtain ⟨returned, returnedMember, relation⟩ :=
    frontier_cover objectives target targetMember
  rcases relation with same | dominatesTarget
  · subst returned
    exact (excluded returnedMember).elim
  · exact ⟨returned, returnedMember, dominatesTarget⟩

end Norn.Assurance.Capacity
