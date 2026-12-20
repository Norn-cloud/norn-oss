import Specification

namespace Norn.Assurance

structure AdmissionSoundnessRules (m : Engine) where
  exampleProgram : ∃ p, m.admitted p
  check : ∀ p, m.admitted p → m.wellFormed p ∧ ∃ x, m.initial p x
  init : ∀ p, m.admitted p → ∀ x, m.initial p x → m.invariant p x
  preserve : ∀ p, m.admitted p → ∀ x, m.invariant p x → ∀ i,
    m.invariant p (m.execute p x i).1 ∧ m.legal p x i (m.execute p x i).1 (m.execute p x i).2

structure ExecutionRefinementRules (m : Engine) where
  beginSpec : ∀ p, m.admitted p → ∀ x, m.initial p x →
    ∃ a, m.represents p x a ∧ m.specInitial p a
  simulate : ∀ p, m.admitted p → Refines (m.execute p) (m.specification p) (m.represents p)

structure ObserverNoninterferenceRules (m : Engine) where
  protectedCase : ∃ p o, m.admitted p ∧ m.protectedObserver p o
  contrast : ∀ p, m.admitted p → ∀ o, m.protectedObserver p o →
    ∃ x y left right i j, m.initial p x ∧ m.initial p y ∧
      m.PrivateVariation p o (Engine.afterInputs (m.execute p) x left)
        (Engine.afterInputs (m.execute p) y right) i j
  authorize : ∀ p, m.admitted p → ∀ o x, m.reachable p x → ∀ i value,
    value ∈ m.releases p o x i → m.permitted p o x i value
  unwind : ∀ p, m.admitted p → ∀ o x y, m.reachable p x → m.reachable p y →
    m.publicState p o x = m.publicState p o y → ∀ i j,
    m.publicInput p o i = m.publicInput p o j →
    m.releases p o x i = m.releases p o y j →
    m.observe o (m.execute p x i).2 = m.observe o (m.execute p y j).2 ∧
    m.publicState p o (m.execute p x i).1 = m.publicState p o (m.execute p y j).1

structure FeatureCompletenessRules (m : Engine) where
  exampleFeature : ∃ p f, m.admitted p ∧ m.promised p f
  seed : ∀ p, m.admitted p → ∀ f, m.promised p f →
    ∃ x, m.reachable p x ∧ m.eligible p f x
  distance : m.Program → m.Feature → m.State → Nat
  advance : ∀ p, m.admitted p → ∀ f, m.promised p f → ∀ x,
    m.reachable p x → m.eligible p f x → ∃ i, m.client p f x i ∧
      ((∃ w, m.success p f w x i (m.execute p x i).1 (m.execute p x i).2 ∧
        m.accepted p w (m.execute p x i).1) ∨
       (m.eligible p f (m.execute p x i).1 ∧
        distance p f (m.execute p x i).1 < distance p f x))

structure AcceptedProgressRules (m : Engine) where
  pendingCase : ∃ p w x, m.admitted p ∧ m.reachable p x ∧ m.Pending p w x
  remaining : m.Program → m.State → m.Input → Nat → Nat
  compute : ∀ p, m.admitted p → ∀ x, m.reachable p x → ∀ i n,
    m.call p x i n ≠ some (m.execute p x i) →
    remaining p x i (n + 1) < remaining p x i n
  stable : ∀ p, m.admitted p → ∀ x, m.reachable p x → ∀ i n,
    m.call p x i n = some (m.execute p x i) →
    m.call p x i (n + 1) = some (m.execute p x i)
  schedule : m.Program → m.State → Nat → m.Input
  schedulerFair : ∀ p, m.admitted p → ∀ x, m.reachable p x → m.fair p x (schedule p x)
  work : m.Program → m.Job → m.State → Nat
  ready : ∀ p, m.admitted p → ∀ w x, m.reachable p x →
    m.accepted p w x → ¬ m.finished p w x → m.enabled p w x
  service : ∀ p, m.admitted p → ∀ w x, m.reachable p x →
    m.accepted p w x → ¬ m.finished p w x → ∀ i,
    m.finished p w (m.execute p x i).1 ∨
      (m.accepted p w (m.execute p x i).1 ∧
       work p w (m.execute p x i).1 ≤ work p w x ∧
       (m.fired p w x i → work p w (m.execute p x i).1 < work p w x))

structure Rules (m : Engine) where
  admission : AdmissionSoundnessRules m
  execution : ExecutionRefinementRules m
  privacy : ObserverNoninterferenceRules m
  features : FeatureCompletenessRules m
  progress : AcceptedProgressRules m

end Norn.Assurance
