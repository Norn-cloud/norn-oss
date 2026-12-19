import Std
import Inputs

namespace Norn.Assurance

variable {S T U I O : Type}

inductive Reachable (step : S → S → Prop) (initial : S → Prop) : S → Prop
  | start {s} : initial s → Reachable step initial s
  | next {s t} : Reachable step initial s → step s t → Reachable step initial t

theorem reachable_invariant
    {step : S → S → Prop} {initial law : S → Prop}
    (init : ∀ s, initial s → law s)
    (preserve : ∀ s t, law s → step s t → law t)
    {s : S} (path : Reachable step initial s) : law s := by
  induction path with
  | start h => exact init _ h
  | next _ edge ih => exact preserve _ _ ih edge

def HasSuccessfulWitness (step : S → S → Prop) (initial success : S → Prop) : Prop :=
  ∃ first last, initial first ∧ success last ∧ Relation.TransGen step first last

def EveryEligibleStateCanSucceed (step : S → S → Prop) (eligible success : S → Prop) : Prop :=
  ∀ s, eligible s → ∃ t, Relation.TransGen step s t ∧ success t

theorem admitted_journey
    {step : S → S → Prop} {initial eligible success : S → Prop}
    (start : ∃ s t, initial s ∧ Relation.TransGen step s t ∧ eligible t)
    (complete : EveryEligibleStateCanSucceed step eligible success) :
    HasSuccessfulWitness step initial success := by
  obtain ⟨s, t, init, first, ready⟩ := start
  obtain ⟨u, second, result⟩ := complete t ready
  exact ⟨s, u, init, result, Relation.TransGen.trans first second⟩

theorem closed_set_refutes_journey
    {step : S → S → Prop} {initial success positive : S → Prop}
    (first : ∀ s t, initial s → step s t → positive t)
    (closed : ∀ s t, positive s → step s t → positive t)
    (excluded : ∀ s, positive s → ¬ success s) :
    ¬ HasSuccessfulWitness step initial success := by
  rintro ⟨s, t, start, done, path⟩
  have reached : positive t := by
    clear done
    induction path with
    | single edge => exact first _ _ start edge
    | tail _ edge ih => exact closed _ _ ih edge
  exact excluded _ reached done

def treasuryStep (s t : String) : Prop := ∃ action, (s, action, t) ∈ Treasury.edges

theorem treasury_declared_reachability :
    HasSuccessfulWitness treasuryStep (fun s => s ∈ Treasury.initial)
      (fun s => s ∈ Treasury.terminal) := by
  have first : treasuryStep "open" "counting" := ⟨"begin_count", by decide⟩
  have last : treasuryStep "counting" "closed" := ⟨"reconcile_count", by decide⟩
  exact ⟨"open", "closed", by decide, by decide, .tail (.single first) last⟩

abbrev Machine (State Input Output : Type) := State → Input → State × Output

def history (machine : Machine S I O) (state : S) : List I → List O
  | [] => []
  | i :: rest => (machine state i).2 :: history machine (machine state i).1 rest

def Refines (left : Machine S I O) (right : Machine T I O) (rel : S → T → Prop) : Prop :=
  ∀ x y, rel x y → ∀ i, (left x i).2 = (right y i).2 ∧ rel (left x i).1 (right y i).1

theorem refinements_compose
    {a : Machine S I O} {b : Machine T I O} {c : Machine U I O}
    {r : S → T → Prop} {q : T → U → Prop}
    (left : Refines a b r) (right : Refines b c q) :
    Refines a c (fun x z => ∃ y, r x y ∧ q y z) := by
  rintro x z ⟨y, xy, yz⟩ i
  obtain ⟨out1, next1⟩ := left x y xy i
  obtain ⟨out2, next2⟩ := right y z yz i
  exact ⟨out1.trans out2, (b y i).1, next1, next2⟩

theorem refinement_preserves_history
    {a : Machine S I O} {b : Machine T I O} {rel : S → T → Prop}
    (simulation : Refines a b rel) (inputs : List I)
    {x : S} {y : T} (related : rel x y) :
    history a x inputs = history b y inputs := by
  induction inputs generalizing x y with
  | nil => rfl
  | cons i rest ih =>
    obtain ⟨out, next⟩ := simulation x y related i
    change (a x i).2 :: history a (a x i).1 rest = (b y i).2 :: history b (b y i).1 rest
    rw [out, ih next]

