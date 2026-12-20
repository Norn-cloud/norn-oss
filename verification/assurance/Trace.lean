import Specification
import Cslib.Foundations.Semantics.LTS.Simulation

namespace Norn.Assurance

variable {S T U I O : Type}

def labelled (step : Machine S I O) (enabled : S → I → Prop) : Cslib.LTS S (I × O) where
  Tr x label y := enabled x label.1 ∧ (step x label.1).1 = y ∧ (step x label.1).2 = label.2

def enabledRun (step : Machine S I O) (enabled : S → I → Prop) (x : S) : List I → Prop
  | [] => True
  | i :: rest => enabled x i ∧ enabledRun step enabled (step x i).1 rest

theorem simulation_iff_steps {a : Machine S I O} {b : Machine T I O}
    {r : S → T → Prop} {enabled : S → I → Prop} :
    Cslib.LTS.IsSimulation (labelled a enabled) (labelled b (fun _ _ => True)) r ↔
      ∀ x y, r x y → ∀ i, enabled x i →
        (a x i).2 = (b y i).2 ∧ r (a x i).1 (b y i).1 := by
  constructor
  · intro sim x y related i allowed
    obtain ⟨z, step, next⟩ := sim related (i, (a x i).2) (a x i).1 ⟨allowed, rfl, rfl⟩
    change True ∧ (b y i).1 = z ∧ (b y i).2 = (a x i).2 at step
    exact ⟨step.2.2.symm, by rw [step.2.1]; exact next⟩
  · intro steps x y related label z step
    change enabled x label.1 ∧ (a x label.1).1 = z ∧ (a x label.1).2 = label.2 at step
    obtain ⟨out, next⟩ := steps x y related label.1 step.1
    exact ⟨(b y label.1).1, ⟨trivial, rfl, out.symm.trans step.2.2⟩,
      by rw [← step.2.1]; exact next⟩

theorem enabled_trace {a : Machine S I O} {enabled : S → I → Prop}
    {x : S} {inputs : List I} (run : enabledRun a enabled x inputs) :
    ∃ labels : List (I × O), labels.map Prod.fst = inputs ∧ labels.map Prod.snd = history a x inputs ∧
      (labelled a enabled).MTr x labels (Engine.afterInputs a x inputs) := by
  induction inputs generalizing x with
  | nil => exact ⟨[], rfl, rfl, .refl⟩
  | cons i rest ih =>
    obtain ⟨permit, tail⟩ := run
    obtain ⟨labels, keys, outputs, path⟩ := ih (x := (a x i).1) tail
    exact ⟨(i, (a x i).2) :: labels, congrArg (List.cons i) keys,
      congrArg (List.cons (a x i).2) outputs, .stepL ⟨permit, rfl, rfl⟩ path⟩

theorem trace_result {a : Machine S I O} {enabled : S → I → Prop}
    {x y : S} {labels : List (I × O)} (path : (labelled a enabled).MTr x labels y) :
    labels.map Prod.snd = history a x (labels.map Prod.fst) ∧
      Engine.afterInputs a x (labels.map Prod.fst) = y := by
  induction labels generalizing x with
  | nil => exact ⟨rfl, path.nil_eq⟩
  | cons label rest ih =>
    obtain ⟨mid, step, tail⟩ := Cslib.LTS.MTr.cons_iff.mp path
    change enabled x label.1 ∧ (a x label.1).1 = mid ∧ (a x label.1).2 = label.2 at step
    rw [← step.2.1] at tail
    obtain ⟨out, final⟩ := ih (x := (a x label.1).1) tail
    exact ⟨(congrArg (fun o => o :: rest.map Prod.snd) step.2.2.symm).trans
      (congrArg (List.cons (a x label.1).2) out), final⟩

theorem matched_run {a : Machine S I O} {b : Machine T I O}
    {r : S → T → Prop} {enabled : S → I → Prop}
    (sim : Cslib.LTS.IsSimulation (labelled a enabled) (labelled b (fun _ _ => True)) r)
    {x : S} {y : T} (related : r x y) {inputs : List I} (run : enabledRun a enabled x inputs) :
    history a x inputs = history b y inputs ∧
      r (Engine.afterInputs a x inputs) (Engine.afterInputs b y inputs) := by
  obtain ⟨labels, keys, outputs, path⟩ := enabled_trace run
  obtain ⟨z, paired, next⟩ := Cslib.LTS.IsSimulation.sim_trace sim related labels _ path
  obtain ⟨actual, final⟩ := trace_result paired
  rw [keys] at actual final
  exact ⟨outputs.symm.trans actual, by rw [final]; exact next⟩

theorem refinement_iff_simulation {a : Machine S I O} {b : Machine T I O} {r : S → T → Prop} :
    Refines a b r ↔ Cslib.LTS.IsSimulation (labelled a (fun _ _ => True))
      (labelled b (fun _ _ => True)) r := by
  rw [simulation_iff_steps]
  exact ⟨fun h x y xy i _ => h x y xy i, fun h x y xy i => h x y xy i trivial⟩

def forgetOutput (step : Machine S I O) : Cslib.LTS S I where
  Tr x i y := (step x i).1 = y

def answerBit (answer : Bool) : Machine Unit Unit Bool :=
  fun _ _ => ((), answer)

theorem input_only_simulation_can_change_the_answer :
    Cslib.LTS.IsSimulation (forgetOutput (answerBit false)) (forgetOutput (answerBit true))
      (fun _ _ => True) ∧
    history (answerBit false) () [()] ≠ history (answerBit true) () [()] ∧
    ¬ Cslib.LTS.IsSimulation (labelled (answerBit false) (fun _ _ => True))
      (labelled (answerBit true) (fun _ _ => True)) (fun _ _ => True) := by
  refine ⟨?_, ?_, ?_⟩
  · intro _ _ _ _ _ _
    exact ⟨(), rfl, trivial⟩
  · decide
  · intro sim
    have equality : false = true := (refinement_iff_simulation.mpr sim () () trivial ()).1
    cases equality

theorem refinements_compose
    {a : Machine S I O} {b : Machine T I O} {c : Machine U I O}
    {r : S → T → Prop} {q : T → U → Prop}
    (left : Refines a b r) (right : Refines b c q) :
    Refines a c (fun x z => ∃ y, r x y ∧ q y z) :=
  refinement_iff_simulation.mpr (Cslib.LTS.IsSimulation.comp r q
    (refinement_iff_simulation.mp left) (refinement_iff_simulation.mp right))

theorem refinement_preserves_run
    {a : Machine S I O} {b : Machine T I O} {rel : S → T → Prop}
    (simulation : Refines a b rel) (inputs : List I) {x : S} {y : T} (related : rel x y) :
    history a x inputs = history b y inputs ∧
      rel (Engine.afterInputs a x inputs) (Engine.afterInputs b y inputs) := by
  apply matched_run (refinement_iff_simulation.mp simulation) related
  clear related
  induction inputs generalizing x with
  | nil => trivial
  | cons i rest ih => exact ⟨trivial, ih (x := (a x i).1)⟩

end Norn.Assurance
