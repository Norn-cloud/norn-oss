import { fieldNames, fieldShapes, fieldStops, newFields, storedText, type FieldStop } from "./studio-field-stops.ts"

type Field = { kind: string; required: boolean }
type Shape = { fields: Record<string, Field>; unique: string[][] }
let seed = 7
const pick = (count: number) => { seed = seed * 48271 % 2147483647; return seed % count }
const ids = ["phone", "email", "code", "note"], kinds = ["text", "int"]
const drawn = (): Shape => {
  const own = ids.filter(() => pick(4)), fields = Object.fromEntries(own.map(id => [id, { kind: kinds[pick(2)]!, required: !pick(2) }]))
  return { fields, unique: [["code"], ["phone", "email"]].filter(unique => unique.every(id => own.includes(id)) && pick(2)) }
}
const built = ({ fields, unique }: Shape) => fieldShapes([{ kind: "entity", payload: { objectType: { name: "desk.Note", identity: unique.map((properties, at) => ({ name: "unique_" + at, properties })),
  properties: Object.entries(fields).map(([id, field]) => ({ id, type: { kind: field.kind }, constraints: field.required ? {} : { nullable: true } })) } } }])

type Table = { columns: Record<string, Field>; unique: string[][] }
const kept = (table: Table, shape: Shape): Table => ({ columns: { ...shape.fields, ...table.columns }, unique: [...table.unique, ...shape.unique] })
const holds = (table: Table, before: Shape, now: Shape) => Object.keys(now.fields).every(id => !table.columns[id] || !!before.fields[id]) && Object.entries(table.columns).every(([id, was]) => { const field = now.fields[id]; return field ? field.kind === was.kind && (field.required || !was.required) : !was.required })
  && table.unique.every(unique => unique.some(id => !now.fields[id]) || now.unique.some(own => own.every(id => unique.includes(id))))
const same = (before: Shape, after: Shape) => Object.entries(after.fields).every(([id, field]) => { const was = before.fields[id]; return !was || was.kind === field.kind && (was.required || !field.required) })

const seen = new Map<FieldStop["kind"], number>()
let passed = 0
for (let round = 0; round < 6000; round++) {
  const history: Shape[] = [drawn()]
  let table = kept({ columns: {}, unique: [] }, history[0]!)
  for (let step = 0; step < 4; step++) {
    const before = history.at(-1)!, after = drawn()
    if (!same(before, after)) continue
    const old = built(before), now = built(after), stops = fieldStops(old, now, newFields(old, now) ? history.slice(0, -1).map(built) : [])
    for (const { kind } of stops) seen.set(kind, (seen.get(kind) ?? 0) + 1)
    if (stops.length) continue
    if (!holds(table, before, after)) throw Error("A release the store cannot follow went through: " + JSON.stringify([history, after]))
    passed++
    table = kept(table, after)
    history.push(after)
  }
  const last = built(history.at(-1)!)
  if (fieldStops(last, last, history.map(built)).length) throw Error("An unchanged model was stopped.")
}
for (const kind of ["removed", "optional", "repeated", "again"] as const) if (!seen.get(kind)) throw Error("No sample was stopped for: " + kind)
const text = { kind: "text", required: false }, held = built({ fields: { phone: text }, unique: [] }), bare = built({ fields: {}, unique: [] })
for (const kind of kinds) if (fieldStops(bare, built({ fields: { phone: { kind, required: false } }, unique: [] }), [held])[0]?.kind !== "again") throw Error("A returning field was let through as " + kind + ".")
const names = fieldNames([], []), number = built({ fields: { phone: { kind: "int", required: false } }, unique: [] }), must = built({ fields: { phone: { kind: "text", required: true } }, unique: [] })
for (const [before, after, filled, wanted] of [
  [held, bare, true, "“Phone” can’t be removed while “Note” has records."],
  [held, bare, false, undefined],
  [held, number, false, "“Phone” can’t change its type after it is published. Add a new field instead."],
  [bare, must, true, "“Phone” can’t be required while “Note” has records without it."],
  [held, must, true, "“Phone” can’t be required while “Note” has records without it."],
  [held, bare, undefined, "“Phone” can’t be removed while “Note” has records."],
  [held, held, true, undefined],
] as const) {
  const found = (await storedText(before, after, names, async () => filled))?.text
  if (found !== wanted) throw Error("The engine’s refusal was answered with “" + found + "” instead of “" + wanted + "”.")
}
console.log("Field changes follow the store: " + passed + " releases let through, " + [...seen].map(([kind, count]) => count + " " + kind).join(", ") + " stopped.")
