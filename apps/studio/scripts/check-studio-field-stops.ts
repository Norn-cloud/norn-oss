import type { IrType } from "../exact/work-form.ts"
import { fieldNames, fieldShapes, fieldStops, newFields, storedText, type FieldStop } from "./studio-field-stops.ts"

type Field = { type: IrType; required: boolean }
type Shape = { fields: Record<string, Field>; unique: string[][] }
let seed = 7
const pick = (count: number) => { seed = seed * 48271 % 2147483647; return seed % count }
const ids = ["phone", "email", "code", "note"], types: IrType[] = [
  { kind: "text", maxBytes: 3 }, { kind: "text", maxBytes: 12 }, { kind: "int", lo: 0, hi: 9 }, { kind: "int", lo: -5, hi: 9 }, { kind: "int", lo: 0, hi: 90 }, { kind: "date" }, { kind: "bool" },
  { kind: "enum", values: ["new", "paid"] }, { kind: "enum", values: ["paid", "new", "sent"] }, { kind: "enum", values: ["new"] },
  { kind: "decimal", scale: 0, lo: "0", hi: "10" }, { kind: "decimal", scale: 2, lo: "0.00", hi: "10.00" }, { kind: "decimal", scale: 2, lo: "-0.50", hi: "10.05" },
  { kind: "list", maxLen: 1, elem: { kind: "int", lo: 0, hi: 9 } }, { kind: "list", maxLen: 2, elem: { kind: "option", inner: { kind: "int", lo: 0, hi: 90 } } },
  { kind: "record", members: { day: { kind: "date" } } }, { kind: "record", members: { day: { kind: "option", inner: { kind: "date" } } } },
  { kind: "record", members: { day: { kind: "text", maxBytes: 12 } } },
]
const simple: unknown[] = ["", "abc", "paid", "new", "sent", "2026-12-23", "party number", 0, 9, -5, 90, 1.5, 10, 10.05, -0.5, true]
const probes: unknown[] = [...simple, [], [9], [90], [null], [9, 9], { day: "2026-12-23" }, { day: null }, { day: "party 1" }]
const fits = (type: IrType, value: unknown): boolean => {
  switch (type.kind) {
    case "option": return value === null || fits(type.inner, value)
    case "text": return typeof value === "string" && value.length <= (type.maxBytes ?? Infinity)
    case "date": return typeof value === "string" && /^\d{4}-\d\d-\d\d$/.test(value)
    case "bool": return typeof value === "boolean"
    case "enum": return type.values.includes(String(value))
    case "int": return Number.isInteger(value) && Number(value) >= Number(type.lo) && Number(value) <= Number(type.hi)
    case "decimal": return typeof value === "number" && value >= Number(type.lo) && value <= Number(type.hi) && Number.isInteger(value * 10 ** type.scale)
    case "list": return Array.isArray(value) && value.length <= (type.maxLen ?? Infinity) && value.every(item => fits(type.elem, item))
    case "record": return !!value && typeof value === "object" && !Array.isArray(value) && Object.entries(type.members).every(([id, member]) => fits(member, (value as Record<string, unknown>)[id]))
    default: throw Error("No sample values for " + type.kind)
  }
}
const kindsOf = (type: IrType): string => type.kind === "option" ? kindsOf(type.inner) : type.kind === "list" ? "list " + kindsOf(type.elem) : type.kind === "record" ? "record " + Object.entries(type.members).map(([id, member]) => id + " " + kindsOf(member)).join() : type.kind
const keeps = (before: IrType, now: IrType) => probes.every(value => !fits(before, value) || fits(now, value))
const drawn = (): Shape => {
  const own = ids.filter(() => pick(4)), fields = Object.fromEntries(own.map(id => [id, { type: types[pick(types.length)]!, required: !pick(2) }]))
  return { fields, unique: [["code"], ["phone", "email"]].filter(unique => unique.every(id => own.includes(id)) && pick(2)) }
}
const built = ({ fields, unique }: Shape) => fieldShapes([{ kind: "entity", payload: { objectType: { name: "desk.Note", identity: unique.map((properties, at) => ({ name: "unique_" + at, properties })),
  properties: Object.entries(fields).map(([id, field]) => ({ id, type: { kind: field.type.kind }, constraints: field.required ? {} : { nullable: true } })) },
  extensions: { "norn.v2/1.0.0": { object: { properties: Object.fromEntries(Object.entries(fields).map(([id, { type, required }]) => [id, { type: required ? type : { kind: "option", inner: type } }])) } } } } }])

