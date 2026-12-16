import RoundingReference


namespace Norn.OrderedFold

def decValue (c : ℤ) (s : ℕ) : ℚ := (c : ℚ) / 10 ^ s

def store (c : ℤ) (s : ℕ) : Option (ℤ × ℕ) :=
  if s ≤ 28 ∧ -2 ^ 96 < c ∧ c < 2 ^ 96 then some (c, s) else none

def coefficientSpec (s : ℕ) (v : ℚ) : Option ℤ :=
  if s ≤ 18 ∧ (v * 10 ^ s).den = 1 ∧ fitsI128 (v * 10 ^ s).num = true then
    some (v * 10 ^ s).num
  else none

def rescaleSpec (mode : Mode) (s : ℕ) (v : ℚ) : Option (ℤ × ℕ) :=
  if s ≤ 18 then (roundRat mode (v * 10 ^ s)).bind (fun c => store c s) else none

inductive Op where
  | add
  | subtract
  | multiply
  | divide
  | other
  deriving DecidableEq

def exactResultScaleSpec (op : Op) (a b : ℕ) : Option ℕ :=
  match op with
  | .add | .subtract => if max a b ≤ 18 then some (max a b) else none
  | .multiply => if a + b ≤ 18 then some (a + b) else none
  | .divide | .other => none

def exactBinarySpec (op : Op) (ac : ℤ) (as : ℕ) (bc : ℤ) (bs : ℕ) : Option (ℤ × ℕ) :=
  match exactResultScaleSpec op as bs with
  | none => none
  | some s =>
    match op with
    | .multiply => if fitsI128 (ac * bc) = true then store (ac * bc) s else none
    | .add =>
        match coefficientSpec s (decValue ac as), coefficientSpec s (decValue bc bs) with
        | some x, some y => if fitsI128 (x + y) = true then store (x + y) s else none
        | _, _ => none
    | .subtract =>
        match coefficientSpec s (decValue ac as), coefficientSpec s (decValue bc bs) with
        | some x, some y => if fitsI128 (x - y) = true then store (x - y) s else none
        | _, _ => none
    | .divide | .other => none

def exactCompareSpec (ac : ℤ) (as : ℕ) (bc : ℤ) (bs : ℕ) : Option Ordering :=
  match exactResultScaleSpec .add as bs with
  | none => none
  | some s =>
    match coefficientSpec s (decValue ac as), coefficientSpec s (decValue bc bs) with
    | some x, some y => some (compare x y)
    | _, _ => none

def divideSpec (mode : Mode) (s : ℕ) (ac : ℤ) (as : ℕ) (bc : ℤ) (bs : ℕ) : Option (ℤ × ℕ) :=
  if 18 < max as bs ∨ 18 < s then none
  else
    let e : ℤ := (s : ℤ) + bs - as
    let n : ℤ := if 0 ≤ e then ac * 10 ^ e.toNat else ac
    let d : ℤ := if 0 ≤ e then bc else bc * 10 ^ (-e).toNat
    if fitsI128 n = true ∧ fitsI128 d = true then (quantize mode n d).bind (fun c => store c s)
    else none

def binarySpec (mode : Mode) (s : ℕ) (op : Op) (ac : ℤ) (as : ℕ) (bc : ℤ) (bs : ℕ) :
    Option (ℤ × ℕ) :=
  match coefficientSpec s (decValue ac as), coefficientSpec s (decValue bc bs) with
  | some x, some y =>
    match op with
    | .add => if fitsI128 (x + y) = true then store (x + y) s else none
    | .subtract => if fitsI128 (x - y) = true then store (x - y) s else none
    | .multiply =>
        if fitsI128 (x * y) = true then (quantize mode (x * y) (10 ^ s)).bind (fun c => store c s)
        else none
    | .divide =>
        if fitsI128 (x * 10 ^ s) = true then
          (quantize mode (x * 10 ^ s) y).bind (fun c => store c s)
        else none
    | .other => none
  | _, _ => none

end Norn.OrderedFold
