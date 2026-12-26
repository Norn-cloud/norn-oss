import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { workspaceScope } from "../exact/dashboard.ts"
import { goalWeights, installedGoals } from "../exact/goals.ts"
import { startLocalCell } from "../scripts/local-cell-process.ts"

const source = join(import.meta.dir, "../../../crates/norn-cli/tests/fixtures/v2/weighted_goal.ts")
const me = { user: { id: "reader" }, organization: { id: "local", role: "member" }, environmentId: "dev" }
const pin = JSON.stringify(workspaceScope(me))
const query = "?orgId=local&environmentId=dev"
type Cell = Awaited<ReturnType<typeof startLocalCell>>
let cell: Cell
let guarded: Cell
let home = ""

const session = (role: string, change?: (path: string, reply: Response) => Response | Promise<Response>, at = () => cell) => async (path: string, init: RequestInit = {}) => {
  if (path === "/api/me") return Response.json(me)
  const headers = new Headers(init.headers)
  for (const [key, value] of [["authorization", "Bearer " + at().token], ["x-norn-actor", "user:" + role], ["x-norn-roles", "member," + role]] as const) headers.set(key, value)
  const reply = await fetch(at().base + path.replace("/api/host", ""), { ...init, headers })
  return change ? change(path, reply) : reply
}
const read = async (request: string, send = session("clerk")) => {
  const [page] = await installedGoals(send, request, pin)
  const values = (row?: typeof page.rows[number]) => Object.fromEntries(row?.fields.map(f => [f.id, f.display]) ?? [])
  return { ...page!, status: page!.rows[0]?.status, summary: values(page!.rows[0]), terms: page!.rows.slice(1).map(row => ({ id: row.key, ...values(row) })) }
}

beforeAll(async () => {
  home = await mkdtemp(join(tmpdir(), "goals-"))
  const model = await readFile(source, "utf8")
  const open = model.replace('fare: T.protected("ops.private", T.decimal({', "fare: T.decimal({")
    .replace("    })),\n  },\n  unique", '    }),\n    note: T.protected("ops.private", T.option(T.text({ maxBytes: 8 }))),\n  },\n  unique')
  expect([open.includes("fare: T.decimal("), open.includes("note: ")]).toEqual([true, true])
  await writeFile(join(home, "goals.ts"), open)
  const start = (name: string, file: string) => startLocalCell(join(home, name + ".sqlite"), "local", "dev", name, file, ["--foundation"])
  cell = await start("goals", join(home, "goals.ts"))
  guarded = await start("guarded", source)
  for (const at of [() => cell, () => guarded]) for (const [trip, travel, fare] of [["T1", "30", "100.00"], ["T2", "90", "50.00"]]) {
    const reply = await session("clerk", undefined, at)("/api/host/v2/actions/ops.add" + query, { method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ ids: { trip }, input: { ref: trip, stops: 3, travel, fare }, idempotencyKey: trip }) })
    expect(reply.status).toBe(200)
  }
}, 30000)
afterAll(async () => {
  for (const one of [cell, guarded]) {
    one?.child.kill()
    await one?.child.exited
  }
  await rm(home, { recursive: true, force: true })
})

test("a declared goal shows the exact score, terms and weights the cell answered", async () => {
  const index = await read("")
  expect(index.choices.map(goal => [goal.id, goal.title, goal.subtitle])).toEqual([["ops.balance", "Balance", "Takings · Driving · Served"]])
  expect(index.rows).toEqual([])
  const declared = await read("ops.balance")
  expect(declared).toMatchObject({ status: "scored", denied: false, summary: { score: "−5.114286", markings: "", laws: "Some stops" } })
  expect(declared.terms).toEqual([
    { id: "takings", weight: "4", range: "0–10", scale: "1,000 EGP", value: "150.00 EGP", points: "0.600000" },
    { id: "driving", weight: "3", range: "0–5", scale: "60 min", value: "120 min", points: "−6.000000" },
    { id: "served", weight: "1", range: "0–2", scale: "7 trip", value: "2 trip", points: "0.285714" },
  ])
  const live = await read("ops.balance?takings=10&driving=1&served=1")
  expect([live.summary.score, live.terms.map(term => term.weight), live.snapshot]).toEqual(["−0.214286", ["10", "1", "1"], declared.snapshot])
})

test("a withheld goal reports no measure, and weights outside their bounds never reach the cell", async () => {
  for (const role of ["assistant", "guest"]) for (const weights of ["", "?takings=0"]) {
    const page = await read("ops.balance" + weights, session(role, undefined, () => guarded))
    expect(page).toMatchObject({ status: "withheld", denied: true, summary: {}, terms: [], snapshot: "" })
  }
  const posts: string[] = []
  const watched = session("clerk", (path, reply) => { if (path.includes("/goals/")) posts.push(path); return reply })
  for (const weights of ["takings=11", "takings=-1", "takings=1.5", "takings=", "missing=1", "takings=1&takings=2", "takings=0&driving=0&served=0"])
    expect(await read("ops.balance?" + weights, watched)).toMatchObject({ status: "invalid", summary: { entered: weights } })
  expect(posts).toEqual([])
  const named = { id: "ops.named", laws: [], objectives: [{ id: "toString", view: "ops.totals", column: "trips", unit: "trip", per: "1",
    direction: "max", weight: 1, minWeight: 0, maxWeight: 2 }] }
  expect(Object.entries(goalWeights(named, "") ?? { missing: 1 })).toEqual([])
  expect(Object.entries(goalWeights(named, "toString=2") ?? {})).toEqual([["toString", 2]])
})

test("changed, refused and inconsistent answers never become a score", async () => {
  const answer = (status: number, body: unknown = {}) => session("clerk", (path, reply) =>
    path.includes("/goals/") ? Response.json(body, { status }) : reply)
  expect(await read("ops.balance", answer(409))).toMatchObject({ status: "moved", terms: [] })
  const refused = await read("ops.balance", answer(422, { code: "goal.refused", message: "the goal could not be evaluated" }))
  expect(refused).toMatchObject({ status: "refused", summary: { code: "goal.refused", message: "the goal could not be evaluated" } })
  expect(refused.summary.score).toBeUndefined()
  expect(refused.terms.map(term => term.points)).toEqual(["", "", ""])
  await expect(read("ops.balance", answer(500))).rejects.toThrow("Goal evaluation unavailable")
  await expect(read("ops.missing")).rejects.toThrow("Goal unavailable")
  for (const change of [{ goalId: "ops.other" }, { score: 1 }, { constraints: [] }, { terms: [] }])
    await expect(read("ops.balance", session("clerk", async (path, reply) => path.includes("/goals/")
      ? Response.json({ ...await reply.json(), ...change }) : reply))).rejects.toThrow("Invalid goal")
})
