import { describe, expect, test } from "bun:test"
import { appFields, appSteps, appText, buildVersions, generatedFields } from "../exact/record-versions.ts"
import type { AppField } from "../exact/blueprint.ts"

const type = "leave.Record", id = "LV-1", start = Date.parse("2026-05-01T09:00:00.000Z")
const fields: AppField[] = [
  { key: "name", label: "Person", kind: "text", required: true },
  { key: "days", label: "Days", kind: "int", required: true },
  { key: "note", label: "Note", kind: "text", required: false },
]
const change = (version: number, changedProperties: string[]) =>
  ({ version, commit: 10 + version, logicalTime: start + version * 1000, definitionsVersion: 1, changedProperties, reportedSource: null })
const doc = (versions: unknown[], truncated = false) => ({ objectType: type, id, versions, truncated })
const history = [change(4, ["days", "revision"]), change(3, ["stage", "revision"]), change(2, ["days", "note", "revision"]), change(1, ["name", "days", "stage", "revision"])]
const event = (revision: number, from: string, to: string, label: string) => ({ id: "event-" + revision, version: 1, state: "", values: {
  record_ref: id, revision, actor_id: "user:sam", step_label: label, from_stage: from, to_stage: to, occurred_at: new Date(start + revision * 1000).toISOString() } })
const call = (revision: number, input: Record<string, unknown>, key = id, actor = "user:sam") =>
  ({ id: "leave.edit/" + revision, values: { actor, object: { objectType: type, key }, input: { ids: { event: "event-" + revision }, input } } })
const events = [event(4, "draft", "draft", "Edited"), event(3, "pending", "draft", "Withdraw"), event(2, "draft", "pending", "Edited"), event(1, "", "draft", "Created")]
const calls = [call(1, { name: "Mona", days: 3 }), call(2, { name: "Mona", days: 5, note: "Family" }), call(4, { name: "Mona", days: 9, note: "Family" })]
const now = appFields(fields, { name: "Mona", days: 9, note: "Family", stage: "draft" }, true, "en")
const text = appText(fields, "en")
const names = new Map([["user:sam", "Sam"]])
const values = (stop: { fields: { id: string; value: string; state: string }[] } | undefined) =>
  Object.fromEntries(stop!.fields.map(field => [field.id, field.state === "value" ? field.value : field.state]))

describe("record versions", () => {
  test("takes earlier values from the recorded change that wrote them", () => {
    const steps = appSteps(events, calls, id, 4, 4, text, names)
    const built = buildVersions(doc(history), type, id, 4, now, steps, "en")
    expect(built.stops.map(values)).toEqual([
      { name: "Mona", days: "3", note: "empty", stage: "Draft" },
      { name: "Mona", days: "5", note: "Family", stage: "Draft" },
      { name: "Mona", days: "5", note: "Family", stage: "Draft" },
      { name: "Mona", days: "9", note: "Family", stage: "Draft" },
    ])
    expect(built.stops.map(stop => [stop.version, stop.by, stop.step, stop.commit])).toEqual(
      [[1, "Sam", "Created", 11], [2, "Sam", "Edited", 12], [3, "Sam", "Withdraw", 13], [4, "Sam", "Edited", 14]])
    expect(built.stops[2]!.fields.map(field => field.touched)).toEqual([1, 2, 2, 3])
    expect(built).toMatchObject({ complete: true, named: true, partial: false })
  })

  test("never fills in a value nobody recorded", () => {
    const built = buildVersions(doc(history), type, id, 4, now, [], "en")
    expect(built.stops.map(values)).toEqual([
      { name: "Mona", days: "unknown", note: "empty", stage: "unknown" },
      { name: "Mona", days: "unknown", note: "Family", stage: "unknown" },
      { name: "Mona", days: "unknown", note: "Family", stage: "Draft" },
      { name: "Mona", days: "9", note: "Family", stage: "Draft" },
    ])
    expect(built).toMatchObject({ complete: false, named: false })
  })

  test("ignores calls for another record or person and steps recorded at another time", () => {
    const foreign = appSteps(events, [call(1, { days: 99 }, "LV-2"), call(2, { days: 98 }, id, "user:kim")], id, 4, 4, text, names)
    expect(buildVersions(doc(history), type, id, 4, now, foreign, "en").stops.map(stop => values(stop).days)).toEqual(["unknown", "unknown", "unknown", "9"])
    const late = appSteps(events, calls, id, 4, 4, text, names).map(step => ({ ...step, at: step.at + 1 }))
    expect(buildVersions(doc(history), type, id, 4, now, late, "en").stops.every(stop => stop.by === "" && stop.action === "")).toBe(true)
  })

  test("says a value is unknown rather than empty when earlier versions are cut off", () => {
    const built = buildVersions(doc(history.slice(0, 3), true), type, id, 4, now, [], "en")
    expect(built.stops[0]!.version).toBe(2)
    expect(values(buildVersions(doc(history.slice(0, 2), true), type, id, 4, now, [], "en").stops[0]).days).toBe("unknown")
    expect(built.truncated).toBe(true)
  })

  test("counts every changed field, however many there are", () => {
    const keys = Array.from({ length: 20 }, (_, index) => "f" + index)
    const many = keys.map(key => ({ id: key, label: key, kind: "text", value: "now", state: "value" as const }))
    const built = buildVersions(doc([change(2, keys), change(1, keys)]), type, id, 2, many, [], "en")
    expect(built.stops[0]!.fields.every(field => field.state === "unknown")).toBe(true)
  })

  test("shows only days to a reader with partial history", () => {
    const partial = { ...doc([]), partial: true, days: [{ day: 20574, changedProperties: ["days", "secret"], withheldProperties: ["secret"] }] }
    const built = buildVersions(partial, type, id, 4, now, appSteps(events, calls, id, 4, 4, text, names), "en")
    expect(built.stops).toEqual([])
    expect(built.days).toEqual([{ id: "20574", day: "1 May 2026", changed: "Days" }])
    expect(() => buildVersions({ ...partial, versions: history }, type, id, 4, now, [], "en")).toThrow()
  })

  test("refuses history that does not end at the open version or has a gap", () => {
    expect(() => buildVersions(doc(history), type, id, 5, now, [], "en")).toThrow("Record history changed")
    expect(() => buildVersions(doc([history[0], history[2]]), type, id, 4, now, [], "en")).toThrow("Record history changed")
  })

  test("keeps protected and technical fields out of every version", () => {
    const current = generatedFields({ facts: [{ id: "amount", label: "Amount", value: "Protected" }, { id: "hash", label: "Hash", value: "abc", technical: true }, { id: "due", label: "Due", value: "—" }] })
    expect(current.map(field => [field.id, field.state])).toEqual([["amount", "hidden"], ["due", "empty"]])
    const built = buildVersions(doc([change(2, ["amount"]), change(1, ["amount", "due"])]), type, id, 2, current, [], "en")
    expect(built.stops.every(stop => stop.fields[0]!.state === "hidden" && stop.fields[0]!.value === "")).toBe(true)
  })
})
