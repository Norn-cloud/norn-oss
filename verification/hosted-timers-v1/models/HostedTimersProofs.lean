module

public import Quint

quint_module "hosted-timers.qnt" (main := hosted_timers) (declared := false)
  (invariants := [typeOk, wakeCovers, expiryRecoverable, expiryAtomic, timerRunsPinnedRule])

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

theorem items_mem (i : Int) : i ∈ ITEMS ↔ i = 1 ∨ i = 2 ∨ i = 3 := by
  simp [ITEMS]

theorem reqs_mem (r : Int) : r ∈ REQS ↔ r = 1 := by
  simp [REQS]

theorem elig_eq (i : Int) (th : Theory) (st : State FieldAbstractType) :
    eligible i th st = Max.max (Quint.Map.get st.dl i) (Quint.Map.get st.retryAt i) := by
  simp [eligible, getFrom, FieldRepresentation.get, smax]

theorem dueOf_eq (i : Int) (th : Theory) (st : State FieldAbstractType) :
    dueOf i th st = if Quint.Map.get st.live i = true then
      Max.max (Quint.Map.get st.dl i) (Quint.Map.get st.retryAt i) else -1 := by
  simp [dueOf, eligible, getFrom, FieldRepresentation.get, smax, c_none]

theorem nextDue_eq (th : Theory) (st : State FieldAbstractType) :
    nextDue th st = minWake (minWake (dueOf 1 th st) (dueOf 2 th st)) (dueOf 3 th st) := by
  simp [nextDue, dueOf, eligible, getFrom, FieldRepresentation.get]

theorem nextDue_congr {th : Theory} {st1 st2 : State FieldAbstractType} (h1 : st1.live = st2.live)
    (h2 : st1.dl = st2.dl) (h3 : st1.retryAt = st2.retryAt) : nextDue th st1 = nextDue th st2 := by
  simp [nextDue_eq, dueOf_eq, h1, h2, h3]

theorem earliest_eq (a : Int) (th : Theory) (st : State FieldAbstractType) :
    earliest a th st = if a = -1 then st.wake else minWake st.wake (Max.max a st.now) := by
  unfold earliest
  simp only [getFrom, FieldRepresentation.get, smax, c_none]
  by_cases h : a = -1 <;> simp [h]

theorem writing_iff (th : Theory) (st : State FieldAbstractType) :
    writing th st = true ↔ Quint.Map.get st.req 1 ≠ "none" := by
  simp [writing, getFrom, FieldRepresentation.get, REQS]

theorem ok_eq (i cf : Int) (th : Theory) (st : State FieldAbstractType) :
    ok i cf th st = (Quint.Map.get st.healthy i && decide (cf ≠ i)) := by
  simp [ok, getFrom, FieldRepresentation.get]

theorem tried_sub {cut cf : Int} {lost : Bool} {m : Mut} {th : Theory} {st : State FieldAbstractType} {i : Int}
    (h : i ∈ tried cut lost cf m th st) :
    i ∈ ITEMS ∧ Quint.Map.get st.live i = true ∧
      Max.max (Quint.Map.get st.dl i) (Quint.Map.get st.retryAt i) ≤ st.now := by
  simp only [tried, chosen, cand, eligible, getFrom, FieldRepresentation.get, id, smax, Quint.Set.mem_filter,
    Bool.and_eq_true, decide_eq_true_eq] at h
  split at h <;> simp only [Quint.Set.mem_filter] at h <;> grind

