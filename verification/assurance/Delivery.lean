import StorageLink
import Subscription

namespace Norn.Assurance.Delivery

open Persistence

structure Session where
  log : Journal
  client : Subscription.State

inductive Event (cutoff : Nat) where
  | server (cmd : Command)
  | reconnect
  | disconnect
  | lookup
  | late (handle : Fin cutoff) (value : Nat)

abbrev Observation := Option (Nat × Nat) × List (Nat × Nat)

def observe (s : Session) : Observation := (s.client.cache, s.client.queued)

def deliver (client : Subscription.State) (r : Response) : Subscription.State :=
  match r with
  | .value v =>
      match client.active with
      | some id => Subscription.step client (.frame id v)
      | none => client
  | _ => client

def fetch (log : Journal) (q : Query) : Response :=
  (connect journal authorize (log, index (replay log)) (.read q)).2

def advance {cutoff : Nat} (q : Query) (s : Session) : Event cutoff → Session
  | .server c => { s with log := (journal s.log c).1 }
  | .reconnect => { s with client := Subscription.step s.client .authorizedInstall }
  | .disconnect => { s with client := Subscription.step s.client .disconnect }
  | .lookup => { s with client := deliver s.client (fetch s.log q) }
  | .late id v => { s with client := Subscription.step s.client (.frame id.val v) }

def watch (q : Query) (cutoff : Nat) : Machine Session (Event cutoff) Observation :=
  fun s input =>
    let next := advance q s input
    (next, observe next)

def revoked (s : Session) (expected : Nat) : Session :=
  ⟨(journal s.log (.revoke expected)).1, Subscription.step s.client .revoke⟩

structure Separated (q : Query) (cutoff : Nat) (s : Session) : Prop where
  server : q.epoch < epoch (index (replay s.log))
  next : cutoff ≤ s.client.nextId
  fresh : ∀ id, s.client.active = some id → cutoff ≤ id
  empty : observe s = (none, [])

theorem fetch_uses_replayed_row (log : Journal) (q : Query) :
    fetch log q = disclose q (replay log) := by
  simp [fetch, connect, journal, storage, authorize]

theorem revocation_starts_separation (s : Session) (q : Query) (row : Row)
    (present : replay s.log = some row) (wasCurrent : q.epoch = row.stamp.epoch) :
    Separated q s.client.nextId (revoked s (revision (index (some row)))) := by
  let ver := revision (index (some row))
  have written := (journal_implements_storage s.log (some row) present (.revoke ver) True.intro).2
  change replay (journal s.log (.revoke ver)).1 = (storage (some row) (.revoke ver)).1 at written
  constructor
  · change q.epoch < epoch (index (replay (journal s.log (.revoke ver)).1))
    rw [written, successful_revocation_advances_epoch row ver rfl]
    simp [epoch, index, wasCurrent]
  · exact Nat.le_refl _
  · intro id active
    change (none : Option Nat) = some id at active
    contradiction
  · rfl

theorem separation_preserved (s : Session) (q : Query) {cutoff : Nat} (event : Event cutoff)
    (before : Separated q cutoff s) : Separated q cutoff (advance q s event) := by
  cases event with
  | server cmd =>
      have correspondence := (journal_implements_storage s.log (replay s.log) rfl cmd True.intro).2
      change replay (journal s.log cmd).1 = (storage (replay s.log) cmd).1 at correspondence
      refine ⟨?_, before.next, before.fresh, before.empty⟩
      change q.epoch < epoch (index (replay (journal s.log cmd).1))
      rw [correspondence]
      exact Nat.lt_of_lt_of_le before.server (storage_never_decreases_epoch _ _)
  | reconnect =>
      refine ⟨before.server, Nat.le_trans before.next (Nat.le_succ _), ?_, rfl⟩
      intro id active
      have same : s.client.nextId = id := Option.some.inj active
      rw [← same]
      exact before.next
  | disconnect =>
      refine ⟨before.server, before.next, ?_, rfl⟩
      intro id active
      change (none : Option Nat) = some id at active
      contradiction
  | lookup =>
      have missing : fetch s.log q = .missing :=
        (fetch_uses_replayed_row s.log q).trans (stale_epoch_disclosure_is_missing _ _ before.server)
      have unchanged : deliver s.client (fetch s.log q) = s.client := by
        rw [missing]
        rfl
      rw [advance, unchanged]
      exact before
  | late handle value =>
      have stale : ¬ (s.client.active = some handle.val ∧ s.client.authorized = true) := by
        intro accepted
        exact Nat.not_le_of_lt handle.isLt (before.fresh _ accepted.1)
      rw [advance, Subscription.stale_frame_is_ignored _ _ _ stale]
      exact before

theorem empty_observations (s : Session) (q : Query) {cutoff : Nat} (events : List (Event cutoff))
    (start : Separated q cutoff s) :
    history (watch q cutoff) s events = List.replicate events.length (none, []) := by
  induction events generalizing s with
  | nil => rfl
  | cons event rest ih =>
      have preserved := separation_preserved s q event start
      rw [List.length_cons, List.replicate_succ]
      change observe (advance q s event) :: history (watch q cutoff) (advance q s event) rest =
        (none, []) :: List.replicate rest.length (none, [])
      rw [preserved.empty, ih _ preserved]

theorem no_old_values_after_revocation (s : Session) (q : Query) (row : Row)
    (present : replay s.log = some row) (wasCurrent : q.epoch = row.stamp.epoch)
    (events : List (Event s.client.nextId)) :
    history (watch q s.client.nextId) (revoked s (revision (index (some row)))) events =
      List.replicate events.length (none, []) :=
  empty_observations _ _ _ (revocation_starts_separation s q row present wasCurrent)

theorem revoked_observations_independent_of_stored_and_inflight_values
    (left right : Session) (q : Query) (x y : Row)
    (leftNow : replay left.log = some x) (rightNow : replay right.log = some y)
    (leftEpoch : q.epoch = x.stamp.epoch) (rightEpoch : q.epoch = y.stamp.epoch)
    (xs : List (Event left.client.nextId)) (ys : List (Event right.client.nextId))
    (sameLength : xs.length = ys.length) :
    history (watch q left.client.nextId) (revoked left (revision (index (some x)))) xs =
    history (watch q right.client.nextId) (revoked right (revision (index (some y)))) ys := by
  rw [no_old_values_after_revocation left q x leftNow leftEpoch xs,
    no_old_values_after_revocation right q y rightNow rightEpoch ys, sameLength]

theorem authorized_subscription_receives_value (s : Session) (q : Query) (row : Row)
    (present : replay s.log = some row) (visible : Visible row q) :
    history (watch q s.client.nextId) s [.reconnect, .lookup] =
      [(none, []), (some (s.client.nextId, row.value), [(s.client.nextId, row.value)])] := by
  have found : fetch s.log q = .value row.value := by
    rw [fetch_uses_replayed_row, present, disclose, ite_eq_left visible]
  simp [history, watch, advance, found, deliver, Subscription.step, observe]

end Norn.Assurance.Delivery
