import Inputs
import Rules

namespace Norn.Assurance.Cash

structure Policy where
  maximum : Nat
  minor : Nat
  releaseKey : String
  deriving DecidableEq

def compiled : Policy :=
  ⟨Treasury.maximumCount, Treasury.minorMaximum, Treasury.releaseRule⟩

def WellFormed (p : Policy) : Prop :=
  p.maximum = 100000000 ∧ p.minor = 5000 ∧ p.releaseKey = "treasury.blind_count/variance_review" ∧
  Treasury.beginGuard = "open" ∧ Treasury.beginTarget = "counting" ∧
  Treasury.countGuard = "counting" ∧ Treasury.countTarget = "closed" ∧
  (Treasury.beginGuard, "begin_count", Treasury.beginTarget) ∈ Treasury.edges ∧
  (Treasury.countGuard, "reconcile_count", Treasury.countTarget) ∈ Treasury.edges

inductive Band where
  | exactCount
  | minor
  | major
  deriving DecidableEq

inductive Stage where
  | opened
  | counting
  | closed (counted : Nat) (band : Band) (delivered : Bool)
  deriving DecidableEq

inductive Command where
  | beginCount
  | reconcile (counted : Nat)
  | read
  | recover
  | deliver
  | unauthorized
  deriving DecidableEq

inductive Reply where
  | started
  | recorded (band : Band)
  | stage (current : Stage)
  | wrongStage
  | outOfRange
  | varianceOutOfBand
  | delivered
  | idle
  | recovered
  | denied
  deriving DecidableEq

structure Disk where
  balance : Nat
  journal : List Stage
  deriving DecidableEq

def Disk.current (d : Disk) : Stage := d.journal.headD .opened

abbrev Account := Nat × Stage

def view (d : Disk) : Account := (d.balance, d.current)

def classify (p : Policy) (balance counted : Nat) : Band :=
  let difference := (counted - balance) + (balance - counted)
  if difference = 0 then .exactCount else if difference ≤ p.minor then .minor else .major

def permittedBand (p : Policy) (balance counted : Nat) : Band :=
  if counted = balance then .exactCount
  else if counted ≤ balance + p.minor ∧ balance ≤ counted + p.minor then .minor
  else .major

def decideRequest (p : Policy) (d : Disk) : Command → Option Stage × Reply
  | .unauthorized => (none, .denied)
  | .beginCount =>
      if d.current = .opened then (some .counting, .started) else (none, .wrongStage)
  | .reconcile amount =>
      if d.current ≠ .counting then (none, .wrongStage)
      else if amount > p.maximum then (none, .outOfRange)
      else
        let band := classify p d.balance amount
        if band = .major then (none, .varianceOutOfBand)
        else (some (.closed amount band false), .recorded band)
  | .deliver =>
      match d.current with
      | .closed amount band false => (some (.closed amount band true), .delivered)
      | _ => (none, .idle)
  | .read => (none, .stage d.current)
  | .recover => (none, .recovered)

def append (d : Disk) : Option Stage → Disk
  | none => d
  | some next => { d with journal := next :: d.journal }

def execute (p : Policy) : Machine Disk Command Reply := fun d i =>
  let result := decideRequest p d i
  (append d result.1, result.2)

def specified (p : Policy) (balance : Nat) : Stage → Command → Stage × Reply
  | .opened, .beginCount => (.counting, .started)
  | s, .beginCount => (s, .wrongStage)
  | .counting, .reconcile amount =>
      if amount ≤ p.maximum then
        match permittedBand p balance amount with
        | .major => (.counting, .varianceOutOfBand)
        | .minor => (.closed amount .minor false, .recorded .minor)
        | .exactCount => (.closed amount .exactCount false, .recorded .exactCount)
      else (.counting, .outOfRange)
  | s, .reconcile _ => (s, .wrongStage)
  | .closed amount band false, .deliver => (.closed amount band true, .delivered)
  | s, .deliver => (s, .idle)
  | s, .read => (s, .stage s)
  | s, .recover => (s, .recovered)
  | s, .unauthorized => (s, .denied)

