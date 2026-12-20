import Std

namespace Norn.Assurance

variable {S T I O : Type}

inductive Reachable (step : S → S → Prop) (initial : S → Prop) : S → Prop
  | start {s} : initial s → Reachable step initial s
  | next {s t} : Reachable step initial s → step s t → Reachable step initial t

abbrev Machine (State Input Output : Type) := State → Input → State × Output

def history (machine : Machine S I O) (state : S) : List I → List O
  | [] => []
  | i :: rest => (machine state i).2 :: history machine (machine state i).1 rest

def Refines (left : Machine S I O) (right : Machine T I O) (rel : S → T → Prop) : Prop :=
  ∀ x y, rel x y → ∀ i, (left x i).2 = (right y i).2 ∧ rel (left x i).1 (right y i).1

def WeakFair (enabled fired : Nat → Prop) : Prop :=
  ∀ start, (∀ t, start ≤ t → enabled t) → ∃ t, start ≤ t ∧ fired t

end Norn.Assurance
