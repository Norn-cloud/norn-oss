import Mathlib


namespace Norn.OrderedFold

inductive Mode where
  | refuse
  | towardZero
  | halfEven
  | halfAwayFromZero
  | floor
  deriving DecidableEq, Repr

def roundRat : Mode → ℚ → Option ℤ
  | .refuse, q => if q.den = 1 then some q.num else none
  | .towardZero, q => some (if 0 ≤ q then ⌊q⌋ else ⌈q⌉)
  | .halfEven, q =>
      if q - ⌊q⌋ < 1 / 2 then some ⌊q⌋
      else if 1 / 2 < q - ⌊q⌋ then some (⌊q⌋ + 1)
      else some (if Even ⌊q⌋ then ⌊q⌋ else ⌊q⌋ + 1)
  | .halfAwayFromZero, q =>
      some (if 0 ≤ q then ⌊q + 1 / 2⌋ else -⌊-q + 1 / 2⌋)
  | .floor, q => some ⌊q⌋

def fitsI128 (z : ℤ) : Bool := decide (-2 ^ 127 ≤ z ∧ z < 2 ^ 127)

def quantize (mode : Mode) (n d : ℤ) : Option ℤ :=
  if d = 0 then none
  else (roundRat mode ((n : ℚ) / d)).filter fitsI128

end Norn.OrderedFold
