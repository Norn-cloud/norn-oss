// Fixed global cap split into local rights. An in-flight transfer is debited
// once at its source and credited once at its destination. Commitment messages
// address an immutable, owner-namespaced ID, and can be replayed in any order.
module cell_commitment_escrow {
  type Commitment = { phase: str, owner: int, deadline: int }
  type Transfer = { phase: str, source: int }
  type State = { rights: List[int], used: List[int], commitments: List[Commitment],
    transfers: List[Transfer], online: List[bool], partitioned: bool, clock: int }
  var state: State
  var before: State
  pure val cap = 4
  pure val empty: Commitment = { phase: "missing", owner: 0, deadline: 0 }
  pure val noTransfer: Transfer = { phase: "missing", source: 0 }
  pure val initial: State = { rights: [2, 2], used: [0, 0],
    commitments: [empty, empty, empty, empty], transfers: [noTransfer, noTransfer],
    online: [true, true], partitioned: false, clock: 0 }
  pure def encumbered(c: Commitment): bool = Set("reserved", "accepted").contains(c.phase)
  pure def sum(xs: List[int]): int = xs.foldl(0, (a, x) => a + x)

  action init = all { state' = initial, before' = initial }
  action submit(kind: str, node: int, id: int, transferId: int, remote: bool): bool = {
    val c = state.commitments[id]
    val t = state.transfers[transferId]
    val reachable = state.online[node] and (not(remote) or
      (not(state.partitioned) and state.online[1 - node]))
    val phase = if (not(reachable) or c.owner != node) c.phase
      else if (kind == "accept" and c.phase == "reserved" and state.clock < c.deadline) "accepted"
      else if (kind == "expire" and c.phase == "reserved" and state.clock >= c.deadline) "expired"
      else if (kind == "release" and encumbered(c)) "released" else c.phase
    val updated = if (kind == "tick") { ...state, clock: state.clock + 1 }
      else if (kind == "partition") { ...state, partitioned: not(state.partitioned) }
      else if (kind == "restart") { ...state, online: state.online.replaceAt(node, not(state.online[node])) }
      else if (kind == "reserve" and id % 2 == node and reachable and c.phase == "missing" and state.rights[node] > 0) {
        ...state, rights: state.rights.replaceAt(node, state.rights[node] - 1),
        used: state.used.replaceAt(node, state.used[node] + 1),
        commitments: state.commitments.replaceAt(id, { phase: "reserved", owner: node,
          deadline: state.clock + 2 })
      } else if (c.phase != phase) {
        val freed = if (phase == "accepted") 0 else 1
        { ...state, rights: state.rights.replaceAt(node, state.rights[node] + freed),
          used: state.used.replaceAt(node, state.used[node] - freed),
          commitments: state.commitments.replaceAt(id, { ...c, phase: phase }) }
      } else if (kind == "send" and state.online[node] and state.rights[node] > 0
        and t.phase == "missing") {
        ...state, rights: state.rights.replaceAt(node, state.rights[node] - 1),
        transfers: state.transfers.replaceAt(transferId, { source: node, phase: "inflight" })
      } else if (kind == "deliver" and reachable and not(state.partitioned)
        and t.phase == "inflight" and t.source != node) {
        ...state, rights: state.rights.replaceAt(node, state.rights[node] + 1),
        transfers: state.transfers.replaceAt(transferId, { ...t, phase: "credited" })
      } else state
    all { state' = updated, before' = state }
  }
  action step = {
    nondet kind = Set("reserve", "accept", "expire", "release", "tick", "partition",
      "restart", "send", "deliver").oneOf()
    nondet node = 0.to(1).oneOf()
    nondet id = 0.to(3).oneOf()
    nondet transferId = 0.to(1).oneOf()
    nondet remote = Set(false, true).oneOf()
    submit(kind, node, id, transferId, remote)
  }

  def capSafe = sum(state.used) <= cap and 0.to(1).forall(n => state.rights[n] >= 0)
    and 0.to(1).forall(n => state.used[n] >= 0)
    and sum(state.rights) + sum(state.used)
      + state.transfers.select(t => t.phase == "inflight").length() == cap
  def noLostCommitment = 0.to(1).forall(n => state.used[n] ==
    state.commitments.select(c => c.owner == n and encumbered(c)).length())
  def immutableIds = 0.to(3).forall(i => {
    val c = state.commitments[i]
    val old = before.commitments[i]
    old.phase != "missing" implies c.owner == old.owner and c.deadline == old.deadline
      and (c.phase == "accepted" and old.phase == "reserved" implies before.clock < old.deadline)
      and (c.phase == "expired" and old.phase == "reserved" implies before.clock >= old.deadline)
      and (if (old.phase == "reserved")
        Set("reserved", "accepted", "expired", "released").contains(c.phase)
      else if (old.phase == "accepted") Set("accepted", "released").contains(c.phase)
      else c == old)
  })
  def onceCredit = 0.to(1).forall(i => {
    val old = before.transfers[i]
    val current = state.transfers[i]
    if (old.phase == "credited") current == old
    else if (old.phase == "inflight") current.source == old.source
      and Set("inflight", "credited").contains(current.phase)
    else Set("missing", "inflight").contains(current.phase)
  })
  def invariant = capSafe and noLostCommitment and immutableIds and onceCredit
  temporal safety = always(invariant)
}
