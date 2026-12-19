import Interfaces

namespace Norn.Assurance

variable {S T U A B I M O : Type}

theorem domain_history
    {api : Interface A I O} {run : Machine S I O} {rel : S → A → Prop}
    (models : Implements api run rel) {s : S} {a : A} (init : rel s a)
    {inputs : List I} (legal : LegalInputs api a inputs) :
    history run s inputs = history api.step a inputs := by
  induction inputs generalizing s a with
  | nil => rfl
  | cons i rest ih =>
    obtain ⟨allowed, tail⟩ := legal
    obtain ⟨out, next⟩ := models s a init i allowed
    change (run s i).2 :: history run (run s i).1 rest =
      (api.step a i).2 :: history api.step (api.step a i).1 rest
    rw [out, ih next tail]

theorem connect_domains
    {a : Interface A I M} {b : Interface B M O} {link : A → B → Prop}
    {f : Machine S I M} {g : Machine T M O} {rel : S → A → Prop} {rep : T → B → Prop}
    (left : Implements a f rel) (right : Implements b g rep) (joint : Compatible a b link) :
    Implements (composite a b) (connect f g) (Coupled rel rep link) := by
  rintro ⟨s, t⟩ ⟨x, y⟩ ⟨sx, ty, linked⟩ i accepted
  change a.accepts x i at accepted
  have allowed := joint.feeds x y linked i accepted
  obtain ⟨first, nextS⟩ := left s x sx i accepted
  obtain ⟨second, nextT⟩ := right t y ty _ allowed
  have nextLink := joint.preserves x y linked i accepted
  change (g t (f s i).2).2 = (b.step y (a.step x i).2).2 ∧
    rel (f s i).1 (a.step x i).1 ∧ rep (g t (f s i).2).1 (b.step y (a.step x i).2).1 ∧
      link (a.step x i).1 (b.step y (a.step x i).2).1
  rw [first]
  exact ⟨second, nextS, nextT, nextLink⟩

theorem replace_private_implementation
    {a : Interface A I M} {b : Interface B M O} {link : A → B → Prop}
    {old : Machine S I M} {fresh : Machine U I M} {consumer : Machine T M O}
    {before : S → A → Prop} {after : U → A → Prop} {rep : T → B → Prop}
    (previous : Implements a old before) (replacement : Implements a fresh after)
    (downstream : Implements b consumer rep) (joint : Compatible a b link)
    {s : S} {u : U} {t : T} {x : A} {y : B}
    (oldInit : before s x) (newInit : after u x) (consumerInit : rep t y) (linked : link x y)
    {inputs : List I} (legal : LegalInputs (composite a b) (x, y) inputs) :
    history (connect old consumer) (s, t) inputs =
    history (connect fresh consumer) (u, t) inputs := by
  have oldStart : Coupled before rep link (s, t) (x, y) := ⟨oldInit, consumerInit, linked⟩
  have newStart : Coupled after rep link (u, t) (x, y) := ⟨newInit, consumerInit, linked⟩
  calc
    _ = history (composite a b).step (x, y) inputs :=
      domain_history (connect_domains previous downstream joint) oldStart legal
    _ = _ := (domain_history (connect_domains replacement downstream joint) newStart legal).symm

end Norn.Assurance
