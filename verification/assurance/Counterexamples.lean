import Composition

namespace Norn.Assurance.Counterexamples

inductive Phase where
  | idle
  | pending
  | done
  deriving DecidableEq

structure State where
  balance : Bool
  phase : Phase
  deriving DecidableEq

inductive Action where
  | read
  | submit
  | finish
  deriving DecidableEq

inductive Reply where
  | ok (phase : Phase)
  | leaked (balance : Bool)
  deriving DecidableEq

inductive Signal where
  | reply (r : Reply)
  | phase (p : Phase)
  | secret (b : Bool)
  | action (a : Action)
  deriving DecidableEq

def step (s : State) : Action → State × Reply
  | .read => (s, .ok s.phase)
  | .submit =>
      match s.phase with
      | .idle => ({ s with phase := .pending }, .ok .pending)
      | p => (s, .ok p)
  | .finish =>
      match s.phase with
      | .pending => ({ s with phase := .done }, .ok .done)
      | p => (s, .ok p)

def model : Engine where
  Program := Bool
  State := State
  Abstract := State
  Input := Action
  Output := Reply
  Observer := Unit
  Visible := Signal
  Feature := Unit
  Job := Unit
  admitted := fun p => p = true
  wellFormed := fun p => p = true
  initial := fun _ s => s.phase = .idle
  invariant := fun _ _ => True
  legal := fun _ _ _ _ _ => True
  execute := fun _ => step
  specification := fun _ => step
  represents := fun _ s a => s = a
  specInitial := fun _ a => a.phase = .idle
  observe := fun _ r => .reply r
  publicState := fun _ _ s => [.phase s.phase]
  publicInput := fun _ _ a => [.action a]
  protectedObserver := fun _ _ => True
  secretState := fun _ _ s => [.secret s.balance]
  releases := fun _ _ _ _ => []
  permitted := fun _ _ _ _ _ => False
  promised := fun _ _ => True
  eligible := fun _ _ s => s.phase = .idle
  client := fun _ _ _ a => a = .submit
  success := fun _ _ _ s a next out =>
    s.phase = .idle ∧ a = .submit ∧ next.phase = .pending ∧ out = .ok .pending
  call := fun _ s a _ => some (step s a)
  accepted := fun _ _ s => s.phase = .pending ∨ s.phase = .done
  enabled := fun _ _ s => s.phase = .pending
  fired := fun _ _ s a => s.phase = .pending ∧ a = .finish
  finished := fun _ _ s => s.phase = .done

theorem publicInput_injective (p : model.Program) (o : model.Observer) (a b : Action)
    (same : model.publicInput p o a = model.publicInput p o b) : a = b := by
  change [Signal.action a] = [Signal.action b] at same
  cases a <;> cases b <;> first | rfl | cases same

def baseRules : Rules model where
  admission := {
    exampleProgram := ⟨true, rfl⟩
    check := fun _ h => ⟨h, ⟨⟨false, .idle⟩, rfl⟩⟩
    init := fun _ _ _ _ => trivial
    preserve := fun _ _ _ _ _ => ⟨trivial, trivial⟩
  }
  execution := {
    beginSpec := fun _ _ x h => ⟨x, rfl, h⟩
    simulate := by
      intro _ _ _ _ h _
      cases h
      exact ⟨rfl, rfl⟩
  }
  privacy := {
    protectedCase := ⟨true, (), rfl, trivial⟩
    contrast := by
      intro _ _ _ _
      refine ⟨⟨false, .idle⟩, ⟨true, .idle⟩, [], [], .read, .read, rfl, rfl, ⟨?_, rfl, rfl, rfl⟩⟩
      intro h
      change [Signal.secret false] = [Signal.secret true] at h
      cases h
    authorize := by
      intro _ _ _ _ _ _ _ h
      cases h
    unwind := by
      intro _ _ _ x y _ _ low i j pubIn _
      cases x with
      | mk _ px =>
        cases y with
        | mk _ py =>
          change [Signal.phase px] = [Signal.phase py] at low
          change [Signal.action i] = [Signal.action j] at pubIn
          injection low with head _
          injection head with hPhase
          injection pubIn with actHead _
          injection actHead with hAct
          subst hPhase
          subst hAct
          cases i <;> cases px <;> exact ⟨rfl, rfl⟩
  }
  features := {
    exampleFeature := ⟨true, (), rfl, trivial⟩
    seed := fun _ _ _ _ => ⟨⟨false, .idle⟩, Reachable.start rfl, rfl⟩
    distance := fun _ _ _ => 0
    advance := by
      intro _ _ _ _ x _ h
      cases x with
      | mk _ phase =>
        change phase = .idle at h
        subst h
        exact ⟨.submit, rfl, Or.inl ⟨(), ⟨rfl, rfl, rfl, rfl⟩, Or.inl rfl⟩⟩
  }
  progress := {
    pendingCase := by
      refine ⟨true, (), ⟨false, .pending⟩, rfl, ?_, ⟨Or.inl rfl, ?_⟩⟩
      · exact Reachable.next (Reachable.start (s := State.mk false .idle) rfl) ⟨.submit, rfl⟩
      · intro h
        change Phase.pending = .done at h
        cases h
    remaining := fun _ _ _ _ => 0
    compute := fun _ _ _ _ _ _ h => (h rfl).elim
    stable := fun _ _ _ _ _ _ _ => rfl
    schedule := fun _ _ _ => .finish
    schedulerFair := by
      intro _ _ _ _ _ start always
      exact ⟨start, Nat.le_refl start, ⟨always start (Nat.le_refl start), rfl⟩⟩
    work := fun _ _ s => if s.phase = .pending then 1 else 0
    ready := fun _ _ _ _ _ acc notDone => acc.resolve_right notDone
    service := by
      intro _ _ _ x _ acc notDone i
      have hPending : x.phase = .pending := acc.resolve_right notDone
      cases x with
      | mk _ phase =>
        change phase = .pending at hPending
        subst hPending
        cases i with
        | read => exact Or.inr ⟨Or.inl rfl, Nat.le_refl _, fun h => by cases h.2⟩
        | submit => exact Or.inr ⟨Or.inl rfl, Nat.le_refl _, fun h => by cases h.2⟩
        | finish => exact Or.inl rfl
  }

