import Rules
import Assurance

namespace Norn.Assurance

variable {m : Engine}

theorem reachable_next {p : m.Program} {x : m.State} (live : m.reachable p x) (i : m.Input) :
    m.reachable p (m.execute p x i).1 :=
  Reachable.next live ⟨i, rfl⟩

theorem admission_soundness (r : AdmissionSoundnessRules m) : m.AdmissionSoundness := by
  refine ⟨r.exampleProgram, ?_⟩
  intro p accepted
  obtain ⟨formed, start⟩ := r.check p accepted
  refine ⟨formed, start, ?_⟩
  intro x live
  have inv : m.invariant p x := by
    refine reachable_invariant (step := m.step p) (law := m.invariant p) (r.init p accepted) ?_ live
    rintro y _ holds ⟨i, rfl⟩
    exact (r.preserve p accepted y holds i).1
  exact ⟨inv, fun i => (r.preserve p accepted x inv i).2⟩

theorem refinement_preserves_final_state
    {S T I O : Type} {a : Machine S I O} {b : Machine T I O} {rel : S → T → Prop}
    (simulation : Refines a b rel) (inputs : List I) {x : S} {y : T} (related : rel x y) :
    rel (Engine.afterInputs a x inputs) (Engine.afterInputs b y inputs) :=
  (refinement_preserves_run simulation inputs related).2

theorem execution_refinement (r : ExecutionRefinementRules m) : m.ExecutionRefinement := by
  intro p admitted x live
  have sim := r.simulate p admitted
  have linked : ∃ a, m.represents p x a ∧ (m.initial p x → m.specInitial p a) := by
    by_cases start : m.initial p x
    · obtain ⟨a, related, initial⟩ := r.beginSpec p admitted x start
      exact ⟨a, related, fun _ => initial⟩
    · have reachableLink : ∃ a, m.represents p x a := by
        refine reachable_invariant (step := m.step p) (law := fun y => ∃ a, m.represents p y a) ?_ ?_ live
        · intro y initial
          obtain ⟨a, related, _⟩ := r.beginSpec p admitted y initial
          exact ⟨a, related⟩
        · rintro y _ ⟨a, related⟩ ⟨i, rfl⟩
          exact ⟨_, (sim y a related i).2⟩
      obtain ⟨a, related⟩ := reachableLink
      exact ⟨a, related, fun initial => (start initial).elim⟩
  obtain ⟨a, related, initial⟩ := linked
  exact ⟨a, related, initial, fun inputs => refinement_preserves_run sim inputs related⟩

theorem reachable_after_inputs {p : m.Program} {x : m.State} (live : m.reachable p x)
    (inputs : List m.Input) : m.reachable p (Engine.afterInputs (m.execute p) x inputs) := by
  induction inputs generalizing x with
  | nil => exact live
  | cons i rest ih => exact ih (reachable_next live i)

def observePair (m : Engine) (p : m.Program) (o : m.Observer) (first : Bool) :
    Machine (m.State × m.State) (m.Input × m.Input) m.Visible :=
  fun states inputs =>
    let left := m.execute p states.1 inputs.1
    let right := m.execute p states.2 inputs.2
    ((left.1, right.1), m.observe o (if first then left.2 else right.2))

def samePublicStep (m : Engine) (p : m.Program) (o : m.Observer)
    (states : m.State × m.State) (inputs : m.Input × m.Input) : Prop :=
  m.publicInput p o inputs.1 = m.publicInput p o inputs.2 ∧
  m.releases p o states.1 inputs.1 = m.releases p o states.2 inputs.2

theorem aligned_histories {p : m.Program} {o : m.Observer} {x y : m.State}
    {pairs : List (m.Input × m.Input)} (aligned : m.aligned p o x y pairs) :
    enabledRun (observePair m p o true) (samePublicStep m p o) (x, y) pairs ∧
    history (observePair m p o true) (x, y) pairs =
      (history (m.execute p) x (pairs.map Prod.fst)).map (m.observe o) ∧
    history (observePair m p o false) (x, y) pairs =
      (history (m.execute p) y (pairs.map Prod.snd)).map (m.observe o) := by
  induction pairs generalizing x y with
  | nil => exact ⟨trivial, rfl, rfl⟩
  | cons pair rest ih =>
    obtain ⟨i, j⟩ := pair
    obtain ⟨publicInputs, releases, tail⟩ := aligned
    obtain ⟨run, left, right⟩ := ih (x := (m.execute p x i).1) (y := (m.execute p y j).1) tail
    exact ⟨⟨⟨publicInputs, releases⟩, run⟩,
      congrArg (List.cons (m.observe o (m.execute p x i).2)) left,
      congrArg (List.cons (m.observe o (m.execute p y j).2)) right⟩

def sameReachablePair (m : Engine) (p : m.Program) (o : m.Observer)
    (a b : m.State × m.State) : Prop :=
  b = a ∧ m.reachable p a.1 ∧ m.reachable p a.2 ∧ m.publicState p o a.1 = m.publicState p o a.2

theorem observation_simulation (r : ObserverNoninterferenceRules m)
    (p : m.Program) (admitted : m.admitted p) (o : m.Observer) :
    Cslib.LTS.IsSimulation (labelled (observePair m p o true) (samePublicStep m p o))
      (labelled (observePair m p o false) (fun _ _ => True)) (sameReachablePair m p o) := by
  apply simulation_iff_steps.mpr
  rintro ⟨x, y⟩ b related ⟨i, j⟩ permitted
  obtain ⟨rfl, left, right, low⟩ := related
  obtain ⟨publicInputs, releases⟩ := permitted
  obtain ⟨output, next⟩ := r.unwind p admitted o x y left right low i j publicInputs releases
  exact ⟨output, rfl, reachable_next left i, reachable_next right j, next⟩

