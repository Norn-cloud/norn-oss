import Semantics

namespace Norn.Assurance

structure Engine where
  Program : Type
  State : Type
  Abstract : Type
  Input : Type
  Output : Type
  Observer : Type
  Visible : Type
  Feature : Type
  Job : Type
  admitted : Program → Prop
  wellFormed : Program → Prop
  initial : Program → State → Prop
  invariant : Program → State → Prop
  legal : Program → State → Input → State → Output → Prop
  execute : Program → Machine State Input Output
  specification : Program → Machine Abstract Input Output
  represents : Program → State → Abstract → Prop
  specInitial : Program → Abstract → Prop
  observe : Observer → Output → Visible
  publicState : Program → Observer → State → List Visible
  publicInput : Program → Observer → Input → List Visible
  protectedObserver : Program → Observer → Prop
  secretState : Program → Observer → State → List Visible
  releases : Program → Observer → State → Input → List Visible
  permitted : Program → Observer → State → Input → Visible → Prop
  promised : Program → Feature → Prop
  eligible : Program → Feature → State → Prop
  client : Program → Feature → State → Input → Prop
  success : Program → Feature → Job → State → Input → State → Output → Prop
  call : Program → State → Input → Nat → Option (State × Output)
  accepted : Program → Job → State → Prop
  enabled : Program → Job → State → Prop
  fired : Program → Job → State → Input → Prop
  finished : Program → Job → State → Prop

namespace Engine

variable (m : Engine)

def step (p : m.Program) (x y : m.State) : Prop :=
  ∃ i, (m.execute p x i).1 = y

def reachable (p : m.Program) : m.State → Prop :=
  Reachable (m.step p) (m.initial p)

def AdmissionSoundness : Prop :=
  (∃ p, m.admitted p) ∧
  ∀ p, m.admitted p → m.wellFormed p ∧ (∃ x, m.initial p x) ∧
    ∀ x, m.reachable p x → m.invariant p x ∧
      ∀ i, m.legal p x i (m.execute p x i).1 (m.execute p x i).2

def afterInputs {S I O : Type} (run : Machine S I O) (x : S) : List I → S
  | [] => x
  | i :: rest => afterInputs run (run x i).1 rest

def ExecutionRefinement : Prop :=
  ∀ p, m.admitted p → ∀ x, m.reachable p x →
    ∃ a, m.represents p x a ∧ (m.initial p x → m.specInitial p a) ∧
      ∀ inputs, history (m.execute p) x inputs = history (m.specification p) a inputs ∧
        m.represents p (afterInputs (m.execute p) x inputs)
          (afterInputs (m.specification p) a inputs)

def aligned (m : Engine) (p : m.Program) (o : m.Observer) (x y : m.State) : List (m.Input × m.Input) → Prop
  | [] => True
  | (i, j) :: rest =>
    m.publicInput p o i = m.publicInput p o j ∧
    m.releases p o x i = m.releases p o y j ∧
    m.aligned p o (m.execute p x i).1 (m.execute p y j).1 rest

def PrivateVariation (p : m.Program) (o : m.Observer) (x y : m.State) (i j : m.Input) : Prop :=
  m.secretState p o x ≠ m.secretState p o y ∧
  m.publicState p o x = m.publicState p o y ∧
  m.publicInput p o i = m.publicInput p o j ∧
  m.releases p o x i = m.releases p o y j

def ObserverNoninterference : Prop :=
  (∃ p o, m.admitted p ∧ m.protectedObserver p o) ∧
  (∀ p, m.admitted p → ∀ o, m.protectedObserver p o →
    ∃ x y i j, m.reachable p x ∧ m.reachable p y ∧ m.PrivateVariation p o x y i j) ∧
  (∀ p, m.admitted p → ∀ o x, m.reachable p x → ∀ i value,
    value ∈ m.releases p o x i → m.permitted p o x i value) ∧
  ∀ p, m.admitted p → ∀ o x y, m.reachable p x → m.reachable p y →
    m.publicState p o x = m.publicState p o y →
    ∀ pairs, m.aligned p o x y pairs →
      (history (m.execute p) x (pairs.map Prod.fst)).map (m.observe o) =
      (history (m.execute p) y (pairs.map Prod.snd)).map (m.observe o)

inductive Succeeds (m : Engine) (p : m.Program) (f : m.Feature) : m.State → Prop
  | finish {x i w} : m.client p f x i →
      m.success p f w x i (m.execute p x i).1 (m.execute p x i).2 →
      m.accepted p w (m.execute p x i).1 → Succeeds m p f x
  | more {x i} : m.client p f x i → Succeeds m p f (m.execute p x i).1 → Succeeds m p f x

def FeatureCompleteness : Prop :=
  (∃ p f, m.admitted p ∧ m.promised p f) ∧
  ∀ p, m.admitted p → ∀ f, m.promised p f →
    (∃ x, m.reachable p x ∧ m.eligible p f x) ∧
    ∀ x, m.reachable p x → m.eligible p f x → m.Succeeds p f x

def stream (m : Engine) (p : m.Program) (x : m.State) (events : Nat → m.Input) : Nat → m.State
  | 0 => x
  | n + 1 => (m.execute p (m.stream p x events n) (events n)).1

def fair (p : m.Program) (x : m.State) (events : Nat → m.Input) : Prop :=
  ∀ w, WeakFair (fun n => m.enabled p w (m.stream p x events n))
    (fun n => m.fired p w (m.stream p x events n) (events n))

def Pending (p : m.Program) (w : m.Job) (x : m.State) : Prop :=
  m.accepted p w x ∧ ¬ m.finished p w x

def AcceptedProgress : Prop :=
  (∃ p w x, m.admitted p ∧ m.reachable p x ∧ m.Pending p w x) ∧
  ∀ p, m.admitted p → ∀ x, m.reachable p x →
    (∀ i, ∃ n, ∀ k, n ≤ k → m.call p x i k = some (m.execute p x i)) ∧
    (∃ events, m.fair p x events) ∧
    ∀ events, m.fair p x events → ∀ w start, m.Pending p w (m.stream p x events start) →
      ∃ last, start < last ∧ m.finished p w (m.stream p x events last)

def Guarantees : Prop :=
  m.AdmissionSoundness ∧ m.ExecutionRefinement ∧ m.ObserverNoninterference ∧
  m.FeatureCompleteness ∧ m.AcceptedProgress

end Engine
end Norn.Assurance
