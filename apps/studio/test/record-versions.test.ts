import { describe, expect, test } from "bun:test"
import { appFields, appSteps, buildVersions, generatedFields } from "../exact/record-versions.ts"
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
const events = [event(4, "draft", "draft", "Edited"), event(3, "pending", "draft", "Withdraw"), event(2, "draft", "pending", "Edited"), event(1, "", "draft", "Created")]
const now = appFields(fields, { name: "Mona", days: 9, note: "Family", stage: "draft" }, true, "en")
const names = new Map([["user:sam", "Sam"]])
const values = (stop: { fields: { id: string; value: string; state: string }[] } | undefined) =>
  Object.fromEntries(stop!.fields.map(field => [field.id, field.state === "value" ? field.value : field.state]))

describe("record versions", () => {
  test("takes each stage and person from the step recorded at that version", () => {
    const built = buildVersions(doc(history), type, id, 4, now, appSteps(events, id, 4, 4, names), "en")
    expect(built.stops.map(values)).toEqual([
      { name: "Mona", days: "unknown", note: "empty", stage: "Draft" },
      { name: "Mona", days: "unknown", note: "Family", stage: "Draft" },
      { name: "Mona", days: "unknown", note: "Family", stage: "Draft" },
      { name: "Mona", days: "9", note: "Family", stage: "Draft" },
    ])
    expect(built.stops.map(stop => [stop.version, stop.by, stop.step, stop.commit])).toEqual(
      [[1, "Sam", "Created", 11], [2, "Sam", "Edited", 12], [3, "Sam", "Withdrawn", 13], [4, "Sam", "Edited", 14]])
    expect(built.stops[2]!.fields.map(field => field.touched)).toEqual([2, 2, 3, 1])
    expect(built.stops[0]!.fields.map(field => field.id)).toEqual(["days", "note", "stage", "name"])
    expect(built).toMatchObject({ complete: false, named: true, partial: false })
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

  test("ignores steps of another record or recorded at another time", () => {
    const late = appSteps(events, id, 4, 4, names).map(step => ({ ...step, at: step.at + 1 }))
    for (const steps of [late, appSteps(events, "LV-2", 4, 4, names)])
      expect(buildVersions(doc(history), type, id, 4, now, steps, "en").stops.every(stop => stop.by === "" && stop.step === "")).toBe(true)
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
    const partial = { ...doc([]), partial: true, days: [{ day: "2026-05-01", changedProperties: ["days", "secret"], withheldProperties: ["secret"] }] }
    const built = buildVersions(partial, type, id, 4, now, appSteps(events, id, 4, 4, names), "en")
    expect(built.stops).toEqual([])
    expect(built.days).toEqual([{ id: "2026-05-01", day: "1 May 2026", changed: "Days" }])
    expect(() => buildVersions({ ...partial, versions: history }, type, id, 4, now, [], "en")).toThrow()
  })

  test("gives one stop to each returned row and keeps values no later row changed", () => {
    const built = buildVersions(doc([history[0], history[2], history[3]]), type, id, 4, now, appSteps(events, id, 4, 4, names), "en")
    expect(built.stops.map(stop => [stop.position, stop.step])).toEqual([[1, "Created"], [2, "Edited"], [3, "Edited"]])
    expect(built.stops.map(values)).toEqual([
      { name: "Mona", days: "unknown", note: "empty", stage: "Draft" },
      { name: "Mona", days: "unknown", note: "Family", stage: "Draft" },
      { name: "Mona", days: "9", note: "Family", stage: "Draft" },
    ])
    expect(built.stops[2]!.fields.map(field => field.touched)).toEqual([3, 2, 1, 1])
  })

  test("shows current values at the newest row when the record has moved on", () => {
    const built = buildVersions(doc(history.slice(2)), type, id, 6, now, [], "en")
    expect(built.stops).toHaveLength(2)
    expect(values(built.stops[1])).toEqual({ name: "Mona", days: "9", note: "Family", stage: "Draft" })
    expect(values(built.stops[0])).toEqual({ name: "Mona", days: "unknown", note: "empty", stage: "Draft" })
  })

  test("depends only on the rows and their changes, not on how versions are numbered", () => {
    const rows = [change(3, ["days"]), change(2, ["days", "note"]), change(1, ["name", "days", "note"])]
    const numbered = (versions: number[], newest: number) => buildVersions(doc(rows.map((row, index) => ({ ...row, version: versions[index]! }))), type, id, newest, now, [], "en")
      .stops.map(({ version: _version, ...stop }) => stop)
    expect(numbered([9, 4, 1], 12)).toEqual(numbered([3, 2, 1], 3))
  })

  test("names stages and steps in the reader's language when the model has words for them", () => {
    const words = { stages: { draft: "مسودة", pending: "بانتظار الموافقة" }, labels: { submit: "إرسال للموافقة", create: "طلب جديد" } }
    const [sent, made] = [event(2, "draft", "pending", "Send for approval"), event(1, "", "draft", "Created")]
      .map((row, at) => ({ ...row, values: { ...row.values, step_key: at ? "create" : "submit" } }))
    expect(appSteps([sent!, made!], id, 2, 2, names, words).map(step => [step.label, step.from, step.to]))
      .toEqual([["إرسال للموافقة", "مسودة", "بانتظار الموافقة"], ["Created", "", "مسودة"]])
  })

  test("accepts a record with no changes to show", () => {
    expect(buildVersions(doc([], true), type, id, 4, now, [], "en")).toMatchObject({ stops: [], days: [], partial: false, truncated: true })
  })

  test("keeps the seconds of a version for its full time", () => {
    const built = buildVersions(doc([{ ...history[2], logicalTime: start + 90_000 }, { ...history[3], logicalTime: start + 80_000 }]), type, id, 2, now, [], "en")
    expect(built.stops.map(stop => [stop.at, stop.moment])).toEqual([["1 May 2026, 09:01 UTC", "1 May 2026, 09:01:20 UTC"], ["1 May 2026, 09:01 UTC", "1 May 2026, 09:01:30 UTC"]])
    expect(buildVersions(doc([{ ...history[2], logicalTime: start + 90_000 }, history[3]]), type, id, 2, now, [], "en").stops.map(stop => stop.at))
      .toEqual(["1 May 2026, 09:00 UTC", "1 May 2026, 09:01 UTC"])
  })

  test("refuses rows out of order or newer than the open version", () => {
    for (const rows of [history, [history[1], history[0]], [history[2], history[2]]])
      expect(() => buildVersions(doc(rows), type, id, 3, now, [], "en")).toThrow("Record history changed")
  })

  test("keeps protected and technical fields out of every version", () => {
    const current = generatedFields({ facts: [{ id: "amount", label: "Amount", value: "Protected" }, { id: "hash", label: "Hash", value: "abc", technical: true }, { id: "due", label: "Due", value: "—" }] })
    expect(current.map(field => [field.id, field.state])).toEqual([["amount", "hidden"], ["due", "empty"]])
    const built = buildVersions(doc([change(2, ["amount"]), change(1, ["amount", "due"])]), type, id, 2, current, [], "en")
    expect(built.stops.every(stop => stop.fields[0]!.state === "hidden" && stop.fields[0]!.value === "")).toBe(true)
  })
})
