import Domains

namespace Norn.Assurance.Persistence

structure Scope where
  tenant : Nat
  world : Nat
  key : Nat
  deriving DecidableEq

structure Stamp where
  scope : Scope
  revision : Nat
  epoch : Nat
  deriving DecidableEq

structure Grant where
  stamp : Stamp
  recipient : Nat
  purpose : Nat
  deriving DecidableEq

structure Row where
  stamp : Stamp
  marking : Option Stamp
  secret : Bool
  value : Nat
  grant : Option Grant
  deriving DecidableEq

structure Query where
  scope : Scope
  epoch : Nat
  recipient : Nat
  purpose : Nat
  deriving DecidableEq

abbrev Cell := Option Row
abbrev Journal := List Cell
abbrev Index := Option Stamp

inductive Command where
  | read (q : Query)
  | put (expected : Nat) (row : Row)
  | revoke (expected : Nat)

inductive Handoff where
  | lookup (q : Query) (row : Cell)
  | published (row : Row)
  | rejected
  deriving DecidableEq

inductive Response where
  | value (x : Nat)
  | missing
  | committed (revision : Nat)
  | refused
  deriving DecidableEq

def index (s : Cell) : Index := s.map Row.stamp

def revision (i : Index) : Nat := (i.map Stamp.revision).getD 0

def epoch (i : Index) : Nat := (i.map Stamp.epoch).getD 0

def revoke (d : Row) : Row :=
  { d with
    stamp := { d.stamp with revision := d.stamp.revision + 1, epoch := d.stamp.epoch + 1 }
    marking := none
    grant := none }

def write (s : Cell) (expected : Nat) (row : Row) : Cell × Handoff :=
  if expected = revision (index s) ∧ row.stamp.revision = expected + 1
      ∧ epoch (index s) ≤ row.stamp.epoch then
    (some row, .published row)
  else (s, .rejected)

def storage : Machine Cell Command Handoff
  | s, .read q => (s, .lookup q s)
  | s, .put expected row => write s expected row
  | some d, .revoke expected => write (some d) expected (revoke d)
  | none, .revoke _ => (none, .rejected)

def release (d : Row) (q : Query) : Grant := ⟨d.stamp, q.recipient, q.purpose⟩

def Visible (d : Row) (q : Query) : Prop :=
  d.stamp.scope = q.scope ∧ d.stamp.epoch = q.epoch ∧ d.marking = some d.stamp ∧
  (d.secret = false ∨ d.grant = some (release d q))

instance (d : Row) (q : Query) : Decidable (Visible d q) := by
  unfold Visible
  infer_instance

def disclose (q : Query) : Cell → Response
  | none => .missing
  | some d => if Visible d q then .value d.value else .missing

def ValidInput (i : Index) : Handoff → Prop
  | .lookup _ s => index s = i
  | .published d => d.stamp.revision = revision i + 1 ∧ epoch i ≤ d.stamp.epoch
  | .rejected => True

def authorize : Machine Index Handoff Response
  | i, .lookup q s => (i, if index s = i then disclose q s else .refused)
  | i, .published d =>
      if d.stamp.revision = revision i + 1 ∧ epoch i ≤ d.stamp.epoch then
        (some d.stamp, .committed d.stamp.revision)
      else (i, .refused)
  | i, .rejected => (i, .refused)

def storageAPI : Interface Cell Command Handoff := ⟨fun _ _ => True, storage⟩
def policyAPI : Interface Index Handoff Response := ⟨ValidInput, authorize⟩
def systemAPI := composite storageAPI policyAPI
def Consistent (s : Cell) (i : Index) : Prop := index s = i

def Preserved (s : Cell) (step : Cell × Handoff) : Prop :=
  ValidInput (index s) step.2 ∧ index step.1 = (authorize (index s) step.2).1

theorem publication_preserves_stamp (s : Cell) (expected : Nat) (row : Row) :
    Preserved s (write s expected row) := by
  unfold write
  split
  · rename_i ok
    have next : row.stamp.revision = revision (index s) + 1 := ok.2.1.trans (congrArg Nat.succ ok.1)
    refine ⟨⟨next, ok.2.2⟩, ?_⟩
    change index (some row) = (authorize (index s) (.published row)).1
    simp only [authorize, ite_eq_left (And.intro next ok.2.2)] <;> rfl
  · exact ⟨True.intro, rfl⟩

theorem write_never_decreases_epoch (s : Cell) (expected : Nat) (row : Row) :
    epoch (index s) ≤ epoch (index (write s expected row).1) := by
  unfold write
  split
  · rename_i accepted
    exact accepted.2.2
  · exact Nat.le_refl _

theorem storage_never_decreases_epoch (s : Cell) (command : Command) :
    epoch (index s) ≤ epoch (index (storage s command).1) := by
  cases command with
  | read _ => exact Nat.le_refl _
  | put expected row => exact write_never_decreases_epoch s expected row
  | revoke expected =>
      cases s with
      | none => exact Nat.le_refl _
      | some row => exact write_never_decreases_epoch (some row) expected (revoke row)