theorem observer_noninterference (r : ObserverNoninterferenceRules m) : m.ObserverNoninterference := by
  refine ⟨r.protectedCase, ?_, r.authorize, ?_⟩
  · intro p admitted o protectedCase
    obtain ⟨x, y, left, right, i, j, initialX, initialY, contrast⟩ :=
      r.contrast p admitted o protectedCase
    exact ⟨_, _, i, j, reachable_after_inputs (m := m) (p := p) (.start initialX) left,
      reachable_after_inputs (m := m) (p := p) (.start initialY) right, contrast⟩
  intro p admitted o x y left right low pairs aligned
  obtain ⟨run, lhs, rhs⟩ := aligned_histories aligned
  have related : sameReachablePair m p o (x, y) (x, y) := ⟨rfl, left, right, low⟩
  have outputs := (matched_run (observation_simulation r p admitted o) related run).1
  exact lhs.symm.trans (outputs.trans rhs)

theorem feature_completeness (r : FeatureCompletenessRules m) : m.FeatureCompleteness := by
  refine ⟨r.exampleFeature, ?_⟩
  intro p admitted f promised
  refine ⟨r.seed p admitted f promised, ?_⟩
  intro start
  refine (measure (r.distance p f)).wf.induction
    (C := fun x => m.reachable p x → m.eligible p f x → m.Succeeds p f x) start ?_
  intro x smaller live eligible
  obtain ⟨i, client, done | advance⟩ := r.advance p admitted f promised x live eligible
  · obtain ⟨_, ok, accepted⟩ := done
    exact .finish client ok accepted
  · exact .more client (smaller (m.execute p x i).1 advance.2 (reachable_next live i) advance.1)

theorem fair_descent (accepted enabled fired finished : Nat → Prop) (work : Nat → Nat)
    (fair : WeakFair enabled fired)
    (ready : ∀ n, accepted n → ¬ finished n → enabled n)
    (step : ∀ n, accepted n → ¬ finished n → finished (n + 1) ∨
      (accepted (n + 1) ∧ work (n + 1) ≤ work n ∧ (fired n → work (n + 1) < work n))) :
    ∀ start, accepted start → ∃ last, start ≤ last ∧ finished last := by
  intro start
  refine (measure work).wf.induction
    (C := fun n => accepted n → ∃ last, n ≤ last ∧ finished last) start ?_
  intro n smaller pending
  apply Classical.byContradiction
  intro never
  have unfinished : ∀ t, n ≤ t → ¬ finished t :=
    fun t lower done => never ⟨t, lower, done⟩
  have remains : ∀ t, n ≤ t → accepted t ∧ work t ≤ work n := by
    intro t later
    induction later with
    | refl => exact ⟨pending, Nat.le_refl _⟩
    | @step t after ih =>
      have next := (step t ih.1 (unfinished t after)).resolve_left (unfinished _ (Nat.le.step after))
      exact ⟨next.1, Nat.le_trans next.2.1 ih.2⟩
  obtain ⟨t, lower, fires⟩ := fair n (fun t later =>
    ready t (remains t later).1 (unfinished t later))
  have before := remains t lower
  have next := (step t before.1 (unfinished t lower)).resolve_left (unfinished _ (Nat.le.step lower))
  have less : work (t + 1) < work n := Nat.lt_of_lt_of_le (next.2.2 fires) before.2
  obtain ⟨last, after, done⟩ := smaller (t + 1) less next.1
  exact never ⟨last, Nat.le_trans (Nat.le.step lower) after, done⟩

theorem accepted_progress (r : AcceptedProgressRules m) : m.AcceptedProgress := by
  refine ⟨r.pendingCase, ?_⟩
  intro p admitted x live
  refine ⟨?_, ⟨r.schedule p x, r.schedulerFair p admitted x live⟩, ?_⟩
  · intro i
    obtain ⟨n, _, done⟩ := progress_by_decreasing_rank (r.remaining p x i)
      (fun t => m.call p x i t = some (m.execute p x i)) (r.compute p admitted x live i) 0
    refine ⟨n, ?_⟩
    intro k later
    induction later with
    | refl => exact done
    | step _ ih => exact r.stable p admitted x live i _ ih
  · intro events fair w start pending
    have reaches : ∀ t, m.reachable p (m.stream p x events t) := by
      intro t
      induction t with
      | zero => exact live
      | succ t ih => exact reachable_next ih (events t)
    obtain ⟨last, after, done⟩ := fair_descent
      (fun n => m.accepted p w (m.stream p x events n))
      (fun n => m.enabled p w (m.stream p x events n))
      (fun n => m.fired p w (m.stream p x events n) (events n))
      (fun n => m.finished p w (m.stream p x events n))
      (fun n => r.work p w (m.stream p x events n)) (fair w)
      (fun n => r.ready p admitted w _ (reaches n))
      (fun n accepted unfinished => r.service p admitted w _ (reaches n) accepted unfinished (events n))
      start pending.1
    refine ⟨last, ?_, done⟩
    cases after with
    | refl => exact False.elim (pending.2 done)
    | step h => exact Nat.succ_le_succ h

theorem compose_engine (r : Rules m) : m.Guarantees :=
  ⟨admission_soundness r.admission, execution_refinement r.execution,
   observer_noninterference r.privacy, feature_completeness r.features, accepted_progress r.progress⟩

end Norn.Assurance
