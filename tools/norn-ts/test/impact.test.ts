import { test } from "bun:test"
import assert from "node:assert/strict"
import { compareCapabilities, compareImpact, validImpactProjection, type ImpactObservation, type ImpactPatch } from "../src/client/index.ts"
import { Arbitrary, Effect, between, checkOracle, checkProperty, constantFrom, literals, matching, oneOf } from "./property.ts"

const projection = { destination: "listings/locations", fields: [{ field: "hours", property: "specialHours" }] }
const observation = Arbitrary.map(Arbitrary.all({
  key: literals(["east", "north", "south", "west", "east", "north", "south", "west", "../west"]), outcome: literals(["allowed", "allowed", "allowed", "unchanged", "refused", "conflict"]),
  inputVersion: literals(["v1", "v2"]), hours: oneOf<string | undefined>(literals(["9-17", "10-14"]), literals(["9-17", "10-14"]), literals(["9-17", "10-14"]), Arbitrary.Constant(undefined)),
  units: oneOf(between(-9, 9), Arbitrary.map(between(0, 9), step => Number.MAX_SAFE_INTEGER - 8 + step)),
}), ({ key, outcome, inputVersion, hours, units }): ImpactObservation => {
  const head = { key, inputVersion, action: "locations.create" }
  return outcome === "allowed" || outcome === "unchanged" ? { ...head, outcome, values: { units, ...(hours === undefined ? {} : { hours }) } } : { ...head, outcome, reason: "rule" }
})
const run = Arbitrary.array(observation, { maxLength: 5 })
const valuesOf = (row: ImpactObservation | undefined) => row && "values" in row ? row.values : undefined

test("a comparison counts only comparable rows and proposes only what the candidate allows", () => Effect.runPromise(checkOracle(
  "an independent comparison of two runs", Arbitrary.all({ current: run, candidate: run }), {
    oracle: ({ current, candidate }) => Effect.sync(() => {
      const all = [...current, ...candidate]
      if (all.some(row => valuesOf(row) && (valuesOf(row)?.["hours"] === undefined || !Number.isSafeInteger(valuesOf(row)?.["units"])))) return "unavailable"
      const keys = [...new Set(all.map(row => row.key))].sort()
      const pairs = keys.map(key => ({ key, from: current.filter(row => row.key === key), to: candidate.filter(row => row.key === key) }))
      const held = pairs.filter(({ from, to }) => from.length < 2 && to.length < 2 && [...from, ...to].every(row => row.outcome !== "conflict"))
      if (held.some(({ key, to }) => key.includes("/") && to[0]?.outcome === "allowed")) return "unavailable"
      const rows = pairs.map((pair): readonly [string, string, ImpactPatch | undefined] => {
        const before = valuesOf(pair.from[0]), after = valuesOf(pair.to[0])
        if (!held.includes(pair)) return [pair.key, "conflict", undefined]
        const change = before && !after ? "removed" : after && !before ? "added" : before?.["hours"] !== after?.["hours"] || before?.["units"] !== after?.["units"] ? "updated" : "unchanged"
        return [pair.key, change, pair.to[0]?.outcome === "allowed" && before?.["hours"] !== after?.["hours"]
          ? { destination: `listings/locations/${pair.key}`, updateMask: ["specialHours"], patch: { specialHours: after?.["hours"] ?? "" } } : undefined]
      })
      const sums = [() => 1n, (row: ImpactObservation) => BigInt(Number(valuesOf(row)?.["units"]))].map(weigh => (["from", "to"] as const)
        .map(side => held.flatMap(pair => pair[side]).filter(row => valuesOf(row)).reduce((total, row) => total + weigh(row), 0n)))
      return { coverage: held.length === pairs.length ? "complete" : "partial", rows, totals: sums.map(([from = 0n, to = 0n]) => [from, to, to - from].map(String)) }
    }),
    subject: ({ current, candidate }) => Effect.sync(() => {
      const compare = (left: typeof current, right: typeof candidate) => compareImpact({
        origin: "declared", version: "release-3", totals: ["units"], current: { observations: left, projection }, candidate: { observations: right, projection },
      })
      const result = compare(current, candidate)
      assert.deepEqual(compare([...current].reverse(), [...candidate].reverse()), result)
      if (result.coverage === "unavailable") {
        assert.deepEqual(result, { coverage: "unavailable" })
        return "unavailable"
      }
      return { coverage: result.coverage, rows: result.rows.map((row): readonly [string, string, ImpactPatch | undefined] => [row.key, row.change, row.proposed]), totals: result.totals.map(each => [each.current, each.candidate, each.difference]) }
    }),
  }, { runs: 1000 },
)), 60_000)

test("a proposal can only address its own listing", () => Effect.runPromise(checkProperty(
  "every accepted destination stays below the service and every inherited name is refused",
  Arbitrary.all({ destination: oneOf(matching(/^[a-z]{1,5}(?:\/[a-z]{1,5}){0,2}$/), matching(/^[\w/.?:=%#\\-]{0,16}$/)), inherited: constantFrom(Object.getOwnPropertyNames(Object.prototype)) }),
  ({ destination, inherited }) => Effect.sync(() => {
    const accepted = validImpactProjection({ ...projection, destination })
    if (/^[a-z]+(?:\/[a-z]+)*$/.test(destination)) assert(accepted)
    if (accepted) assert.equal(new URL(`${destination}/east`, "https://service.test/v1/").href, `https://service.test/v1/${destination}/east`)
    else assert.deepEqual(compareImpact({ origin: "authenticated", version: "1", totals: [], current: { observations: [] }, candidate: { observations: [], projection: { ...projection, destination } } }), { coverage: "unavailable" })
    for (const field of [{ field: inherited, property: "hours" }, { field: "hours", property: inherited }]) assert(!validImpactProjection({ ...projection, fields: [field] }))
    assert(!validImpactProjection({ ...projection, fields: [...projection.fields, ...projection.fields] }))
  }), { runs: 600 },
)), 60_000)

const capability = Arbitrary.all({ role: literals(["editor", "viewer"]), capability: literals(["edit", "read", "approve"]) })
test("every capability gained or lost is reported once", () => Effect.runPromise(checkOracle("set difference",
  Arbitrary.all({ current: Arbitrary.array(capability, { maxLength: 6 }), candidate: Arbitrary.array(capability, { maxLength: 6 }) }), {
    oracle: ({ current, candidate }) => Effect.sync(() => {
      const names = (items: typeof current) => new Set(items.map(item => `${item.role} ${item.capability}`))
      const before = names(current), after = names(candidate)
      return [...[...after.difference(before)].map(item => `${item} gained`), ...[...before.difference(after)].map(item => `${item} lost`)].sort()
    }),
    subject: ({ current, candidate }) => Effect.sync(() => compareCapabilities(current, candidate).map(item => `${item.role} ${item.capability} ${item.change}`).sort()),
  })), 60_000)
