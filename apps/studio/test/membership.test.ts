import { expect, test } from "bun:test"
import probes from "../../../crates/norn-authoring/tests/fixtures/v2/probes.json"
import { projectMembership } from "../exact/membership.ts"

type Json = Record<string, unknown>
const compiled = probes.find(probe => probe.file === "dx/membership.ts")!.probes as Json
const kind = compiled["/envelopes/2/kind"]
const payload = compiled["/envelopes/2/payload"] as Json & { keepers: Json }
const optional = ["from", "until", "withoutRecord"]
const others = [{ kind: "entity", payload: { objectType: { name: "desk.Member" } } }, { kind: "policy", payload }]
const without = (value: Json, ...keys: string[]) => Object.fromEntries(Object.entries(value).filter(([key]) => !keys.includes(key)))

const placed = (...payloads: unknown[]) => {
  const bare = payloads.map(payload => ({ kind, payload }))
  return [bare, bare.map(artifact => ({ artifact }))].flatMap(found =>
    [found, [...others, ...found], [...found, ...others]])
}
const states = (...payloads: unknown[]) => new Set(placed(...payloads).map(set => projectMembership(set).state))

test("a compiled membership declaration is shown with every field it states", () => {
  const shown = {
    state: "declared", type: "Member", typeId: "desk.Member", subject: "Person", status: "Status", active: ["active", "on_leave"],
    from: "Starts", until: "Ends", zone: "Africa/Cairo", keeper: "Role", keepers: ["owner"], exempt: ["service:importer"],
  }
  const absent = [{ from: "" }, { until: "" }, { exempt: [] }]
  for (let mask = 0; mask < 2 ** optional.length; mask++) {
    const left = (_: unknown, index: number) => (mask & 2 ** index) !== 0
    const expected = Object.assign({}, shown, ...absent.filter(left))
    for (const set of placed(without(payload, ...optional.filter(left)))) expect(projectMembership(set)).toEqual(expected)
  }
})

test("a membership declaration that differs from the known form is never shown as missing", () => {
  const wrong = [null, true, 1, "", " padded ", "line\nbreak", [], [""], ["same", "same"], [1], {}, { property: "role" }]
  const changed: unknown[] = [...wrong, undefined, { ...payload, more: true }, { ...payload, membershipVersion: "0.2" },
    { ...payload, keepers: { ...payload.keepers, more: true } }]
  for (const key of Object.keys(payload)) {
    if (!optional.includes(key)) changed.push(without(payload, key))
    for (const value of wrong) {
      if (key !== "withoutRecord" || !Array.isArray(value) || value.length) changed.push({ ...payload, [key]: value })
    }
  }
  for (const key of Object.keys(payload.keepers)) {
    changed.push({ ...payload, keepers: without(payload.keepers, key) })
    for (const value of wrong) changed.push({ ...payload, keepers: { ...payload.keepers, [key]: value } })
  }
  for (const given of changed) expect({ given, states: states(given) }).toEqual({ given, states: new Set(["unreadable"]) })
  for (const given of [payload, ...changed]) expect(states(payload, given)).toEqual(new Set(["unreadable"]))
})

test("only a set without a membership artifact has no declaration", () => {
  expect(new Set(placed().map(set => projectMembership(set).state))).toEqual(new Set(["none"]))
})
