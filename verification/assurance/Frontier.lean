import Std

namespace Norn.Assurance.Capacity

structure Objective where
  index : Nat
  cost : Nat
  changes : Nat
  uncovered : Nat
  worstShortfall : Nat
  coveredPaths : Nat
  deriving DecidableEq

def totalCoverage : List Objective → Nat
  | [] => 0
  | entry :: rest => entry.coveredPaths + totalCoverage rest

theorem coverage_bounded_by_total {objective : Objective} {objectives : List Objective}
    (member : objective ∈ objectives) : objective.coveredPaths ≤ totalCoverage objectives := by
  induction objectives with
  | nil => simp at member
  | cons head rest ih =>
    rw [totalCoverage]
    rcases List.mem_cons.mp member with same | tail
    · subst objective
      omega
    · have le := ih tail
      omega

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

def potential (limit : Nat) (objective : Objective) : Nat :=
  objective.cost + objective.changes + objective.uncovered +
    objective.worstShortfall + (limit - objective.coveredPaths)

def isMaximal (objectives : List Objective) (target : Objective) : Prop :=
  ∀ other, other ∈ objectives → ¬ dominates other target

noncomputable def frontier (objectives : List Objective) : List Objective := by
  classical
  exact objectives.filter (fun target => decide (isMaximal objectives target))

theorem dominates_irrefl (objective : Objective) : ¬ dominates objective objective := by
  unfold dominates
  omega

theorem dominates_trans {first second third : Objective}
    (firstSecond : dominates first second) (secondThird : dominates second third) :
    dominates first third := by
  rcases firstSecond with ⟨c, d, u, s, p, better⟩
  rcases secondThird with ⟨c', d', u', s', p', _⟩
  refine ⟨Nat.le_trans c c', Nat.le_trans d d', Nat.le_trans u u',
    Nat.le_trans s s', Nat.le_trans p' p, ?_⟩
  rcases better with h | h | h | h | h <;> omega

theorem dominates_decreases_potential {candidate other : Objective} {limit : Nat}
    (candidateBounded : candidate.coveredPaths ≤ limit)
    (dominatesOther : dominates candidate other) :
    potential limit candidate < potential limit other := by
  rcases dominatesOther with ⟨c, d, u, s, p, better⟩
  unfold potential
  rcases better with h | h | h | h | h <;> omega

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
  let limit := totalCoverage objectives
  let goal := fun n => ∀ objective, potential limit objective = n → objective ∈ objectives →
    ∃ returned, returned ∈ frontier objectives ∧
      (returned = objective ∨ dominates returned objective)
  suffices goal (potential limit target) from this target rfl targetMember
  refine Nat.lt_wfRel.wf.induction (C := goal) (potential limit target) ?_
  intro n smaller objective potentialIsN member
  by_cases maximal : isMaximal objectives objective
  · exact ⟨objective, (mem_frontier_iff objectives objective).2 ⟨member, maximal⟩,
      Or.inl rfl⟩
  · have hasDominatingMember : ∃ candidate, candidate ∈ objectives ∧ dominates candidate objective := by
      apply Classical.byContradiction
      intro noDominatingMember
      apply maximal
      intro candidate candidateMember candidateDominates
      exact noDominatingMember ⟨candidate, candidateMember, candidateDominates⟩
    obtain ⟨candidate, candidateMember, candidateDominates⟩ := hasDominatingMember
    have candidateBounded : candidate.coveredPaths ≤ limit := coverage_bounded_by_total candidateMember
    have candidatePotentialLess := dominates_decreases_potential candidateBounded candidateDominates
    rw [potentialIsN] at candidatePotentialLess
    obtain ⟨returned, returnedMember, returnedRelation⟩ :=
      smaller (potential limit candidate) candidatePotentialLess candidate rfl candidateMember
    rcases returnedRelation with returnedIsCandidate | returnedDominatesCandidate
    · subst returned
      exact ⟨candidate, returnedMember, Or.inr candidateDominates⟩
    · exact ⟨returned, returnedMember,
        Or.inr (dominates_trans returnedDominatesCandidate candidateDominates)⟩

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
