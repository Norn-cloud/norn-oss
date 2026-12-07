// A verified fork copies a committed prefix. Compaction retains the live head
// and can retire its old physical pages because the fork owns its copy.
module cell_fork {
  type State = { live: List[int], compacted: int, phase: str, prefix: List[int],
    forkWrites: List[int], ticket: int, ticketKind: str, ticketRows: List[int],
    result: str, rows: List[int] }
  var state: State
  var before: State
  pure val initial: State = { live: [], compacted: 0, phase: "absent", prefix: [],
    forkWrites: [], ticket: 0, ticketKind: "", ticketRows: [], result: "", rows: [] }

  action init = all { state' = initial, before' = initial }
  action submit(kind: str, value: int): bool = {
    val s = { ...state, result: "", rows: [] }
    val openRows = s.prefix.concat(s.forkWrites)
    val updated = if (kind == "commit") { ...s, live: s.live.append(value) }
      else if (kind == "compact") { ...s, compacted: s.live.length() }
      else if (kind == "create" and s.phase == "absent")
        { ...s, phase: "open", prefix: s.live }
      else if (kind == "fork_write" and s.phase == "open")
        { ...s, forkWrites: s.forkWrites.append(value) }
      else if (kind == "discard" and s.phase == "open")
        { ...s, phase: "discarded" }
      else if (kind == "cleanup" and s.phase == "discarded")
        { ...s, phase: "tombstone", forkWrites: [] }
      else if (kind == "begin" and s.phase == "open" and s.ticket == 0) {
        ...s, ticket: 1, ticketKind: if (value == 1) "diff" else "replay",
        ticketRows: if (value == 1) s.forkWrites else openRows
      } else if (kind == "finish" and s.ticket != 0) {
        ...s, ticket: 0, result: if (s.phase == "open") s.ticketKind else "closed",
        rows: if (s.phase == "open") s.ticketRows else []
      } else if (kind == "read") {
        ...s, result: if (s.phase == "open") "read" else "closed",
        rows: if (s.phase == "open") openRows else []
      } else s
    all { state' = updated, before' = state }
  }
  action step = {
    nondet kind = Set("commit", "compact", "create", "fork_write", "discard",
      "cleanup", "read", "begin", "finish").oneOf()
    nondet value = 1.to(2).oneOf()
    submit(kind, value)
  }

  def pinnedPrefix = state.prefix == state.live.slice(0, state.prefix.length())
    and (before.phase != "absent" implies state.prefix == before.prefix)
    and state.compacted <= state.live.length()
  def isolatedRead = state.result == "read" implies
    state.rows == state.prefix.concat(state.forkWrites)
  def completedTicket = Set("replay", "diff").contains(state.result) implies
    before.ticket == 1 and before.ticketKind == state.result and state.rows == before.ticketRows
  def isolatedReplay = state.result == "replay" implies
    state.rows == state.prefix.concat(state.rows.slice(state.prefix.length(), state.rows.length()))
    and state.forkWrites.slice(0, state.rows.length() - state.prefix.length())
      == state.rows.slice(state.prefix.length(), state.rows.length())
  def isolatedDiff = state.result == "diff" implies
    state.rows == state.forkWrites.slice(0, state.rows.length())
  def tombstone = Set("discarded", "tombstone").contains(before.phase) implies
    Set("discarded", "tombstone").contains(state.phase)
    and state.rows == [] and not(Set("read", "replay", "diff").contains(state.result))
  def invariant = pinnedPrefix and isolatedRead and isolatedReplay and isolatedDiff and completedTicket and tombstone
  temporal safety = always(invariant)
}
