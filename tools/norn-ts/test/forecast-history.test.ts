import { recordCapacity, trackCapacity } from "../src/client/live-forecast.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import {
  EncryptedIndexedDbForecastHistory,
  ForecastHistory,
  appendForecastHistory,
  evaluateForecastHistory,
  type EncryptedHistoryRecord,
  type ForecastHistoryBackend,
  type ForecastHistoryEvent,
  type ForecastHistoryIdentity,
} from "../src/client/forecast-history.ts"

const scope = {
  orgId: "cinema-demo", environmentId: "test", actor: "planner-1",
  purpose: "staffing", clearanceDigest: "clearance-v1",
} as const

const issued: ForecastHistoryEvent = {
  kind: "forecast", recordedAt: 100, forecast: {
    id: "forecast-1", model: "seasonal-block-v1", modelVersion: "1",
    evidenceDigest: "a".repeat(64), issuedAt: 100,
    steps: [
      { targetAt: 110, horizon: 1, p10: 8, p50: 10, p90: 12 },
      { targetAt: 120, horizon: 2, p10: 18, p50: 20, p90: 22 },
    ],
  },
}
const realized1: ForecastHistoryEvent = {
  kind: "outcome", recordedAt: 111,
  outcome: { id: "outcome-1", forecastId: "forecast-1", targetAt: 110, recordedAt: 111, value: 13 },
}
const correction: ForecastHistoryEvent = {
  kind: "outcome", recordedAt: 112,
  outcome: { id: "outcome-2", forecastId: "forecast-1", targetAt: 110, recordedAt: 112, value: 11, supersedes: "outcome-1" },
}

class MemoryBackend implements ForecastHistoryBackend {
  readonly records: EncryptedHistoryRecord[] = []
  async read(namespace: string) { return this.records.filter(record => record.namespace === namespace) }
  async append(record: Omit<EncryptedHistoryRecord, "sequence">, expectedSequence: number): Promise<number | null> {
    if (this.records.some(prior => prior.namespace === record.namespace && prior.id === record.id)) return null
    const records = this.records.filter(prior => prior.namespace === record.namespace)
    if (records.length !== expectedSequence) return null
    const sequence = records.length + 1
    this.records.push({ ...record, sequence })
    return sequence
  }
}

async function identity(overrides: Partial<ForecastHistoryIdentity> = {}): Promise<ForecastHistoryIdentity> {
  const encryptionKey = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"])
  return { ...scope, cellScope: "cinema-demo/test", encryptionKey, ...overrides }
}

test("append-only replay, later scoring, horizons, gaps, stale forecasts and corrections", () => {
  const events = appendForecastHistory([], issued)
  assert.equal(appendForecastHistory(events, issued), events)
  const withOutcome = appendForecastHistory(events, realized1)
  assert.deepEqual(evaluateForecastHistory(withOutcome, 111), {
    forecasts: 1, outcomes: 1, corrections: 0, duplicateEvents: 0, stale: 0,
    horizons: [
      { horizon: 1, count: 1, missing: 0, pending: 0, meanAbsoluteError: 3, intervalCoverage: 0 },
      { horizon: 2, count: 0, missing: 0, pending: 1, meanAbsoluteError: null, intervalCoverage: null },
    ],
  })
  const corrected = appendForecastHistory(withOutcome, correction)
  assert.equal(corrected.length, 3)
  const report = evaluateForecastHistory([...corrected, correction], 120)
  assert.equal(report.outcomes, 2)
  assert.equal(report.corrections, 1)
  assert.equal(report.duplicateEvents, 1)
  assert.equal(report.stale, 1)
  assert.equal(report.horizons[0]?.meanAbsoluteError, 1)
  assert.equal(report.horizons[0]?.intervalCoverage, 1)
  assert.equal(report.horizons[1]?.missing, 1)
  assert.equal(evaluateForecastHistory(corrected, 120, 111).horizons[0]?.meanAbsoluteError, 3)
  assert.equal(evaluateForecastHistory(corrected, 120, 111).stale, 1)
  const sameTimeForecast: ForecastHistoryEvent = {
    kind: "forecast", recordedAt: 111, forecast: {
      id: "forecast-same-time", model: "seasonal-block-v1", modelVersion: "1",
      evidenceDigest: "c".repeat(64), issuedAt: 111,
      steps: [{ targetAt: 120, horizon: 1, p10: 1, p50: 2, p90: 3 }],
    },
  }
  const sameTimeOutcome: ForecastHistoryEvent = {
    kind: "outcome", recordedAt: 111,
    outcome: { id: "outcome-same-time", forecastId: "forecast-same-time", targetAt: 120, recordedAt: 111, value: 2 },
  }
  assert.equal(evaluateForecastHistory([sameTimeOutcome, sameTimeForecast], 120).horizons[0]?.count, 1)
  assert.throws(() => appendForecastHistory([...corrected, {
    kind: "outcome", recordedAt: 113,
    outcome: { id: "fork", forecastId: "forecast-1", targetAt: 110, recordedAt: 113, value: 12, supersedes: "outcome-1" },
  }], {
    kind: "outcome", recordedAt: 114,
    outcome: { id: "fork-2", forecastId: "forecast-1", targetAt: 110, recordedAt: 114, value: 12, supersedes: "outcome-1" },
  }), /cannot fork/u)
  assert.throws(() => appendForecastHistory(withOutcome, {
    ...correction, outcome: { ...correction.outcome, supersedes: "not-an-outcome" },
  }), /correction must supersede/u)
  assert.throws(() => appendForecastHistory(withOutcome, {
    ...correction, recordedAt: 110, outcome: { ...correction.outcome, recordedAt: 110 },
  }), /corrections must follow/u)
})

