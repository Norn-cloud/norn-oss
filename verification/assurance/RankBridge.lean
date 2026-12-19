import Shortest

namespace Norn.Assurance.Graph

universe u

variable {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}

noncomputable def inputRank (rank : State → Option Nat) (initial : State → Prop) (source : State) :
    Option Nat := by
  classical
  exact if initial source then some 0 else rank source

def rankEdgeValid (target source : Option Nat) : Prop :=
  match source with
  | none => True
  | some sourceDistance =>
    match target with
    | none => False
    | some targetDistance => targetDistance ≤ sourceDistance + 1

def rankTargetValid (rank : State → Option Nat) (initial : State → Prop)
    (incoming : State → List State) (target : State) : Prop :=
  (∀ source, source ∈ incoming target →
    rankEdgeValid (rank target) (inputRank rank initial source)) ∧
  ∀ n, rank target = some n → 0 < n ∧ ∃ source k, source ∈ incoming target ∧
    inputRank rank initial source = some k ∧ n = k + 1

structure RankAnalysis (State : Type u) (states initial terminal : State → Prop)
    (step : State → State → Prop) where
  rank : State → Option Nat
  incoming : State → List State
  initial_inside : ∀ source, initial source → states source
  terminal_inside : ∀ target, terminal target → states target
  step_inside : ∀ source target, step source target → states source ∧ states target
  incoming_exact : ∀ target, states target → ∀ source,
    source ∈ incoming target ↔ states source ∧ step source target
  rank_inside : ∀ target, rank target ≠ none → states target
  targets_valid : ∀ target, states target →
    rankTargetValid rank initial incoming target

namespace RankAnalysis

variable (analysis : RankAnalysis State states initial terminal step)

def positive (target : State) : Prop := analysis.rank target ≠ none

def unreachable (target : State) : Prop := ¬ initial target ∧ analysis.rank target = none

def distance (target : State) : Nat := (analysis.rank target).getD 0

theorem ranked_edge {x y : State} (edge : step x y) (n : Nat)
    (input : inputRank analysis.rank initial x = some n) :
    analysis.positive y ∧ analysis.distance y ≤ n + 1 := by
  have inside := analysis.step_inside x y edge
  have listed := (analysis.incoming_exact y inside.2 x).mpr ⟨inside.1, edge⟩
  have bound := (analysis.targets_valid y inside.2).1 x listed
  rw [input] at bound
  cases hy : analysis.rank y with
  | none =>
      rw [hy] at bound
      exact False.elim bound
  | some _ =>
      rw [hy] at bound
      refine ⟨by simp [positive, hy], ?_⟩
      unfold distance
      rw [hy]
      exact bound

theorem initial_edge (x y : State) (start : initial x) (edge : step x y) :
    analysis.positive y ∧ analysis.distance y ≤ 1 :=
  analysis.ranked_edge edge 0 (by simp [inputRank, start])

theorem positive_edge (x y : State) (reached : analysis.positive x) (edge : step x y) :
    analysis.positive y ∧ analysis.distance y ≤ analysis.distance x + 1 := by
  by_cases start : initial x
  · have seed := analysis.initial_edge x y start edge
    exact ⟨seed.1, Nat.le_trans seed.2 (Nat.succ_le_succ (Nat.zero_le _))⟩
  · cases hx : analysis.rank x with
    | none => exact (reached hx).elim
    | some n =>
      have input : inputRank analysis.rank initial x = some n := by
        simpa [inputRank, start] using hx
      have value : analysis.distance x = n := by simp [distance, hx]
      rw [value]
      exact analysis.ranked_edge edge n input