theorem nextDue_spec (th : Theory) (st : State FieldAbstractType)
    (hnn : ∀ j, j ∈ ITEMS → Quint.Map.get st.live j = true →
      0 ≤ Quint.Map.get st.dl j ∧ 0 ≤ Quint.Map.get st.retryAt j) :
    (∀ i, i ∈ ITEMS → Quint.Map.get st.live i = true →
      nextDue th st ≠ -1 ∧ nextDue th st ≤ Max.max (Quint.Map.get st.dl i) (Quint.Map.get st.retryAt i)) ∧
    (nextDue th st = -1 ∨ 0 ≤ nextDue th st) := by
  have h1 := hnn 1 (by simp [items_mem])
  have h2 := hnn 2 (by simp [items_mem])
  have h3 := hnn 3 (by simp [items_mem])
  rw [nextDue_eq, dueOf_eq, dueOf_eq, dueOf_eq, swake, swake]
  constructor
  · intro i hi hl
    rw [items_mem] at hi
    rcases hi with rfl | rfl | rfl <;>
      cases hl1 : Quint.Map.get st.live 1 <;> cases hl2 : Quint.Map.get st.live 2 <;>
      cases hl3 : Quint.Map.get st.live 3 <;> simp_all <;> (try split_ifs) <;> omega
  · cases hl1 : Quint.Map.get st.live 1 <;> cases hl2 : Quint.Map.get st.live 2 <;>
      cases hl3 : Quint.Map.get st.live 3 <;> simp_all <;> (try split_ifs) <;> omega

abbrev Now (s : State FieldAbstractType) : Int := s.now
abbrev Wake (s : State FieldAbstractType) : Int := s.wake
abbrev Faults (s : State FieldAbstractType) : Int := s.faults

theorem ite3_mem {c1 c2 : Prop} [Decidable c1] [Decidable c2] {d : String}
    (h : d ∈ Quint.Set.ofList ["none", "open", "recorded", "resolved"]) :
    (if c1 then "resolved" else if c2 then "recorded" else d) ∈
      Quint.Set.ofList ["none", "open", "recorded", "resolved"] := by
  split_ifs <;> simp_all

structure Inv (s : State FieldAbstractType) : Prop where
  now : 0 ≤ Now s ∧ Now s ≤ MAX_TIME
  dlr : ∀ i, i ∈ ITEMS → Quint.Map.get s.dl i = NONE ∨
    (0 ≤ Quint.Map.get s.dl i ∧ Quint.Map.get s.dl i ≤ MAX_TIME)
  livedl : ∀ i, i ∈ ITEMS → Quint.Map.get s.live i = true → Quint.Map.get s.dl i ≠ NONE
  kinds : ∀ i, i ∈ ITEMS → Quint.Map.get s.kind i ∈ KINDS
  att : ∀ i, i ∈ ITEMS → Quint.Map.get s.attempts i ≥ 0
  ret : ∀ i, i ∈ ITEMS → Quint.Map.get s.retryAt i ≥ 0
  pin : ∀ i, i ∈ ITEMS → Quint.Map.get s.pinned i ∈ RULES
  decs : ∀ i, i ∈ ITEMS → Quint.Map.get s.dec i ∈ Quint.Set.ofList ["none", "open", "recorded", "resolved"]
  skip : ∀ i, i ∈ ITEMS → Quint.Map.get s.skipped i ≥ 0
  phase : s.phase ∈ Quint.Set.ofList ["idle", "ran"]
  reqs : ∀ r, r ∈ REQS → Quint.Map.get s.req r ∈ Quint.Set.ofList ["none", "guarded", "committed"]
  rule : s.activeRule ∈ RULES
  seen : s.activeRule ∈ s.seenRules
  seenSub : ∀ r, r ∈ s.seenRules → r ∈ RULES
  faults : 0 ≤ Faults s ∧ Faults s ≤ FAULTS
  wakeNN : Wake s = NONE ∨ 0 ≤ Wake s
  guarded : Quint.Map.get s.req 1 ≠ "none" → s.opened = true ∧ Wake s ≠ NONE ∧ Wake s ≤ Now s + RECOVERY
  covers : s.opened = true → ∀ i, i ∈ ITEMS → Quint.Map.get s.live i = true →
    Wake s ≠ NONE ∧ Wake s ≤ Max.max (Max.max (Quint.Map.get s.dl i) (Quint.Map.get s.retryAt i)) (Now s) + RECOVERY
  recorded : ∀ i, i ∈ ITEMS → Quint.Map.get s.kind i = "decision" ∧ Quint.Map.get s.dec i = "recorded" →
    Quint.Map.get s.live i = true
  atomic : ∀ i, i ∈ ITEMS → Quint.Map.get s.decRec i = Quint.Map.get s.firstRec i ∧
    (Quint.Map.get s.decRes i = "" ∨ Quint.Map.get s.decRes i = Quint.Map.get s.decRec i)
  opens : ∀ i, i ∈ ITEMS → Quint.Map.get s.dec i = "open" →
    Quint.Map.get s.decRec i = "" ∧ Quint.Map.get s.decRes i = ""
  liveDec : ∀ i, i ∈ ITEMS → Quint.Map.get s.live i = true → Quint.Map.get s.kind i = "decision" →
    Quint.Map.get s.dec i = "open" ∨ Quint.Map.get s.dec i = "recorded"
  expired : ∀ i, i ∈ ITEMS → Quint.Map.get s.dec i = "recorded" → Quint.Map.get s.decRec i = "expired"
  pinned : ∀ i, i ∈ ITEMS → Quint.Map.get s.firedRule i ≠ 0 →
    Quint.Map.get s.firedRule i = Quint.Map.get s.pinned i