theorem relational_noninterference
    {machine : Machine S I O} {low : S → S → Prop}
    (unwinding : Refines machine machine low)
    (publicInputs : List I) {left right : S} (initial : low left right) :
    history machine left publicInputs = history machine right publicInputs :=
  refinement_preserves_history unwinding publicInputs initial

theorem concrete_history_noninterference
    {implementation : Machine S I O} {model : Machine T I O}
    {represents : S → T → Prop} {low : T → T → Prop}
    (simulation : Refines implementation model represents)
    (unwinding : Refines model model low)
    (inputs : List I) {a b : S} {x y : T}
    (left : represents a x) (right : represents b y) (same : low x y) :
    history implementation a inputs = history implementation b inputs := by
  calc
    _ = history model x inputs := refinement_preserves_history simulation inputs left
    _ = history model y inputs := relational_noninterference unwinding inputs same
    _ = _ := (refinement_preserves_history simulation inputs right).symm

theorem progress_by_decreasing_rank (rank : Nat → Nat) (terminal : Nat → Prop)
    (decreases : ∀ t, ¬ terminal t → rank (t + 1) < rank t)
    (start : Nat) : ∃ t, start ≤ t ∧ terminal t := by
  let goal := fun n => ∀ s, rank s = n → ∃ t, s ≤ t ∧ terminal t
  suffices all : ∀ n, goal n from all (rank start) start rfl
  intro n
  refine Nat.lt_wfRel.wf.induction (C := goal) n ?_
  intro m smaller s atRank
  by_cases done : terminal s
  · exact ⟨s, Nat.le_refl _, done⟩
  · have less : rank (s + 1) < m := atRank ▸ decreases s done
    obtain ⟨t, after, finish⟩ := smaller _ less (s + 1) rfl
    exact ⟨t, Nat.le_trans (Nat.le_succ s) after, finish⟩

def WeakFair (enabled fired : Nat → Prop) : Prop :=
  ∀ start, (∀ t, start ≤ t → enabled t) → ∃ t, start ≤ t ∧ fired t

theorem progress_under_weak_fairness
    {accepted enabled fired terminal : Nat → Prop}
    (fair : WeakFair enabled fired)
    (pending : ∀ start t, accepted start → start ≤ t →
      (∀ k, start ≤ k → k ≤ t → ¬ terminal k) → enabled t)
    (finish : ∀ t, fired t → terminal (t + 1))
    {start : Nat} (acceptedNow : accepted start) :
    ∃ t, start ≤ t ∧ terminal t := by
  apply Classical.byContradiction
  intro never
  have continuous : ∀ t, start ≤ t → enabled t := by
    intro t later
    apply pending start t acceptedNow later
    intro k lower _ doneAt
    exact never ⟨k, lower, doneAt⟩
  obtain ⟨t, afterStart, didFire⟩ := fair start continuous
  exact never ⟨t + 1, Nat.le.step afterStart, finish t didFire⟩

structure Commit where
  right : Nat
  value : Nat
  marking : Nat
  receipt : Nat
  outbox : List Nat
  deriving DecidableEq

structure Storage where
  durable : List Commit
  pending : Option Commit
  deriving DecidableEq

def rights (log : List Commit) : List Nat := log.map Commit.right

def publish (log : List Commit) (tx : Commit) : List Commit :=
  if tx.right ∈ rights log then log else tx :: log

def stage (s : Storage) (tx : Commit) : Storage := { s with pending := some tx }

def recover (s : Storage) : Storage := { s with pending := none }

def flush (s : Storage) : Storage :=
  match s.pending with
  | none => s
  | some tx => ⟨publish s.durable tx, none⟩

def acknowledge (s : Storage) (tx : Commit) : Prop := tx ∈ s.durable

theorem publish_preserves_affine_ownership
    {log : List Commit} (unique : (rights log).Nodup) (tx : Commit) :
    (rights (publish log tx)).Nodup := by
  unfold publish
  split
  · exact unique
  · change (tx.right :: rights log).Nodup
    exact List.nodup_cons.mpr ⟨by assumption, unique⟩

theorem replay_does_not_consume_twice (log : List Commit) (tx retry : Commit)
    (same : retry.right = tx.right) :
    publish (publish log tx) retry = publish log tx := by
  have recorded : tx.right ∈ rights (publish log tx) := by
    unfold publish
    split
    · assumption
    · exact List.Mem.head _
  have retryRecorded : retry.right ∈ rights (publish log tx) := by
    rw [same]
    exact recorded
  exact ite_eq_left retryRecorded