theorem ranked_predecessor (y : State) (reached : analysis.positive y) :
    ∃ x, step x y ∧ ((initial x ∧ analysis.distance y = 1) ∨
      (analysis.positive x ∧ analysis.distance y = analysis.distance x + 1)) := by
  have inside := analysis.rank_inside y reached
  cases hy : analysis.rank y with
  | none => exact (reached hy).elim
  | some n =>
    obtain ⟨x, k, listed, input, next⟩ := ((analysis.targets_valid y inside).2 n hy).2
    have edge := ((analysis.incoming_exact y inside x).mp listed).2
    have value : analysis.distance y = n := by simp [distance, hy]
    by_cases start : initial x
    · have zero : 0 = k := by simpa [inputRank, start] using input
      exact ⟨x, edge, Or.inl ⟨start, by omega⟩⟩
    · have hx : analysis.rank x = some k := by simpa [inputRank, start] using input
      have prior : analysis.distance x = k := by simp [distance, hx]
      exact ⟨x, edge, Or.inr ⟨by simp [positive, hx], by omega⟩⟩

def certificate : Certificate states initial terminal step where
  positive := analysis.positive
  unreachable := analysis.unreachable
  rank := analysis.distance
  initial_in_states := analysis.initial_inside
  terminal_in_states := analysis.terminal_inside
  step_inside_states := analysis.step_inside
  positive_predecessor := by
    intro y member
    obtain ⟨x, edge, prior⟩ := analysis.ranked_predecessor y member
    refine ⟨x, edge, ?_⟩
    rcases prior with ⟨start, _⟩ | ⟨reached, next⟩
    · exact Or.inl start
    · exact Or.inr ⟨reached, by omega⟩
  positive_seed := fun x y start edge => (analysis.initial_edge x y start edge).1
  positive_closed := fun x y prior edge => (analysis.positive_edge x y prior edge).1
  unreachable_exact := by
    intro y _
    simp [unreachable, positive]

def distances : Distances analysis.certificate where
  from_initial := fun x y start edge => (analysis.initial_edge x y start edge).2
  along_positive := fun x y prior edge => (analysis.positive_edge x y prior edge).2

theorem positive_is_path (target : State) :
    analysis.positive target ↔ PositivePath step initial target :=
  certificate_positive_is_exact analysis.certificate target

theorem no_terminal_path_is_exact :
    NegativeReport analysis.certificate ↔ ¬ HasTerminalPath step initial terminal :=
  negative_verdict_iff_no_nonempty_path analysis.certificate

theorem positive_has_path_of_rank (target : State) (reached : analysis.positive target) :
    ∃ x, initial x ∧ PathLength step (analysis.distance target) x target := by
  let goal := fun n => ∀ y, analysis.distance y = n → analysis.positive y →
    ∃ x, initial x ∧ PathLength step n x y
  suffices goal (analysis.distance target) from this target rfl reached
  refine Nat.lt_wfRel.wf.induction (C := goal) (analysis.distance target) ?_
  intro n smaller y rankIsN member
  obtain ⟨x, edge, prior⟩ := analysis.ranked_predecessor y member
  rcases prior with ⟨start, one⟩ | ⟨earlier, next⟩
  · rw [← rankIsN, one]
    exact ⟨x, start, PathLength.single edge⟩
  · have lt : analysis.distance x < n := by omega
    obtain ⟨root, start, path⟩ := smaller (analysis.distance x) lt x rfl earlier
    rw [← rankIsN, next]
    exact ⟨root, start, PathLength.tail path edge⟩

theorem terminal_rank_gives_shortest_witness (target : State)
    (finished : terminal target) (reached : analysis.positive target)
    (minimum : ∀ t, terminal t → analysis.positive t → analysis.distance target ≤ analysis.distance t) :
    ∃ x, initial x ∧ PathLength step (analysis.distance target) x target ∧
      ∀ n a b, initial a → terminal b → PathLength step n a b → analysis.distance target ≤ n := by
  obtain ⟨x, start, path⟩ := analysis.positive_has_path_of_rank target reached
  exact ⟨x, start, path, (returned_terminal_witness_is_shortest
    analysis.certificate analysis.distances start finished path minimum).2⟩

end RankAnalysis
end Norn.Assurance.Graph
