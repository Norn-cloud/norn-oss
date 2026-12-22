import { test } from "bun:test"
import assert from "node:assert/strict"
import known from "../../../fixtures/analysis/known-answers.json" with { type: "json" }
import { analysisPartRows, createHttpTransport, createNornClient, viewQuery, type FetchLike, type VarianceGoal } from "../src/client/index.ts"
import { Effect, checkContract, checkOracle } from "./property.ts"

type Cell = string | number | null
type Table = ReadonlyArray<Readonly<Record<string, Cell>>>
type Answers = Readonly<Record<string, unknown>>
const units = (cell: Cell | undefined) => BigInt(String(cell).replace(".", ""))
const money = (cents: bigint) => {
  const digits = String(cents < 0n ? -cents : cents).padStart(3, "0")
  return `${cents < 0n ? "-" : ""}${digits.slice(0, -2)}.${digits.slice(-2)}`
}
const sum = (values: ReadonlyArray<bigint>) => values.reduce((total, value) => total + value, 0n)
const middle = (values: ReadonlyArray<number>) => {
  const sorted = values.toSorted((a, b) => a - b), half = sorted.length >> 1
  return sorted.length % 2 ? sorted[half]! : (sorted[half - 1]! + sorted[half]!) / 2
}
const indexed = (path: string, values: ReadonlyArray<Answers>) => Object.fromEntries(values.flatMap((value, index) =>
  Object.entries(value).map(([key, item]) => [`${path}/${index}/${key}`, item])))

function plans(rows: Table) {
  let points: number[][] = [[]]
  for (const row of rows) points = points.flatMap(point => Array.from({ length: Number(row.trips) + 1 }, (_, trips) => [...point, trips]))
  return points.map(point => ({
    point, cost: sum(point.map((trips, i) => BigInt(trips) * units(rows[i]?.cost))),
    pallets: point.reduce((total, trips, i) => total + trips * Number(rows[i]?.pallets), 0),
    north: point.reduce((total, trips, i) => total + (rows[i]?.region === "north" ? trips : 0), 0),
  }))
}

const oracles: Readonly<Record<string, (rows: Table) => Answers>> = {
  "cheapest deliveries": rows => {
    const fits = plans(rows).filter(plan => plan.pallets >= 47 && plan.north <= 2).toSorted((a, b) => Number(a.cost - b.cost))
    const [best, next] = fits
    assert(best && next && best.cost < next.cost)
    return { "/options/0/status": "proved", "/options/0/aim": money(best.cost), ...indexed("/options/0/choices", best.point.map(value => ({ value }))) }
  },
  "no deliveries fit": rows => {
    const all = plans(rows), budget = 40224n
    const checks = [(p: typeof all[number]) => p.pallets >= 47, (p: typeof all[number]) => p.north <= 2, (p: typeof all[number]) => p.cost <= budget]
    assert(!all.some(plan => checks.every(check => check(plan))))
    const without = checks.map((_, dropped) => all.filter(plan => checks.every((check, i) => i === dropped || check(plan))))
    assert(without.every(plans => plans.length > 0))
    const pallets = Math.max(...without[0]!.map(plan => plan.pallets)), north = Math.min(...without[1]!.map(plan => plan.north))
    const cost = without[2]!.map(plan => plan.cost).reduce((least, value) => value < least ? value : least)
    return {
      "/options": [], "/conflicts": ["pallets needed", "northern trips", "budget"], "/conflictStatus": "proved",
      "/relax": [
        { limit: "pallets needed", by: String(47 - pallets), from: "47", to: String(pallets) },
        { limit: "northern trips", by: String(north - 2), from: "2", to: String(north) },
        { limit: "budget", by: money(cost - budget), from: money(budget), to: money(cost) },
      ],
    }
  },
  "two unusual branches": rows => {
    const values = rows.map(row => Number(row.takings))
    return indexed("/rows", values.map((value, own) => {
      const others = values.filter((_, i) => i !== own), center = middle(others)
      const far = middle(others.map(other => Math.abs(other - center))) * 1.4826 * 3.5
      assert(Math.abs(Math.abs(value - center) - far) > 1)
      return { unusual: Math.abs(value - center) > far }
    }))
  },
  "why sales fell": rows => {
    const lines = rows.map(row => {
      const [p0, q0, p1, q1] = [units(row.priceBefore), units(row.quantityBefore), units(row.priceAfter), units(row.quantityAfter)]
      return { row, before: p0 * q0, after: p1 * q1, price: (p1 - p0) * q1, quantity: p0 * (q1 - q0) }
    })
    const total = (key: "before" | "after" | "price" | "quantity") => sum(lines.map(line => line[key]))
    assert.equal(total("after") - total("before"), total("price") + total("quantity"))
    return {
      "/before": money(total("before")), "/after": money(total("after")), "/delta": money(total("after") - total("before")),
      "/split": { price: money(total("price")), quantity: money(total("quantity")) },
      "/contributions": ["product", "channel"].flatMap(field => [...new Set(rows.map(row => String(row[field])))].toSorted().map(value => {
        const members = lines.flatMap((line, index) => line.row[field] === value ? [{ index, delta: line.after - line.before }] : [])
        return { field, value, delta: money(sum(members.map(member => member.delta))), rows: members.map(member => member.index) }
      })),
    }
  },
  "weekly pattern with steady growth": rows => {
    const sales = rows.map(row => units(row.sales))
    for (let day = 7; day < sales.length; day++) assert.equal(sales[day]! - sales[day - 7]!, 1400n)
    return {
      "/model": "seasonalDrift", "/error/model": "0.0000", "/error/simple": "14.0000",
      ...indexed("/points", sales.slice(-7).map((value, step) => {
        const next = money(value + 1400n)
        return { period: sales.length + step + 1, low: next, mid: next, high: next }
      })),
    }
  },
  "repairs still open": rows => {
    const cases = rows.map(row => ({ age: Number(row.closed ?? 60) - Number(row.opened), ended: row.closed !== null }))
    const ends = [...new Set(cases.filter(item => item.ended).map(item => item.age))].toSorted((a, b) => a - b)
    let top = 1, bottom = 1
    const curve = ends.map(after => {
      const atRisk = cases.filter(item => item.age >= after).length, ended = cases.filter(item => item.ended && item.age === after).length
      top *= atRisk - ended
      bottom *= atRisk
      return { after, atRisk, ended, openBps: Math.round(top * 10_000 / bottom) }
    })
    return { "/cases": cases.length, "/unfinished": cases.filter(item => !item.ended).length,
      "/halfDoneAfter": curve.find(point => point.openBps <= 5_000)?.after, ...indexed("/curve", curve) }
  },
}

