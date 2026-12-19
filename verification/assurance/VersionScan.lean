import VersionScanSource

namespace Norn.Assurance.Probes

theorem prepend_equal_probe (w : Host) (lo hi : Nat) (read : w lo = .equal)
    (tail : Execution) (correct : Tight w (lo + 1) hi tail) :
    Tight w lo hi (tail.1, lo :: tail.2) := by
  obtain ⟨answer, trace⟩ := tail
  obtain ⟨valid, size⟩ := correct
  refine ⟨?_, ?_⟩
  · have extend : ∀ finish, (∀ i, lo + 1 ≤ i → i < finish → w i = .equal) →
        ∀ i, lo ≤ i → i < finish → w i = .equal := by
      intro finish previous i lower upper
      by_cases first : i = lo
      · exact first.symm ▸ read
      · exact previous i (by omega) upper
    cases answer with
    | none => exact extend hi valid
    | some pair =>
        obtain ⟨j, r⟩ := pair
        change First w (lo + 1) hi (some (j, r)) at valid
        obtain ⟨lower, upper, differs, atRow, earlier⟩ := valid
        exact ⟨by omega, upper, differs, atRow, extend j earlier⟩
  · change lo + (trace.length + 1) = stop hi answer
    change lo + 1 + trace.length = stop hi answer at size
    omega

theorem version_scan_exact_cost (w : Host) (count start : Nat) :
    Tight w start (start + count) (run w (productionScan count start)) := by
  induction count generalizing start with
  | zero =>
      change (∀ i, start ≤ i → i < start + 0 → w i = .equal) ∧ start + 0 = start + 0
      exact ⟨by intro i lower upper; omega, rfl⟩
  | succ n ih =>
      by_cases same : w start = .equal
      · simp only [productionScan, run, ite_eq_left same]
        apply prepend_equal_probe w start _ same
        rw [show start + n.succ = start + 1 + n by omega]
        exact ih (start + 1)
      · simp only [productionScan, run, ite_eq_right same]
        change First w start (start + n.succ) (some (start, w start)) ∧ start + 1 = start + 1
        exact ⟨⟨Nat.le_refl _, by omega, same, rfl, by intro i lower upper; omega⟩, rfl⟩

theorem unqueried_response_is_irrelevant (q : Strategy) (w other : Host)
    (same : ∀ i, i ∈ (run w q).2 → w i = other i) :
    run other q = run w q := by
  induction q with
  | finish _ => rfl
  | load row next ih =>
      have first := same row (by simp [run])
      have tail := ih (w row) (by
        intro i found
        apply same
        simp only [run, List.mem_cons]
        exact Or.inr found)
      simp only [run, ← first, tail]

theorem same_answer_determines_prefix (w other : Host) (n i : Nat) (a : Answer)
    (left : First w 0 n a) (right : First other 0 n a)
    (before : i < stop n a) : w i = other i := by
  cases a with
  | none => exact (left i (Nat.zero_le i) before).trans (right i (Nat.zero_le i) before).symm
  | some pair =>
      obtain ⟨j, r⟩ := pair
      change i < j + 1 at before
      obtain ⟨_, _, _, atLeft, earlierLeft⟩ := left
      obtain ⟨_, _, _, atRight, earlierRight⟩ := right
      by_cases last : i = j
      · subst i
        exact atLeft.trans atRight.symm
      · have lt : i < j := by omega
        exact (earlierLeft i (Nat.zero_le i) lt).trans (earlierRight i (Nat.zero_le i) lt).symm

