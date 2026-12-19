import Reachability

namespace Norn.Assurance.Graph

universe u

variable {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}

inductive PathLength (step : State → State → Prop) : Nat → State → State → Prop
  | single {source target} : step source target → PathLength step 1 source target
  | tail {count source middle target} :
      PathLength step count source middle → step middle target →
        PathLength step (count + 1) source target

structure Distances (certificate : Certificate states initial terminal step) : Prop where
  from_initial : ∀ source target, initial source → step source target →
    certificate.rank target ≤ 1
  along_positive : ∀ source target, certificate.positive source → step source target →
    certificate.rank target ≤ certificate.rank source + 1

theorem path_length_bounds_rank
    (certificate : Certificate states initial terminal step)
    (distances : Distances certificate) {count source target}
    (start : initial source) (path : PathLength step count source target) :
    certificate.positive target ∧ certificate.rank target ≤ count := by
  induction path with
  | single edge =>
      exact ⟨certificate.positive_seed _ _ start edge,
        distances.from_initial _ _ start edge⟩
  | tail _ edge previous =>
      specialize previous start
      exact ⟨certificate.positive_closed _ _ previous.1 edge,
        Nat.le_trans (distances.along_positive _ _ previous.1 edge)
          (Nat.succ_le_succ previous.2)⟩

theorem returned_terminal_witness_is_shortest
    (certificate : Certificate states initial terminal step)
    (distances : Distances certificate) {count source target}
    (start : initial source) (finish : terminal target)
    (witness : PathLength step count source target)
    (minimum : ∀ t, terminal t → certificate.positive t → count ≤ certificate.rank t) :
    certificate.rank target = count ∧
      ∀ otherCount otherSource otherTarget, initial otherSource → terminal otherTarget →
        PathLength step otherCount otherSource otherTarget → count ≤ otherCount := by
  obtain ⟨member, bound⟩ := path_length_bounds_rank certificate distances start witness
  refine ⟨Nat.le_antisymm bound (minimum target finish member), ?_⟩
  intro otherCount otherSource otherTarget otherStart otherFinish otherPath
  obtain ⟨positive, limit⟩ := path_length_bounds_rank certificate distances otherStart otherPath
  exact Nat.le_trans (minimum otherTarget otherFinish positive) limit

end Norn.Assurance.Graph
