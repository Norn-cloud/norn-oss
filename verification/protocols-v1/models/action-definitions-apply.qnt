// An action captures an epoch before evaluation, then rechecks it at commit.
// A scoped key identifies the first request and its original definition.
module action_definitions_apply {
  type Call = { version: int, payload: int }
  type Receipt = { version: int, payload: int, result: int }
  type State = { version: int, catalog: int, schema: int, calls: List[Call],
    receipts: List[Receipt], effects: int, result: int, outcome: str, slot: int,
    expected: int }
  var state: State
  var before: State
  pure val empty: Receipt = { version: 0, payload: 0, result: 0 }
  pure val initial: State = { version: 1, catalog: 1, schema: 1,
    calls: [{ version: 0, payload: 0 }, { version: 0, payload: 0 }],
    receipts: [empty, empty], effects: 0, result: 0, outcome: "", slot: 0, expected: 0 }

  action init = all { state' = initial, before' = initial }
  action submit(kind: str, slot: int, expected: int, payload: int): bool = {
    val s = { ...state, result: 0, outcome: "", slot: slot, expected: expected }
    val call = s.calls[slot]
    val receipt = s.receipts[slot]
    val updated = if (kind == "begin") { ...s,
      calls: s.calls.replaceAt(slot, { version: s.version, payload: payload }) }
    else if (kind == "apply") {
      if (expected != s.version) { ...s, outcome: "stale_apply" }
      else { ...s, version: s.version + 1, catalog: s.version + 1,
        schema: s.version + 1, outcome: "installed" }
    } else if (kind == "finish" and call.version != 0) {
      if (receipt.version != 0) {
        if (receipt.payload == call.payload) { ...s, result: receipt.result, outcome: "replay" }
        else { ...s, outcome: "key_conflict" }
      } else if (call.version != s.version) { ...s, outcome: "stale_action" }
      else {
        val result = call.version * 10 + call.payload
        { ...s, outcome: "committed", result: result, effects: s.effects + 1,
          receipts: s.receipts.replaceAt(slot, { version: call.version, payload: call.payload, result: result }) }
      }
    } else s
    all { state' = updated, before' = state }
  }
  action step = {
    nondet kind = Set("begin", "apply", "finish").oneOf()
    nondet principal = 0.to(1).oneOf()
    nondet payload = 1.to(2).oneOf()
    nondet lag = 0.to(1).oneOf()
    // Both principals use the same literal key.
    submit(kind, principal, state.version - lag, payload)
  }

  def atomicCutover = state.catalog == state.version and state.schema == state.version
    and state.version == before.version + (if (state.outcome == "installed") 1 else 0)
  def expectedVersion = (state.outcome == "installed" implies state.expected == before.version)
    and (state.outcome == "committed" implies before.calls[state.slot].version == before.version)
  def keyIsolation = state.effects == state.receipts.select(r => r.version != 0).length()
    and 0.to(1).forall(i => (before.receipts[i].version != 0 or i != state.slot)
      implies before.receipts[i] == state.receipts[i])
    and (state.outcome == "replay" implies
      state.result == before.receipts[state.slot].result and
      before.calls[state.slot].payload == before.receipts[state.slot].payload)
  def invariant = atomicCutover and expectedVersion and keyIsolation
  temporal safety = always(invariant)
}
