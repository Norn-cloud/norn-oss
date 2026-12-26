import { afterAll, beforeAll, test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Arbitrary, Effect, between, checkOracle, checkProperty, constantFrom, literals, oneOf, shuffled } from "../../../tools/norn-ts/test/property.ts"
import { workspaceScope } from "../exact/dashboard.ts"
import { installedGoals } from "../exact/goals.ts"
import { startLocalCell } from "../scripts/local-cell-process.ts"

const objectives = [
  { id: "toString", title: "To String", unit: "EGP", scale: "1,000 EGP", direction: "max", max: 10, declared: 4 },
  { id: "constructor", title: "Constructor", unit: "min", scale: "60 min", direction: "min", max: 5, declared: 3 },
  { id: "served", title: "Served", unit: "trip", scale: "7 trip", direction: "max", max: 2, declared: 1 },
] as const
const aliases = { takings: "Takings", toString: "To String", valueOf: "Value Of", hasOwnProperty: "Has Own Property", ["__proto__"]: " proto " }
const goalId = "ops.balance"
const me = { user: { id: "reader" }, organization: { id: "local", role: "member" }, environmentId: "dev" }
const pin = JSON.stringify(workspaceScope(me))
const query = "?orgId=local&environmentId=dev"
const catalogs = new Map<string, string>()
const totals = { cents: 0n, minutes: 0n, trips: 0n }
type Cell = Awaited<ReturnType<typeof startLocalCell>>
let cell: Cell
let guarded: Cell
let home = ""

const evaluation = (path: string) => path.includes("/v1/goals/")
const definitions = (path: string) => path.startsWith("/api/host/v1/definitions?")
type Change = (path: string, reply: Response) => Response | Promise<Response>
const session = (role: string, change?: Change, alias: string = objectives[0].id, at = () => cell) => async (path: string, init: RequestInit = {}) => {
  if (path === "/api/me") return Response.json(me)
  const headers = new Headers(init.headers)
  headers.set("authorization", "Bearer " + at().token)
  headers.set("x-norn-actor", "user:" + role)
  headers.set("x-norn-roles", "member," + role)
  const body = typeof init.body === "string" ? init.body.replace(JSON.stringify(alias) + ":", '"takings":') : init.body
  const known = change && definitions(path) ? catalogs.get(role) : undefined
  const raw = known ? new Response(known) : await fetch(at().base + path.replace("/api/host", ""), { ...init, body, headers })
  if (change && definitions(path) && !known && raw.ok) catalogs.set(role, await raw.clone().text())
  const reply = raw.ok && (evaluation(path) || definitions(path)) ? new Response((await raw.text())
    .replace(/"(id|objective)":"takings"/g, (_, key: string) => JSON.stringify(key) + ":" + JSON.stringify(alias)), raw) : raw
  return change ? change(path, reply) : reply
}
const addTrip = (trip: string, minutes: number, fare: string, at?: () => Cell) =>
  session("clerk", undefined, undefined, at)("/api/host/v2/actions/ops.add" + query, { method: "POST", headers: { "content-type": "application/json" },
    body: JSON.stringify({ ids: { trip }, input: { ref: trip, stops: 3, travel: String(minutes), fare }, idempotencyKey: trip }) })
const answering = (change: (reply: Response) => Response | Promise<Response>) =>
  session("clerk", (path, reply) => evaluation(path) ? change(reply) : reply)
async function open(request: string, send = session("clerk")) {
  const [page] = await installedGoals(send, request, pin)
  assert(page)
  const values = (row?: typeof page.rows[number]) => Object.fromEntries(row?.fields.map(f => [f.id, f.value]) ?? [])
  return { page, status: page.rows[0]?.status, summary: values(page.rows[0]), terms: page.rows.slice(1).map(row => ({ id: row.key, ...values(row) })) }
}
const promise = (body: () => Promise<unknown>) => Effect.promise(body)

function rounded(numerator: bigint, denominator: bigint) {
  const size = (numerator < 0n ? -numerator : numerator) * 1_000_000n
  const whole = size / denominator, twice = size % denominator * 2n
  const digits = whole + (twice > denominator || (twice === denominator && whole % 2n === 1n) ? 1n : 0n)
  return (numerator < 0n && digits ? "-" : "") + digits / 1_000_000n + "." + String(digits % 1_000_000n).padStart(6, "0")
}
const plain = (value: string) => value.replaceAll("−", "-").replaceAll(",", "")

