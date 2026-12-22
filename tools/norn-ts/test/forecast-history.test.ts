import { test } from "bun:test"
import assert from "node:assert/strict"
import type { DecisionCertificate, NornClient } from "../src/client/index.ts"
import { recordCapacity, trackCapacity } from "../src/client/live-forecast.ts"
import {
  EncryptedIndexedDbForecastHistory, ForecastHistory, appendForecastHistory, evaluateForecastHistory,
  type EncryptedHistoryRecord, type ForecastHistoryBackend, type ForecastHistoryEvent, type ForecastHistoryIdentity, type ForecastHistoryIndexedDbFactory, type ForecastHistoryScope,
} from "../src/client/forecast-history.ts"
import { Arbitrary, Effect, between, checkOracle, checkProperty, constantFrom, literals } from "./property.ts"

const law = <A>(title: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => Promise<void> | void, runs = 100) =>
  test(title, () => Effect.runPromise(checkProperty(title, inputs, value => Effect.promise(async () => { await holds(value) }), { runs })), 60_000)

const scope: ForecastHistoryScope = { cellScope: "sample/test", orgId: "sample", environmentId: "test", actor: "planner-1", purpose: "planning", clearanceDigest: "clearance-v1" }
const newKey = () => crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"])
const identity = async (overrides: Partial<ForecastHistoryIdentity> = {}): Promise<ForecastHistoryIdentity> => ({ ...scope, encryptionKey: await newKey(), ...overrides })

class MemoryBackend implements ForecastHistoryBackend {
  records: EncryptedHistoryRecord[] = []
  async read(namespace: string) { return this.records.filter(record => record.namespace === namespace) }
  async append(record: Omit<EncryptedHistoryRecord, "sequence">, expectedSequence: number): Promise<number | null> {
    const records = this.records.filter(prior => prior.namespace === record.namespace)
    if (records.length !== expectedSequence || records.some(prior => prior.id === record.id)) return null
    this.records.push({ ...record, sequence: expectedSequence + 1 })
    return expectedSequence + 1
  }
}

const plan = Arbitrary.all({
  forecasts: Arbitrary.array(Arbitrary.all({ issuedAt: between(0, 6), steps: Arbitrary.array(Arbitrary.all({ p50: between(0, 9), low: between(0, 3), high: between(0, 3) }), { minLength: 1, maxLength: 3 }) }), { minLength: 1, maxLength: 3 }),
  outcomes: Arbitrary.array(Arbitrary.all({ forecast: between(0, 2), step: between(0, 2), value: between(0, 12), wait: between(1, 3) }), { minLength: 1, maxLength: 8 }),
})
type Forecasted = Extract<ForecastHistoryEvent, { kind: "forecast" }>
type Realized = Extract<ForecastHistoryEvent, { kind: "outcome" }>
type Plan = typeof plan extends Arbitrary.Arbitrary<infer Made> ? Made : never
function timeline({ forecasts, outcomes }: Plan) {
  const issued = forecasts.map(({ issuedAt, steps }, index): Forecasted => ({
    kind: "forecast", recordedAt: issuedAt, forecast: {
      id: `forecast-${index}`, model: "seasonal-block-v1", modelVersion: "1", evidenceDigest: "a".repeat(64), issuedAt,
      steps: steps.map(({ p50, low, high }, at) => ({ targetAt: issuedAt + at + 1, horizon: at + 1, p10: p50 - low, p50, p90: p50 + high })),
    },
  }))
  const latest = new Map<string, string>()
  let clock = 6
  const realized = outcomes.flatMap(({ forecast, step, value, wait }, index): Realized[] => {
    const at = issued[forecast % issued.length]
    const targetAt = at?.forecast.steps[step % at.forecast.steps.length]?.targetAt
    if (!at || targetAt === undefined) return []
    clock += wait
    const key = `${at.forecast.id}/${targetAt}`
    const supersedes = latest.get(key)
    const id = `outcome-${index}`
    latest.set(key, id)
    return [{ kind: "outcome", recordedAt: clock, outcome: { id, forecastId: at.forecast.id, targetAt, recordedAt: clock, value, ...(supersedes === undefined ? {} : { supersedes }) } }]
  })
  return { issued, realized, clock }
}

