// Two upload IDs, each with a durable attempt fence and a first receipt.
// Worker messages outlive both a retry and the Cell process that launched them.
module cell_upload_worker {
  type Job = { attempt: int, applied: int, receipt: int }
  type Message = { id: int, attempt: int, payload: int }
  type State = { jobs: List[Job], network: Set[Message], restarts: int,
    accepted: bool, delivered: Message }
  var state: State
  var before: State
  pure val empty: Job = { attempt: 0, applied: 0, receipt: 0 }
  pure val initial: State = { jobs: [empty, empty], network: Set(), restarts: 0,
    accepted: false, delivered: { id: 0, attempt: 0, payload: 0 } }

  action init = all { state' = initial, before' = initial }
  action submit(kind: str, id: int, attempt: int, payload: int): bool = {
    val s = { ...state, accepted: false }
    val j = s.jobs[id]
    val msg = { id: id, attempt: attempt, payload: payload }
    val updated = if (kind == "launch" and j.receipt == 0) {
      ...s, jobs: s.jobs.replaceAt(id, { ...j, attempt: j.attempt + 1 }),
      network: s.network.union(Set({ ...msg, attempt: j.attempt + 1 }))
    } else if (kind == "restart") { ...s, restarts: s.restarts + 1 }
    else if (kind == "deliver" and s.network.contains(msg)) {
      val accept = j.receipt == 0 and j.attempt == msg.attempt
      { ...s, delivered: msg, accepted: accept,
        jobs: if (accept) s.jobs.replaceAt(id, { ...j, applied: j.applied + 1,
          receipt: payload }) else s.jobs }
    } else s
    all { state' = updated, before' = state }
  }
  action step = {
    nondet kind = Set("launch", "deliver", "restart").oneOf()
    nondet id = 0.to(1).oneOf()
    nondet payload = 1.to(2).oneOf()
    nondet lag = 0.to(2).oneOf()
    submit(kind, id, state.jobs[id].attempt - lag, payload)
  }

  def once = 0.to(1).forall(i => {
    val j = state.jobs[i]
    val old = before.jobs[i]
    j.applied == (if (j.receipt == 0) 0 else 1)
      and (old.receipt != 0 implies j == old)
  })
  def fenced = state.accepted implies
    state.delivered.attempt == before.jobs[state.delivered.id].attempt
    and before.jobs[state.delivered.id].receipt == 0
    and before.network.contains(state.delivered)
  def onlyReceiptApplies = 0.to(1).forall(i => state.jobs[i].applied ==
    before.jobs[i].applied + (if (state.accepted and state.delivered.id == i) 1 else 0))
  def invariant = once and fenced and onlyReceiptApplies
  temporal safety = always(invariant)
}
