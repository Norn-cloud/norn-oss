import Semantics

namespace Norn.Assurance.Booking

inductive Status where
  | pending
  | posted
  | void
  | expired
  deriving DecidableEq

inductive Action where
  | advance
  | post (amount : Nat)
  | void (amount : Nat)
  | expire
  deriving DecidableEq

structure State where
  capacity : Nat
  total : Nat
  posted : Nat
  held : Nat
  released : Nat
  now : Nat
  deadline : Nat
  status : Status
  deriving DecidableEq

structure Event where
  clock : Nat
  action : Action
  deriving DecidableEq

def conserved (s : State) : Prop := s.posted + s.held + s.released = s.total

def within_capacity (s : State) : Prop := s.total ≤ s.capacity

def terminal (s : State) : Prop := s.status = .posted ∨ s.status = .void ∨ s.status = .expired

def due (s : State) : Prop := s.status = .pending ∧ s.deadline ≤ s.now

def tick (s : State) (e : Event) : State :=
  let now := max s.now e.clock
  match e.action with
  | .advance => { s with now := now }
  | .post amount =>
      if s.status = .pending ∧ now < s.deadline ∧ 0 < amount ∧ amount ≤ s.held then
        { s with now := now, posted := s.posted + amount, held := s.held - amount,
          status := if amount = s.held then .posted else .pending }
      else { s with now := now }
  | .void amount =>
      if s.status = .pending ∧ now < s.deadline ∧ 0 < amount ∧ amount ≤ s.held then
        { s with now := now, released := s.released + amount, held := s.held - amount,
          status := if amount = s.held then .void else .pending }
      else { s with now := now }
  | .expire =>
      if s.status = .pending ∧ s.deadline ≤ now then
        { s with now := now, released := s.released + s.held, held := 0, status := .expired }
      else { s with now := now }

theorem tick_conserves (s : State) (e : Event) (h : conserved s) : conserved (tick s e) := by
  rcases e with ⟨clock, action⟩
  cases action with
  | advance => simpa [tick, conserved] using h
  | post amount =>
      dsimp [tick]
      split
      · split <;> simp_all [conserved] <;> omega
      · simpa [conserved] using h
  | void amount =>
      dsimp [tick]
      split
      · split <;> simp_all [conserved] <;> omega
      · simpa [conserved] using h
  | expire =>
      dsimp [tick]
      split <;> simp_all [conserved] <;> omega

def run (initial : State) (events : Nat → Event) : Nat → State
  | 0 => initial
  | n + 1 => tick (run initial events n) (events n)

theorem run_conserves (initial : State) (events : Nat → Event)
    (start : conserved initial) (n : Nat) : conserved (run initial events n) := by
  induction n with
  | zero => exact start
  | succ n ih => exact tick_conserves _ _ ih

theorem tick_total (s : State) (e : Event) : (tick s e).total = s.total := by
  rcases e with ⟨clock, action⟩
  cases action <;> simp only [tick] <;> (try split) <;> rfl

theorem run_total (initial : State) (events : Nat → Event) (n : Nat) :
    (run initial events n).total = initial.total := by
  induction n with
  | zero => rfl
  | succ n ih => exact (tick_total _ _).trans ih

theorem history_conserves_initial_hold (initial : State) (events : Nat → Event)
    (start : conserved initial) (n : Nat) :
    (run initial events n).posted + (run initial events n).held +
      (run initial events n).released = initial.total := by
  rw [← run_total initial events n]
  exact run_conserves initial events start n

theorem resolution_conserves_initial_hold (initial : State) (events : Nat → Event)
    (start : conserved initial) (no_prior_posting : initial.posted = 0)
    (no_prior_release : initial.released = 0) (n : Nat) :
    (run initial events n).posted + (run initial events n).held +
      (run initial events n).released = initial.held := by
  rw [history_conserves_initial_hold initial events start n]
  unfold conserved at start
  omega

theorem tick_deadline (s : State) (e : Event) : (tick s e).deadline = s.deadline := by
  rcases e with ⟨clock, action⟩
  cases action <;> simp only [tick] <;> (try split) <;> rfl

theorem tick_capacity (s : State) (e : Event) : (tick s e).capacity = s.capacity := by
  rcases e with ⟨clock, action⟩
  cases action <;> simp only [tick] <;> (try split) <;> rfl

theorem run_capacity (initial : State) (events : Nat → Event) (n : Nat) :
    (run initial events n).capacity = initial.capacity := by
  induction n with
  | zero => rfl
  | succ n ih => exact (tick_capacity _ _).trans ih

theorem run_within_capacity (initial : State) (events : Nat → Event)
    (capacity : within_capacity initial) (n : Nat) : within_capacity (run initial events n) := by
  unfold within_capacity at *
  rw [run_total initial events n, run_capacity initial events n]
  exact capacity

theorem run_deadline (initial : State) (events : Nat → Event) (n : Nat) :
    (run initial events n).deadline = initial.deadline := by
  induction n with
  | zero => rfl
  | succ n ih => exact (tick_deadline _ _).trans ih

theorem tick_time_monotone (s : State) (e : Event) : s.now ≤ (tick s e).now := by
  rcases e with ⟨clock, action⟩
  cases action <;> simp only [tick] <;> (try split) <;> exact Nat.le_max_left _ _

theorem run_time_monotone (initial : State) (events : Nat → Event) (n : Nat) :
    (run initial events n).now ≤ (run initial events (n + 1)).now :=
  tick_time_monotone _ _

theorem terminal_stays_terminal (s : State) (e : Event) (h : terminal s) :
    terminal (tick s e) := by
  rcases s with ⟨capacity, total, posted, held, released, current, deadline, status⟩
  rcases e with ⟨clock, action⟩
  cases status with
  | pending => simp [terminal] at h
  | posted | void | expired => cases action <;> simp [tick, terminal]