test("a score uses exactly what was known at its cutoff", () => Effect.runPromise(checkOracle("an independent score of any event order with repeats", Arbitrary.all({
  plan, asOf: between(0, 9), cutoff: between(0, 30), repeat: between(0, 9), reverse: literals([true, false]),
}), {
  oracle: ({ plan: made, asOf, cutoff, repeat }) => Effect.sync(() => {
    const { issued, realized } = timeline(made)
    const all = [...issued, ...realized]
    const forecasts = issued.filter(event => event.recordedAt <= cutoff && event.forecast.issuedAt <= asOf)
    const known = realized.filter(event => event.recordedAt <= cutoff && event.outcome.targetAt <= asOf && forecasts.some(each => each.forecast.id === event.outcome.forecastId))
    const again = all[repeat % all.length]
    const scored = forecasts.flatMap(({ forecast }) => forecast.steps.map(step => ({
      step, value: known.findLast(event => event.outcome.forecastId === forecast.id && event.outcome.targetAt === step.targetAt)?.outcome.value,
    })))
    const horizons = [1, 2, 3].flatMap(horizon => {
      const rows = scored.filter(row => row.step.horizon === horizon)
      const hits = rows.flatMap(({ step, value }) => value === undefined ? [] : [{ error: Math.abs(value - step.p50), covered: value >= step.p10 && value <= step.p90 }])
      const open = rows.filter(row => row.value === undefined)
      return rows.length === 0 ? [] : [{
        horizon, count: hits.length, missing: open.filter(row => row.step.targetAt <= asOf).length, pending: open.filter(row => row.step.targetAt > asOf).length,
        meanAbsoluteError: hits.length ? hits.reduce((sum, hit) => sum + hit.error, 0) / hits.length : null, intervalCoverage: hits.length ? hits.filter(hit => hit.covered).length / hits.length : null,
      }]
    })
    return {
      forecasts: forecasts.length, outcomes: known.length, corrections: known.filter(event => event.outcome.supersedes !== undefined).length,
      duplicateEvents: Number(again !== undefined && (forecasts as readonly ForecastHistoryEvent[]).concat(known).includes(again)), stale: horizons.reduce((sum, row) => sum + row.missing, 0), horizons,
    }
  }),
  subject: ({ plan: made, asOf, cutoff, repeat, reverse }) => Effect.sync(() => {
    const { issued, realized } = timeline(made)
    const all = [...issued, ...realized]
    const events = [...all, ...all.slice(repeat % all.length, repeat % all.length + 1)]
    return evaluateForecastHistory(reverse ? events.reverse() : events, asOf, cutoff)
  }),
}, { runs: 600 })), 60_000)

law("history refuses a fork, a silent revision and any rewritten event", Arbitrary.all({
  plan, pick: between(0, 7), change: literals(["same", "content", "fork", "silent", "unknown", "earlier", "target", "forecast", "clock", "digest"]),
}), ({ plan: made, pick, change }) => {
  const { issued, realized, clock } = timeline(made)
  const events = [...issued, ...realized].reduce<ReadonlyArray<ForecastHistoryEvent>>(appendForecastHistory, [])
  assert.deepEqual(events, [...issued, ...realized])
  const chosen = realized[pick % realized.length]
  const first = issued[0]
  assert(chosen && first)
  const last = realized.findLast(event => event.outcome.forecastId === chosen.outcome.forecastId && event.outcome.targetAt === chosen.outcome.targetAt)
  assert(last)
  if (change === "same") {
    for (const event of events) assert.equal(appendForecastHistory(events, event), events)
    return
  }
  const recordedAt = clock + 1
  const { supersedes: _first, ...plain } = chosen.outcome
  const next: Realized = { kind: "outcome", recordedAt, outcome: { ...plain, id: "next", recordedAt, supersedes: last.outcome.id } }
  assert.equal(appendForecastHistory(events, next).length, events.length + 1)
  const bad = new Map<string, ForecastHistoryEvent>([
    ["content", { ...chosen, outcome: { ...chosen.outcome, value: chosen.outcome.value + 1 } }],
    ["fork", { ...next, outcome: { ...next.outcome, id: "fork" } }],
    ["silent", { ...next, outcome: { ...plain, id: "next", recordedAt } }],
    ["unknown", { ...next, outcome: { ...next.outcome, supersedes: "nothing" } }],
    ["earlier", { ...next, recordedAt: last.recordedAt - 1, outcome: { ...next.outcome, recordedAt: last.recordedAt - 1 } }],
    ["target", { ...next, outcome: { ...next.outcome, targetAt: 99 } }],
    ["forecast", { ...next, outcome: { ...next.outcome, forecastId: "nothing" } }],
    ["clock", { ...next, recordedAt: recordedAt + 1 }],
    ["digest", { ...first, forecast: { ...first.forecast, id: "new", evidenceDigest: "short" } }],
  ]).get(change)
  assert(bad)
  assert.throws(() => appendForecastHistory(change === "fork" ? appendForecastHistory(events, next) : events, bad), TypeError)
}, 400)

