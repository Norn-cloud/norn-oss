import Aeneas


structure rust_decimal.decimal.Decimal where
  coeff : Int
  places : Nat
  coeff_bound : -2 ^ 96 < coeff ∧ coeff < 2 ^ 96
  places_bound : places ≤ 28
