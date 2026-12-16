import Mathlib


namespace Norn.ExactRational

def fitsI64 (z : ℤ) : Bool := decide (-2 ^ 63 ≤ z ∧ z < 2 ^ 63)

def represent (q : ℚ) : Option (ℤ × ℤ) :=
  if fitsI64 q.num && fitsI64 (q.den : ℤ) then some (q.num, q.den) else none

def normalizeSpec (n d : ℤ) : Option (ℤ × ℤ) :=
  if d = 0 ∨ n = -2 ^ 127 ∨ d = -2 ^ 127 then none else represent ((n : ℚ) / d)

end Norn.ExactRational