law("stored history opens only for its own key, person and disclosure basis, and only unaltered", Arbitrary.all({
  plan, changed: constantFrom(Object.keys(scope)), tamper: literals(["byte", "order", "lost", "sequence", "id"]), at: between(0, 9),
}), async ({ plan: made, changed, tamper, at }) => {
  const { issued, realized } = timeline(made)
  const backend = new MemoryBackend()
  const own = await identity()
  const history = new ForecastHistory(own, backend)
  await Promise.all(issued.map(event => history.append(event)))
  for (const event of realized) await history.append(event)
  const events = await new ForecastHistory(own, backend).read()
  assert.deepEqual(new Set(events.map(event => JSON.stringify(event))), new Set([...issued, ...realized].map(event => JSON.stringify(event))))
  assert(backend.records.every(record => !/forecast|outcome|planner|sample/.test(new TextDecoder("latin1").decode(record.ciphertext) + record.namespace + record.id)))
  assert.deepEqual(await new ForecastHistory({ ...own, [changed]: "other" }, backend).read(), [])
  await assert.rejects(new ForecastHistory(await identity(), backend).read())
  const records = [...backend.records]
  const index = at % (records.length - 1)
  const target = records[index], following = records[index + 1]
  assert(target && following)
  if (tamper === "byte") {
    const bytes = new Uint8Array(target.ciphertext.slice(0))
    bytes[at % bytes.length] = (bytes[at % bytes.length] ?? 0) ^ 1
    records[index] = { ...target, ciphertext: bytes.buffer }
  } else if (tamper === "order") {
    records[index] = { ...following, sequence: target.sequence }
    records[index + 1] = { ...target, sequence: following.sequence }
  } else if (tamper === "lost") records.splice(index, 1)
  else if (tamper === "sequence") records[index] = { ...target, sequence: target.sequence + 100 }
  else records[index] = { ...target, id: following.id }
  backend.records = records
  await assert.rejects(history.read())
  assert.throws(() => new EncryptedIndexedDbForecastHistory("test"), /IndexedDB is unavailable/u)
}, 60)

law("history refuses an event that could not have happened", Arbitrary.all({
  plan, fault: literals(["quantiles", "infinite", "past target", "same target", "unnamed", "half time", "no steps", "value", "before its forecast"]), at: between(0, 2),
}), ({ plan: made, fault, at }) => {
  const { issued } = timeline(made)
  const events = issued.reduce<ReadonlyArray<ForecastHistoryEvent>>(appendForecastHistory, [])
  const chosen = issued[at % issued.length]
  const step = chosen?.forecast.steps[0]
  assert(chosen && step)
  const steps = (first: typeof step, ...rest: ReadonlyArray<typeof step>): Forecasted => ({ ...chosen, forecast: { ...chosen.forecast, id: "new", steps: [first, ...rest] } })
  const outcome = (recordedAt: number, value: number): Realized => ({ kind: "outcome", recordedAt, outcome: { id: "new", forecastId: chosen.forecast.id, targetAt: step.targetAt, recordedAt, value } })
  assert.equal(appendForecastHistory(events, steps(step)).length, events.length + 1)
  assert.equal(appendForecastHistory(events, outcome(chosen.recordedAt, 1)).length, events.length + 1)
  const bad = {
    "quantiles": steps({ ...step, p10: step.p90 + 1 }), "infinite": steps({ ...step, p90: Infinity }), "past target": steps({ ...step, targetAt: chosen.forecast.issuedAt }),
    "same target": steps(step, step), "unnamed": { ...chosen, forecast: { ...chosen.forecast, id: "" } }, "half time": steps({ ...step, targetAt: step.targetAt + 0.5 }),
    "no steps": { ...chosen, forecast: { ...chosen.forecast, id: "new", steps: [] } }, "value": outcome(chosen.recordedAt, NaN), "before its forecast": outcome(chosen.recordedAt - 1, 1),
  }[fault]
  assert.throws(() => appendForecastHistory(events, bad), TypeError)
}, 200)

