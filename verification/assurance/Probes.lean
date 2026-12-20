import Std

namespace Norn.Assurance.Probes

inductive Reply where
  | equal
  | stale (observed : Nat)
  | failure (code : Nat)
  deriving DecidableEq

abbrev Host := Nat → Reply
abbrev Answer := Option (Nat × Reply)
abbrev Execution := Answer × List Nat

inductive Strategy where
  | finish (outcome : Answer)
  | load (row : Nat) (next : Reply → Strategy)

def run (w : Host) : Strategy → Execution
  | .finish answer => (answer, [])
  | .load i next =>
      let child := run w (next (w i))
      (child.1, i :: child.2)

def First (w : Host) (lo hi : Nat) : Answer → Prop
  | none => ∀ i, lo ≤ i → i < hi → w i = .equal
  | some (j, r) =>
      lo ≤ j ∧ j < hi ∧ r ≠ .equal ∧ w j = r ∧ ∀ i, lo ≤ i → i < j → w i = .equal

def stop (hi : Nat) : Answer → Nat
  | none => hi
  | some (j, _) => j + 1

def Tight (w : Host) (lo hi : Nat) (execution : Execution) : Prop :=
  First w lo hi execution.1 ∧ lo + execution.2.length = stop hi execution.1

end Norn.Assurance.Probes
