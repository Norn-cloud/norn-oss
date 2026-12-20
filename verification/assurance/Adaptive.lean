import Domains

namespace Norn.Assurance

variable {S A I O : Type}

structure AdaptiveResult (State Output : Type) where
  state : State
  outputs : List Output
  halted : Bool

def runAdaptive (run : Machine S I O) (client : List O → Option I) : Nat → S → List O → AdaptiveResult S O
  | 0, state, _ => ⟨state, [], false⟩
  | n + 1, state, observations =>
      match client observations with
      | none => ⟨state, [], true⟩
      | some input =>
          let next := run state input
          let rest := runAdaptive run client n next.1 (observations ++ [next.2])
          ⟨rest.state, next.2 :: rest.outputs, rest.halted⟩

def AdaptiveLegal (api : Interface A I O) (client : List O → Option I) : Nat → A → List O → Prop
  | 0, _, _ => True
  | n + 1, state, observations =>
      match client observations with
      | none => True
      | some input =>
          api.accepts state input ∧
          AdaptiveLegal api client n (api.step state input).1
            (observations ++ [(api.step state input).2])

theorem adaptive_implementation_replacement
    {api : Interface A I O} {run : Machine S I O} {rel : S → A → Prop}
    (models : Implements api run rel) (client : List O → Option I) :
    ∀ (fuel : Nat) (s : S) (a : A) (observations : List O), rel s a →
      AdaptiveLegal api client fuel a observations →
      (runAdaptive run client fuel s observations).outputs =
          (runAdaptive api.step client fuel a observations).outputs ∧
        (runAdaptive run client fuel s observations).halted =
          (runAdaptive api.step client fuel a observations).halted ∧
        rel (runAdaptive run client fuel s observations).state
          (runAdaptive api.step client fuel a observations).state := by
  intro fuel
  induction fuel with
  | zero =>
      intro s a observations related _
      exact ⟨rfl, rfl, related⟩
  | succ fuel ih =>
      intro s a observations related legal
      cases chosen : client observations with
      | none =>
          simp only [runAdaptive, chosen]
          exact ⟨True.intro, True.intro, related⟩
      | some input =>
          simp only [AdaptiveLegal, chosen] at legal
          obtain ⟨accepted, future_legal⟩ := legal
          obtain ⟨same_output, next_related⟩ := models s a related input accepted
          obtain ⟨same_outputs, same_halt, final_related⟩ :=
            ih (run s input).1 (api.step a input).1
              (observations ++ [(api.step a input).2]) next_related future_legal
          simp only [runAdaptive, chosen, same_output, same_outputs, same_halt]
          exact ⟨True.intro, True.intro, final_related⟩

end Norn.Assurance