def reference (p : Policy) : Machine Account Command Reply := fun a i =>
  let result := specified p a.1 a.2 i
  ((a.1, result.1), result.2)

def ValidStage (p : Policy) (balance : Nat) : Stage → Prop
  | .closed amount band _ =>
      amount ≤ p.maximum ∧ band = permittedBand p balance amount ∧ band ≠ .major
  | _ => True

def Valid (p : Policy) (d : Disk) : Prop :=
  d.balance ≤ p.maximum ∧ ValidStage p d.balance d.current

def Legal (p : Policy) (d : Disk) (i : Command) (next : Disk) (out : Reply) : Prop :=
  (view next, out) = reference p (view d) i ∧
  (∀ amount band sent, d.current = .closed amount band sent →
    ∃ later, next.current = .closed amount band later ∧ (sent = true → later = true))

inductive Signal where
  | publicStage (stage : Stage)
  | request (i : Command)
  | result (out : Reply)
  | release (band : Band)
  | secret (amount : Nat)
  deriving DecidableEq

def releases (p : Policy) (d : Disk) : Command → List Signal
  | .reconcile amount =>
      if d.current = .counting ∧ amount ≤ p.maximum then
        [.release (permittedBand p d.balance amount)]
      else []
  | _ => []

def Permitted (p : Policy) (d : Disk) (i : Command) (v : Signal) : Prop :=
  p.releaseKey = "treasury.blind_count/variance_review" ∧
  ∃ amount, i = .reconcile amount ∧ d.current = .counting ∧ amount ≤ p.maximum ∧
    v = .release (permittedBand p d.balance amount)

def Eligible (p : Policy) (amount : Nat) (d : Disk) : Prop :=
  (d.current = .opened ∨ d.current = .counting) ∧ amount ≤ p.maximum ∧
    permittedBand p d.balance amount ≠ .major

def Final (s : Stage) : Prop := ∃ amount band, s = .closed amount band true

def Pending (s : Stage) : Prop := ∃ amount band, s = .closed amount band false

def Accepted (s : Stage) : Prop := ∃ amount band sent, s = .closed amount band sent

def Success (amount : Nat) (d : Disk) (i : Command) (next : Disk) (out : Reply) : Prop :=
  d.current = .counting ∧ i = .reconcile amount ∧
  ∃ band, band ≠ .major ∧ next.current = .closed amount band false ∧ out = .recorded band

def admission (policyGrant actorGrant : Bool) : Option Policy :=
  if policyGrant && actorGrant then some compiled else none

def dispatch (policyGrant actorGrant : Bool) (d : Disk) (i : Command) : Disk × Reply :=
  match admission policyGrant actorGrant with
  | none => (d, .denied)
  | some p => execute p d i

theorem absent_grant_fails_closed (policyGrant actorGrant : Bool)
    (missing : policyGrant = false ∨ actorGrant = false) (d : Disk) (i : Command) :
    dispatch policyGrant actorGrant d i = (d, .denied) := by
  rcases missing with policy | actor
  · simp [dispatch, admission, policy]
  · simp [dispatch, admission, actor]

theorem unmodified_treasury_refuses_release (actorGrant : Bool) (d : Disk) (amount : Nat) :
    dispatch Treasury.baseRelease actorGrant d (.reconcile amount) = (d, .denied) :=
  absent_grant_fails_closed _ _ (Or.inl rfl) _ _

abbrev model : Engine where
  Program := Policy
  State := Disk
  Abstract := Account
  Input := Command
  Output := Reply
  Observer := Unit
  Visible := Signal
  Feature := Nat
  Job := Unit
  admitted p := p = compiled ∧ admission Treasury.testRelease true = some p
  wellFormed := WellFormed
  initial p d := d.balance ≤ p.maximum ∧ d.journal = []
  invariant := Valid
  legal := Legal
  execute := execute
  specification := reference
  represents _ d a := view d = a
  specInitial p a := a.1 ≤ p.maximum ∧ a.2 = .opened
  observe _ := Signal.result
  publicState _ _ d := [.publicStage d.current]
  publicInput _ _ i := [.request i]
  protectedObserver _ _ := True
  secretState _ _ d := [.secret d.balance]
  releases p _ := releases p
  permitted p _ := Permitted p
  promised p amount := amount ≤ p.maximum
  eligible := Eligible
  client _ amount _ i := i = .beginCount ∨ i = .reconcile amount
  success _ := Success
  call p d i fuel := if fuel = 0 then none else some (execute p d i)
  accepted _ _ d := Accepted d.current
  enabled _ _ d := Pending d.current
  fired _ _ _ i := i = .deliver
  finished _ _ d := Final d.current

