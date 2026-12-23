import { fieldLabel, projectModel } from "../exact/generated-model.ts"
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
      ...lost("again", [...next.fields].flatMap(([id, field]) => !fields.has(id) && earlier.some(version => {
        const shape = version.get(type), was = shape?.fields.get(id)
        return !!was && (was.kind !== field.kind || was.required || shape!.unique.some(ids => ids.includes(id)))
      }) ? [id] : [])),
    ]
  })
}

function named({ type, fields }: FieldStop, artifacts: readonly unknown[]) {
  const object = projectModel(artifacts).objects.find(item => item.type === type)
  return fields.map(id => object?.fields.find(item => item.key === id)?.label ?? fieldLabel(id)).join(", ")
}

export function lastingText(change: FieldStop, artifacts: readonly unknown[], chosenOptional: boolean): string {
  const field = named(change, artifacts)
  return change.kind === "removed" ? chosenOptional ? told("Adding “{field}” can’t be undone yet.", { field }) : told("Adding “{field}” as required can’t be undone yet.", { field })
    : change.kind === "optional" ? told("Making “{field}” required can’t be undone yet.", { field })
    : told("Refusing duplicates of “{field}” can’t be undone yet.", { field })
}

export function stopText(stop: FieldStop, artifacts: readonly unknown[]): string {
  const { kind } = stop, field = named(stop, artifacts)
  return kind === "removed" ? told("“{field}” can’t be removed yet. Publishing this would stop new records from being saved.", { field })
    : kind === "optional" ? told("“{field}” can’t be made optional yet. Publishing this would stop records without it from being saved.", { field })
    : kind === "repeated" ? told("“{field}” can’t allow duplicates yet. After publishing, repeated values would still be refused.", { field })
    : told("“{field}” can’t be added back yet, because an earlier release used it differently. Add the field under another name.", { field })
}