type Table = { columns: Record<string, Field>; unique: string[][] }
const kept = (table: Table, shape: Shape): Table => ({ columns: { ...shape.fields, ...table.columns }, unique: [...table.unique, ...shape.unique] })
const holds = (table: Table, before: Shape, now: Shape) => Object.keys(now.fields).every(id => !table.columns[id] || !!before.fields[id]) && Object.entries(table.columns).every(([id, was]) => { const field = now.fields[id]; return field ? kindsOf(field.type) === kindsOf(was.type) && keeps(was.type, field.type) && (field.required || !was.required) : !was.required })
  && table.unique.every(unique => unique.some(id => !now.fields[id]) || now.unique.some(own => own.every(id => unique.includes(id))))
const same = (before: Shape, after: Shape) => Object.entries(after.fields).every(([id, field]) => { const was = before.fields[id]; return !was || was.required || !field.required })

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
for (const kind of ["removed", "optional", "changed", "fewer", "narrower", "repeated", "again"] as const) if (!seen.get(kind)) throw Error("No sample was stopped for: " + kind)
const text = { type: types[1]!, required: false }, held = built({ fields: { phone: text }, unique: [] }), bare = built({ fields: {}, unique: [] })
for (const type of types) if (fieldStops(bare, built({ fields: { phone: { type, required: false } }, unique: [] }), [held])[0]?.kind !== "again") throw Error("A returning field was let through as " + type.kind + ".")
for (const from of types) for (const to of types) {
  const single = (type: IrType) => built({ fields: { phone: { type, required: true } }, unique: [] }), stop = fieldStops(single(from), single(to), [])[0]
  if (!!stop !== !(kindsOf(from) === kindsOf(to) && keeps(from, to))) throw Error("A change from " + JSON.stringify(from) + " to " + JSON.stringify(to) + " was answered with " + (stop?.kind ?? "nothing") + ".")
}
for (let round = 0; round < 6000; round++) {
  const before = drawn(), after = drawn(), stopped = fieldStops(built(before), built(after), [], true).map(stop => stop.kind + " " + stop.fields.join()).sort().join()
  const unfit = fieldStops(built(before), built(after), []).filter(stop => ["changed", "fewer", "narrower"].includes(stop.kind)).map(stop => stop.kind + " " + stop.fields.join()).sort().join()
  const lost = Object.entries(before.fields).some(([id, was]) => { const now = after.fields[id]; return !!now && !(kindsOf(was.type) === kindsOf(now.type) && keeps(was.type, now.type)) })
  if (stopped !== unfit || !!stopped !== lost) throw Error("With an engine that follows table rules, only values that no longer fit may stop a release.")
}
const names = fieldNames([], []), number = built({ fields: { phone: { type: types[2]!, required: false } }, unique: [] }), must = built({ fields: { phone: { type: types[1]!, required: true } }, unique: [] }), moved = built({ fields: { email: { type: types[1]!, required: true } }, unique: [] })
for (const [before, after, filled, wanted] of [
  [held, bare, true, "“Phone” can’t be removed while “Note” has records."],
  [held, bare, false, undefined],
  [held, number, false, "“Phone” can’t change its type after it is published. Add a new field instead."],
  [bare, must, true, "“Phone” can’t be required while “Note” has records without it."],
  [held, must, true, "“Phone” can’t be required while “Note” has records without it."],
  [held, bare, undefined, "“Phone” can’t be removed while “Note” has records."],
  [held, moved, undefined, "“Phone” can’t be removed while “Note” has records."],
  [held, held, true, undefined],
] as const) {
  const found = (await storedText(before, after, names, async () => filled))?.text
  if (found !== wanted) throw Error("The engine’s refusal was answered with “" + found + "” instead of “" + wanted + "”.")
}
console.log("Field changes follow the store: " + passed + " releases let through, " + [...seen].map(([kind, count]) => count + " " + kind).join(", ") + " stopped.")