const chosen = (max: number) => oneOf<number | undefined>(between(0, max), constantFrom([undefined]))
const vector = Arbitrary.filter(Arbitrary.all({
  weights: Arbitrary.all([chosen(10), chosen(5), chosen(2)]), order: shuffled([0, 1, 2]),
}), ({ weights }) => objectives.some((item, i) => (weights[i] ?? item.declared) > 0))
const parts = ({ weights, order }: { weights: readonly (number | undefined)[]; order: readonly number[] }, alias: string = objectives[0].id) =>
  order.flatMap(i => weights[i] === undefined ? [] : [(i ? objectives[i]!.id : alias) + "=" + weights[i]])
const requested = (entered: readonly string[]) => goalId + (entered.length ? "?" + entered.join("&") : "")

beforeAll(async () => {
  home = await mkdtemp(join(tmpdir(), "goals-"))
  const declared = (await Bun.file(join(import.meta.dir, "../../../crates/norn-cli/tests/fixtures/v2/weighted_goal.ts")).text()).split("    driving: { view:")
  assert.equal(declared.length, 2)
  const kept = declared.join("    constructor: { view:")
  const open = kept.replace('fare: T.protected("ops.private", T.decimal({', "fare: T.decimal({")
    .replace("    })),\n  },\n  unique", '    }),\n    note: T.protected("ops.private", T.option(T.text({ maxBytes: 8 }))),\n  },\n  unique')
  assert(open.includes("fare: T.decimal(") && open.includes("note: "))
  const start = async (name: string, model: string) => {
    const source = join(home, name + ".ts")
    await Bun.write(source, model)
    return startLocalCell(join(home, name + ".sqlite"), "local", "dev", name, source, ["--foundation"])
  }
  cell = await start("goals", open)
  guarded = await start("guarded", kept)
  const reply = await addTrip("T0", 75, "12.50", () => guarded)
  assert.equal(reply.status, 200)
}, 30000)
afterAll(async () => {
  for (const one of [cell, guarded]) {
    one?.child.kill()
    await one?.child.exited
  }
  await rm(home, { recursive: true, force: true })
})

test("a score equals the exact weighted sum of the records at every valid weight", () =>
  Effect.runPromise(checkOracle("the page shows value / per * weight for each objective, their exact sum and the weights used",
    Arbitrary.all({ vector, cents: between(0, 9_000_000), minutes: between(0, 900),
      alias: constantFrom(Object.entries(aliases)) }), {
      oracle: ({ vector: { weights }, cents, minutes, alias: [alias, title] }) => promise(async () => {
        const trip = "T" + totals.trips
        const reply = await addTrip(trip, minutes, Math.floor(cents / 100) + "." + String(cents % 100).padStart(2, "0"))
        assert.equal(reply.status, 200)
        totals.cents += BigInt(cents)
        totals.minutes += BigInt(minutes)
        totals.trips++
        const used = objectives.map((item, i) => BigInt(weights[i] ?? item.declared))
        const scaled = [totals.cents * 21n * used[0]!, -totals.minutes * 35_000n * used[1]!, totals.trips * 300_000n * used[2]!]
        const values = [totals.cents / 100n + "." + String(totals.cents % 100n).padStart(2, "0"), String(totals.minutes), String(totals.trips)]
        const titles = objectives.map((item, i) => i ? item.title : title)
        return { index: [[goalId, "Balance", titles.join(" · ")]], status: "scored", heading: "Balance", markings: "", laws: "Some stops", score: rounded(scaled.reduce((a, b) => a + b, 0n), 2_100_000n),
          terms: objectives.map((item, i) => ({ id: i ? item.id : alias, weight: String(used[i]), value: values[i],
            points: rounded(scaled[i]!, 2_100_000n), shown: values[i] + " " + item.unit,
            title: titles[i], direction: item.direction, range: "0–" + item.max, scale: item.scale })) }
      }),
      subject: ({ vector, alias: [alias] }) => promise(async () => {
        const index = await open("", session("clerk", undefined, alias))
        assert.deepEqual(index.page.rows, [])
        const { page, status, summary, terms } = await open(requested(parts(vector, alias)), session("clerk", undefined, alias))
        const shown = (i: number, id: string) => page.rows[i]!.fields.find(f => f.id === id)!.display
        const display = (i: number, id: string) => plain(shown(i, id))
        assert.equal(display(0, "score"), summary.score)
        terms.forEach((item, i) => assert.equal(display(i + 1, "points"), item.points))
        assert(page.snapshot && !page.denied)
        return { index: index.page.choices.map(goal => [goal.id, goal.title, goal.subtitle]), status, heading: page.rows[0]!.heading,
          markings: shown(0, "markings"), laws: shown(0, "laws"), score: summary.score,
          terms: terms.map(({ id, weight, value, points }, i) => ({ id, weight, value, points, shown: display(i + 1, "value"),
            title: page.rows[i + 1]!.heading, direction: page.rows[i + 1]!.status, range: shown(i + 1, "range"), scale: shown(i + 1, "scale") })) }
      }),
    }, { runs: 40, seed: "goal-score" })), 60000)

