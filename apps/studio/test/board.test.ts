import { expect, test } from "bun:test"
import { boardView, type BoardData } from "../exact/board.ts"

const lane = (id: string, terminal = false) => ({ id, label: id.toUpperCase(), state: "upcoming" as const, terminal })
const move = (id: string, fromId: string, toId: string, reason = "") =>
  ({ id, label: id, from: fromId, to: toId, fromId, toId, available: reason === "", reason })
const base = (): BoardData<{ id: string; lane: string }> => ({
  lanes: [lane("draft"), lane("review"), lane("closed", true)], steps: [],
  rows: [{ id: "a", lane: "review" }, { id: "b", lane: "closed" }, { id: "c", lane: "review" }],
  moves: new Map([["a", [move("approve", "review", "closed"), move("return", "review", "draft", "role")]]]),
  counts: new Map([["review", 40]]),
})

test("a board keeps the model's lane order, the row order and each record's own moves", () => {
  const view = boardView(base())
  expect(view.lanes.map(item => [item.id, item.items.map(entry => entry.row.id)])).toEqual([["draft", []], ["review", ["a", "c"]], ["closed", ["b"]]])
  expect(view.lanes[1]!.items.map(entry => entry.moves.map(item => [item.id, item.available, item.reason]))).toEqual([[["approve", true, ""], ["return", false, "role"]], []])
  expect(view.start).toBe("review")
})

test("a lane shows a count only when the whole lane was counted", () => {
  expect(boardView(base()).lanes.map(item => item.count)).toEqual([-1, 40, -1])
  expect(() => boardView({ ...base(), counts: new Map([["review", 1]]) })).toThrow("below its rows")
})

test("an action that keeps the same status is not a board move", () => {
  const data = base()
  expect(boardView({ ...data, moves: new Map([["a", [move("comment", "review", "review")]]]) }).lanes[1]!.items[0]!.moves).toEqual([])
})

test("a board refuses records, moves and lanes it cannot place", () => {
  const data = base()
  expect(() => boardView({ ...data, rows: [{ id: "x", lane: "lost" }] })).toThrow("Unknown board lane lost")
  expect(() => boardView({ ...data, moves: new Map([["a", [move("send", "review", "lost")]]]) })).toThrow("Unknown board lane lost")
  expect(() => boardView({ ...data, rows: [...data.rows, { id: "a", lane: "draft" }] })).toThrow("Repeated board record a")
  expect(() => boardView({ ...data, lanes: [...data.lanes, lane("draft")] })).toThrow("unnamed board lane draft")
})

test("an empty board opens on its first lane", () => {
  expect(boardView({ ...base(), rows: [], moves: new Map(), counts: new Map() }).start).toBe("draft")
  expect(boardView({ lanes: [], steps: [], rows: [], moves: new Map(), counts: new Map() })).toEqual({ start: "", choices: { items: [], pills: false }, lanes: [] })
})

test("a record without a status keeps its place in a last lane of its own", () => {
  const view = boardView({ ...base(), rows: [{ id: "z", lane: "" }, { id: "a", lane: "draft" }] })
  expect(view.lanes.map(item => [item.id, item.items.length])).toEqual([["draft", 1], ["review", 0], ["closed", 0], ["", 1]])
})