theorem refusal_has_no_state_effect
    (s : Storage) (tx : Commit) (idle : s.pending = none)
    (conflict : tx.right ∈ rights s.durable) :
    flush (stage s tx) = s := by
  change Storage.mk (publish s.durable tx) none = s
  rw [← idle]
  simp [publish, conflict]

theorem atomic_commit_across_crash
    (s : Storage) (tx : Commit) (fresh : tx.right ∉ rights s.durable) :
    (recover (stage s tx)).durable = s.durable ∧
    (recover (flush (stage s tx))).durable = tx :: s.durable ∧
    acknowledge (recover (flush (stage s tx))) tx := by
  simp [acknowledge, flush, stage, publish, fresh, recover]

inductive StorageStep : Storage → Storage → Prop
  | prepare (s tx) : StorageStep s (stage s tx)
  | commit (s) : StorageStep s (flush s)
  | crash (s) : StorageStep s (recover s)

theorem durable_step_retains_receipt
    {s t : Storage} {tx : Commit} (step : StorageStep s t)
    (ack : acknowledge s tx) : acknowledge t tx := by
  cases step with
  | prepare => exact ack
  | crash => exact ack
  | commit =>
    unfold acknowledge flush
    cases s.pending with
    | none => exact ack
    | some next =>
      change tx ∈ publish s.durable next
      unfold publish
      split
      · exact ack
      · exact List.Mem.tail _ ack

theorem multi_stage_recovery_retains_receipt
    {s t : Storage} {tx : Commit}
    (path : Relation.TransGen StorageStep s t) (ack : acknowledge s tx) :
    acknowledge t tx := by
  induction path with
  | single step => exact durable_step_retains_receipt step ack
  | tail _ step ih => exact durable_step_retains_receipt step ih

structure Request where
  recipient : Nat
  purpose : Nat
  world : Nat
  epoch : Nat
  deriving DecidableEq

structure Grant where
  request : Request
  row : Nat
  revision : Nat
  deriving DecidableEq

structure Document where
  row : Nat
  world : Nat
  epoch : Nat
  revision : Nat
  value : Nat
  confidential : Bool
  markingRevision : Option Nat
  release : Option Grant
  deriving DecidableEq

def disclose (d : Document) (r : Request) : Option Nat :=
  if d.markingRevision = some d.revision ∧ d.world = r.world ∧ d.epoch = r.epoch then
    if d.confidential = false ∨ d.release = some ⟨r, d.row, d.revision⟩ then some d.value
    else none
  else none

theorem successful_read_binds_version_and_scope
    {d : Document} {r : Request} {value : Nat} (ok : disclose d r = some value) :
    d.markingRevision = some d.revision ∧ d.world = r.world ∧
    d.epoch = r.epoch ∧ value = d.value := by
  unfold disclose at ok
  split at ok
  · rename_i h
    split at ok
    · exact ⟨h.1, h.2.1, h.2.2, (Option.some.inj ok).symm⟩
    · contradiction
  · contradiction

theorem confidential_version_requires_matching_release
    {d : Document} {r : Request} {value : Nat}
    (secret : d.confidential = true) (visible : disclose d r = some value) :
    d.release = some ⟨r, d.row, d.revision⟩ := by
  unfold disclose at visible
  split at visible
  · split at visible
    · rename_i visibleBy
      exact visibleBy.resolve_left (by simp [secret])
    · contradiction
  · contradiction

theorem hidden_matches_absent
    (d : Document) (r : Request) (secret : d.confidential = true)
    (noGrant : d.release ≠ some ⟨r, d.row, d.revision⟩) :
    (some d).bind (fun x => disclose x r) = (none : Option Document).bind (fun x => disclose x r) := by
  simp [disclose, secret, noGrant]

namespace Controls

structure World where
  low : Nat
  high : Nat

inductive Input where
  | read
  | write (value : Nat)
  | incrementSecret

def protectedStep : Machine World Input Nat
  | w, .read => (w, w.low)
  | w, .write n => ({ w with low := n }, n)
  | w, .incrementSecret => ({ w with high := w.high + 1 }, w.low)

theorem secret_changes_preserve_public_observation
    (left right : World) (same : left.low = right.low) (requests : List Input) :
    history protectedStep left requests = history protectedStep right requests := by
  refine relational_noninterference (low := fun x y => x.low = y.low) ?_ requests same
  intro x y h i
  cases i with
  | read => exact ⟨h, h⟩
  | write => exact ⟨rfl, rfl⟩
  | incrementSecret => exact ⟨h, h⟩

