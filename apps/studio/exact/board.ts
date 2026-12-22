import { collectionOptions, uiLimits } from "./cardinality.ts"
import type { RecordState, RecordTransition } from "./record-surface.ts"

export type BoardRow = { id: string; lane: string }
export type BoardData<Row extends BoardRow> = {
  lanes: readonly RecordState[]; rows: readonly Row[]
  moves: ReadonlyMap<string, readonly RecordTransition[]>
  counts: ReadonlyMap<string, number>
}
export type BoardItem<Row extends BoardRow> = { row: Row; moves: RecordTransition[] }
export type BoardLane<Row extends BoardRow> = { id: string; label: string; count: number; items: BoardItem<Row>[] }
export type LaneChoice = { id: string; label: string; owner: string; short: string; tone: string; icon: string }
export type BoardView<Row extends BoardRow> = { start: string; choices: { items: LaneChoice[]; pills: boolean }; lanes: BoardLane<Row>[] }

const laneless = ""

const choices = (lanes: readonly { id: string; label: string }[]) =>
  collectionOptions(lanes.map(({ id, label }): LaneChoice => ({ id, label, owner: "", short: "", tone: "", icon: "" })), uiLimits())

export function boardView<Row extends BoardRow>(data: BoardData<Row>): BoardView<Row> {
  const lanes = new Map<string, BoardLane<Row>>()
  const open = (id: string, label: string) => {
    const count = data.counts.get(id) ?? -1
    if (!Number.isSafeInteger(count) || count < -1) throw TypeError("Invalid board lane count " + id)
    const lane = { id, label, count, items: [] }
    lanes.set(id, lane)
    return lane
  }
  for (const { id, label } of data.lanes) {
    if (id === laneless || lanes.has(id)) throw TypeError("Repeated or unnamed board lane " + id)
    open(id, label)
  }
  if (!lanes.size) return { start: laneless, choices: choices([]), lanes: [] }
  const seen = new Set<string>()
  for (const row of data.rows) {
    if (seen.has(row.id)) throw TypeError("Repeated board record " + row.id)
    seen.add(row.id)
    const lane = lanes.get(row.lane) ?? (row.lane === laneless ? open(laneless, "") : undefined)
    if (!lane) throw TypeError("Unknown board lane " + row.lane)
    const moves = (data.moves.get(row.id) ?? []).filter(move => move.toId !== row.lane)
    for (const move of moves) if (!lanes.has(move.toId)) throw TypeError("Unknown board lane " + move.toId)
    lane.items.push({ row, moves })
  }
  const list = [...lanes.values()]
  for (const { id, count, items } of list) if (count >= 0 && count < items.length) throw TypeError("Board lane count is below its rows " + id)
  return { start: (list.find(lane => lane.items.length) ?? list[0]!).id, choices: choices(list), lanes: list }
}