theorem base_guarantees : model.Guarantees := compose_engine baseRules

abbrev admissionFault : Engine :=
  { model with admitted := fun _ => True }

theorem malformed_admission_breaks_soundness :
    ¬ admissionFault.AdmissionSoundness := by
  intro sound
  have bad : false = true := (sound.2 false trivial).1
  cases bad

abbrev executionFault : Engine :=
  { model with execute := fun _ s i => (s, (step s i).2) }

theorem lost_write_breaks_execution_refinement :
    ¬ executionFault.ExecutionRefinement := by
  intro refined
  have live : executionFault.reachable true ⟨false, .idle⟩ := Reachable.start rfl
  obtain ⟨specState, represented, _, histories⟩ := refined true rfl _ live
  have chosen : (State.mk false .idle) = specState := represented
  have agreement := (histories [.submit, .read]).1
  rw [← chosen] at agreement
  change [Reply.ok .pending, .ok .idle] = [.ok .pending, .ok .pending] at agreement
  cases agreement

abbrev privacyFault : Engine :=
  { model with execute := fun _ s i =>
      match i with
      | .read => (s, .leaked s.balance)
      | _ => step s i }

theorem balance_disclosure_breaks_noninterference :
    ¬ privacyFault.ObserverNoninterference := by
  intro secure
  have liveFalse : privacyFault.reachable true ⟨false, .idle⟩ := Reachable.start rfl
  have liveTrue : privacyFault.reachable true ⟨true, .idle⟩ := Reachable.start rfl
  have observed := secure.2.2.2 true rfl () _ _ liveFalse liveTrue rfl
    [(.read, .read)] ⟨rfl, rfl, True.intro⟩
  change [Signal.reply (.leaked false)] = [.reply (.leaked true)] at observed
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
  have live : featureFault.reachable true ⟨false, .idle⟩ := Reachable.start rfl
  have path := (complete.2 true rfl () trivial).2 _ live rfl
  obtain ⟨_, impossible⟩ := success_requires_a_client_step path
  exact impossible

abbrev progressFault : Engine :=
  { model with execute := fun _ s i =>
      match i with
      | .finish => (s, .ok s.phase)
      | _ => step s i }

abbrev pending : State := ⟨false, .pending⟩

theorem lost_delivery_breaks_fair_progress :
    ¬ progressFault.AcceptedProgress := by
  intro progress
  have start : progressFault.reachable true ⟨false, .idle⟩ := Reachable.start rfl
  have live : progressFault.reachable true pending := Reachable.next start ⟨.submit, rfl⟩
  let events : Nat → Action := fun _ => .finish
  have stuck (n : Nat) : progressFault.stream true pending events n = pending := by
    induction n with
    | zero => rfl
    | succ _ ih => exact congrArg (fun s => (progressFault.execute true s .finish).1) ih
  have fair : progressFault.fair true pending events := by
    intro _ time _
    refine ⟨time, Nat.le_refl _, ⟨?_, rfl⟩⟩
    rw [stuck time]
  have isPending : progressFault.Pending true () (progressFault.stream true pending events 0) := by
    refine ⟨Or.inl rfl, ?_⟩
    intro h
    change Phase.pending = .done at h
    cases h
  obtain ⟨time, _, finished⟩ :=
    (progress.2 true rfl pending live).2.2 events fair () 0 isPending
  rw [stuck time] at finished
  cases finished

abbrev trivialFinishFault : Engine :=
  { model with finished := fun _ _ _ => True }

theorem always_finished_breaks_pending_progress :
    ¬ trivialFinishFault.AcceptedProgress := by
  intro progress
  obtain ⟨_, _, _, _, _, pendingState⟩ := progress.1
  exact pendingState.2 trivial

end Norn.Assurance.Counterexamples