theorem inv_init {th : Theory} {s} (h : Initial th s) : Inv s := by
  cases h with
  | init d0 kd hl pn rw hd0 hkd hhl hpn hrw ar har =>
    have hd : ∀ i, i ∈ ITEMS → Quint.Map.get d0 i ∈ Quint.Set.union LEGACY_DEADLINES (Quint.Set.ofList [NONE]) :=
      fun i hi => Quint.Map.get_mem_of_mem_setOfMaps hd0 hi
    have hk : ∀ i, i ∈ ITEMS → Quint.Map.get kd i ∈ KINDS := fun i hi => Quint.Map.get_mem_of_mem_setOfMaps hkd hi
    have hp : ∀ i, i ∈ ITEMS → Quint.Map.get pn i ∈ RULES := fun i hi => Quint.Map.get_mem_of_mem_setOfMaps hpn hi
    simp only [LEGACY_DEADLINES, NONE, Quint.Set.mem_union, Quint.Set.mem_ofList, List.mem_cons,
      List.mem_nil_iff, or_false] at hd
    constructor <;> dsimp -failIfUnchanged only <;>
      simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget] <;>
      simp -failIfUnchanged only [Quint.Map.get_mapBy, Quint.Map.get_put, items_mem, reqs_mem, MAX_TIME, NONE,
        FAULTS] <;>
      grind [items_mem, reqs_mem, RULES, Quint.Map.get_mapBy, REQS, ITEMS]