theorem successful_revocation_advances_epoch (row : Row) (expected : Nat)
    (currentRevision : expected = revision (index (some row))) :
    epoch (index (storage (some row) (.revoke expected)).1) =
      epoch (index (some row)) + 1 := by
  simp [storage, write, revoke, currentRevision, epoch, index, revision]

def storageRun (state : Cell) (commands : List Command) : Cell :=
  commands.foldl (fun s command => (storage s command).1) state

theorem command_history_never_decreases_epoch (state : Cell) (commands : List Command) :
    epoch (index state) ≤ epoch (index (storageRun state commands)) :=
  List.foldlRecOn (motive := fun current : Cell => epoch (index state) ≤ epoch (index current))
    commands (fun s command => (storage s command).1) (b := state) (Nat.le_refl _)
    (fun current le command _ => Nat.le_trans le (storage_never_decreases_epoch current command))

theorem stale_epoch_disclosure_is_missing (state : Cell) (query : Query)
    (stale : query.epoch < epoch (index state)) :
    disclose query state = .missing := by
  cases state with
  | none => simp [epoch, index] at stale
  | some row =>
      have older : query.epoch < row.stamp.epoch := by simpa [epoch, index] using stale
      unfold disclose
      by_cases visible : Visible row query
      · have current : row.stamp.epoch = query.epoch := visible.2.1
        have impossible : False := by omega
        exact impossible.elim
      · simp [visible]

theorem revoked_epoch_cannot_be_restored_by_commands (state : Cell) (query : Query)
    (revokedEpoch : epoch (index state) = query.epoch + 1)
    (commands : List Command) :
    disclose query (storageRun state commands) = .missing := by
  apply stale_epoch_disclosure_is_missing
  have later := command_history_never_decreases_epoch state commands
  rw [revokedEpoch] at later
  omega

theorem successful_revocation_prevents_old_epoch_disclosure (row : Row) (expected : Nat)
    (query : Query) (commands : List Command)
    (currentRevision : expected = revision (index (some row)))
    (oldEpoch : query.epoch = row.stamp.epoch) :
    disclose query
      (storageRun (storage (some row) (.revoke expected)).1 commands) = .missing := by
  apply revoked_epoch_cannot_be_restored_by_commands
  rw [successful_revocation_advances_epoch row expected currentRevision]
  simp [epoch, index, oldEpoch]

theorem stale_read_after_history_is_missing (state : Cell) (query : Query)
    (revokedEpoch : epoch (index state) = query.epoch + 1) (commands : List Command) :
    (connect storage authorize ((storageRun state commands), index (storageRun state commands))
      (.read query)).2 = .missing := by
  simp [connect, storage, authorize,
    revoked_epoch_cannot_be_restored_by_commands state query revokedEpoch commands]

theorem handoff_matches_published_revision (s : Cell) (input : Command) :
    Preserved s (storage s input) := by
  cases input with
  | read _ => exact ⟨rfl, rfl⟩
  | put expected row => exact publication_preserves_stamp s expected row
  | revoke expected =>
      cases s with
      | none => exact ⟨True.intro, rfl⟩
      | some row => exact publication_preserves_stamp (some row) expected (revoke row)

theorem storage_policy_compatible : Compatible storageAPI policyAPI Consistent := by
  constructor
  · intro s i same input _
    change index s = i at same
    subst i
    exact (handoff_matches_published_revision s input).1
  · intro s i same input _
    change index s = i at same
    subst i
    exact (handoff_matches_published_revision s input).2

def replay (log : Journal) : Cell := log.foldl (fun _ snapshot => snapshot) none

def journal : Machine Journal Command Handoff := fun log command =>
  let result := storage (replay log) command
  (log ++ [result.1], result.2)

def Represents (log : Journal) (s : Cell) : Prop := replay log = s

theorem journal_implements_storage : Implements storageAPI journal Represents := by
  intro log s represented input _
  change replay log = s at represented
  subst s
  refine ⟨rfl, ?_⟩
  change replay (log ++ [(storage (replay log) input).1]) = (storage (replay log) input).1
  simp [replay]

theorem api_models_itself {S I O : Type} (api : Interface S I O) :
    Implements api api.step Eq := by
  intro x y same _ _
  subst y
  exact ⟨rfl, rfl⟩

theorem every_command_history_is_legal (s : Cell × Index) (commands : List Command) :
    LegalInputs systemAPI s commands := by
  induction commands generalizing s with
  | nil => trivial
  | cons input rest ih => exact ⟨True.intro, ih _⟩

theorem journal_preserves_authorized_history (log : Journal) (s : Cell)
    (start : replay log = s) (commands : List Command) :
    history (connect journal authorize) (log, index s) commands =
    history (connect storage authorize) (s, index s) commands := by
  exact replace_private_implementation journal_implements_storage (api_models_itself storageAPI)
    (api_models_itself policyAPI) storage_policy_compatible
    (s := log) (u := s) (t := index s) (x := s) (y := index s) start rfl rfl rfl
    (every_command_history_is_legal (s, index s) commands)