theorem band_correct (p : Policy) (balance counted : Nat) :
    classify p balance counted = permittedBand p balance counted := by
  have zero : (counted - balance) + (balance - counted) = 0 ↔ counted = balance := by omega
  have minor : (counted - balance) + (balance - counted) ≤ p.minor ↔
      counted ≤ balance + p.minor ∧ balance ≤ counted + p.minor := by omega
  simp only [classify, permittedBand, zero, minor]

def project (d : Disk) (result : Option Stage × Reply) : Stage × Reply :=
  (result.1.getD d.current, result.2)

theorem decision_refinement (p : Policy) (d : Disk) (i : Command) :
    project d (decideRequest p d i) = specified p d.balance d.current i := by
  cases i with
  | reconcile n =>
      cases h : d.current with
      | opened => simp [project, decideRequest, specified, h]
      | closed amount band delivered => simp [project, decideRequest, specified, h]
      | counting =>
          by_cases limit : n ≤ p.maximum
          · have below : ¬ n > p.maximum := by omega
            cases b : permittedBand p d.balance n <;>
              simp [project, decideRequest, specified, h, limit, below, band_correct, b]
          · have above : n > p.maximum := by omega
            simp [project, decideRequest, specified, h, limit, above]
  | deliver =>
      cases h : d.current with
      | opened => simp [project, decideRequest, specified, h]
      | counting => simp [project, decideRequest, specified, h]
      | closed amount band sent =>
          cases sent <;> simp [project, decideRequest, specified, h]
  | _ => cases h : d.current <;> simp [project, decideRequest, specified, h]

theorem append_projection (d : Disk) (s : Option Stage) :
    view (append d s) = (d.balance, s.getD d.current) := by
  cases s <;> rfl

theorem execution_projection (p : Policy) (d : Disk) (i : Command) :
    (view (execute p d i).1, (execute p d i).2) = reference p (view d) i := by
  change (view (append d (decideRequest p d i).1), (decideRequest p d i).2) =
    ((d.balance, (specified p d.balance d.current i).1), (specified p d.balance d.current i).2)
  rw [append_projection]
  exact congrArg (fun r : Stage × Reply => ((d.balance, r.1), r.2)) (decision_refinement p d i)

theorem stage_projection (p : Policy) (d : Disk) (i : Command) :
    (execute p d i).1.current = (specified p d.balance d.current i).1 :=
  congrArg (fun r : Account × Reply => r.1.2) (execution_projection p d i)

theorem reply_projection (p : Policy) (d : Disk) (i : Command) :
    (execute p d i).2 = (specified p d.balance d.current i).2 :=
  congrArg Prod.snd (execution_projection p d i)

theorem balance_preserved (p : Policy) (d : Disk) (i : Command) :
    (execute p d i).1.balance = d.balance :=
  congrArg (fun r : Account × Reply => r.1.1) (execution_projection p d i)

theorem release_authorized (d : Disk) (i : Command) (v : Signal)
    (member : v ∈ releases compiled d i) : Permitted compiled d i v := by
  cases i with
  | reconcile n =>
      by_cases permit : d.current = .counting ∧ n ≤ compiled.maximum
      · rw [releases, ite_eq_left permit] at member
        exact ⟨rfl, n, rfl, permit.1, permit.2, List.mem_singleton.mp member⟩
      · rw [releases, ite_eq_right permit] at member
        cases member
  | _ => cases member

end Norn.Assurance.Cash