set_option maxHeartbeats 20000000 in
theorem inv_step {th : Theory} {s s'} (h : Inv s) (hs : Step th s s') : Inv s' := by
  obtain ⟨hnow, hdlr, hlivedl, hkinds, hatt, hret, hpin, hdecs, hskip, hphase, hreqs, hrule, hseen, hseenSub,
    hfaults, hwakeNN, hguarded, hcovers, hrecorded, hatomic, hopens, hliveDec, hexpired, hpinned⟩ := h
  simp only [Now, Wake, Faults] at hnow hfaults hwakeNN hguarded hcovers
  obtain ⟨hn0, hn7⟩ := hnow
  obtain ⟨hf0, hf1⟩ := hfaults
  have hnn : ∀ j, j ∈ ITEMS → Quint.Map.get s.live j = true →
      0 ≤ Quint.Map.get s.dl j ∧ 0 ≤ Quint.Map.get s.retryAt j := by
    intro j hj hl
    have := hdlr j hj
    have := hlivedl j hj hl
    have := hret j hj
    simp only [NONE] at *
    omega
  have hnd := nextDue_spec th s hnn
  cases hs
  all_goals
    simp -failIfUnchanged only [NOMUT, Bool.false_eq_true, ite_false, false_and, and_false, false_or,
      Bool.false_or, Bool.not_false, Bool.and_true, ite_true, earliest_eq, finalWake, writing_iff, ok_eq, smax, swake,
      c_none,
      c_time, c_rec, c_faults, c_fair, c_budget] at *
  case stepWith_open_ =>
    have hnd' := nextDue_spec Theory.mk s hnn
    simp only [nextDue_congr (st2 := s)] at *
    generalize nextDue Theory.mk s = N at hnd' ⊢
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · rcases hwakeNN with h | h <;> rcases hnd'.2 with h' | h' <;> arith
    · intro hr
      obtain ⟨-, h2, h3⟩ := hguarded hr
      refine ⟨by simp, ?_, ?_⟩ <;> rcases hnd'.2 with h' | h' <;> arith
    · intro _ i hi hl
      obtain ⟨h1, h2⟩ := hnd'.1 i hi hl
      rcases hwakeNN with h | h <;> constructor <;> arith
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_guard =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · rcases hwakeNN with h | h <;> arith
    · intro _
      refine ⟨‹s.opened = true›, ?_, ?_⟩ <;> rcases hwakeNN with h | h <;> arith
    · intro ho i hi hl
      obtain ⟨h1, h2⟩ := hcovers ho i hi hl
      constructor <;> arith
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_commit =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_rearm =>
    have hnd' := nextDue_spec Theory.mk s hnn
    simp only [nextDue_congr (st2 := s)] at *
    generalize nextDue Theory.mk s = N at hnd' ⊢
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · rcases hwakeNN with h | h <;> rcases hnd'.2 with h' | h' <;> arith
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · intro ho i hi hl
      obtain ⟨h1, h2⟩ := hcovers ho i hi hl
      obtain ⟨h3, h4⟩ := hnd'.1 i hi hl
      constructor <;> arith
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_decide =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_tick =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_fire_runDue =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · intro i hi
      have := hatt i hi
      simp only [Quint.Map.get_mapBy _ hi]
      split_ifs <;> omega
    · intro i hi
      have := hret i hi
      simp only [Quint.Map.get_mapBy _ hi, backoff]
      split_ifs <;> omega
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · intro i hi
      simp only [Quint.Map.get_mapBy _ hi]
      exact ite3_mem (hdecs i hi)
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · simp only [b2i] at *
      constructor <;> (try split_ifs at *) <;> omega
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
    · clear hkinds hpin hdecs hskip hphase hreqs hrule hseen hseenSub hcovers hguarded hwakeNN hnd hnn hdlr hatt hret
      intro i hi
      simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, ok_eq, Bool.and_eq_true,
        Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq]
      split_ifs <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub ‹i ∈ tried _ _ _ _ _ _›; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹(i ∈ tried _ _ _ _ _ _) ∧ _›).1; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹((i ∈ tried _ _ _ _ _ _) ∧ _) ∧ _›).1.1; dsimp only at hl' he')) <;>
        first | (simp_all; done) | grind
    · clear hkinds hpin hdecs hskip hphase hreqs hrule hseen hseenSub hcovers hguarded hwakeNN hnd hnn hdlr hatt hret
      intro i hi
      simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, ok_eq, Bool.and_eq_true,
        Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq]
      split_ifs <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub ‹i ∈ tried _ _ _ _ _ _›; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹(i ∈ tried _ _ _ _ _ _) ∧ _›).1; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹((i ∈ tried _ _ _ _ _ _) ∧ _) ∧ _›).1.1; dsimp only at hl' he')) <;>
        first | (simp_all; done) | grind
    · clear hkinds hpin hdecs hskip hphase hreqs hrule hseen hseenSub hcovers hguarded hwakeNN hnd hnn hdlr hatt hret
      intro i hi
      simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, ok_eq, Bool.and_eq_true,
        Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq]
      split_ifs <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub ‹i ∈ tried _ _ _ _ _ _›; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹(i ∈ tried _ _ _ _ _ _) ∧ _›).1; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹((i ∈ tried _ _ _ _ _ _) ∧ _) ∧ _›).1.1; dsimp only at hl' he')) <;>
        first | (simp_all; done) | grind
    · clear hkinds hpin hdecs hskip hphase hreqs hrule hseen hseenSub hcovers hguarded hwakeNN hnd hnn hdlr hatt hret
      intro i hi
      simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, ok_eq, Bool.and_eq_true,
        Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq]
      split_ifs <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub ‹i ∈ tried _ _ _ _ _ _›; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹(i ∈ tried _ _ _ _ _ _) ∧ _›).1; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹((i ∈ tried _ _ _ _ _ _) ∧ _) ∧ _›).1.1; dsimp only at hl' he')) <;>
        first | (simp_all; done) | grind
    · clear hkinds hpin hdecs hskip hphase hreqs hrule hseen hseenSub hcovers hguarded hwakeNN hnd hnn hdlr hatt hret
      intro i hi
      simp only [Quint.Map.get_mapBy _ hi, Quint.Set.mem_eq_true, Quint.Set.mem_filter, ok_eq, Bool.and_eq_true,
        Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq]
      split_ifs <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub ‹i ∈ tried _ _ _ _ _ _›; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹(i ∈ tried _ _ _ _ _ _) ∧ _›).1; dsimp only at hl' he')) <;>
        (try (obtain ⟨-, hl', he'⟩ := tried_sub (‹((i ∈ tried _ _ _ _ _ _) ∧ _) ∧ _›).1.1; dsimp only at hl' he')) <;>
        first | (simp_all; done) | grind
    · grind [items_mem, reqs_mem, RULES, KINDS, tried_sub, Quint.Map.get_mapBy, Quint.Set.mem_filter, Quint.Set.mem_eq_true, Int.max_def, Int.min_def]
  case stepWith_finish =>
    have hnd' := nextDue_spec Theory.mk s hnn
    simp only [nextDue_congr (st2 := s)] at *
    generalize nextDue Theory.mk s = N at hnd' ⊢
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · rcases hwakeNN with h | h <;> rcases hnd'.2 with h' | h' <;> arith
    · intro hr
      obtain ⟨h1, h2, h3⟩ := hguarded hr
      simp only [ne_eq] at hr
      simp -failIfUnchanged only [hr, not_false_eq_true, ite_true, ite_false, true_and, and_true, false_and, and_false]
      refine ⟨h1, ?_, ?_⟩ <;> rcases hnd'.2 with h' | h' <;> arith
    · intro ho i hi hl
      obtain ⟨h3, h4⟩ := hnd'.1 i hi hl
      constructor <;> arith
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_lose =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
  case stepWith_changeRule =>
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    all_goals dsimp only [Now, Wake, Faults]
    all_goals simp -failIfUnchanged only [c_none, c_time, c_rec, c_faults, c_fair, c_budget]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]
    · grind [items_mem, reqs_mem, RULES, KINDS, Quint.Map.get_put, Quint.Map.get_mapBy, Int.max_def, Int.min_def]

