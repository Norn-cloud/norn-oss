import Std

namespace Norn.Assurance.Graph

universe u

def PositivePath {State : Type u} (step : State → State → Prop)
    (initial : State → Prop) (target : State) : Prop :=
  ∃ source, initial source ∧ Relation.TransGen step source target

structure Certificate {State : Type u}
    (states initial terminal : State → Prop) (step : State → State → Prop) where
  positive : State → Prop
  unreachable : State → Prop
  rank : State → Nat
  initial_in_states : ∀ state, initial state → states state
  terminal_in_states : ∀ state, terminal state → states state
  step_inside_states : ∀ source target, step source target → states source ∧ states target
  positive_predecessor : ∀ state, positive state →
    ∃ prior, step prior state ∧ (initial prior ∨ (positive prior ∧ rank prior < rank state))
  positive_seed : ∀ source target, initial source → step source target → positive target
  positive_closed : ∀ source target, positive source → step source target → positive target
  unreachable_exact : ∀ state, states state →
    unreachable state ↔ ¬ initial state ∧ ¬ positive state

theorem path_target_in_states
    {State : Type u} {states : State → Prop} {step : State → State → Prop}
    (edgeStates : ∀ source target, step source target → states source ∧ states target)
    {source target : State} (path : Relation.TransGen step source target) :
    states target := by
  cases path with
  | single edge => exact (edgeStates _ _ edge).2
  | tail _ edge => exact (edgeStates _ _ edge).2

theorem path_enters_positive
    {State : Type u} {step : State → State → Prop} {initial positive : State → Prop}
    (seed : ∀ source target, initial source → step source target → positive target)
    (closed : ∀ source target, positive source → step source target → positive target)
    {source target : State} (start : initial source) (path : Relation.TransGen step source target) :
    positive target := by
  induction path with
  | single edge => exact seed _ _ start edge
  | tail _ edge inductionHypothesis => exact closed _ _ inductionHypothesis edge

theorem positive_has_path
    {State : Type u} {step : State → State → Prop} {initial positive : State → Prop}
    {rank : State → Nat}
    (predecessor : ∀ state, positive state →
      ∃ prior, step prior state ∧ (initial prior ∨ (positive prior ∧ rank prior < rank state)))
    (state : State) (member : positive state) :
    PositivePath step initial state := by
  let goal := fun n => ∀ x, rank x = n → positive x → PositivePath step initial x
  suffices goal (rank state) from this state rfl member
  refine Nat.lt_wfRel.wf.induction (C := goal) (rank state) ?_
  intro n smaller x rankIsN positiveState
  obtain ⟨prior, edge, origin⟩ := predecessor x positiveState
  rcases origin with start | ⟨positivePrior, priorRank⟩
  · exact ⟨prior, start, Relation.TransGen.single edge⟩
  · rw [rankIsN] at priorRank
    obtain ⟨root, rootInitial, path⟩ := smaller (rank prior) priorRank prior rfl positivePrior
    exact ⟨root, rootInitial, Relation.TransGen.tail path edge⟩

theorem positive_is_exact
    {State : Type u} {step : State → State → Prop} {initial positive : State → Prop}
    {rank : State → Nat}
    (predecessor : ∀ state, positive state →
      ∃ prior, step prior state ∧ (initial prior ∨ (positive prior ∧ rank prior < rank state)))
    (seed : ∀ source target, initial source → step source target → positive target)
    (closed : ∀ source target, positive source → step source target → positive target)
    (state : State) :
    positive state ↔ PositivePath step initial state := by
  constructor
  · exact positive_has_path predecessor state
  · rintro ⟨source, start, path⟩
    exact path_enters_positive seed closed start path

theorem certificate_positive_is_exact
    {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}
    (certificate : Certificate states initial terminal step) (state : State) :
    certificate.positive state ↔ PositivePath step initial state :=
  positive_is_exact certificate.positive_predecessor certificate.positive_seed
    certificate.positive_closed state

theorem certificate_positive_is_in_states
    {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}
    (certificate : Certificate states initial terminal step) (state : State)
    (positive : certificate.positive state) :
    states state := by
  have exactPositive := (certificate_positive_is_exact certificate state).mp positive
  obtain ⟨source, start, path⟩ := exactPositive
  exact path_target_in_states certificate.step_inside_states path

def ReachesTerminal {State : Type u} {states initial terminal : State → Prop}
    {step : State → State → Prop} (certificate : Certificate states initial terminal step) : Prop :=
  ∃ state, terminal state ∧ certificate.positive state

def HasTerminalPath {State : Type u} (step : State → State → Prop) (initial terminal : State → Prop) : Prop :=
  ∃ source target, initial source ∧ terminal target ∧ Relation.TransGen step source target

theorem terminal_verdict_iff_nonempty_path
    {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}
    (certificate : Certificate states initial terminal step) :
    ReachesTerminal certificate ↔ HasTerminalPath step initial terminal := by
  constructor
  · rintro ⟨target, finish, positive⟩
    have exactPositive := (certificate_positive_is_exact certificate target).mp positive
    obtain ⟨source, start, path⟩ := exactPositive
    exact ⟨source, target, start, finish, path⟩
  · rintro ⟨source, target, start, finish, path⟩
    exact ⟨target, finish,
      path_enters_positive certificate.positive_seed certificate.positive_closed start path⟩

def NegativeReport {State : Type u} {states initial terminal : State → Prop}
    {step : State → State → Prop} (certificate : Certificate states initial terminal step) : Prop :=
  ∀ state, certificate.positive state → ¬ terminal state

theorem negative_verdict_iff_no_nonempty_path
    {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}
    (certificate : Certificate states initial terminal step) :
    NegativeReport certificate ↔ ¬ HasTerminalPath step initial terminal := by
  constructor
  · intro noTerminal ⟨source, target, start, finish, path⟩
    exact noTerminal target
      (path_enters_positive certificate.positive_seed certificate.positive_closed start path) finish
  · intro noPath state positive finish
    apply noPath
    have exactPositive := (certificate_positive_is_exact certificate state).mp positive
    obtain ⟨source, start, path⟩ := exactPositive
    exact ⟨source, state, start, finish, path⟩

theorem unreachable_is_exact_complement
    {State : Type u} {states initial terminal : State → Prop} {step : State → State → Prop}
    (certificate : Certificate states initial terminal step) {state : State}
    (stateInGraph : states state) :
    certificate.unreachable state ↔ ¬ initial state ∧ ¬ PositivePath step initial state := by
  constructor
  · intro unreachable
    have exactCut := (certificate.unreachable_exact state stateInGraph).mp unreachable
    refine ⟨exactCut.1, ?_⟩
    rintro ⟨root, start, path⟩
    exact exactCut.2 (path_enters_positive certificate.positive_seed certificate.positive_closed start path)
  · intro complement
    apply (certificate.unreachable_exact state stateInGraph).mpr
    refine ⟨complement.1, ?_⟩
    intro positive
    exact complement.2 ((certificate_positive_is_exact certificate state).mp positive)

end Norn.Assurance.Graph
