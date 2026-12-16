import DecimalReference


namespace Norn.QuantityLedger

def ledgerValue (u : ℤ) (s : ℕ) : ℚ := (u : ℚ) / 10 ^ s

abbrev InI128 (z : ℤ) : Prop := -2 ^ 127 ≤ z ∧ z < 2 ^ 127

inductive LedgerRefusal
  | scaleLoss
  | alignmentMultiplierOverflow
  | alignmentOverflow
  | additionOverflow
  | subtractionOverflow
  | multiplicationScaleOverflow
  | multiplicationScaleAboveMaximum (scale : ℕ)
  | multiplicationOverflow
  deriving DecidableEq

def rescaleSpec (u : ℤ) (s t : ℕ) : Except LedgerRefusal ℤ :=
  if t < s then .error .scaleLoss
  else match pow10Spec (t - s) with
    | none => .error .alignmentMultiplierOverflow
    | some m => if InI128 (u * m) then .ok (u * m) else .error .alignmentOverflow

def alignSpec (ua : ℤ) (sa : ℕ) (ub : ℤ) (sb : ℕ) : Except LedgerRefusal (ℤ × ℤ × ℕ) :=
  match rescaleSpec ua sa (max sa sb), rescaleSpec ub sb (max sa sb) with
  | .error r, _ => .error r
  | .ok _, .error r => .error r
  | .ok a, .ok b => .ok (a, b, max sa sb)

def addSpec (ua : ℤ) (sa : ℕ) (ub : ℤ) (sb : ℕ) : Except LedgerRefusal (ℤ × ℕ) :=
  match alignSpec ua sa ub sb with
  | .error r => .error r
  | .ok (a, b, t) => if InI128 (a + b) then .ok (a + b, t) else .error .additionOverflow

def subSpec (ua : ℤ) (sa : ℕ) (ub : ℤ) (sb : ℕ) : Except LedgerRefusal (ℤ × ℕ) :=
  match alignSpec ua sa ub sb with
  | .error r => .error r
  | .ok (a, b, t) => if InI128 (a - b) then .ok (a - b, t) else .error .subtractionOverflow

def mulSpec (ua : ℤ) (sa : ℕ) (ub : ℤ) (sb : ℕ) (m : ℕ) : Except LedgerRefusal (ℤ × ℕ) :=
  if 256 ≤ sa + sb then .error .multiplicationScaleOverflow
  else if m < sa + sb then .error (.multiplicationScaleAboveMaximum (sa + sb))
  else if InI128 (ua * ub) then .ok (ua * ub, sa + sb) else .error .multiplicationOverflow

theorem IsCanonicalForm.value_eq {u : ℤ} {s : ℕ} {c : ℤ} {s' : ℕ}
    (h : IsCanonicalForm u s c s') : ledgerValue c s' = ledgerValue u s := by
  obtain ⟨hle, hv, -, -⟩ := h
  rw [ledgerValue, ledgerValue, ← hv]; push_cast
  rw [pow_sub₀ (10 : ℚ) (by norm_num) hle]
  field_simp

theorem rescaleSpec_exact {u : ℤ} {s t : ℕ} {a : ℤ} (h : rescaleSpec u s t = .ok a) :
    ledgerValue a t = ledgerValue u s := by
  unfold rescaleSpec at h
  split_ifs at h with hts
  rcases hp : pow10Spec (t - s) with _ | m
  · simp [hp] at h
  · simp only [hp] at h
    split_ifs at h
    cases h
    have hm : m = 10 ^ (t - s) := by
      unfold pow10Spec at hp; split_ifs at hp; exact (Option.some.inj hp).symm
    rw [hm, ledgerValue, ledgerValue]; push_cast
    rw [pow_sub₀ (10 : ℚ) (by norm_num) (by omega)]
    field_simp

private theorem alignSpec_exact {ua ub a b : ℤ} {sa sb t : ℕ}
    (h : alignSpec ua sa ub sb = .ok (a, b, t)) :
    ledgerValue a t = ledgerValue ua sa ∧ ledgerValue b t = ledgerValue ub sb := by
  unfold alignSpec at h
  split at h
  · cases h
  · cases h
  · rename_i a' b' ha hb
    cases h
    exact ⟨rescaleSpec_exact ha, rescaleSpec_exact hb⟩

theorem addSpec_exact {ua ub c : ℤ} {sa sb t : ℕ} (h : addSpec ua sa ub sb = .ok (c, t)) :
    ledgerValue c t = ledgerValue ua sa + ledgerValue ub sb := by
  unfold addSpec at h
  split at h
  · cases h
  · rename_i a b t' ha
    split_ifs at h
    cases h
    obtain ⟨h1, h2⟩ := alignSpec_exact ha
    rw [← h1, ← h2, ledgerValue, ledgerValue, ledgerValue]; push_cast; ring

theorem subSpec_exact {ua ub c : ℤ} {sa sb t : ℕ} (h : subSpec ua sa ub sb = .ok (c, t)) :
    ledgerValue c t = ledgerValue ua sa - ledgerValue ub sb := by
  unfold subSpec at h
  split at h
  · cases h
  · rename_i a b t' ha
    split_ifs at h
    cases h
    obtain ⟨h1, h2⟩ := alignSpec_exact ha
    rw [← h1, ← h2, ledgerValue, ledgerValue, ledgerValue]; push_cast; ring

theorem mulSpec_exact {ua ub c : ℤ} {sa sb m t : ℕ} (h : mulSpec ua sa ub sb m = .ok (c, t)) :
    ledgerValue c t = ledgerValue ua sa * ledgerValue ub sb := by
  unfold mulSpec at h
  split_ifs at h
  cases h
  rw [ledgerValue, ledgerValue, ledgerValue, pow_add]; push_cast
  field_simp

end Norn.QuantityLedger