def Hidden (s : Cell) (q : Query) : Prop :=
  ∀ d, s = some d → d.secret = true ∧ d.grant ≠ some (release d q)

theorem hidden_row_is_indistinguishable_from_absence (s : Cell) (q : Query) (hidden : Hidden s q) :
    disclose q s = .missing := by
  cases s with
  | none => rfl
  | some d =>
      obtain ⟨secret, noGrant⟩ := hidden d rfl
      have denied : ¬ Visible d q := by
        intro allowed
        rcases allowed.2.2.2 with publicRow | grant
        · rw [secret] at publicRow
          contradiction
        · exact noGrant grant
      simp only [disclose, ite_eq_right denied]

theorem hidden_lookup_history (s : Cell) (queries : List Query)
    (hidden : ∀ q ∈ queries, Hidden s q) :
    history (connect storage authorize) (s, index s) (queries.map Command.read) =
    List.replicate queries.length Response.missing := by
  induction queries with
  | nil => rfl
  | cons q rest ih =>
      have denied := hidden_row_is_indistinguishable_from_absence s q (hidden q (by simp))
      have tail := ih (fun r mem => hidden r (List.mem_cons_of_mem q mem))
      simp only [List.map_cons, history, connect, storage, authorize,
        denied, List.length_cons, List.replicate_succ]
      exact congrArg (List.cons Response.missing) tail

theorem journal_noninterference (left right : Journal) (queries : List Query)
    (hiddenLeft : ∀ q ∈ queries, Hidden (replay left) q)
    (hiddenRight : ∀ q ∈ queries, Hidden (replay right) q) :
    history (connect journal authorize) (left, index (replay left)) (queries.map Command.read) =
    history (connect journal authorize) (right, index (replay right)) (queries.map Command.read) := by
  rw [journal_preserves_authorized_history left (replay left) rfl,
      journal_preserves_authorized_history right (replay right) rfl,
      hidden_lookup_history _ _ hiddenLeft, hidden_lookup_history _ _ hiddenRight]

theorem stale_handoff_is_refused (s : Cell) (i : Index) (q : Query) (stale : index s ≠ i) :
    (authorize i (.lookup q s)).2 = .refused := by
  simp only [authorize, ite_eq_right stale]

def sampleStamp : Stamp := ⟨⟨1, 3, 7⟩, 1, 0⟩
def intended : Query := ⟨sampleStamp.scope, 0, 11, 2⟩
def granted : Row :=
  ⟨sampleStamp, some sampleStamp, true, 101, some ⟨sampleStamp, 11, 2⟩⟩

theorem authorized_publication_then_revocation :
    history (connect journal authorize) ([], none)
      [.put 0 granted, .read intended, .revoke 1, .read intended] =
      [.committed 1, .value 101, .committed 2, .missing] := by
  decide

def republish (nextEpoch : Nat) : Row :=
  let stamp := { granted.stamp with revision := 3, epoch := nextEpoch }
  { granted with stamp := stamp, marking := some stamp, grant := some ⟨stamp, 11, 2⟩ }

def rolledBackEpoch : Row := republish 0

def freshEpochPublication : Row := republish 1

def writeIgnoringEpoch (s : Cell) (expected : Nat) (row : Row) : Cell × Handoff :=
  if expected = revision (index s) ∧ row.stamp.revision = expected + 1 then
    (some row, .published row)
  else (s, .rejected)

theorem rollback_would_restore_old_authority_without_epoch_guard :
    disclose intended (writeIgnoringEpoch (some (revoke granted)) 2 rolledBackEpoch).1 =
      .value 101 := by
  decide

theorem publication_cannot_roll_back_revocation_epoch :
    (storage (some (revoke granted)) (.put 2 rolledBackEpoch)).2 = .rejected ∧
      disclose intended (storage (some (revoke granted)) (.put 2 rolledBackEpoch)).1 = .missing := by
  decide

theorem fresh_authority_remains_available_after_revocation :
    (connect storage authorize ((some (revoke granted)), (some (revoke granted)).map Row.stamp)
      (.put 2 freshEpochPublication)).2 = .committed 3 ∧
    (connect storage authorize
      (((storage (some (revoke granted)) (.put 2 freshEpochPublication)).1),
        (storage (some (revoke granted)) (.put 2 freshEpochPublication)).1.map Row.stamp)
      (.read { intended with epoch := 1 })).2 = .value 101 := by
  decide

theorem dropping_marking_check_changes_result :
    let stale := { granted with marking := none }
    let faulty := fun d : Row => if d.grant = some (release d intended)
      then Response.value d.value else Response.missing
    disclose intended (some stale) = .missing ∧ faulty stale = .value 101 := by
  decide

end Norn.Assurance.Persistence
