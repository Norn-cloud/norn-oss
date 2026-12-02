module

public import Quint

/-! `admission` (`invariant` of commit-admission.qnt, under a name Lean accepts) holds in every reachable state: atomicity, receipts once,
refusal transparency and compare-and-swap safety. The proof is over the steps `#gen_steps` states, by
induction on reachability. The durable lists keep their lengths (two owners, four receipt keys), so a
state's lists are written out cell by cell and every step is a finite case split on the owner and the
key, which `simp` computes and `omega` closes. No SMT solver is called. -/

quint_module "commit-admission.qnt" (main := commit_admission) (declared := false) (invariants := [admission])

#gen_steps

theorem list_two {l : List Int} (h : l.length = 2) : ∃ a b, l = [a, b] := by
  match l, h with
  | [a, b], _ => exact ⟨a, b, rfl⟩

theorem list_four {l : List Int} (h : l.length = 4) : ∃ a b c d, l = [a, b, c, d] := by
  match l, h with
  | [a, b, c, d], _ => exact ⟨a, b, c, d, rfl⟩

/-- The lengths of the durable lists, with `invariant`. -/
structure Inv (s : State FieldAbstractType) : Prop where
  versions : s.durable.versions.length = 2
  inputs : s.durable.inputs.length = 4
  owners : s.durable.owners.length = 4
  expected : s.durable.expected.length = 4
  inv : ∀ th, admission th s

theorem inv_init {th : Theory} {s} (h : Initial th s) : Inv s := by
  cases h
  refine ⟨rfl, rfl, rfl, rfl, fun th => ?_⟩
  simp [admission, invariant_, atomicity, receiptsOnce, refusalTransparent, casSafe, initial, getFrom, readFrom,
    FieldRepresentation.get,
    Quint.List.foldl, Quint.List.select, Quint.List.length]

set_option maxHeartbeats 8000000 in
theorem inv_step {th : Theory} {s s'} (h : Inv s) (hs : Step th s s') : Inv s' := by
  obtain ⟨hvl, hil, hol, hel, hinv⟩ := h
  obtain ⟨v0, v1, hv⟩ := list_two hvl
  obtain ⟨i0, i1, i2, i3, hi⟩ := list_four hil
  obtain ⟨o0, o1, o2, o3, ho⟩ := list_four hol
  obtain ⟨e0, e1, e2, e3, he⟩ := list_four hel
  have h0 := hinv th
  cases hs with
  | submit owner howner expected hexpected key hkey input hinput seam hseam =>
    simp only [Quint.Set.mem_to] at howner hexpected hkey hinput hseam
    have howner : owner = 0 ∨ owner = 1 := by omega
    have hkey : key = 0 ∨ key = 1 ∨ key = 2 ∨ key = 3 := by omega
    have hin0 : input ≠ 0 := by omega
    simp only [admission, invariant_, atomicity, receiptsOnce, refusalTransparent, casSafe, getFrom, readFrom,
      FieldRepresentation.get] at h0
    rcases howner with rfl | rfl <;> rcases hkey with rfl | rfl | rfl | rfl <;>
      refine ⟨?_, ?_, ?_, ?_, fun th => ?_⟩ <;>
      simp_all [admission, invariant_, atomicity, receiptsOnce, refusalTransparent, casSafe, getFrom, readFrom,
        FieldRepresentation.get,
        Quint.List.nth, Quint.List.replaceAt, Quint.List.foldl, Quint.List.select, Quint.List.length,
        List.filter_cons, List.filter_nil] <;>
      (try split_ifs at *) <;> (try simp_all) <;> omega

theorem admission_holds : holds% admission := by
  intro th st hr
  exact (reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr).inv th

end commit_admission
