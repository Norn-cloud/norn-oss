// A Cell generation is a routing fence. Its former owner keeps the fence
// across crash/restart. The child cannot take writes until snapshot and route
// publication, and must inherit the parent's committed idempotency receipts.
module cell_mitosis_handoff {
  type Entry = { key: int, payload: int }
  type State = { phase: str, generation: int, online: List[bool], parent: List[Entry],
    child: List[Entry], acknowledged: List[Entry], result: str, node: int, requestGen: int }
  var state: State
  var before: State
  pure val initial: State = { phase: "Active", generation: 1, online: [true, true],
    parent: [], child: [], acknowledged: [], result: "", node: 0, requestGen: 1 }
  pure def writer(phase: str, node: int): bool =
    (phase == "Active" and node == 0) or (phase == "HandedOff" and node == 1)

  action init = all { state' = initial, before' = initial }
  action submit(kind: str, node: int, generation: int, key: int, payload: int): bool = {
    val s = { ...state, result: "", node: node, requestGen: generation }
    val log = if (node == 0) s.parent else s.child
    val entry = { key: key, payload: payload }
    val updated = if (kind == "restart") { ...s, online: s.online.replaceAt(node, not(s.online[node])) }
      else if (kind == "fence" and s.phase == "Active" and s.online[0]) { ...s, phase: "Fenced" }
      else if (kind == "copy" and s.phase == "Fenced" and s.online[0] and s.online[1])
        { ...s, phase: "SnapshotCopied", child: s.parent }
      else if (kind == "handoff" and s.phase == "SnapshotCopied" and s.online[1])
        { ...s, phase: "HandedOff", generation: s.generation + 1 }
      else if (kind == "write" and s.online[node]) {
        if (generation != s.generation or not(writer(s.phase, node))) { ...s, result: "redirect" }
        else if (log.select(e => e.key == key).length() > 0) { ...s, result: if (log.select(e => e == entry).length() > 0) "replay" else "conflict" }
        else { ...s, result: "commit", acknowledged: s.acknowledged.append(entry),
          parent: if (node == 0) log.append(entry) else s.parent,
          child: if (node == 1) log.append(entry) else s.child }
      } else s
    all { state' = updated, before' = state }
  }
  action step = {
    nondet kind = Set("restart", "fence", "copy", "handoff", "write").oneOf()
    nondet node = 0.to(1).oneOf()
    nondet generation = 1.to(2).oneOf()
    nondet key = 0.to(3).oneOf()
    nondet payload = 1.to(2).oneOf()
    submit(kind, node, generation, key, payload)
  }

  def noSplitBrain = state.generation == (if (state.phase == "HandedOff") 2 else 1)
    and (before.phase != "Active" implies state.phase != "Active" and state.parent == before.parent)
    and (before.phase == "HandedOff" implies state.phase == before.phase)
    and (state.result == "commit" implies state.requestGen == before.generation
      and writer(before.phase, state.node) and before.online[state.node])
  def noLostWrites = state.acknowledged == (if (state.phase == "HandedOff") state.child else state.parent)
    and (state.phase == "SnapshotCopied" implies state.child == state.parent)
    and state.acknowledged.length() == before.acknowledged.length()
      + (if (state.result == "commit") 1 else 0)
    and state.acknowledged.slice(0, before.acknowledged.length()) == before.acknowledged
  def once = state.acknowledged.indices().forall(i =>
    state.acknowledged.indices().forall(j => i == j or state.acknowledged[i].key != state.acknowledged[j].key))
  def invariant = noSplitBrain and noLostWrites and once
  temporal safety = always(invariant)
}
