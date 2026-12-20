import Semantics

namespace Norn.Assurance

variable {S T U A B I M O : Type}

structure Interface (Model Input Output : Type) where
  accepts : Model → Input → Prop
  step : Machine Model Input Output

def Implements (api : Interface A I O) (run : Machine S I O) (rel : S → A → Prop) : Prop :=
  ∀ s a, rel s a → ∀ i, api.accepts a i →
    (run s i).2 = (api.step a i).2 ∧ rel (run s i).1 (api.step a i).1

def LegalInputs (api : Interface A I O) (a : A) : List I → Prop
  | [] => True
  | i :: rest => api.accepts a i ∧ LegalInputs api (api.step a i).1 rest

def connect (first : Machine S I M) (second : Machine T M O) : Machine (S × T) I O :=
  fun states i =>
    let f := first states.1 i
    let g := second states.2 f.2
    ((f.1, g.1), g.2)

def composite (a : Interface A I M) (b : Interface B M O) : Interface (A × B) I O :=
  ⟨fun states i => a.accepts states.1 i, connect a.step b.step⟩

structure Compatible (a : Interface A I M) (b : Interface B M O)
    (link : A → B → Prop) : Prop where
  feeds : ∀ x y, link x y → ∀ i, a.accepts x i → b.accepts y (a.step x i).2
  preserves : ∀ x y, link x y → ∀ i, a.accepts x i →
    link (a.step x i).1 (b.step y (a.step x i).2).1

def Coupled (r : S → A → Prop) (q : T → B → Prop) (link : A → B → Prop)
    (s : S × T) (a : A × B) : Prop :=
  r s.1 a.1 ∧ q s.2 a.2 ∧ link a.1 a.2

end Norn.Assurance