type Row = Record<string, unknown>
interface Pending<T> { result: T; onsuccess: (() => void) | null; onerror: (() => void) | null }
function browserDatabase() {
  const rows = new Map<string, Row>()
  let last = Promise.resolve()
  const transaction = () => {
    const waiting: Array<() => void> = []
    const request = <T>(run: () => T): Pending<T> => {
      const made = { onsuccess: null, onerror: null } as Pending<T>
      waiting.push(() => { made.result = run(); made.onsuccess?.() })
      return made
    }
    const store = {
      createIndex: () => {}, get: (key: string) => request(() => rows.get(key)), add: (row: Row) => request(() => rows.set(String(row["key"]), row)),
      index: () => ({ getAll: (namespace: string) => request(() => [...rows.values()].filter(row => row["namespace"] === namespace)) }),
    }
    const opened: { objectStore: () => typeof store; oncomplete: (() => void) | null; onabort: null; onerror: null } = { objectStore: () => store, oncomplete: null, onabort: null, onerror: null }
    last = last.then(async () => {
      await Bun.sleep(0)
      for (let next = waiting.shift(); next; next = waiting.shift()) next()
      opened.oncomplete?.()
    })
    return opened
  }
  const database = { transaction, createObjectStore: () => transaction().objectStore() }
  const factory: ForecastHistoryIndexedDbFactory = { open: () => {
    const made = { result: database, onsuccess: null, onerror: null, onupgradeneeded: null } as Pending<typeof database> & { onupgradeneeded: (() => void) | null }
    setTimeout(() => { made.onupgradeneeded?.(); made.onsuccess?.() })
    return made
  } }
  return { factory, rows }
}
law("windows saving at the same moment lose nothing and save nothing twice", Arbitrary.all({ plan, windows: between(2, 3) }), async ({ plan: made, windows }) => {
  const { issued } = timeline(made)
  const { factory, rows } = browserDatabase()
  const own = await identity()
  const open = () => new ForecastHistory(own, new EncryptedIndexedDbForecastHistory("test", factory))
  await Promise.all(Array.from({ length: windows }, async (_, window) => {
    const history = open()
    for (const index of issued.keys()) {
      const event = issued[(index + window) % issued.length]
      if (event) assert((await history.append(event)).some(saved => JSON.stringify(saved) === JSON.stringify(event)))
    }
  }))
  assert.equal(rows.size, issued.length)
  assert.deepEqual(new Set((await open().read()).map(event => JSON.stringify(event))), new Set(issued.map(event => JSON.stringify(event))))
}, 30)

law("a cancelled save never reaches storage", Arbitrary.all({ plan, wait: between(0, 20), turns: between(0, 4) }), async ({ plan: made, wait, turns }) => {
  const stop = new AbortController()
  const memory = new MemoryBackend()
  const history = new ForecastHistory(await identity(), { read: namespace => memory.read(namespace), append: (record, expected) => {
    assert(!stop.signal.aborted)
    return memory.append(record, expected)
  } })
  const event = timeline(made).issued[0]
  assert(event)
  const saving = history.append(event, stop.signal).then(() => true, (error: unknown) => { assert.equal((error as Error).name, "AbortError"); return false })
  for (let turn = 0; turn < turns; turn++) await new Promise(done => { setImmediate(done) })
  for (let turn = 0; turn < wait; turn++) await Promise.resolve()
  stop.abort()
  assert.equal(await saving, memory.records.length === 1)
}, 300)

law("history opens only with a key that can both lock and unlock", literals(["encrypt", "decrypt"] as const), async usage => {
  const encryptionKey = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, [usage])
  const own = await identity({ encryptionKey })
  assert.throws(() => new ForecastHistory(own, new MemoryBackend()), TypeError)
}, 10)

