// A coalesced push captures a subscriber epoch and its authorized projection.
// The dirty watermark survives an interrupted push and commits made mid-push.
module commit_live_invalidation {
  type Push = { active: bool, epoch: int, through: int, clearance: int, rows: List[int] }
  type Subscriber = { epoch: int, active: bool, clearance: int, seen: int,
    dirty: int, inflight: Push, frame: Push }
  type State = { journal: List[int], subscribers: List[Subscriber] }
  var state: State
  var before: List[Subscriber]
  pure val blank: Push = { active: false, epoch: 0, through: 0, clearance: 0, rows: [] }
  pure val empty: Subscriber = { epoch: 0, active: false, clearance: 0, seen: 0, dirty: 0,
    inflight: blank, frame: blank }

  action init = all { state' = { journal: [], subscribers: [empty, empty] }, before' = [] }
  pure def project(log: List[int], through: int, clearance: int): List[int] =
    log.slice(0, through).select(mark => mark <= clearance)
  pure def invalidate(s: Subscriber, position: int): Subscriber =
    if (s.active) { ...s, dirty: position } else s
  action submit(kind: str, id: int, clearance: int): bool = {
    val old = state.subscribers[id]
    val position = state.journal.length()
    val inflight = old.inflight
    val current = if (kind == "subscribe") { ...empty, active: true,
      epoch: old.epoch + 1, clearance: clearance, dirty: position, seen: -1,
      inflight: inflight }
    else if (kind == "unsubscribe") { ...old, active: false, frame: blank }
    else if (kind == "begin" and old.active and old.dirty > old.seen) {
      ...old, inflight: { active: true, epoch: old.epoch, through: old.dirty,
        clearance: old.clearance, rows: project(state.journal, old.dirty, old.clearance) }
    } else if (kind == "send" and inflight.active) {
      if (old.active and inflight.epoch == old.epoch and inflight.through >= old.seen)
        { ...old, frame: inflight, seen: inflight.through, inflight: blank }
      else { ...old, inflight: blank }
    } else if (kind == "disconnect") { ...old, inflight: blank } else old
    all {
      state' = if (kind == "commit") {
        journal: state.journal.append(clearance),
        subscribers: [invalidate(state.subscribers[0], position + 1), invalidate(state.subscribers[1], position + 1)]
      } else { ...state, subscribers: state.subscribers.replaceAt(id, current) },
      before' = state.subscribers,
    }
  }
  action step = {
    nondet kind = Set("commit", "subscribe", "unsubscribe", "begin", "send", "disconnect").oneOf()
    nondet id = 0.to(1).oneOf()
    nondet clearance = 0.to(1).oneOf()
    submit(kind, id, clearance)
  }

  def noMissedWork = 0.to(1).forall(i => { val s = state.subscribers[i]
    s.active implies
    s.dirty == state.journal.length() and s.seen <= s.dirty
    and (s.seen >= 0 implies s.frame.active and s.frame.through == s.seen) })
  def disclosure = 0.to(1).forall(i => { val s = state.subscribers[i]
    s.frame.active implies
    s.active and s.frame.epoch == s.epoch and s.frame.clearance == s.clearance
    and s.frame.rows == project(state.journal, s.frame.through, s.clearance) })
  def ordered = if (before == []) true else 0.to(1).forall(i => {
    val s = state.subscribers[i]
    s.epoch == before[i].epoch implies s.seen >= before[i].seen
  })
  def invariant = noMissedWork and disclosure and ordered
  temporal safety = always(invariant)
}
