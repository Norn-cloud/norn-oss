import type { Blueprint } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { fieldLabel, projectModel } from "../exact/generated-model.ts"
import type { Entry } from "../exact/studio-view.ts"
import { told } from "./studio-told.ts"

type Dict = Record<string, unknown>
type Field = { kind: string; required: boolean }
export type FieldShapes = Map<string, { type: string; fields: Map<string, Field>; unique: string[][] }>
export type FieldStop = { kind: "removed" | "optional" | "repeated" | "again"; type: string; fields: string[] }

const dict = (value: unknown): Dict => value && typeof value === "object" && !Array.isArray(value) ? value as Dict : {}
const list = (value: unknown) => Array.isArray(value) ? value.map(dict) : []

export function fieldShapes(artifacts: readonly unknown[]): FieldShapes {
  return new Map(artifacts.flatMap(raw => {
    const own = dict(raw), artifact = own.artifact ? dict(own.artifact) : own, object = dict(dict(artifact.payload).objectType)
    if (artifact.kind !== "entity" || typeof object.name !== "string") return []
    const fields = new Map(list(object.properties).map(item => [String(item.id), { kind: String(dict(item.type).kind), required: dict(item.constraints).nullable !== true }]))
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
      ...unique.flatMap((ids): FieldStop[] => ids.every(id => next.fields.has(id)) && !next.unique.some(now => now.every(id => ids.includes(id))) ? [{ kind: "repeated", type, fields: ids }] : []),
      ...lost("again", [...next.fields.keys()].filter(id => !fields.has(id) && earlier.some(version => version.get(type)?.fields.has(id)))),
    ]
  })
}

export type Names = { object: (type: string) => string; field: (type: string, id: string) => string }

export function fieldNames(projects: readonly Pick<Blueprint, "objects">[], artifacts: readonly unknown[]): Names {
  const { objects } = projectModel(artifacts)
  const drafted = (type: string) => projects.flatMap(project => project.objects.filter(object => modelNamespace(object) + ".Record" === type))
  return {
    object: type => drafted(type)[0]?.name ?? objects.find(item => item.type === type)?.label ?? type.split(".").at(-1)!,
    field: (type, id) => drafted(type).flatMap(object => object.model.fields).find(field => field.key === id)?.label
      ?? objects.filter(item => item.type === type).flatMap(item => item.fields).find(item => item.key === id)?.label ?? fieldLabel(id),
  }
}

const listed = ({ type, fields }: FieldStop, names: Names) => fields.map(id => names.field(type, id)).join(", ")

export function lastingText(change: FieldStop, names: Names, lasting: boolean): string {
  const field = listed(change, names)
  return change.kind === "again" ? told("Removing “{field}” can’t be undone yet.", { field })
    : change.kind === "removed" ? lasting ? told("Adding “{field}” can’t be undone yet.", { field }) : told("Adding “{field}” as required can’t be undone yet. Make it optional if you may want to remove it later.", { field })
    : change.kind === "optional" ? told("Making “{field}” required can’t be undone yet.", { field })
    : told("Refusing duplicates of “{field}” can’t be undone yet.", { field })
}

export function stopText(stop: FieldStop, names: Names): string {
  const { kind } = stop, field = listed(stop, names)
  return kind === "removed" ? told("“{field}” can’t be removed yet. Publishing this would stop new records from being saved.", { field })
    : kind === "optional" ? told("“{field}” can’t be made optional yet. Publishing this would stop records without it from being saved.", { field })
    : kind === "repeated" ? told("“{field}” can’t allow duplicates yet. After publishing, repeated values would still be refused.", { field })
    : told("“{field}” can’t be added back yet, because an earlier release already had it. Add the field under another name.", { field })
}

export async function storedText(before: FieldShapes, after: FieldShapes, names: Names, filled: (type: string) => Promise<boolean | undefined>): Promise<{ text: string; type: string; fields: string[] } | undefined> {
  const types = [...before.values()].flatMap(({ type, fields }) => { const now = after.get(type)?.fields; return now ? [{ type, fields, now }] : [] })
  const said = (type: string, ids: string[]) => ({ field: ids.map(id => names.field(type, id)).join(", "), object: names.object(type) })
  const gone = types.flatMap(({ type, fields, now }) => { const ids = [...fields.keys()].filter(id => !now.has(id)); return ids.length ? [{ type, fields: ids, text: () => told("“{field}” can’t be removed while “{object}” has records.", said(type, ids)) }] : [] })
  const wanted = types.flatMap(({ type, fields, now }) => { const ids = [...now].filter(([id, field]) => field.required && !fields.get(id)?.required).map(([id]) => id); return ids.length ? [{ type, fields: ids, text: () => told("“{field}” can’t be required while “{object}” has records without it.", said(type, ids)) }] : [] })
  const changed = types.flatMap(({ type, fields, now }) => { const ids = [...fields].filter(([id, field]) => now.has(id) && now.get(id)!.kind !== field.kind).map(([id]) => id); return ids.length ? [{ type, fields: ids, text: () => told("“{field}” can’t change its type after it is published. Add a new field instead.", { field: said(type, ids).field }) }] : [] })
  const answer = ({ type, fields, text }: (typeof gone)[number]) => ({ type, fields, text: text() })
  const unknown: typeof gone = []
  const known = async (found: typeof gone) => {
    for (const item of found) {
      const full = await filled(item.type)
      if (full) return answer(item)
      if (full === undefined) unknown.push(item)
    }
    return undefined
  }
  const removed = await known(gone)
  if (removed) return removed
  if (changed[0]) return answer(changed[0])
  return await known(wanted) ?? (unknown.length === 1 ? answer(unknown[0]!) : undefined)
}

export function fieldPlace(project: Pick<Blueprint, "objects" | "apps" | "domains">, type: string, fields: string[], names: Names): Entry | undefined {
  const own = (id: string) => fields.length === 1 && fields[0] === id
  const object = project.objects.find(item => modelNamespace(item) + ".Record" === type)
  if (object) {
    const field = object.model.fields.find(item => own(item.key))
    return { id: field?.key ?? "", label: field?.label ?? object.name, detail: "model", tag: project.apps.find(app => app.source === object.source)?.id ?? "object/" + object.source }
  }
  const [namespace, name] = type.split("."), drafted = project.domains?.find(domain => domain.namespace === namespace)?.objects.find(item => item.name === name)
  if (!drafted) return undefined
  const at = drafted.fields.findIndex(field => own(field.name)), base = namespace + "/object/" + name
  return { id: at < 0 ? base : base + "/field/" + at, label: at < 0 ? names.object(type) : names.field(type, drafted.fields[at]!.name), detail: "ontology", tag: "" }
}