theorem all_decisive_rows_must_be_queried (q : Strategy) (n : Nat)
    (exactAnswer : ∀ host, First host 0 n (run host q).1) (w : Host)
    (i : Nat) (before : i < stop n (run w q).1) : i ∈ (run w q).2 := by
  apply Classical.byContradiction
  intro missing
  let different : Reply := if w i = .equal then .failure 0 else .equal
  let other : Host := fun j => if j = i then different else w j
  have agrees : run other q = run w q := by
    apply unqueried_response_is_irrelevant
    intro j queried
    have ne : j ≠ i := fun same => missing (same ▸ queried)
    simp [other, ne]
  have alternate := exactAnswer other
  rw [agrees] at alternate
  have forced := same_answer_determines_prefix w other n i _ (exactAnswer w) alternate before
  by_cases equal : w i = .equal <;> simp [other, different, equal] at forced

theorem probes_covering_prefix (n : Nat) (trace : List Nat)
    (covers : ∀ i, i < n → i ∈ trace) : n ≤ trace.length := by
  induction n generalizing trace with
  | zero => exact Nat.zero_le _
  | succ k ih =>
      have found := covers k (by omega)
      have remove : ∀ rows : List Nat, k ∈ rows → ∃ rest : List Nat,
          rest.length + 1 = rows.length ∧ ∀ i, i ≠ k → i ∈ rows → i ∈ rest := by
        intro rows
        induction rows with
        | nil => simp
        | cons head tail step =>
            intro member
            rcases List.mem_cons.mp member with same | later
            · refine ⟨tail, rfl, ?_⟩
              intro i ne present
              exact (List.mem_cons.mp present).resolve_left (fun h => ne (h.trans same.symm))
            · obtain ⟨rest, size, keep⟩ := step later
              refine ⟨head :: rest, congrArg Nat.succ size, ?_⟩
              intro i ne present
              rcases List.mem_cons.mp present with same | prior
              · exact List.mem_cons.mpr (Or.inl same)
              · exact List.mem_cons.mpr (Or.inr (keep i ne prior))
      obtain ⟨rest, size, keep⟩ := remove trace found
      have shorter := ih rest (fun i lt => keep i (by omega) (covers i (by omega)))
      omega

theorem version_scan_probe_optimal (n : Nat) (q : Strategy)
    (sameResult : ∀ w, (run w q).1 = (run w (productionScan n 0)).1) (w : Host) :
    First w 0 n (run w (productionScan n 0)).1 ∧
      (run w (productionScan n 0)).2.length ≤ (run w q).2.length := by
  have correct : ∀ host, Tight host 0 n (run host (productionScan n 0)) := by
    intro host
    simpa only [Nat.zero_add] using version_scan_exact_cost host n 0
  have other : ∀ host, First host 0 n (run host q).1 := by
    intro host
    rw [sameResult]
    exact (correct host).1
  have bound := probes_covering_prefix _ _ (all_decisive_rows_must_be_queried q n other w)
  rw [sameResult] at bound
  have size := (correct w).2
  rw [Nat.zero_add] at size
  rw [← size] at bound
  exact ⟨(correct w).1, bound⟩

theorem all_matching_requires_every_probe (n : Nat) (q : Strategy)
    (exactAnswer : ∀ host, First host 0 n (run host q).1) :
    n ≤ (run (fun _ => .equal) q).2.length := by
  let w : Host := fun _ => .equal
  have answer : (run w q).1 = none := by
    have correct := exactAnswer w
    cases h : (run w q).1 with
    | none => rfl
    | some pair =>
        obtain ⟨i, r⟩ := pair
        rw [h] at correct
        obtain ⟨_, _, ne, atRow, _⟩ := correct
        exact False.elim (ne atRow.symm)
  apply probes_covering_prefix
  intro i before
  apply all_decisive_rows_must_be_queried q n exactAnswer w
  rw [answer]
  exact before

theorem repeated_key_can_save_a_probe (w : Host) (duplicate : w 1 = w 0) :
    (run w (productionScan 2 0)).1 = (run w (productionScan 1 0)).1 ∧
      (w 0 = .equal → (run w (productionScan 2 0)).2.length = 2 ∧
        (run w (productionScan 1 0)).2.length = 1) := by
  by_cases same : w 0 = .equal <;> simp [productionScan, run, duplicate, same]

end Norn.Assurance.Probes
