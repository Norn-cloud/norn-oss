import { collectionOptions, uiLimits } from "./cardinality.ts"
import type { RecordState, RecordTransition } from "./record-surface.ts"

export type BoardRow = { id: string; lane: string }
export type BoardStep = { from: readonly string[]; to: string }
export type BoardWay = { to: string; via: string }
export type BoardData<Row extends BoardRow> = {
  lanes: readonly RecordState[]; steps: readonly BoardStep[]; rows: readonly Row[]
  moves: ReadonlyMap<string, readonly RecordTransition[]>
  counts: ReadonlyMap<string, number>
}
export type BoardItem<Row extends BoardRow> = { row: Row; moves: RecordTransition[] }
export type BoardLane<Row extends BoardRow> = { id: string; label: string; count: number; through: BoardWay[]; items: BoardItem<Row>[] }
export type LaneChoice = { id: string; label: string; owner: string; short: string; tone: string; icon: string }
export type BoardView<Row extends BoardRow> = { start: string; choices: { items: LaneChoice[]; pills: boolean }; lanes: BoardLane<Row>[] }

const laneless = ""

function ways(from: string, steps: readonly BoardStep[], ended: ReadonlySet<string>): BoardWay[] {
  const starts = new Map([[from, new Set<string>()]])
  let edge = [from]
  while (edge.length) {
    const found = new Map<string, Set<string>>()
    for (const at of edge) for (const step of steps) {
      if (starts.has(step.to) || step.from.length && !step.from.includes(at)) continue
      const first = found.get(step.to) ?? new Set<string>()
      for (const via of at === from ? [step.to] : starts.get(at)!) first.add(via)
      found.set(step.to, first)
    }
    for (const [to, first] of found) starts.set(to, first)
    edge = [...found.keys()].filter(id => !ended.has(id))
  }
  starts.delete(from)
  return [...starts].map(([to, first]) => ({ to, via: first.size === 1 ? [...first][0]! : "" }))
}

const choices = (lanes: readonly { id: string; label: string }[]) =>
  collectionOptions(lanes.map(({ id, label }): LaneChoice => ({ id, label, owner: "", short: "", tone: "", icon: "" })), uiLimits())

export function boardView<Row extends BoardRow>(data: BoardData<Row>): BoardView<Row> {
  const lanes = new Map<string, BoardLane<Row>>()
  const open = (id: string, label: string, through: BoardWay[]) => {
    const count = data.counts.get(id) ?? -1
    if (!Number.isSafeInteger(count) || count < -1) throw TypeError("Invalid board lane count " + id)
    const lane = { id, label, count, through, items: [] }
    lanes.set(id, lane)
    return lane
  }
  const ended = new Set(data.lanes.filter(lane => lane.terminal).map(lane => lane.id))
  for (const { from, to } of data.steps) for (const id of [...from, to]) if (!data.lanes.some(lane => lane.id === id)) throw TypeError("Unknown board lane " + id)
  for (const { id, label } of data.lanes) {
    if (id === laneless || lanes.has(id)) throw TypeError("Repeated or unnamed board lane " + id)
    open(id, label, ended.has(id) ? [] : ways(id, data.steps, ended))
  }
  if (!lanes.size) return { start: laneless, choices: choices([]), lanes: [] }
  const seen = new Set<string>()
  for (const row of data.rows) {
    if (seen.has(row.id)) throw TypeError("Repeated board record " + row.id)
    seen.add(row.id)
    const lane = lanes.get(row.lane) ?? (row.lane === laneless ? open(laneless, "", []) : undefined)
    if (!lane) throw TypeError("Unknown board lane " + row.lane)
    const moves = (data.moves.get(row.id) ?? []).filter(move => move.toId !== row.lane)
    for (const move of moves) if (!lanes.has(move.toId)) throw TypeError("Unknown board lane " + move.toId)
    lane.items.push({ row, moves })
  }
  const list = [...lanes.values()]
  for (const { id, count, items } of list) if (count >= 0 && count < items.length) throw TypeError("Board lane count is below its rows " + id)
  return { start: (list.find(lane => lane.items.length) ?? list[0]!).id, choices: choices(list), lanes: list }
}
