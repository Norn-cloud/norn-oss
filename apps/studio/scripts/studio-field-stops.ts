import type { Blueprint } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { fieldLabel, projectModel } from "../exact/generated-model.ts"
import type { IrType } from "../exact/work-form.ts"

type Dict = Record<string, unknown>
type Field = { type: IrType; required: boolean }
export type FieldShapes = Map<string, { type: string; fields: Map<string, Field>; unique: string[][] }>
export type FieldStop = { kind: "removed" | "optional" | "changed" | "fewer" | "narrower" | "repeated" | "again"; type: string; fields: string[]; choices?: string[] }

const dict = (value: unknown): Dict => value && typeof value === "object" && !Array.isArray(value) ? value as Dict : {}
const list = (value: unknown) => Array.isArray(value) ? value.map(dict) : []

const plain = (type: IrType): Exclude<IrType, { kind: "option" }> => type.kind === "option" ? plain(type.inner) : type
const digits = 40
const scaled = (value: string | number) => {
  const [whole = "0", part = ""] = String(value).replace("-", "").split("."), size = BigInt(whole + part.padEnd(digits, "0"))
  return String(value).startsWith("-") ? -size : size
}
const less = (now?: string | number, was?: string | number) => now !== undefined && (was === undefined || scaled(now) < scaled(was))
const more = (now?: string | number, was?: string | number) => now !== undefined && (was === undefined || scaled(now) > scaled(was))
type Found = Pick<FieldStop, "kind" | "choices"> | undefined
const tight = (yes: boolean): Found => yes ? { kind: "narrower" } : undefined
const inside = (from: IrType, to: IrType): Found => narrowed(from, to) ?? tight(from.kind === "option" && to.kind !== "option")

function narrowed(from: IrType, to: IrType): Found {
  const was = plain(from), now = plain(to)
  if (was.kind === "text" && now.kind === "text") return tight(less(now.maxBytes, was.maxBytes))
  if (was.kind === "int" && now.kind === "int") return tight(less(now.hi, was.hi) || more(now.lo, was.lo))
  if (was.kind === "decimal" && now.kind === "decimal") return tight(less(now.hi, was.hi) || more(now.lo, was.lo) || now.scale < was.scale)
  if (was.kind === "quantity" && now.kind === "quantity") return was.unit.system === now.unit.system && was.unit.code === now.unit.code ? narrowed({ kind: "decimal", ...was.amount }, { kind: "decimal", ...now.amount }) : { kind: "changed" }
  if (was.kind === "enum" && now.kind === "enum") {
    const choices = was.values.filter(value => !now.values.includes(value))
    return choices.length ? { kind: "fewer", choices } : undefined
  }
  if (was.kind === "list" && now.kind === "list") return tight(less(now.maxLen, was.maxLen)) ?? inside(was.elem, now.elem)
  if (was.kind === "record" && now.kind === "record") {
    const members = Object.entries(was.members)
    if (members.length !== Object.keys(now.members).length || members.some(([id]) => !now.members[id])) return { kind: "changed" }
    for (const [id, member] of members) {
      const found = inside(member, now.members[id]!)
      if (found) return found
    }
    return undefined
  }
  return was.kind === now.kind ? undefined : { kind: "changed" }
}

export function fieldShapes(artifacts: readonly unknown[]): FieldShapes {
  return new Map(artifacts.flatMap(raw => {
    const own = dict(raw), artifact = own.artifact ? dict(own.artifact) : own, object = dict(dict(artifact.payload).objectType)
    if (artifact.kind !== "entity" || typeof object.name !== "string") return []
    const typed = dict(dict(dict(dict(dict(artifact.payload).extensions)["norn.v2/1.0.0"]).object).properties)
    const fields = new Map(list(object.properties).map(item => [String(item.id), { type: plain(dict(typed[String(item.id)]).type as IrType), required: dict(item.constraints).nullable !== true }]))
    const unique = list(object.identity).map(item => Array.isArray(item.properties) ? item.properties.map(String) : [])
    return [[object.name, { type: object.name, fields, unique }]]
  }))
}

export const newFields = (before: FieldShapes, after: FieldShapes) => [...after.values()].some(({ type, fields }) => { const old = before.get(type)?.fields; return !!old && [...fields.keys()].some(id => !old.has(id)) })

export function fieldStops(before: FieldShapes, after: FieldShapes, earlier: readonly FieldShapes[]): FieldStop[] {
  return [...before.values()].flatMap(({ type, fields, unique }) => {
    const next = after.get(type)
    if (!next) return []
    const held = [...fields].filter(([, field]) => field.required)
    const lost = (kind: FieldStop["kind"], ids: string[]) => ids.map((id): FieldStop => ({ kind, type, fields: [id] }))
    return [
      ...lost("removed", held.flatMap(([id]) => next.fields.has(id) ? [] : [id])),
      ...lost("optional", held.flatMap(([id]) => next.fields.get(id)?.required === false ? [id] : [])),
      ...[...fields].flatMap(([id, field]): FieldStop[] => { const now = next.fields.get(id), found = now && narrowed(field.type, now.type); return found ? [{ ...found, type, fields: [id] }] : [] }),
      ...unique.flatMap((ids): FieldStop[] => ids.every(id => next.fields.has(id)) && !next.unique.some(now => now.every(id => ids.includes(id))) ? [{ kind: "repeated", type, fields: ids }] : []),
      ...lost("again", [...next.fields.keys()].filter(id => !fields.has(id) && earlier.some(version => version.get(type)?.fields.has(id)))),
    ]
  })
}

export type Names = { object: (type: string) => string; field: (type: string, id: string) => string; choice: (type: string, id: string, value: string) => string }

export function fieldNames(projects: readonly Pick<Blueprint, "objects">[], artifacts: readonly unknown[]): Names {
  const { objects } = projectModel(artifacts)
  const drafted = (type: string) => projects.flatMap(project => project.objects.filter(object => modelNamespace(object) + ".Record" === type))
  return {
    object: type => drafted(type)[0]?.name ?? objects.find(item => item.type === type)?.label ?? type.split(".").at(-1)!,
    field: (type, id) => drafted(type).flatMap(object => object.model.fields).find(field => field.key === id)?.label
      ?? objects.filter(item => item.type === type).flatMap(item => item.fields).find(item => item.key === id)?.label ?? fieldLabel(id),
    choice: (type, id, value) => objects.filter(item => item.type === type).flatMap(item => item.fields).find(item => item.key === id)?.values[value] ?? fieldLabel(value),
  }
}

const listed = ({ type, fields }: FieldStop, names: Names) => fields.map(id => names.field(type, id)).join(", ")
const chosen = ({ type, fields, choices = [] }: FieldStop, names: Names) => choices.map(value => names.choice(type, fields[0]!, value)).join(", ")

export function stopText(stop: FieldStop, names: Names): string {
  const { kind } = stop, field = "“" + listed(stop, names) + "”"
  return kind === "removed" ? field + " can’t be removed yet. Publishing this would stop new records from being saved."
    : kind === "optional" ? field + " can’t be made optional yet. Publishing this would stop records without it from being saved."
    : kind === "changed" ? field + " can’t change its type after it is published. Add a new field instead."
    : kind === "fewer" ? field + " can’t lose choices after it is published: " + chosen(stop, names) + "."
    : kind === "narrower" ? field + " can’t get a narrower limit after it is published."
    : kind === "repeated" ? field + " can’t allow duplicates yet. After publishing, repeated values would still be refused."
    : field + " can’t be added back yet, because an earlier release already had it. Add the field under another name."
}