theorem typeOk_holds : holds% typeOk := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [typeOk, getFrom, FieldRepresentation.get, id]
  obtain ⟨⟨h0, h7⟩, hdlr, hlivedl, hkinds, hatt, hret, hpin, hdecs, hskip, hphase, hreqs, hrule, hseen, -,
    ⟨hf0, hf1⟩, -⟩ := h
  simp only [Now, Faults] at h0 h7 hf0 hf1
  grind

theorem wakeCovers_holds : holds% wakeCovers := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [wakeCovers, getFrom, FieldRepresentation.get, id, elig_eq, smax]
  exact h.covers

theorem expiryRecoverable_holds : holds% expiryRecoverable := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [expiryRecoverable, getFrom, FieldRepresentation.get, id]
  exact h.recorded

theorem expiryAtomic_holds : holds% expiryAtomic := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [expiryAtomic, getFrom, FieldRepresentation.get, id]
  exact h.atomic

theorem timerRunsPinnedRule_holds : holds% timerRunsPinnedRule := by
  intro th st hr
  have h := reachable_induction (P := fun _ s => Inv s) (fun _ _ _ hi => inv_init hi)
    (fun _ _ _ _ hP hst => inv_step hP hst) th st hr
  simp only [timerRunsPinnedRule, getFrom, FieldRepresentation.get, id]
  exact h.pinned

end hosted_timers