const certificate = (through: number, version: number, counts: ReadonlyArray<number>): DecisionCertificate => {
  const validation = { predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 }
  return {
    format: "norn.capacity/1", scope: scope.cellScope, actor: scope.actor, model: "seasonal-block-v1", certificateId: "c".repeat(64), seriesId: "d".repeat(64), viewId: "sample.attendance", population: "sample.Admission",
    fieldMarkings: {}, revealPurposes: {}, blocker: null, snapshotVersion: String(version),
    forecast: { through, evidenceDigest: "e".repeat(64), paths: counts.map(count => [count]), p10: [9], p50: [10], p90: [11], validation, byStep: [validation], frontier: [], feasible: 0, blocker: "no_feasible_plan" },
  }
}
law("every live forecast is scored once, and a correction never changes what was known before it", Arbitrary.all({
  counts: Arbitrary.array(between(5, 15), { minLength: 5, maxLength: 5 }),
  steps: Arbitrary.array(Arbitrary.all({ kind: literals(["next", "next", "correct", "repeat", "older", "stranger"]), value: between(5, 15), at: between(0, 4) }), { minLength: 2, maxLength: 8 }),
}), async ({ counts: initial, steps }) => {
  const backend = new MemoryBackend()
  const history = new ForecastHistory(await identity(), backend)
  let counts = [...initial]
  let through = 5
  let version = 20
  const known = new Map([[version, await recordCapacity(history, certificate(through, version, counts))]])
  let written = version
  const seen = new Map(counts.map((count, index) => [through - 4 + index, count]))
  for (const { kind, value, at } of steps) {
    const stored = backend.records.length
    if (kind === "older" || kind === "stranger") {
      const current = certificate(through, version, counts)
      await assert.rejects(recordCapacity(history, kind === "stranger" ? { ...current, actor: "planner-2" } : { ...current, snapshotVersion: String(written - 1) }))
      assert.equal(backend.records.length, stored)
      continue
    }
    if (kind === "repeat") {
      assert.deepEqual(await recordCapacity(history, certificate(through, version, counts)), known.get(version))
      assert.equal(backend.records.length, stored)
      continue
    }
    version += 1
    if (kind === "next") { through += 1; counts = [...counts.slice(1), value] }
    else counts = counts.map((count, index) => index === at ? value : count)
    counts.forEach((count, index) => seen.set(through - 4 + index, count))
    const report = await recordCapacity(history, certificate(through, version, counts))
    known.set(version, report)
    if (backend.records.length > stored) written = version
    const scored = Array.from({ length: through - 5 }, (_, index) => Math.abs((seen.get(6 + index) ?? 0) - 10))
    assert.equal(report.forecasts, through - 4)
    assert.equal(report.horizons[0]?.count, scored.length)
    assert.equal(report.horizons[0]?.meanAbsoluteError, scored.length ? scored.reduce((sum, error) => sum + error, 0) / scored.length : null)
  }
  for (const [at, report] of known) assert.deepEqual(await history.score(report.forecasts + 4, at), report)
}, 60)

law("a stopped tracker saves nothing more and reports to nobody", Arbitrary.all({ certificates: between(1, 3), stopAt: literals(["at once", "while reading", "never"]) }), async ({ certificates, stopAt }) => {
  const backend = new MemoryBackend()
  const gate = Promise.withResolvers<void>()
  const entered = Promise.withResolvers<void>()
  const history = new ForecastHistory(await identity(), { append: (...record) => backend.append(...record), read: async namespace => {
    entered.resolve()
    await gate.promise
    return backend.read(namespace)
  } })
  const issued = Array.from({ length: certificates }, (_, index) => certificate(5 + index, 20 + index, [10, 10, 10, 10, 10]))
  const heard: Array<readonly [string, boolean, boolean]> = []
  const settled = Promise.withResolvers<void>()
  const client = { watchCapacity: (_view: unknown, _goal: unknown, receive: (result: { ok: true; certificate: DecisionCertificate }) => void) => {
    for (const each of issued) receive({ ok: true, certificate: each })
    return () => {}
  } } as unknown as NornClient
  const stop = trackCapacity(client, {} as never, {} as never, history, (result, report, failed) => {
    heard.push([result.ok ? result.certificate.snapshotVersion : "", report !== null, failed])
    if (report !== null || failed) settled.resolve()
  })
  const first = issued.map(each => [each.snapshotVersion, false, false] as const)
  if (stopAt === "at once") stop()
  if (stopAt === "while reading") { await entered.promise; stop() }
  gate.resolve()
  if (stopAt === "never") {
    await settled.promise
    assert.deepEqual(heard, [...first, [issued.at(-1)?.snapshotVersion ?? "", true, false]])
    stop()
    return
  }
  await Bun.sleep(2)
  assert.deepEqual(heard, first)
  assert.equal(backend.records.length, 0)
}, 30)
