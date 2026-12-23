import type { Comparison } from "../exact/blueprint.ts"
import { modelRole } from "../exact/blueprint.ts"
import { phraseBook } from "../exact/phrase.ts"
import { displayValue, storedValue } from "../exact/record-model.ts"
import { matchesRecord, recordsAdapter } from "../exact/records.ts"
import { messages } from "../exact/work-ar.ts"
import type { WorkContext } from "../exact/work-items.ts"
import { starterModel } from "./model-source.ts"
import { makeDesign } from "./studio-project.ts"

const app = makeDesign("records", "Site visits", "People", "site-visits")
app.model = starterModel("Name", false)
const role = app.model.roles[0]!, stage = app.model.initial
app.model.fields.push({ key: "floor", label: "Floor", kind: "int", required: true }, { key: "urgent", label: "Urgent", kind: "bool", required: true },
  { key: "note", label: "Note", kind: "text", required: false, nullable: true }, { key: "due", label: "Due", kind: "date", required: false, nullable: true })
const options: Record<string, { test: Comparison; values: unknown[] }> = {
  floor: { test: { field: "floor", operator: "ge", value: "1" }, values: [0, -1200, 3, undefined] },
  urgent: { test: { field: "urgent", operator: "eq", value: "true" }, values: [false, true, undefined] },
  note: { test: { field: "note", operator: "eq", value: "go" }, values: [null, "Wait. Ask Sam, then go", "“quoted”", "long ".repeat(20), "go", undefined] },
  due: { test: { field: "due", operator: "ne", value: "2026-01-01" }, values: [null, "2026-01-01", "2026-01-02", undefined] },
}
const keys = Object.keys(options), fields = app.model.fields, known = { names: new Set<string>(), labels: { Floor: "الطابق", Urgent: "عاجل", Note: "ملاحظة", Due: "الاستحقاق" } }
const say = phraseBook(messages), problems = new Set<string>()
const mixes = keys.reduce<Record<string, unknown>[]>((rows, key) => rows.flatMap(row => options[key]!.values.map(value => ({ ...row, [key]: value }))), [{}])
let count = 0
for (let mask = 1; mask < 2 ** keys.length; mask++) {
  const used = keys.filter((_, at) => mask & 2 ** at), when = used.map(key => options[key]!.test)
  app.model.steps = [{ key: "submit", label: "Submit", from: stage, to: "sent", role: role.key, independent: false, when }]
  const rows = mixes.filter(row => keys.every(key => used.includes(key) || row[key] === options[key]!.values[0])).map((mix, at) => ({ id: "r" + at, version: 1, state: "",
    values: Object.fromEntries(Object.entries({ ...mix, name: "North", stage, revision: 1, created_by: "user:kim", updated_by: "user:kim" }).filter(([, value]) => value !== undefined)) as Record<string, unknown> }))
  const context = { actor: "user:sam", locale: "en", roles: [modelRole(app, role.key)], read: async () => rows } as unknown as WorkContext
  for (const item of (await recordsAdapter(app).load(context)).rows) {
    const values = rows.find(row => row.id === item.id)!.values, open = when.every(test => matchesRecord(fields, values, test)), first = when.find(test => !matchesRecord(fields, values, test, true))
    const about = JSON.stringify(values) + " → " + item.reason, field = fields.find(field => field.key === first?.field)
    count++
    if (open !== item.offers.some(offer => offer.id === "submit")) problems.add("Offered and open differ: " + about)
    if (open) continue
    if (item.reason === "Optional actions are available.") problems.add("No reason: " + about)
    if (field && values[field.key] === undefined ? item.reason !== "Not available right now." : field && !item.reason.includes("“" + field.label + "”")) problems.add("Wrong field: " + about)
    for (const field of fields) if (values[field.key] === undefined && used.includes(field.key) && item.reason.includes(field.label)) problems.add("Names a value that is not shared: " + about)
    const shown = field && values[field.key] !== undefined ? displayValue(field, storedValue(field, values[field.key])) : ""
    if (field?.kind === "int" && shown && !item.reason.includes(" is " + shown + ".")) problems.add("Value missing: " + about)
    if (used.includes("due") && values.due === null && item.reason !== "Not available right now." && !item.reason.endsWith("Enter “Due” first.")) problems.add("Missing date not named: " + about)
    const arabic = say(item.reason, known).replace(shown, "")
    if (/[A-Za-z]/.test(arabic)) problems.add("Not in Arabic: " + about + " → " + arabic)
  }
}
if (problems.size) throw Error([...problems].slice(0, 12).join("\n") + "\n" + problems.size + " problems")
console.log(`A closed step names what closes it, in both languages: ${count} records.`)