test("encrypted durable history is isolated by authenticated scope and disclosure basis", async () => {
  const backend = new MemoryBackend()
  const firstIdentity = await identity()
  const first = new ForecastHistory(firstIdentity, backend)
  await first.append(issued)
  await first.append(realized1)
  const report = await first.score(111)
  assert.equal(report.horizons[0]?.meanAbsoluteError, 3)
  assert.equal(backend.records.length, 2)
  assert.doesNotMatch(new TextDecoder().decode(backend.records[0]?.ciphertext), /forecast-1/u)
  const reopened = new ForecastHistory(firstIdentity, backend)
  assert.equal((await reopened.read()).length, 2)
  const otherActor = new ForecastHistory(await identity({ actor: "planner-2" }), backend)
  assert.deepEqual(await otherActor.read(), [])
  const narrowedClearance = new ForecastHistory(new Proxy(await identity(), {
    get(target, key) { return key === "clearanceDigest" ? "clearance-v2" : Reflect.get(target, key) },
  }), backend)
  assert.deepEqual(await narrowedClearance.read(), [])
  const wrongKey = new ForecastHistory(await identity(), backend)
  await assert.rejects(wrongKey.read(), error => (error as Error).name === "OperationError")
  await assert.rejects(first.append({ ...issued, forecast: { ...issued.forecast, evidenceDigest: "b".repeat(64) } }), /already bound/u)
  assert.equal((await first.read()).length, 2)
})

test("IndexedDB adapter fails closed when durable storage is unavailable", () => {
  assert.throws(() => new EncryptedIndexedDbForecastHistory("test"), /IndexedDB is unavailable/u)
})

test("live certificates score each origin once and preserve what was known before a correction", async () => {
  const history = new ForecastHistory(await identity(), new MemoryBackend())
  const validation = { predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 }
  const certificate = (through: number, version: string, count: number) => ({
    format: "norn.capacity/1", scope: "cinema-demo/test", actor: scope.actor, model: "seasonal-block-v1",
    certificateId: "c".repeat(64), seriesId: "d".repeat(64), viewId: "demo.attendance", population: "demo.Admission",
    fieldMarkings: {}, revealPurposes: {}, blocker: null, snapshotVersion: version,
    forecast: { through, evidenceDigest: "e".repeat(64), paths: [[10], [10], [10], [10], [count]],
      p10: [9], p50: [10], p90: [11], validation, byStep: [validation],
      frontier: [], feasible: 0, blocker: "no_feasible_plan" },
  } as const)
  await recordCapacity(history, certificate(5, "21", 10))
  const next = certificate(6, "22", 14)
  await recordCapacity(history, next)
  assert.equal((await recordCapacity(history, next)).forecasts, 2)
  const corrected = await recordCapacity(history, certificate(6, "23", 11))
  assert.equal(corrected.corrections, 1)
  assert.equal(corrected.horizons[0]?.meanAbsoluteError, 1)
  assert.equal((await history.score(6, 22)).horizons[0]?.meanAbsoluteError, 4)
  await assert.rejects(recordCapacity(history, next))
  await assert.rejects(recordCapacity(history, { ...next, actor: "different" }))

  const queued = certificate(7, "24", 10)
  let published = 0
  let reads = 0
  const archive = Object.assign(new ForecastHistory(await identity(), new MemoryBackend()), {
    read: async () => { reads++; return [] },
  })
  const stop = trackCapacity({
    watchCapacity: (_view: unknown, _goal: unknown, receive: (result: unknown) => void) => {
      receive({ ok: true, certificate: queued })
      return () => {}
    },
  } as never, {} as never, {} as never, archive, (result, report) => {
    assert(result.ok && result.certificate === queued)
    assert.equal(report, null)
    published++
  })
  assert.equal(published, 1)
  stop()
  await new Promise<void>(resolve => { setTimeout(resolve, 0) })
  assert.equal(reads, 0)
  assert.equal(published, 1)

  const waiting = Promise.withResolvers<ReadonlyArray<ForecastHistoryEvent>>()
  const entered = Promise.withResolvers<void>()
  const controller = new AbortController()
  const delayed = Object.assign(new ForecastHistory(await identity(), new MemoryBackend()), {
    read: () => { entered.resolve(); return waiting.promise },
  })
  const saving = recordCapacity(delayed, queued, controller.signal)
  await entered.promise
  controller.abort()
  waiting.resolve([])
  await assert.rejects(saving, /tracking stopped/)

})