def leakingCount : Machine World Input Nat := fun w _ => (w, w.low + w.high)

theorem hidden_count_breaks_noninterference :
    ¬ Refines leakingCount leakingCount (fun x y => x.low = y.low) := by
  intro preserved
  have mismatch : (0 : Nat) = 1 := (preserved ⟨0, 0⟩ ⟨0, 1⟩ rfl .read).1
  contradiction

def privateDocument : Document := ⟨7, 1, 5, 2, 9, true, some 2, none⟩
def request : Request := ⟨3, 4, 1, 5⟩

theorem dropped_confidential_label_is_detected :
    disclose { privateDocument with confidential := false } request ≠ disclose privateDocument request := by
  decide

theorem stale_revision_is_not_a_release :
    disclose { privateDocument with release := some ⟨request, 7, 1⟩ } request = none := by
  decide

theorem revoked_grant_cannot_be_replayed :
    disclose { privateDocument with epoch := 6, release := some ⟨request, 7, 2⟩ } request = none := by
  decide

theorem current_grant_is_usable :
    disclose { privateDocument with release := some ⟨request, 7, 2⟩ } request = some 9 := by
  decide

def oneStep (x y : Nat) : Prop := x = 0 ∧ y = 1

theorem advertised_action_has_positive_witness :
    HasSuccessfulWitness oneStep (fun x => x = 0) (fun x => x = 1) :=
  ⟨0, 1, rfl, rfl, .single ⟨rfl, rfl⟩⟩

theorem missing_feature_witness_is_detected (initial success : Nat → Prop) :
    ¬ HasSuccessfulWitness (fun _ _ => False) initial success := by
  rintro ⟨_, _, _, _, path⟩
  cases path with
  | single edge => exact edge
  | tail _ edge => exact edge

theorem fair_run_exists : WeakFair (fun n => n = 0) (fun n => n = 0) := by
  intro start always
  exact ⟨start, Nat.le_refl _, always start (Nat.le_refl _)⟩

theorem fair_run_completes : ∃ t : Nat, 0 ≤ t ∧ t = 1 := by
  refine progress_under_weak_fairness (accepted := fun n => n = 0)
    (terminal := fun t => t = 1) fair_run_exists ?_ ?_ (start := 0) rfl
  · intro start t accepted later waiting
    by_cases h : t = 0
    · exact h
    · exact False.elim (waiting 1 (by omega) (by omega) rfl)
  · intro t fired
    exact congrArg Nat.succ fired

theorem safety_does_not_imply_progress :
    (∀ t : Nat, (fun _ : Nat => 0) t = 0) ∧ ¬ ∃ t : Nat, (fun _ : Nat => 0) t = 1 := by
  refine ⟨fun _ => rfl, ?_⟩
  rintro ⟨_, impossible⟩
  exact Nat.zero_ne_one impossible

def tx : Commit := ⟨4, 20, 3, 5, [12]⟩
def emptyStore : Storage := ⟨[], none⟩

theorem early_ack_is_lost_on_crash :
    (stage emptyStore tx).pending = some tx ∧
    ¬ acknowledge (recover (stage emptyStore tx)) tx := by
  simp [stage, emptyStore, recover, acknowledge]

theorem dropping_outbox_invalidates_the_commit :
    { tx with outbox := [] } ≠ tx := by decide

theorem duplicate_right_violates_ownership :
    ¬ (rights [tx, tx]).Nodup := by simp [rights]

theorem impossible_initial_state_prevents_witness (step : S → S → Prop) (success : S → Prop) :
    ¬ HasSuccessfulWitness step (fun _ => False) success := by
  rintro ⟨_, _, denied, _⟩
  exact denied

def publicRows (rows : List Document) (r : Request) : List Nat :=
  rows.filterMap (fun d => disclose d r)

theorem hidden_row_cannot_change_count_or_order
    (before after : List Document) (d : Document) (r : Request)
    (hidden : disclose d r = none) :
    publicRows (before ++ d :: after) r = publicRows (before ++ after) r := by
  simp [publicRows, hidden, List.filterMap_append]

theorem missing_index_filter_is_detected :
    [privateDocument].map Document.value ≠ publicRows [privateDocument] request := by decide

theorem retained_subscription_after_revocation_is_detected :
    let prior := { privateDocument with release := some ⟨request, 7, 2⟩ }
    disclose prior request ≠ disclose { prior with epoch := 6 } request := by decide

end Controls

end Norn.Assurance
