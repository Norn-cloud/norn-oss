import { test } from "bun:test"
import assert from "node:assert/strict"
import { compareCapabilities, compareImpact, validImpactProjection, type ImpactObservation } from "../src/client/index.ts"
import { Effect, checkProperty, shuffled } from "./property.ts"

const projection = { destination: "listings/locations", fields: [{ field: "hours", property: "specialHours" }] }
const row = (key: string, hours: string, units: number): ImpactObservation => ({
  key, inputVersion: "source-7", action: "locations.create", outcome: "allowed", values: { hours, units, title: "Store" },
})
const current = [row("east", "10-16", 1), row("south", "9-17", 5), row("west", "9-15", 10)]
const candidate = [
  row("east", "10-14", 1), row("north", "9-17", 5), row("west", "9-17", 50),
  { key: "west", inputVersion: "source-7", action: "locations.create", outcome: "conflict", reason: "key" },
] satisfies ImpactObservation[]

test("only comparable rows contribute to totals and single-field proposals", () =>
  Effect.runPromise(checkProperty("permutation preserves the impact of a replay", shuffled(candidate), observations => Effect.sync(() => {
    const input = {
      origin: "declared", version: "release-3", current: { observations: current, projection },
      candidate: { observations, projection }, totals: ["units"],
    } as const
    const result = compareImpact(input)
    assert.deepEqual(result, compareImpact({ ...input, candidate: { observations: candidate, projection } }))
    assert.equal(result.coverage, "partial")
    assert.deepEqual(result.rows.map(item => [item.key, item.change]), [
      ["east", "updated"], ["north", "added"], ["south", "removed"], ["west", "conflict"],
    ])
    assert.deepEqual(result.totals.map(item => [item.field, item.current, item.candidate, item.difference]),
      [["", "2", "2", "0"], ["units", "6", "6", "0"]])
    assert.deepEqual(result.rows[0]?.proposed, {
      destination: "listings/locations/east", updateMask: ["specialHours"], patch: { specialHours: "10-14" },
    })
    assert.deepEqual(result.rows.slice(2).flatMap(item => item.proposed ?? []), [])
  }), { runs: 16 })))

test("missing and unsafe evidence never becomes an empty comparison", () =>
  Effect.runPromise(checkProperty("no counts or proposals", ["", "../secrets", "https://example.test", "locations?mode=all"], destination => Effect.sync(() => {
    assert.equal(validImpactProjection({ ...projection, destination }), false)
    const unavailable = { coverage: "unavailable" }
    assert.deepEqual(compareImpact({ origin: "unavailable" }), unavailable)
    assert.deepEqual(compareImpact({ origin: "authenticated", version: "1", totals: ["units"],
      current: { observations: current }, candidate: { observations: candidate, projection: { ...projection, destination } } }), unavailable)
    assert.deepEqual(compareCapabilities([{ role: "editor", capability: "edit" }], [{ role: "viewer", capability: "read" }]), [
      { role: "editor", capability: "edit", change: "lost" }, { role: "viewer", capability: "read", change: "gained" },
    ])
  }))))

test("conflicting versions stay stable and missing projected values withhold the run", () => {
  const versions = [{ ...row("east", "9-17", 1), inputVersion: "v2" }, { ...row("east", "9-15", 10), inputVersion: "v1" }]
  const input = {
    origin: "authenticated", version: "version-1", current: { observations: current, projection },
    candidate: { observations: versions, projection }, totals: ["units"],
  } as const
  assert.deepEqual(compareImpact(input), compareImpact({ ...input, candidate: { projection, observations: [...versions].reverse() } }))
  const missing = { ...projection, fields: [{ field: "unobserved", property: "specialHours" }] }
  assert.deepEqual(compareImpact({ ...input, current: { observations: current, projection: missing } }), { coverage: "unavailable" })
  const unsafe = [row("east", "9-17", Number.MAX_SAFE_INTEGER + 1)]
  assert.deepEqual(compareImpact({ ...input, candidate: { observations: unsafe } }), { coverage: "unavailable" })
})

test("equal totals retain changed keys and integer totals stay exact beyond a safe number", () => {
  const maximum = Number.MAX_SAFE_INTEGER
  const run = (east: number, west: number) => ({ observations: [row("east", "9-17", east), row("west", "9-17", west)], projection })
  const evidence = compareImpact({ origin: "authenticated", version: "records-3",
    current: run(maximum, 1), candidate: run(maximum - 1, 2), totals: ["units"] })
  assert.equal(evidence.coverage, "complete")
  assert.equal(evidence.totals[1]?.current, "9007199254740992")
  assert.equal(evidence.totals[1]?.difference, "0")
  assert.deepEqual(evidence.rows.map(item => item.change), ["updated", "updated"])
  assert.deepEqual(evidence.rows.flatMap(item => item.proposed ?? []), [])
})
