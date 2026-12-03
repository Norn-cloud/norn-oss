module

public import Quint

quint_module "approval-fencing.qnt" (main := approval_fencing) (declared := false)
  (invariants := [typeOk, noStaleApprovedExecution])

#gen_steps

theorem def_eq {a b : Quint.Map String Int} {m : Mut} (ha : ∀ p, p ∈ a ↔ p ∈ PARTS) (hb : ∀ p, p ∈ b ↔ p ∈ PARTS)
    (hn : m.narrowDigest = false) (h : digest a m = digest b m) : a = b := by
  apply Std.ExtTreeMap.ext_getElem?
  intro p
  by_cases hp : p ∈ PARTS
  · have hg := congrArg (fun m => Quint.Map.get m p) h
    simp only [digest, hn, Bool.false_eq_true, ite_false] at hg
    rw [Quint.Map.get_mapBy _ hp, Quint.Map.get_mapBy _ hp] at hg
    rw [Std.ExtTreeMap.getElem?_eq_some_getD ((ha p).mpr hp) (fallback := default),
      Std.ExtTreeMap.getElem?_eq_some_getD ((hb p).mpr hp) (fallback := default)]
    exact congrArg some hg
  · rw [Std.ExtTreeMap.getElem?_eq_none (fun h' => hp ((ha p).mp h')),
      Std.ExtTreeMap.getElem?_eq_none (fun h' => hp ((hb p).mp h'))]

structure Inv (s : State FieldAbstractType) : Prop where
  rev : 0 ≤ s.revisions ∧ s.revisions ≤ MAX_REVISIONS
  iss : 0 ≤ s.issuerChanges ∧ s.issuerChanges ≤ MAX_ISSUER_CHANGES
  tok : 0 ≤ s.tokenIssues ∧ s.tokenIssues ≤ MAX_TOKENS
  gen : s.token.gen = s.tokenIssues
  rd : ∀ x, x ∈ s.readers → x ∈ CALLS
  st : ∀ c, c ∈ CALLS → Quint.Map.get s.state c ∈ STATES
  act : ∀ p, p ∈ PARTS → 0 ≤ Quint.Map.get s.active p ∧ Quint.Map.get s.active p ≤ s.revisions
  dom : ∀ p, p ∈ s.active ↔ p ∈ PARTS
  pdom : ∀ c, c ∈ CALLS → ∀ p, p ∈ Quint.Map.get s.parked c ↔ p ∈ PARTS
  reader : ∀ c, c ∈ CALLS → Quint.Map.get s.state c = "checking" → c ∈ s.readers
  same : ∀ c, c ∈ CALLS → Quint.Map.get s.state c = "checking" → Quint.Map.get s.matched c = true →
    s.active = Quint.Map.get s.parked c
  decided : ∀ c, c ∈ CALLS → Quint.Map.get s.state c = "checking" →
    Quint.Map.get s.usedAuth c = Quint.Map.get s.requestAuth c ∧
      Quint.Map.get s.allowed c = (Quint.Map.get s.usedAuth c).grant
  fresh : ∀ c, c ∈ CALLS → Quint.Map.get s.state c = "executed" →
    Quint.Map.get s.ran c = Quint.Map.get s.consumed c ∧ (Quint.Map.get s.ranAuth c).grant = true ∧
      Quint.Map.get s.ranAuth c = Quint.Map.get s.ranRequest c

theorem calls_mem (c : Int) : c ∈ CALLS ↔ c = 1 ∨ c = 2 := by
  simp [CALLS]

theorem parts_mem (p : String) : p ∈ PARTS ↔ p = "action" ∨ p = "writer" ∨ p = "defaults" ∨ p = "laws" ∨ p = "gate" := by
  simp [PARTS]

theorem inv_init {th : Theory} {s} (h : Initial th s) : Inv s := by
  cases h
  constructor <;> simp [MAX_REVISIONS, MAX_ISSUER_CHANGES, MAX_TOKENS, FIRST_TOKEN, INITIAL, STATES, Quint.Map.get_mapBy,
    calls_mem, parts_mem] <;> grind [calls_mem, parts_mem, Quint.Map.get_mapBy, Quint.Map.mem_mapBy]

set_option maxHeartbeats 8000000 in
theorem inv_step {th : Theory} {s s'} (h : Inv s) (hs : Step th s s') : Inv s' := by
  obtain ⟨hrev, hiss, htok, hgen, hrd, hst, hact, hdom, hpdom, hreader, hsame, hdec, hfresh⟩ := h
  cases hs with
  | stepWith_park p c hc hp hnone hgrant =>
    constructor <;> dsimp only <;> grind [calls_mem, STATES]
  | stepWith_change p c hc hp hempty hmax =>
    constructor <;> dsimp only
    all_goals first
      | grind [calls_mem, CHANGES, parts_mem, MAX_REVISIONS]
      | (intro c' hc' hchk; have := hreader c' hc' hchk; rw [hempty] at this; simp at this)
      | (intro c' hc' hchk hm; have := hreader c' hc' hchk; rw [hempty] at this; simp at this)
  | stepWith_issuerChange p c hc hp hmax =>
    constructor <;> dsimp only <;> grind [MAX_ISSUER_CHANGES]
  | stepWith_issueToken p c hc hp hmax =>
    constructor <;> dsimp only <;> grind [MAX_TOKENS]
  | stepWith_approve p c hc hp hparked =>
    simp only [NOMUT, Bool.false_eq_true, false_and, ite_false]
    constructor <;> dsimp only <;> grind [calls_mem, STATES]
  | stepWith_retry p c hc hp happroved =>
    simp only [NOMUT, Bool.false_eq_true, ite_false]
    constructor <;> dsimp only
    all_goals first
      | grind [calls_mem, STATES]
      | (intro c' hc' hchk hm
         by_cases hcc : c = c'
         · subst hcc
           rw [Quint.Map.get_put_self] at hm
           exact def_eq hdom (hpdom c hc) rfl (of_decide_eq_true hm)
         · rw [Quint.Map.get_put_of_ne _ hcc] at hchk hm
           exact hsame c' hc' hchk hm)
  | stepWith_dispatch p c hc hp hchecking =>
    have hs := hsame c hc hchecking
    have hd := hdec c hc hchecking
    constructor <;> dsimp only
    all_goals
      by_cases ha : Quint.Map.get s.allowed c = true <;> by_cases hm : Quint.Map.get s.matched c = true <;>
        simp -failIfUnchanged only [ha, hm, Bool.not_true, Bool.not_false, Bool.false_eq_true, and_true, and_false, true_and,
          ite_true, ite_false] <;>
        grind [calls_mem, STATES]
  | stepWith_consumeSuperseded p c hc hp hmut =>
    simp [NOMUT] at hmut

theorem typeOk_holds : holds% typeOk := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [typeOk, getFrom, FieldRepresentation.get, id, Quint.Set.subseteq_eq_true]
  exact ⟨⟨⟨⟨⟨⟨⟨⟨⟨h.rev.1, h.rev.2⟩, h.iss.1⟩, h.iss.2⟩, h.tok.1⟩, h.tok.2⟩, h.gen⟩, h.rd⟩, h.st⟩,
    fun p hp => ⟨h.act p hp |>.1, Int.le_trans (h.act p hp).2 h.rev.2⟩⟩

theorem noStaleApprovedExecution_holds : holds% noStaleApprovedExecution := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [noStaleApprovedExecution, getFrom, FieldRepresentation.get, id]
  intro c hc hx
  obtain ⟨a, b, d⟩ := h.fresh c hc hx
  exact ⟨⟨a, b⟩, d⟩

end approval_fencing