const fault = Arbitrary.flatMap(between(0, objectives.length - 1), index => {
  const { id, max } = objectives[index]!
  return oneOf<readonly string[]>(
    Arbitrary.map(between(max + 1, 99_999), n => [id + "=" + n]),
    Arbitrary.map(between(1, 9999), n => [id + "=-" + n]),
    Arbitrary.map(Arbitrary.all([between(0, max), between(0, 99)]), ([whole, part]) => [id + "=" + whole + "." + part]),
    Arbitrary.map(literals(["", "x", "1e0", "+1", "0x1", "NaN", "Infinity", "١", "1 1", "null"]), value => [id + "=" + value]),
    Arbitrary.map(Arbitrary.all([between(0, max), between(0, max)]), ([a, b]) => [id + "=" + a, id + "=" + b]),
    Arbitrary.map(literals(["__proto__", "hasOwnProperty", "valueOf", "missing", "", "ToString"]), name => [name + "=1"]),
    constantFrom([[id], ["=" + max]]),
  )
})
const invalid = oneOf(
  Arbitrary.map(Arbitrary.all({ vector, fault, at: between(0, 3) }), ({ vector, fault, at }) => {
    const valid = parts(vector).filter(part => !fault.some(bad => bad.startsWith(part.slice(0, part.indexOf("=") + 1))))
    return [...valid.slice(0, at), ...fault, ...valid.slice(at)]
  }),
  shuffled(objectives.map(item => item.id + "=0")),
)

test("invalid weights and dot goals never reach the cell", async () => {
  let sent = 0
  const counted = session("clerk", (path, reply) => { if (evaluation(path)) sent++; return reply })
  await Effect.runPromise(checkProperty("an invalid vector is reported as entered with no measure and no request", invalid, entered => promise(async () => {
    const { page, status, summary, terms } = await open(requested(entered), counted)
    assert.equal(sent, 0)
    assert.equal(status, "invalid")
    assert.deepEqual(summary, { entered: entered.join("&") })
    assert.equal(page.snapshot, "")
    assert(terms.every(item => item.value === "" && item.points === ""))
  }), { runs: 120, seed: "goal-invalid" }))
  await Effect.runPromise(checkProperty("a goal named as a path step is refused before any request", Arbitrary.all({ id: literals([".", ".."]), vector }),
    ({ id, vector }) => promise(async () => {
      const renamed = session("clerk", async (path, reply) => {
        if (evaluation(path)) sent++
        return definitions(path)
          ? new Response((await reply.text()).replaceAll('"goalId":"' + goalId + '"', '"goalId":"' + id + '"'), reply) : reply
      })
      assert.deepEqual((await open("", renamed)).page.choices.map(goal => goal.id), [id])
      await assert.rejects(open(requested(parts(vector)).replace(goalId, id), renamed), /Goal unavailable/)
      assert.equal(sent, 0)
    }), { runs: 20, seed: "goal-path" }))
  await Effect.runPromise(checkProperty("a goal the project does not declare is refused before any request",
    Arbitrary.all({ id: literals(["ops.missing", "ops.balanc", "balance", "ops.Balance", "ops.balance/", "toString", "__proto__"]), vector }),
    ({ id, vector }) => promise(async () => {
      await assert.rejects(open(requested(parts(vector)).replace(goalId, id), counted), /Goal unavailable/)
      assert.equal(sent, 0)
    }), { runs: 20, seed: "goal-missing" }))
}, 60000)

const secret = Arbitrary.map(between(100_000_000, 999_999_999), n => "77" + n + "77")
const hidden = Arbitrary.all({ vector, secret, extra: literals(["terms", "message", "code", "markings", "unknown"]) })
const leaked = ({ secret, extra }: { secret: string; extra: string }) => ({ goalId, score: secret, snapshotVersion: Number(secret),
  constraints: ["ops.some_stops"], markings: [secret], terms: objectives.map(item => ({ objective: item.id, value: secret, contribution: secret })),
  code: secret, message: secret, [extra]: secret })

