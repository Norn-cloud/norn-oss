import Semantics

namespace Norn.Assurance.Subscription

structure State where
  nextId : Nat
  active : Option Nat
  authorized : Bool
  cache : Option (Nat × Nat)
  queued : List (Nat × Nat)
  deriving DecidableEq

inductive Event where
  | authorizedInstall
  | revoke
  | disconnect
  | frame (id value : Nat)
  deriving DecidableEq

def initial : State :=
  { nextId := 0, active := none, authorized := false, cache := none, queued := [] }

def step (s : State) : Event → State
  | .authorizedInstall =>
      { nextId := s.nextId + 1, active := some s.nextId, authorized := true, cache := none, queued := [] }
  | .revoke =>
      { s with active := none, authorized := false, cache := none, queued := [] }
  | .disconnect =>
      { s with active := none, authorized := false, cache := none, queued := [] }
  | .frame id value =>
      if s.active = some id ∧ s.authorized = true then
        { s with cache := some (id, value), queued := s.queued ++ [(id, value)] }
      else s

def replayWith (machine : State → Event → State) : State → List Event → State
  | s, [] => s
  | s, event :: rest => replayWith machine (machine s event) rest

def replay : State → List Event → State := replayWith step

def Isolated (s : State) : Prop :=
  (∀ id value, (id, value) ∈ s.queued → s.active = some id ∧ s.authorized = true) ∧
  (∀ id value, s.cache = some (id, value) → s.active = some id ∧ s.authorized = true)

theorem step_preserves_isolation (s : State) (event : Event) (h : Isolated s) :
    Isolated (step s event) := by
  cases event with
  | authorizedInstall => simp [step, Isolated]
  | revoke => simp [step, Isolated]
  | disconnect => simp [step, Isolated]
  | frame id value =>
      by_cases accepted : s.active = some id ∧ s.authorized = true
      · simp only [step, ite_eq_left accepted]
        change (∀ key item, (key, item) ∈ s.queued ++ [(id, value)] →
            s.active = some key ∧ s.authorized = true) ∧
          (∀ key item, some (id, value) = some (key, item) →
            s.active = some key ∧ s.authorized = true)
        constructor
        · intro key item member
          rcases List.mem_append.mp member with old | fresh
          · exact h.1 key item old
          · simp only [List.mem_singleton] at fresh
            cases fresh
            exact accepted
        · intro key item cached
          simp only [Option.some.injEq, Prod.mk.injEq] at cached
          rcases cached with ⟨rfl, rfl⟩
          exact accepted
      · simp only [step, ite_eq_right accepted]
        exact h

theorem replay_preserves_isolation (s : State) (events : List Event) (h : Isolated s) :
    Isolated (replay s events) := by
  induction events generalizing s with
  | nil => exact h
  | cons event rest ih =>
      exact ih (step s event) (step_preserves_isolation s event h)

theorem initial_isolated : Isolated initial := by
  simp [Isolated, initial]

theorem every_history_isolated (events : List Event) : Isolated (replay initial events) :=
  replay_preserves_isolation initial events initial_isolated

theorem stale_frame_is_ignored (s : State) (id value : Nat)
    (stale : ¬ (s.active = some id ∧ s.authorized = true)) :
    step s (.frame id value) = s := by
  simp only [step, ite_eq_right stale]

theorem queued_frame_matches_live_authority (events : List Event) (id value : Nat)
    (member : (id, value) ∈ (replay initial events).queued) :
    (replay initial events).active = some id ∧ (replay initial events).authorized = true :=
  (every_history_isolated events).1 id value member

theorem step_next_id_monotone (s : State) (event : Event) :
    s.nextId ≤ (step s event).nextId := by
  cases event with
  | authorizedInstall => simp [step]
  | revoke => simp [step]
  | disconnect => simp [step]
  | frame id value =>
      by_cases accepted : s.active = some id ∧ s.authorized = true <;>
        simp [step, accepted]

theorem replay_next_id_monotone (s : State) (events : List Event) :
    s.nextId ≤ (replay s events).nextId := by
  induction events generalizing s with
  | nil => exact Nat.le_refl _
  | cons event rest ih =>
      exact Nat.le_trans (step_next_id_monotone s event) (ih (step s event))

theorem reauthorization_after_revocation_is_fresh (s : State) (events : List Event)
    (id : Nat) (wasMinted : id < s.nextId) :
    let after := replay (step s .revoke) events
    (step after .authorizedInstall).active = some after.nextId ∧
      id < after.nextId ∧ (step after .authorizedInstall).active ≠ some id := by
  have advances : s.nextId ≤ (replay (step s .revoke) events).nextId :=
    replay_next_id_monotone (step s .revoke) events
  have later := Nat.lt_of_lt_of_le wasMinted advances
  refine ⟨rfl, later, ?_⟩
  intro same
  have eq : (replay (step s .revoke) events).nextId = id := Option.some.inj same
  omega

theorem reauthorization_after_disconnect_is_fresh (s : State) (events : List Event)
    (id : Nat) (wasMinted : id < s.nextId) :
    let after := replay (step s .disconnect) events
    (step after .authorizedInstall).active = some after.nextId ∧
      id < after.nextId ∧ (step after .authorizedInstall).active ≠ some id := by
  exact reauthorization_after_revocation_is_fresh s events id wasMinted

theorem availability_after_any_history (events : List Event) (value : Nat) :
    let state := replay initial events
    let subscribed := step state .authorizedInstall
    let received := step subscribed (.frame state.nextId value)
    received.cache = some (state.nextId, value) ∧
      (state.nextId, value) ∈ received.queued ∧ received.authorized = true := by
  simp [step]

def stepWithoutIdMatch (s : State) : Event → State
  | .frame id value =>
      if s.authorized = true then
        { s with cache := some (id, value), queued := s.queued ++ [(id, value)] }
      else s
  | event => step s event

def faultyReplay : State :=
  replayWith stepWithoutIdMatch initial
    [.authorizedInstall, .frame 0 11, .revoke, .authorizedInstall, .frame 0 99]

theorem omitting_only_identifier_match_leaks_stale_frame :
    faultyReplay.cache = some (0, 99) ∧ faultyReplay.active = some 1 ∧
      faultyReplay.authorized = true := by
  decide

end Norn.Assurance.Subscription