test("planted answers follow from the sample rows by a second calculation", () => Effect.runPromise(checkOracle("every planted answer is recomputed", known, {
  oracle: item => Effect.sync(() => oracles[item.name]?.(item.rows)),
  subject: item => Effect.succeed<Answers | undefined>(item.expect),
})))

test("an analysis is accepted only for the view and question that were asked", () => {
  const sample = known.find(item => item.name === "why sales fell")
  assert(sample)
  interface Row { readonly product: string; readonly channel: string; readonly before: string; readonly after: string }
  const text = { kind: "text", maxBytes: 64 } as const, amount = { kind: "decimal", scale: 2, lo: "0", hi: "99999.99" } as const
  const view = viewQuery<Row>("demo.sales", { product: text, channel: text, before: amount, after: amount }, 20, 20)()
  const goal: VarianceGoal<Row> = { kind: "variance", population: "demo.Row", compared: { of: "total", before: "before", after: "after" }, fields: ["product", "channel"] }
  const result = { kind: "variance", ...Object.fromEntries(Object.entries(sample.expect).map(([path, value]) => [path.slice(1), value])) }
  const source = { viewId: "demo.sales", objectType: "demo.Row", snapshotVersion: "9", definitions: "d", fields: ["before"], rowCount: 6, rowsDigest: "a".repeat(64), rowsPath: "/v1/views/demo%2Esales?limit=20" }
  const lineage = { sources: [source], method: { name: "exact-difference", version: 1, estimate: false }, assumptions: goal,
    access: { actor: "tester", scope: "o/e", coverage: "visibleRows", fieldMarkings: {}, revealPurposes: {} } }
  const certificate = { format: "norn.analysis/1", certificateId: "b".repeat(64), computedAt: 1, lineage, blocker: null, result }
  const ask = (body: unknown) => {
    const sent: unknown[] = []
    const fetch: FetchLike = (url, init) => Effect.runPromise(Effect.sync(() => {
      sent.push([new URL(url).pathname, JSON.parse(init.body ?? "null")])
      return new Response(JSON.stringify(body), { status: 200 })
    }))
    const client = createNornClient(createHttpTransport({ baseUrl: "https://host.test", orgId: "o", environmentId: "e", fetch }))
    return Effect.promise(() => client.analyse(view, goal)).pipe(Effect.map(answer => ({ answer, sent })))
  }
  const answers: ReadonlyArray<readonly [unknown, boolean]> = [
    [certificate, true],
    [{ ...certificate, blocker: "tooLittleHistory", result: null }, true],
    [{ ...certificate, result: null }, false],
    [{ ...certificate, blocker: "tooLittleHistory" }, false],
    [{ ...certificate, format: "norn.analysis/2" }, false],
    [{ ...certificate, result: { ...result, delta: -1894 } }, false],
    [{ ...certificate, result: { kind: "howLong", cases: 1, unfinished: 1, halfDoneAfter: null, curve: [] } }, false],
    [{ ...certificate, lineage: { ...lineage, sources: [] } }, false],
    [{ ...certificate, lineage: { ...lineage, sources: [{ ...source, viewId: "demo.other" }] } }, false],
    [{ ...certificate, lineage: { ...lineage, assumptions: { ...goal, kind: "forecast" } } }, false],
  ]
  return Effect.runPromise(checkContract("answers match the question", answers, ([body]) => ask(body), ([, accepted], { answer, sent }) => Effect.sync(() => {
    assert.equal(answer.ok, accepted)
    assert.deepEqual(sent, [["/v1/views/demo.sales/decision", goal]])
    if (!answer.ok) return
    const rows = (value: string) => analysisPartRows(answer.certificate, { of: "contribution", field: "channel", value })
    assert.deepEqual(rows("wholesale"), answer.certificate.result === null ? null : { source: 0, rows: [1, 3, 5] })
    assert.equal(rows("online"), null)
    assert.equal(analysisPartRows(answer.certificate, { of: "forecast", period: 1 }), null)
  })))
})