test("a withheld or moved answer shows nothing it carried", () =>
  Effect.runPromise(Effect.all([
    checkProperty("no part of a 403 or 409 body reaches the page", Arbitrary.all({ hidden, status: literals([403, 409]) }),
      ({ hidden, status }) => promise(async () => {
        const { page, summary, terms } = await open(requested(parts(hidden.vector)), answering(() => Response.json(leaked(hidden), { status })))
        assert(!JSON.stringify(page).includes(hidden.secret))
        assert.deepEqual([page.rows[0]?.status, page.denied, page.snapshot, summary, terms],
          [status === 403 ? "withheld" : "moved", status === 403, "", {}, []])
      }), { runs: 60, seed: "goal-hidden" }),
    checkProperty("a role that may not read a measure learns nothing at any weight", Arbitrary.all({ vector, role: literals(["assistant", "guest"]) }),
      ({ vector, role }) => promise(async () => {
        const { page, status, summary, terms } = await open(requested(parts(vector)), session(role, (_, reply) => reply, undefined, () => guarded))
        assert.deepEqual([status, page.denied, page.snapshot, summary, terms], ["withheld", true, "", {}, []])
        if (role === "assistant") assert.equal((await open(requested(parts(vector)), session(role))).status, "scored")
      }), { runs: 30, seed: "goal-role" }),
  ])), 60000)

const alterations: Record<string, (value: any, index: number) => unknown[]> = {
  goalId: () => ["ops.other", ""],
  score: () => [1, "1e3", "1,000"],
  snapshotVersion: value => [String(value), value + 0.5],
  constraints: value => [[], ["ops.other"], [...value, "ops.other"]],
  markings: () => ["ops.private", [""], [1]],
  terms: (value, index) => [[], value.toSpliced(index, 1), [...value, value[index]], value.toReversed()],
  objective: (_, index) => [objectives[(index + 1) % objectives.length]!.id, "other"],
  view: () => ["ops.other"],
  column: () => ["other"],
  unit: (_, index) => [objectives[(index + 1) % objectives.length]!.unit],
  per: value => [value + "0", Number(value)],
  direction: value => [value === "min" ? "max" : "min"],
  weight: value => [value + 1, String(value)],
  minWeight: value => [value + 1],
  maxWeight: value => [value + 1],
  value: () => [1, "1e3", ""],
  contribution: () => [1, "1e3", ""],
}
async function answered(request: string) {
  let body: any
  await open(request, answering(async reply => {
    assert.equal(reply.status, 200)
    body = await reply.clone().json()
    return reply
  }))
  return body
}

test("a refused, failed or altered answer never becomes a score", () =>
  Effect.runPromise(Effect.all([
    checkProperty("a refusal shows its reason and no measure", Arbitrary.all({ hidden, status: literals([400, 413, 422, 501]) }),
      ({ hidden, status }) => promise(async () => {
        const reply = leaked({ ...hidden, extra: "message" })
        const { page, summary, terms } = await open(requested(parts(hidden.vector)), answering(() => Response.json(reply, { status })))
        assert.deepEqual([page.rows[0]?.status, page.snapshot, summary], ["refused", "",
          { entered: parts(hidden.vector).join("&"), code: hidden.secret, message: hidden.secret }])
        assert(terms.every(item => item.value === "" && item.points === ""))
      }), { runs: 40, seed: "goal-refused" }),
    checkProperty("any other status is an error", Arbitrary.all({ vector, status: literals([201, 401, 404, 429, 500, 502, 503]) }),
      ({ vector, status }) => promise(() => assert.rejects(open(requested(parts(vector)), answering(() => Response.json({}, { status }))), /unavailable/)),
      { runs: 20, seed: "goal-failed" }),
    ...Object.entries(alterations).map(([change, variants]) => checkProperty("an answer with another " + change + " is an error",
      Arbitrary.all({ vector, index: between(0, objectives.length - 1) }), ({ vector, index }) => promise(async () => {
        const reply = await answered(requested(parts(vector)))
        const source = Object.hasOwn(reply, change) ? reply : reply.terms[index]
        assert(Object.hasOwn(source, change))
        for (const value of [{ altered: source[change] }, null, ...variants(source[change], index)]) {
          const body = structuredClone(reply)
          const target = source === reply ? body : body.terms[index]
          target[change] = value
          await assert.rejects(open(requested(parts(vector)), answering(() => Response.json(body))), /Invalid goal/, change + " " + JSON.stringify(value))
        }
      }), { runs: 3, seed: "goal-altered-" + change })),
  ])), 60000)