theorem terminal_step_unchanged (s : State) (e : Event) (h : terminal s) :
    (tick s e).posted = s.posted ∧ (tick s e).held = s.held ∧
      (tick s e).released = s.released ∧ (tick s e).status = s.status := by
  rcases s with ⟨capacity, total, posted, held, released, current, deadline, status⟩
  rcases e with ⟨clock, action⟩
  cases status with
  | pending => simp [terminal] at h
  | posted | void | expired => cases action <;> simp [tick]

def enabled (s : State) : Prop := due s

def fired (s : State) (e : Event) : Prop := due s ∧ e.action = .expire

def fair (initial : State) (events : Nat → Event) : Prop :=
  WeakFair (fun n => enabled (run initial events n))
    (fun n => fired (run initial events n) (events n))

theorem run_time_nondecreasing (initial : State) (events : Nat → Event)
    {first last : Nat} (ordered : first ≤ last) :
    (run initial events first).now ≤ (run initial events last).now := by
  induction last with
  | zero =>
      have same : first = 0 := by omega
      subst first
      rfl
  | succ last ih =>
      by_cases same : first = last + 1
      · subst first
        exact Nat.le_refl _
      · have before : first ≤ last := by omega
        exact Nat.le_trans (ih before) (tick_time_monotone _ _)

theorem expiry_finishes_fair_run (initial : State) (events : Nat → Event)
    (fairRun : fair initial events)
    (time_reaches_deadline : ∃ n, initial.deadline ≤ (run initial events n).now) :
    ∃ n, terminal (run initial events n) := by
  obtain ⟨start, deadlineReached⟩ := time_reaches_deadline
  apply Classical.byContradiction
  intro noFinish
  have never_terminal : ∀ n, ¬ terminal (run initial events n) := by
    intro n terminalNow
    exact noFinish ⟨n, terminalNow⟩
  have remains_pending : ∀ n, (run initial events n).status = .pending := by
    intro n
    cases status : (run initial events n).status with
    | pending => rfl
    | posted => exact False.elim (never_terminal n (Or.inl status))
    | void => exact False.elim (never_terminal n (Or.inr (Or.inl status)))
    | expired => exact False.elim (never_terminal n (Or.inr (Or.inr status)))
  have enabled_after : ∀ n, start ≤ n → enabled (run initial events n) := by
    intro n after
    refine ⟨remains_pending n, ?_⟩
    rw [run_deadline initial events n]
    exact Nat.le_trans deadlineReached (run_time_nondecreasing initial events after)
  obtain ⟨firedAt, after, expiry⟩ := fairRun start enabled_after
  have statePending := remains_pending firedAt
  have expiryAction : (events firedAt).action = .expire := expiry.2
  have dueThen : (run initial events firedAt).deadline ≤ (run initial events firedAt).now := expiry.1.2
  have expires : (run initial events firedAt).deadline ≤
      max (run initial events firedAt).now (events firedAt).clock :=
    Nat.le_trans dueThen (Nat.le_max_left _ _)
  have nextExpired : (run initial events (firedAt + 1)).status = .expired := by
    change (tick (run initial events firedAt) (events firedAt)).status = .expired
    simp [tick, statePending, expiryAction, expires]
  exact noFinish ⟨firedAt + 1, Or.inr (Or.inr nextExpired)⟩

def dueState (total deadline : Nat) : State :=
  ⟨total, total, 0, total, 0, deadline, deadline, .pending⟩

def expiryEvents (deadline : Nat) (_n : Nat) : Event := ⟨deadline, .expire⟩

theorem partial_post_stays_pending (s : State) (amount : Nat) (clock : Nat)
    (pending : s.status = .pending) (early : max s.now clock < s.deadline)
    (positive : 0 < amount) (fits : amount ≤ s.held) (strictly_less : amount < s.held) :
    (tick s ⟨clock, .post amount⟩).status = .pending ∧
      (tick s ⟨clock, .post amount⟩).posted = s.posted + amount ∧
      (tick s ⟨clock, .post amount⟩).held = s.held - amount := by
  have not_full : ¬ amount = s.held := by omega
  simp [tick, pending, early, positive, fits, not_full]

theorem partial_void_stays_pending (s : State) (amount : Nat) (clock : Nat)
    (pending : s.status = .pending) (early : max s.now clock < s.deadline)
    (positive : 0 < amount) (fits : amount ≤ s.held) (strictly_less : amount < s.held) :
    (tick s ⟨clock, .void amount⟩).status = .pending ∧
      (tick s ⟨clock, .void amount⟩).released = s.released + amount ∧
      (tick s ⟨clock, .void amount⟩).held = s.held - amount := by
  have not_full : ¬ amount = s.held := by omega
  simp [tick, pending, early, positive, fits, not_full]

theorem nonvacuous_fair_expiry (total : Nat) (positive : 0 < total) (deadline : Nat) :
    conserved (dueState total deadline) ∧
      within_capacity (dueState total deadline) ∧
      0 < (dueState total deadline).held ∧
      ∃ events, fair (dueState total deadline) events ∧
        terminal (run (dueState total deadline) events 1) := by
  refine ⟨by simp [conserved, dueState], by simp [within_capacity, dueState], positive,
    expiryEvents deadline, ?_, ?_⟩
  · intro start continuously
    refine ⟨start, Nat.le_refl _, ?_⟩
    have enabledAt := continuously start (Nat.le_refl _)
    exact ⟨enabledAt, rfl⟩
  · simp [run, tick, dueState, expiryEvents, terminal]

end Norn.Assurance.Booking
