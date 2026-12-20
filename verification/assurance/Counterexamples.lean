import Composition

namespace Norn.Assurance.Counterexamples

inductive Action where
  | write
  | read
  | deliver
  deriving DecidableEq

structure State where
  secret : Bool
  written : Bool
  delivered : Bool
  deriving DecidableEq

def baseExecute (s : State) : Action → State × Bool
  | .write => ({ s with written := true }, true)
  | .read => (s, s.written)
  | .deliver => ({ s with delivered := s.written }, s.written)

abbrev base : Engine where
  Program := Bool
  State := State
  Abstract := Bool
  Input := Action
  Output := Bool
  Observer := Unit
  Visible := Bool
  Feature := Unit
  Job := Unit
  admitted p := p = true
  wellFormed p := p = true
  initial _ s := s.written = false ∧ s.delivered = false
  invariant _ _ := True
  legal _ _ _ _ _ := True
  execute _ := baseExecute
  specification _ b i :=
    match i with
    | .write => (true, true)
    | .read => (b, b)
    | .deliver => (b, b)
  represents _ s b := s.written = b
  specInitial _ b := b = false
  observe _ out := out
  publicState _ _ s := [s.written, s.delivered]
  publicInput _ _ i :=
    match i with
    | .write => [true, false]
    | .read => [false, true]
    | .deliver => [false, false]
  protectedObserver _ _ := True
  secretState _ _ s := [s.secret]
  releases _ _ _ _ := []
  permitted _ _ _ _ _ := False
  promised _ _ := True
  eligible _ _ s := s.written = false
  client _ _ _ i := i = .write
  success _ _ _ i next out := i = .write ∧ next.written = true ∧ out = true
  call _ s i fuel := if fuel = 0 then none else some (baseExecute s i)
  accepted _ _ s := s.written = true
  enabled _ _ s := s.written = true ∧ s.delivered = false
  fired _ _ _ i := i = .deliver
  finished _ _ s := s.delivered = true

abbrev admissionFault : Engine :=
  { base with admitted := fun _ => True }

theorem malformed_admission_breaks_soundness :
    ¬ admissionFault.AdmissionSoundness := by
  intro sound
  have bad : false = true := (sound.2 false True.intro).1
  cases bad

abbrev executionFault : Engine :=
  { base with execute := fun _ s i => (s, (baseExecute s i).2) }

theorem lost_write_breaks_execution_refinement :
    ¬ executionFault.ExecutionRefinement := by
  intro refined
  have live : executionFault.reachable true ⟨false, false, false⟩ :=
    Reachable.start ⟨rfl, rfl⟩
  obtain ⟨specState, represented, _, histories⟩ := refined true rfl _ live
  have chosen : false = specState := represented
  have agreement := (histories [.write, .read]).1
  rw [← chosen] at agreement
  change [true, false] = [true, true] at agreement
  cases (List.cons.inj (List.cons.inj agreement).2).1

abbrev privacyFault : Engine :=
  { base with execute := fun _ s i =>
      match i with
      | .read => (s, s.secret)
      | _ => baseExecute s i }

theorem balance_disclosure_breaks_noninterference :
    ¬ privacyFault.ObserverNoninterference := by
  intro secure
  have liveFalse : privacyFault.reachable true ⟨false, false, false⟩ :=
    Reachable.start ⟨rfl, rfl⟩
  have liveTrue : privacyFault.reachable true ⟨true, false, false⟩ :=
    Reachable.start ⟨rfl, rfl⟩
  have observed := secure.2.2.2 true rfl () _ _ liveFalse liveTrue rfl
    [(.read, .read)] ⟨rfl, rfl, True.intro⟩
  change [false] = [true] at observed
  cases (List.cons.inj observed).1

abbrev featureFault : Engine :=
  { base with client := fun _ _ _ _ => False }

theorem success_requires_a_client_step {m : Engine} {p : m.Program} {f : m.Feature} {x : m.State}
    (path : m.Succeeds p f x) : ∃ i, m.client p f x i := by
  cases path with
  | finish client _ _ => exact ⟨_, client⟩
  | more client _ => exact ⟨_, client⟩

theorem missing_client_breaks_feature_completeness :
    ¬ featureFault.FeatureCompleteness := by
  intro complete
  have live : featureFault.reachable true ⟨false, false, false⟩ :=
    Reachable.start ⟨rfl, rfl⟩
  have path := (complete.2 true rfl () True.intro).2 _ live rfl
  obtain ⟨_, impossible⟩ := success_requires_a_client_step path
  exact impossible

abbrev progressFault : Engine :=
  { base with execute := fun _ s i =>
      match i with
      | .deliver => (s, s.written)
      | _ => baseExecute s i }

abbrev pending : State := ⟨false, true, false⟩

theorem lost_delivery_breaks_fair_progress :
    ¬ progressFault.AcceptedProgress := by
  intro progress
  have start : progressFault.reachable true ⟨false, false, false⟩ :=
    Reachable.start ⟨rfl, rfl⟩
  have live : progressFault.reachable true pending :=
    Reachable.next start ⟨.write, rfl⟩
  let events : Nat → Action := fun _ => .deliver
  have fair : progressFault.fair true pending events := by
    intro _ time _
    exact ⟨time, Nat.le_refl _, rfl⟩
  have stuck (n : Nat) : progressFault.stream true pending events n = pending := by
    induction n with
    | zero => rfl
    | succ n ih => rw [Engine.stream, ih]
  obtain ⟨time, _, finished⟩ :=
    (progress true rfl pending live).2.2 events fair () 0 rfl
  rw [stuck time] at finished
  cases finished

end Norn.Assurance.Counterexamples
