import { expect, test } from "bun:test"
import { flatRef, known, shown, valueRef } from "../exact/value-origin.ts"
import { dayChanges, fieldChanges, modelUses, sourceConcealed, sumShown } from "../exact/value-origin-work.ts"
import { readHistory } from "../exact/record-history.ts"
import type { GeneratedObject, MemberModel } from "../exact/generated-model.ts"

const line = (version: number, changedProperties: string[]) => ({ version, commit: version * 10, logicalTime: version * 1000, definitionsVersion: 1, changedProperties, reportedSource: null })
const history = readHistory({ objectType: "a.B", id: "x", truncated: false, versions: [line(3, ["note"]), line(2, ["amount"]), line(1, ["amount", "note"])] }, "a.B", "x", 3)
const at = (ms: number) => "t" + ms

test("a value reference survives the trip through the page and refuses malformed input", () => {
  const field = { kind: "field" as const, source: "page", type: "a.B", id: "x", field: "amount", asOf: { commit: 7, at: "2026-01-01" } }
  expect(valueRef(flatRef(field))).toEqual(field)
  const count = { kind: "count" as const, source: "page", metric: "state:open", asOf: null }
  expect(valueRef(flatRef(count))).toEqual(count)
  for (const bad of [null, {}, { ...flatRef(field), id: "" }, { ...flatRef(field), commit: -1 }, { ...flatRef(field), kind: "guess" }, { ...flatRef(field), field: "a\nb" }])
    expect(() => valueRef(bad)).toThrow()
})

test("only the latest change of a field carries the value shown, and nothing unknown is filled in", () => {
  const rows = fieldChanges(history, 3, ["amount"], shown("500"), undefined, at)
  expect(rows.map(row => row.version)).toEqual([2, 1])
  expect(rows[0]).toMatchObject({ after: shown("500"), before: known("unavailable"), who: known("unavailable"), why: known("unavailable") })
  expect(rows[1]).toMatchObject({ first: true, before: known("empty"), after: known("unavailable") })
  expect(fieldChanges(history, 4, ["amount"], shown("500"), undefined, at)[0]!.after).toEqual(known("unavailable"))
  expect(fieldChanges(history, 3, ["amount"], shown("500"), undefined, at, 10).map(row => row.version)).toEqual([1])
})

test("a total is only called a sum when the listed amounts add up exactly", () => {
  expect(sumShown(["$1,200.50", "$0.50"])).toBe("$1,201.00")
  expect(sumShown(["$5.00", "EUR\u00a03.00"])).toBe("EUR\u00a03.00 · $5.00")
  expect(sumShown(["12"])).toBeUndefined()
  expect(sumShown([])).toBeUndefined()
})

test("uses name the strongest way each action touches the field", () => {
  const object = { type: "a.B", fields: [{ key: "total", label: "Total", money: { currency: "currency", via: null } }], lifecycle: null } as unknown as GeneratedObject
  const action = (id: string, extra: object) => ({ id, label: id, bindings: [{ name: "b", mode: "pin", objectType: "a.B" }], input: [], parts: [], needs: [], writes: ["b"], limits: [], saved: [], separation: [], ...extra })
  const write = (property: string) => ({ binding: "b", property, input: property, value: null, calculated: false })
  const model = { actions: [action("a.edit", { saved: [write("currency")] }), action("a.touch", { saved: [write("note")] }), action("a.check", { needs: [{ binding: "b", property: "currency", other: null, value: "USD", not: false }] }),
    action("a.other", { bindings: [{ name: "b", mode: "pin", objectType: "a.C" }] })] } as unknown as MemberModel
  expect(modelUses(model, object, "currency").map(use => [use.id, use.how])).toEqual([["field-total", "currency"], ["action-a.check", "checks"], ["action-a.edit", "changes"]])
})

test("a history with skipped versions or only days is read without comment", () => {
  const sparse = readHistory({ objectType: "a.B", id: "x", truncated: false, versions: [line(5, ["amount"]), line(2, ["amount"])] }, "a.B", "x", 5)
  expect(fieldChanges(sparse, 5, ["amount"], shown("9"), undefined, at).map(row => [row.version, row.first])).toEqual([[5, false], [2, false]])
  const daily = readHistory({ objectType: "a.B", id: "x", truncated: false, partial: true, versions: [],
    days: [{ day: "2026-03-04", changedProperties: ["amount"], withheldProperties: ["cost"] }, { day: "2026-03-01", changedProperties: ["note"], withheldProperties: [] }] }, "a.B", "x", 5)
  const rows = dayChanges(daily, ["amount"], undefined, day => day)
  expect(rows.map(row => [row.at, row.fields, row.after.state])).toEqual([["2026-03-04", "", "unavailable"]])
  expect(JSON.stringify(rows)).not.toContain("cost")
  expect(dayChanges(daily, ["amount"], undefined, day => day, "2026-03-02")).toEqual([])
})

test("the newest change of each field decides whether its source can be shown", () => {
  const read = (rows: object[]) => readHistory({ objectType: "a.B", id: "x", truncated: false, versions: rows }, "a.B", "x", 3)
  const newest = read([{ ...line(3, ["amount"]), reportedSourceHidden: true }, line(1, ["amount", "note"])])
  expect([sourceConcealed(newest, ["amount"]), sourceConcealed(newest, ["note"]), sourceConcealed(newest, ["note", "amount"])]).toEqual([true, false, true])
  expect(sourceConcealed(read([line(3, ["amount"]), { ...line(1, ["amount"]), reportedSourceHidden: true }]), ["amount"])).toBe(false)
})
