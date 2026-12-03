module

public import Quint

quint_module "hosted-timers.qnt" (main := hosted_timers) (declared := false)
  (invariants := [typeOk, dueProgress, healthyNotStarved])

#gen_steps

macro "arith" : tactic => `(tactic| (
  simp -failIfUnchanged only [Int.max_def, Int.min_def] at *
  (try split_ifs at *) <;> first | omega | contradiction | (simp_all; done) | (simp_all; omega)))

theorem smax (a b : Int) : hosted_timers.max a b = Max.max a b := by
  simp only [hosted_timers.max, decide_eq_true_eq]
  split <;> omega

theorem swake (a b : Int) : minWake a b = if a = -1 then b else if b = -1 then a else Min.min a b := by
  unfold minWake NONE
  by_cases h1 : a = -1 <;> by_cases h2 : b = -1 <;> by_cases h3 : a < b <;> simp [h1, h2, h3] <;> omega

theorem c_none : NONE = -1 := rfl
theorem c_time : MAX_TIME = 7 := rfl
theorem c_rec : RECOVERY = 1 := rfl
theorem c_faults : FAULTS = 1 := rfl
theorem c_fair : FAIR = 1 := rfl
theorem c_budget : BUDGET = 2 := rfl
theorem c_late : LATENESS = 3 := rfl

theorem items_mem (i : Int) : i ∈ ITEMS ↔ i = 1 ∨ i = 2 ∨ i = 3 := by
  simp [ITEMS]

theorem reqs_mem (r : Int) : r ∈ REQS ↔ r = 1 := by
  simp [REQS]

abbrev Now (s : State FieldAbstractType) : Int := s.now
abbrev Wake (s : State FieldAbstractType) : Int := s.wake
abbrev Faults (s : State FieldAbstractType) : Int := s.faults
abbrev Ev (s : State FieldAbstractType) (i : Int) : Int :=
  Max.max (Quint.Map.get s.dl i) (Quint.Map.get s.retryAt i)
abbrev Kr (s : State FieldAbstractType) (i : Int) : Int := kindRank (Quint.Map.get s.kind i)
abbrev Bef (s : State FieldAbstractType) (j i : Int) : Prop :=
  Quint.Map.get s.dl j < Quint.Map.get s.dl i ∨
    (Quint.Map.get s.dl j = Quint.Map.get s.dl i ∧ (Kr s j < Kr s i ∨ (Kr s j = Kr s i ∧ j < i)))
abbrev Lv (s : State FieldAbstractType) (i : Int) : Prop := Quint.Map.get s.live i = true
abbrev InCt (s : State FieldAbstractType) (t j : Int) : Prop := Lv s j ∧ Ev s j ≤ t
abbrev Rk (s : State FieldAbstractType) (t i : Int) : Int :=
  (if InCt s t 1 ∧ Bef s 1 i then 1 else 0) + (if InCt s t 2 ∧ Bef s 2 i then 1 else 0) +
    (if InCt s t 3 ∧ Bef s 3 i then 1 else 0)
abbrev Cnt (s : State FieldAbstractType) (t : Int) : Int :=
  (if InCt s t 1 then 1 else 0) + (if InCt s t 2 then 1 else 0) + (if InCt s t 3 then 1 else 0)
abbrev Tr (s : State FieldAbstractType) (t cut : Int) (lost : Bool) (i : Int) : Prop :=
  InCt s t i ∧ Rk s t i < 2 ∧ (lost = false ∨ Rk s t i < cut)
abbrev Okp (s : State FieldAbstractType) (cf i : Int) : Prop := Quint.Map.get s.healthy i = true ∧ cf ≠ i
abbrev Blk (s : State FieldAbstractType) (j i T : Int) : Prop := j = i ∨ (Lv s j ∧ Bef s j i ∧ Ev s j ≤ T)
abbrev CanSkip (s : State FieldAbstractType) (i T : Int) : Prop := Blk s 1 i T ∧ Blk s 2 i T ∧ Blk s 3 i T
abbrev Pre (s : State FieldAbstractType) (j i : Int) : Prop := j = i ∨ (Lv s j ∧ Bef s j i)
abbrev AllBlk (s : State FieldAbstractType) (i : Int) : Prop := Pre s 1 i ∧ Pre s 2 i ∧ Pre s 3 i
abbrev Zero (s : State FieldAbstractType) (j i : Int) : Prop := j = i ∨ Quint.Map.get s.attempts j = 0
abbrev AllZero (s : State FieldAbstractType) (i : Int) : Prop := Zero s 1 i ∧ Zero s 2 i ∧ Zero s 3 i
abbrev Rf (s : State FieldAbstractType) (i : Int) : Int :=
  if CanSkip s i (Wake s + 1) then (if AllZero s i then 2 else 1) else 0
abbrev Rc (s : State FieldAbstractType) (i : Int) : Int := if AllBlk s i then (if AllZero s i then 2 else 1) else 0
abbrev Bd (s : State FieldAbstractType) (i : Int) : Int := Quint.Map.get s.dl i + 3 + 3 * Faults s
abbrev Due (s : State FieldAbstractType) (j : Int) : Int := if Lv s j then Ev s j else -1
abbrev Nx (s : State FieldAbstractType) : Int :=
  if (if Due s 1 = -1 then Due s 2 else if Due s 2 = -1 then Due s 1 else Min.min (Due s 1) (Due s 2)) = -1
  then Due s 3
  else if Due s 3 = -1 then
    (if Due s 1 = -1 then Due s 2 else if Due s 2 = -1 then Due s 1 else Min.min (Due s 1) (Due s 2))
  else Min.min (if Due s 1 = -1 then Due s 2 else if Due s 2 = -1 then Due s 1 else Min.min (Due s 1) (Due s 2))
    (Due s 3)

structure TInv (s : State FieldAbstractType) : Prop where
  now : 0 ≤ Now s ∧ Now s ≤ 7
  dlr : ∀ i, i ∈ ITEMS → Quint.Map.get s.dl i = -1 ∨ (0 ≤ Quint.Map.get s.dl i ∧ Quint.Map.get s.dl i ≤ 7)
  livedl : ∀ i, i ∈ ITEMS → Lv s i → Quint.Map.get s.dl i ≠ -1
  kinds : ∀ i, i ∈ ITEMS → Quint.Map.get s.kind i ∈ KINDS
  att : ∀ i, i ∈ ITEMS → 0 ≤ Quint.Map.get s.attempts i
  ret : ∀ i, i ∈ ITEMS → 0 ≤ Quint.Map.get s.retryAt i
  pin : ∀ i, i ∈ ITEMS → Quint.Map.get s.pinned i ∈ RULES
  fired : ∀ i, i ∈ ITEMS → Quint.Map.get s.firedRule i ≠ 0 → Quint.Map.get s.firedRule i = Quint.Map.get s.pinned i
  decs : ∀ i, i ∈ ITEMS → Quint.Map.get s.dec i ∈ Quint.Set.ofList ["none", "open", "recorded", "resolved"]
  skip : ∀ i, i ∈ ITEMS → 0 ≤ Quint.Map.get s.skipped i
  phase : s.phase ∈ Quint.Set.ofList ["idle", "ran"]
  reqs : ∀ r, r ∈ REQS → Quint.Map.get s.req r ∈ Quint.Set.ofList ["none", "guarded", "committed"]
  rule : s.activeRule ∈ RULES
  seen : s.activeRule ∈ s.seenRules
  faults : 0 ≤ Faults s ∧ Faults s ≤ 1

structure PInv (s : State FieldAbstractType) : Prop where
  w0 : Wake s = -1 ∨ Now s ≤ Wake s
  w1 : ∀ i, i ∈ ITEMS → Lv s i → Wake s ≠ -1
  w2 : ∀ i, i ∈ ITEMS → Lv s i → Now s < Ev s i → Wake s ≤ Ev s i
  w3 : ∀ i, i ∈ ITEMS → Lv s i → Ev s i ≤ Now s → Wake s ≤ Now s + Faults s
  z : ∀ i, i ∈ ITEMS → Quint.Map.get s.attempts i = 0 → Quint.Map.get s.retryAt i = 0
  d : ∀ i, i ∈ ITEMS → Lv s i → 0 < Quint.Map.get s.skipped i → Ev s i ≤ Now s
  j : ∀ i, i ∈ ITEMS → ∀ j, j ∈ ITEMS → Lv s i → Lv s j → j ≠ i → Bef s j i →
    Quint.Map.get s.skipped i ≤ Quint.Map.get s.attempts j
  k : ∀ i, i ∈ ITEMS → Lv s i → 2 + Faults s ≤ Quint.Map.get s.skipped i → ¬ CanSkip s i (Wake s + 1)
  dp : ∀ i, i ∈ ITEMS → Quint.Map.get s.skipped i ≤ 2 + Faults s
  ha : ∀ i, i ∈ ITEMS → Quint.Map.get s.healthy i = true → Quint.Map.get s.attempts i ≤ Faults s
  h1 : ∀ i, i ∈ ITEMS → Quint.Map.get s.healthy i = true → Lv s i → Ev s i ≤ Now s →
    Wake s + 1 + Rf s i ≤ Bd s i
  h2 : ∀ i, i ∈ ITEMS → Quint.Map.get s.healthy i = true → Lv s i → Now s < Ev s i →
    Ev s i + 1 + Rc s i ≤ Bd s i
  h3 : ∀ i, i ∈ ITEMS → Quint.Map.get s.healthy i = true → Quint.Map.get s.doneAt i ≠ -1 →
    Quint.Map.get s.doneAt i ≤ Bd s i

structure Inv (s : State FieldAbstractType) : Prop where
  t : TInv s
  p : PInv s

structure Post (s s' : State FieldAbstractType) (t cut : Int) (lost : Bool) (cf : Int) : Prop where
  now : Now s' = t
  faults : Faults s' = Faults s + (if lost = true then 1 else 0) + (if cf ≠ -1 then 1 else 0)
  dl : s'.dl = s.dl
  kind : s'.kind = s.kind
  healthy : s'.healthy = s.healthy
  live : ∀ i, i ∈ ITEMS → (Lv s' i ↔ Lv s i ∧ ¬(Tr s t cut lost i ∧ Okp s cf i))
  att : ∀ i, i ∈ ITEMS → Quint.Map.get s'.attempts i =
    if Tr s t cut lost i ∧ Okp s cf i then 0 else if Tr s t cut lost i then Quint.Map.get s.attempts i + 1
    else Quint.Map.get s.attempts i
  ret : ∀ i, i ∈ ITEMS → Quint.Map.get s'.retryAt i =
    if Tr s t cut lost i ∧ Okp s cf i then 0 else if Tr s t cut lost i then t + backoff (Quint.Map.get s.attempts i + 1)
    else Quint.Map.get s.retryAt i
  skip : ∀ i, i ∈ ITEMS → Quint.Map.get s'.skipped i =
    if Tr s t cut lost i ∧ ¬ Okp s cf i then 0 else if Tr s t cut lost i then Quint.Map.get s.skipped i
    else if lost = false ∧ InCt s t i then Quint.Map.get s.skipped i + 1 else Quint.Map.get s.skipped i
  done : ∀ i, i ∈ ITEMS → Quint.Map.get s'.doneAt i =
    if Tr s t cut lost i ∧ Okp s cf i then t else Quint.Map.get s.doneAt i
  wake : Wake s' = if lost = true then t + 1 else
    (if (if 2 < Cnt s t then t else Nx s') ≠ -1 then Max.max (if 2 < Cnt s t then t else Nx s') t else -1)

theorem bef_irrefl (s : State FieldAbstractType) (i : Int) : ¬ Bef s i i := by
  simp only [Bef]; omega

theorem bef_asym {s : State FieldAbstractType} {i j : Int} (h : Bef s j i) : ¬ Bef s i j := by
  simp only [Bef] at *; omega

theorem backoff_ge (a : Int) : 1 ≤ backoff a := by
  unfold backoff; simp only [decide_eq_true_eq]; split_ifs <;> omega

theorem backoff_one : backoff 1 = 1 := by
  unfold backoff; simp

theorem backoff_two (a : Int) (h : 2 ≤ a) : 2 ≤ backoff a := by
  unfold backoff; simp only [decide_eq_true_eq]; split_ifs <;> omega

theorem due_cases (s : State FieldAbstractType) (j : Int) (hj : j ∈ ITEMS)
    (hnn : ∀ j, j ∈ ITEMS → Lv s j → 0 ≤ Ev s j) :
    (Lv s j ∧ Due s j = Ev s j ∧ 0 ≤ Ev s j) ∨ (¬ Lv s j ∧ Due s j = -1) := by
  unfold Due
  by_cases h : Lv s j
  · left; exact ⟨h, if_pos h, hnn j hj h⟩
  · right; exact ⟨h, if_neg h⟩

theorem nx_spec (s : State FieldAbstractType)
    (hnn : ∀ j, j ∈ ITEMS → Lv s j → 0 ≤ Ev s j) :
    (∀ i, i ∈ ITEMS → Lv s i → Nx s ≠ -1 ∧ Nx s ≤ Ev s i) ∧ (Nx s = -1 ∨ 0 ≤ Nx s) := by
  have e1 := due_cases s 1 (by simp [items_mem]) hnn
  have e2 := due_cases s 2 (by simp [items_mem]) hnn
  have e3 := due_cases s 3 (by simp [items_mem]) hnn
  unfold Nx
  generalize Due s 1 = a at *
  generalize Due s 2 = b at *
  generalize Due s 3 = c at *
  constructor
  · intro i hi hl
    rw [items_mem] at hi
    rcases hi with rfl | rfl | rfl <;>
      rcases e1 with ⟨l1, r1, n1⟩ | ⟨l1, r1⟩ <;> rcases e2 with ⟨l2, r2, n2⟩ | ⟨l2, r2⟩ <;>
      rcases e3 with ⟨l3, r3, n3⟩ | ⟨l3, r3⟩ <;> first | exact absurd hl ‹¬ _› | (subst_vars; arith)
  · rcases e1 with ⟨l1, r1, n1⟩ | ⟨l1, r1⟩ <;> rcases e2 with ⟨l2, r2, n2⟩ | ⟨l2, r2⟩ <;>
      rcases e3 with ⟨l3, r3, n3⟩ | ⟨l3, r3⟩ <;> subst_vars <;> arith

set_option maxHeartbeats 8000000 in
theorem round_prog {s s' : State FieldAbstractType} {t cut cf : Int} {lost : Bool}
    (hT : TInv s) (hP : PInv s) (hp : Post s s' t cut lost cf)
    (g1 : Wake s ≠ -1) (g2 : Now s ≤ t) (g3 : Wake s ≤ t) (g4 : t ≤ Wake s + 1) (g5 : t ≤ 7)
    (g6 : Faults s + (if lost = true then 1 else 0) + (if cf ≠ -1 then 1 else 0) ≤ 1)
    (g7 : cf = -1 ∨ (Lv s cf ∧ Quint.Map.get s.healthy cf = true)) : PInv s' := by
  obtain ⟨hnow, hdlr, hlivedl, -, hatt, hret, -, -, -, hskip, -, -, -, -, hfaults⟩ := hT
  obtain ⟨w0, w1, w2, w3, z, d, j, k, dp, ha, h1, h2, h3⟩ := hP
  obtain ⟨pnow, pf, pdl, pkind, phealthy, plive, patt, pret, pskip, pdone, pwake⟩ := hp
  have hnn' : ∀ j, j ∈ ITEMS → Lv s' j → 0 ≤ Ev s' j := by
    intro j hj hl
    have hl0 := (plive j hj).1 hl
    have := hdlr j hj
    have := hlivedl j hj hl0.1
    have := hret j hj
    have hr := pret j hj
    have := backoff_ge (Quint.Map.get s.attempts j + 1)
    simp only [Ev, pdl] at *
    split_ifs at hr <;> omega
  have hnx := nx_spec s' hnn'
  generalize Nx s' = N at hnx pwake
  have hI1 : (1 : Int) ∈ ITEMS := by simp [items_mem]
  have hI2 : (2 : Int) ∈ ITEMS := by simp [items_mem]
  have hI3 : (3 : Int) ∈ ITEMS := by simp [items_mem]
  have L1 := plive 1 hI1
  have L2 := plive 2 hI2
  have L3 := plive 3 hI3
  have A1 := patt 1 hI1
  have A2 := patt 2 hI2
  have A3 := patt 3 hI3
  have R1 := pret 1 hI1
  have R2 := pret 2 hI2
  have R3 := pret 3 hI3
  have S1 := pskip 1 hI1
  have S2 := pskip 2 hI2
  have S3 := pskip 3 hI3
  have D1 := pdone 1 hI1
  have D2 := pdone 2 hI2
  have D3 := pdone 3 hI3
  have B1 := backoff_ge (Quint.Map.get s.attempts 1 + 1)
  have B2 := backoff_ge (Quint.Map.get s.attempts 2 + 1)
  have B3 := backoff_ge (Quint.Map.get s.attempts 3 + 1)
  have hN1 := hnx.1 1 hI1
  have hN2 := hnx.1 2 hI2
  have hN3 := hnx.1 3 hI3
  have hN := hnx.2
  obtain ⟨hn0, hn7⟩ := hnow
  obtain ⟨hf0, hf1⟩ := hfaults
  simp only [Now, Wake, Faults, Ev, Lv, Bd, Rf, Rc, CanSkip, AllBlk, AllZero, Blk, Pre, Zero, Bef, Kr, Tr, Okp,
    InCt, Rk, Cnt, pdl, pkind, phealthy, pnow, pf, items_mem] at *
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi j' hj; rw [items_mem] at hi hj; rcases hi with rfl | rfl | rfl <;> rcases hj with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind [backoff_two]
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind
  · intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;> grind

theorem ok_eq (i cf : Int) (th : Theory) (st : State FieldAbstractType) :
    ok i cf th st = (Quint.Map.get st.healthy i && decide (cf ≠ i)) := by
  simp [ok, getFrom, FieldRepresentation.get]

theorem ite3_mem {c1 c2 : Prop} [Decidable c1] [Decidable c2] {d : String}
    (h : d ∈ Quint.Set.ofList ["none", "open", "recorded", "resolved"]) :
    (if c1 then "resolved" else if c2 then "recorded" else d) ∈
      Quint.Set.ofList ["none", "open", "recorded", "resolved"] := by
  split_ifs <;> simp_all

theorem elig_eq (i : Int) (th : Theory) (st : State FieldAbstractType) :
    eligible i th st = Max.max (Quint.Map.get st.dl i) (Quint.Map.get st.retryAt i) := by
  simp [eligible, getFrom, FieldRepresentation.get, smax]

theorem before_iff (j i : Int) (th : Theory) (st : State FieldAbstractType) :
    before j i th st = true ↔ Bef st j i := by
  simp [before, getFrom, FieldRepresentation.get, Bef, Kr]

theorem late_eq (i : Int) (th : Theory) (st : State FieldAbstractType) :
    lateBound i th st = Quint.Map.get st.dl i + 3 + Faults st * 3 := by
  simp [lateBound, getFrom, FieldRepresentation.get, c_late, c_rec, c_fair]

theorem init_wake (a b c : Int) (ha : a = -1 ∨ (0 ≤ a ∧ a ≤ 3)) (hb : b = -1 ∨ (0 ≤ b ∧ b ≤ 3))
    (hc : c = -1 ∨ (0 ≤ c ∧ c ≤ 3)) :
    let w := minWake (minWake a b) c
    (w = -1 ∨ 0 ≤ w) ∧ (a ≠ -1 → w ≠ -1 ∧ w ≤ a) ∧ (b ≠ -1 → w ≠ -1 ∧ w ≤ b) ∧ (c ≠ -1 → w ≠ -1 ∧ w ≤ c) := by
  simp only [swake]
  refine ⟨?_, ?_, ?_, ?_⟩ <;> (try intro) <;> arith

theorem inv_init {th : Theory} {s} (h : Initial th s) : Inv s := by
  cases h with
  | init d0 kd hl pn rw hd0 hkd hhl hpn hrw ar har =>
    have hd : ∀ i, i ∈ ITEMS → Quint.Map.get d0 i = -1 ∨ (0 ≤ Quint.Map.get d0 i ∧ Quint.Map.get d0 i ≤ 3) := by
      intro i hi
      have := Quint.Map.get_mem_of_mem_setOfMaps hd0 hi
      simp only [LEGACY_DEADLINES, NONE, Quint.Set.mem_union, Quint.Set.mem_ofList, List.mem_cons,
        List.mem_nil_iff, or_false] at this
      omega
    have hk : ∀ i, i ∈ ITEMS → Quint.Map.get kd i ∈ KINDS := fun i hi => Quint.Map.get_mem_of_mem_setOfMaps hkd hi
    have hp : ∀ i, i ∈ ITEMS → Quint.Map.get pn i ∈ RULES := fun i hi => Quint.Map.get_mem_of_mem_setOfMaps hpn hi
    have h1 := hd 1 (by simp [items_mem])
    have h2 := hd 2 (by simp [items_mem])
    have h3 := hd 3 (by simp [items_mem])
    have hw := init_wake _ _ _ h1 h2 h3
    simp only [NOMUT, Bool.not_false, ite_true, c_none] at *
    refine ⟨⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩,
      ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩⟩
    all_goals dsimp -failIfUnchanged only [Now, Wake, Faults, Lv, Ev, Rf, Rc, Bd, CanSkip, AllBlk, AllZero, Blk,
      Pre, Zero]
    all_goals first
      | (simp; done)
      | grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
      | (intro i hi; rw [items_mem] at hi; rcases hi with rfl | rfl | rfl <;>
          simp [Quint.Map.get_mapBy, items_mem] at * <;> arith)

set_option maxHeartbeats 20000000 in
theorem inv_step {th : Theory} {s s'} (h : Inv s) (hs : Step th s s') : Inv s' := by
  have hT := h.t
  have hP := h.p
  obtain ⟨hnow, hdlr, hlivedl, hkinds, hatt, hret, hpin, hfired, hdecs, hskip, hphase, hreqs, hrule, hseen,
    hfaults⟩ := h.t
  obtain ⟨w0, w1, w2, w3, z, d, j, k, dp, ha, h1, h2, h3⟩ := h.p
  simp only [Now, Wake, Faults] at hnow hfaults w0 w1 w2 w3 d k dp ha h1 h2 h3
  obtain ⟨hn0, hn7⟩ := hnow
  obtain ⟨hf0, hf1⟩ := hfaults
  cases hs
  case progressWith_idle_tick t ht cut hcut lost hlost cf hcf gw gph gt gtm gwf =>
    simp only [c_none, c_time, c_fair] at *
    refine ⟨⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩,
      ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩⟩
    all_goals dsimp -failIfUnchanged only [Now, Wake, Faults]
    all_goals first
      | omega
      | assumption
      | (exact ⟨hf0, hf1⟩)
      | (intro i hi hl hlt; have := w1 i hi hl; have := w2 i hi hl; arith)
      | (intro i hi hl hlt; have := w1 i hi hl; have := w2 i hi hl; have := w3 i hi hl; arith)
      | (intro i hi hl hs'; have := d i hi hl hs'; omega)
      | (intro i hi hh hl hlt; have := w1 i hi hl; have := w2 i hi hl; have := h1 i hi hh hl; arith)
      | (intro i hi hh hl hlt; have := h2 i hi hh hl; arith)
      | grind
  case progressWith_round_roundAt t ht cut hcut lost hlost cf hcf gph gw gn gww gwf gmx gfl gcf =>
    refine ⟨⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩,
      round_prog (t := t) (cut := cut) (lost := lost) (cf := cf) hT hP ?post ?_ ?_ ?_ ?_ ?_ ?_ ?_⟩
    case post =>
      refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
      all_goals dsimp -failIfUnchanged only [Now, Wake, Faults]
      · rfl
      · simp only [b2i, c_none, decide_eq_true_eq, ne_eq]
        split_ifs <;> simp_all
      · rfl
      · rfl
      · rfl
      · intro i hi
        simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, NOMUT, b2i, elig_eq, before_iff, ok_eq, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not, Bool.false_or, Bool.or_false, Bool.not_false, Bool.false_and, Bool.and_false, ite_false, false_and, and_false, c_none, c_budget, c_rec, hi, true_and, Tr, InCt, Rk, Okp, Lv, Ev, Bef, Kr, ne_eq, Bool.not_eq_eq_eq_not, Bool.not_true]
        first | rfl | (simp_all; done) | (split_ifs <;> first | rfl | omega | (simp_all; done) | grind) | grind
      · intro i hi
        simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, NOMUT, b2i, elig_eq, before_iff, ok_eq, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not, Bool.false_or, Bool.or_false, Bool.not_false, Bool.false_and, Bool.and_false, ite_false, false_and, and_false, c_none, c_budget, c_rec, hi, true_and, Tr, InCt, Rk, Okp, Lv, Ev, Bef, Kr, ne_eq, Bool.not_eq_eq_eq_not, Bool.not_true]
        first | rfl | (simp_all; done) | (split_ifs <;> first | rfl | omega | (simp_all; done) | grind) | grind
      · intro i hi
        simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, NOMUT, b2i, elig_eq, before_iff, ok_eq, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not, Bool.false_or, Bool.or_false, Bool.not_false, Bool.false_and, Bool.and_false, ite_false, false_and, and_false, c_none, c_budget, c_rec, hi, true_and, Tr, InCt, Rk, Okp, Lv, Ev, Bef, Kr, ne_eq, Bool.not_eq_eq_eq_not, Bool.not_true]
        first | rfl | (simp_all; done) | (split_ifs <;> first | rfl | omega | (simp_all; done) | grind) | grind
      · intro i hi
        simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, NOMUT, b2i, elig_eq, before_iff, ok_eq, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not, Bool.false_or, Bool.or_false, Bool.not_false, Bool.false_and, Bool.and_false, ite_false, false_and, and_false, c_none, c_budget, c_rec, hi, true_and, Tr, InCt, Rk, Okp, Lv, Ev, Bef, Kr, ne_eq, Bool.not_eq_eq_eq_not, Bool.not_true]
        first | rfl | (simp_all; done) | (split_ifs <;> first | rfl | omega | (simp_all; done) | grind) | grind
      · intro i hi
        simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, NOMUT, b2i, elig_eq, before_iff, ok_eq, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not, Bool.false_or, Bool.or_false, Bool.not_false, Bool.false_and, Bool.and_false, ite_false, false_and, and_false, c_none, c_budget, c_rec, hi, true_and, Tr, InCt, Rk, Okp, Lv, Ev, Bef, Kr, ne_eq, Bool.not_eq_eq_eq_not, Bool.not_true]
        first | rfl | (simp_all; done) | (split_ifs <;> first | rfl | omega | (simp_all; done) | grind) | grind
      · simp only [finalWake, NOMUT, smax, swake, c_none, c_rec, c_budget, b2i, elig_eq, Nx, Due, Cnt, InCt, Lv, Ev,
          Bool.false_and, Bool.false_or, Bool.or_false, Bool.and_eq_true, decide_eq_true_eq, ite_false, ne_eq,
          Bool.and_false, false_and, and_false, or_false]
        first | rfl | (simp_all; done) | (split_ifs <;> first | rfl | omega | (simp_all; done) | grind) | grind
    all_goals dsimp -failIfUnchanged only [Now, Wake, Faults]
    · simp only [c_time] at gmx
      exact ⟨by omega, gmx⟩
    · exact hdlr
    · intro i hi hl
      simp only [Lv, Quint.Map.get_mapBy _ hi] at hl
      split_ifs at hl
      exact hlivedl i hi hl
    · exact hkinds
    · intro i hi
      have := hatt i hi
      simp only [Quint.Map.get_mapBy _ hi]
      split_ifs <;> omega
    · intro i hi
      have := hret i hi
      have := backoff_ge (Quint.Map.get s.attempts i + 1)
      simp only [Quint.Map.get_mapBy _ hi]
      split_ifs <;> omega
    · exact hpin
    · intro i hi
      have := hfired i hi
      simp only [Quint.Map.get_mapBy _ hi]
      split_ifs <;> simp_all
    · intro i hi
      simp only [Quint.Map.get_mapBy _ hi]
      exact ite3_mem (hdecs i hi)
    · intro i hi
      have := hskip i hi
      simp only [Quint.Map.get_mapBy _ hi]
      split_ifs <;> omega
    · exact hphase
    · exact hreqs
    · exact hrule
    · exact hseen
    · simp only [b2i, c_faults, c_none] at gfl
      constructor <;> split_ifs at gfl <;> omega
    · simpa [c_none] using gw
    · exact gn
    · exact gww
    · simpa [c_fair] using gwf
    · simpa [c_time] using gmx
    · simp only [b2i, c_faults, c_none, decide_eq_true_eq, ne_eq] at gfl ⊢
      exact gfl
    · simp only [c_none] at gcf
      rcases gcf with h | h
      · exact Or.inl h
      · exact Or.inr ⟨h.1.1, h.2⟩

theorem dueProgress_holds : holds% dueProgress := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [dueProgress, getFrom, FieldRepresentation.get, id]
  exact h.p.dp

theorem rf_nonneg (s : State FieldAbstractType) (i : Int) : 0 ≤ Rf s i := by
  unfold Rf; split_ifs <;> omega

theorem rc_nonneg (s : State FieldAbstractType) (i : Int) : 0 ≤ Rc s i := by
  unfold Rc; split_ifs <;> omega

theorem healthyNotStarved_holds : holds% healthyNotStarved := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [healthyNotStarved, getFrom, FieldRepresentation.get, id, late_eq, c_none]
  intro i hi hh
  have hw0 := h.p.w0
  have hw1 := h.p.w1 i hi
  have hb1 := h.p.h1 i hi hh
  have hb2 := h.p.h2 i hi hh
  have hb3 := h.p.h3 i hi hh
  have r1 := rf_nonneg st i
  have r2 := rc_nonneg st i
  simp only [Now, Wake, Faults, Bd] at hw0 hw1 hb1 hb2 hb3 ⊢
  refine ⟨fun hl => ?_, fun hd => ?_⟩
  · have key : Now st ≤ Quint.Map.get st.dl i + 3 + Faults st * 3 := by
      simp only [Now, Faults]
      by_cases hdue : Ev st i ≤ st.now
      · have := hb1 hl hdue
        have := hw1 hl
        omega
      · have := hb2 hl (by omega)
        omega
    exact key
  · have key : Quint.Map.get st.doneAt i ≤ Quint.Map.get st.dl i + 3 + Faults st * 3 := by
      have := hb3 hd
      simp only [Faults]
      omega
    exact key

theorem typeOk_holds : holds% typeOk := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [typeOk, getFrom, FieldRepresentation.get, id]
  obtain ⟨⟨h0, h7⟩, hdlr, hlivedl, hkinds, hatt, hret, hpin, hfired, hdecs, hskip, hphase, hreqs, hrule, hseen,
    ⟨hf0, hf1⟩⟩ := h.t
  simp only [Now, Faults, Lv] at h0 h7 hf0 hf1 hlivedl
  grind [c_time, c_faults, c_none, RULES]

end hosted_timers
