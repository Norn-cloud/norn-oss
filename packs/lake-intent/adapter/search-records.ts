import { member } from "../../../apps/studio/src/lib/exact.ts"
import { sha } from "./resolve.ts"
import { dictionary, readable, type Concept } from "./search-language.ts"

export type Pointer = { type: string; id: string; version: number; property: string; value: string }
export type Field = { id: string; label: string; value: string }
type Reading = Field & { aliases: string[] }
export type RecordHit = {
  pointer: Pointer
  title: string
  values: Reading[]
  words: string[]
  stamp: string
}
export const emptyPointer = (type: string): Pointer => ({ type, id: "", version: 0, property: "", value: "" })
export const safeId = (id: unknown): id is string =>
  readable(id) && id.length <= 512 && id !== "." && id !== ".." && !/[\\/]/.test(id)
const digest = /^(?:sha256:)?[a-f0-9]{32,}$/i
const scalar = (v: unknown) =>
  readable(v) ? v.trim() : typeof v === "boolean" || Number.isSafeInteger(v) ? String(v) : ""

export function projection(raw: unknown) {
  if (
    !dictionary(raw) ||
    raw.withheld !== false ||
    raw.suppressed ||
    !dictionary(raw.values) ||
    !Array.isArray(raw.withheldProperties) ||
    !raw.withheldProperties.every(readable) ||
    (raw.masked !== undefined && !dictionary(raw.masked))
  )
    return
  return new Set([...raw.withheldProperties, ...Object.keys(raw.masked ?? {})])
}

export function project(
  raw: unknown,
  type: Concept,
  scope: string,
  numbers: ReadonlyMap<string, string>,
  prefix = "",
): RecordHit | undefined {
  if (
    type.restricted ||
    !dictionary(raw) ||
    raw.objectType !== type.name ||
    raw.scope !== scope ||
    !safeId(raw.id) ||
    typeof raw.version !== "number" ||
    !Number.isSafeInteger(raw.version) ||
    raw.version < 1 ||
    !dictionary(raw.values)
  )
    return
  const blocked = projection(raw)
  if (!blocked) return
  const values: Reading[] = []
  for (const [id, spec] of type.fields) {
    if (blocked.has(id) || !Object.hasOwn(raw.values, id)) continue
    const text = numbers.get(prefix + "/values/" + member(id)) ?? scalar(raw.values[id])
    if (!text || text.length > 512 || /^[•*…]+$/u.test(text) || digest.test(text)) continue
    const option = spec.options.get(text)
    values.push({ id, label: spec.term.title, value: option?.title ?? text, aliases: option?.words ?? [] })
  }
  if (!values.length) return
  const name = ["display_name", "displayName", "name", "title", "label", "subject", "code", "kind"]
    .map((field) => values.find((v) => v.id === field))
    .find(Boolean)
  const title = name?.value ?? values.find((v) => v.id !== "id")?.value ?? values[0]!.value
  const words = values.flatMap((v) => [v.value, ...v.aliases])
  if (!blocked.has("id") && !digest.test(raw.id)) words.push(raw.id)
  return {
    pointer: { ...emptyPointer(type.name), id: raw.id, version: raw.version },
    title,
    values,
    words,
    stamp: sha(JSON.stringify(values)),
  }
}

function day(value: string) {
  if (!/^\d{4}-\d\d-\d\d$/.test(value)) return
  const date = new Date(value + "T00:00:00Z")
  if (Number.isFinite(date.valueOf()) && date.toISOString().slice(0, 10) === value) return date
}

const shortDate = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeZone: "UTC" })

export function describe(hit: RecordHit, type: Concept, score: (words: string[]) => number) {
  const best = hit.values
    .filter((v) => v.value !== hit.title && v.id !== "id")
    .map((v) => ({ v, score: score([v.value, ...v.aliases]) }))
    .sort((a, b) => b.score - a.score)[0]
  const starts = hit.values.find((v) => v.id === "start")
  const ends = hit.values.find((v) => v.id === "end")
  const start = starts && day(starts.value)
  const end = ends && day(ends.value)
  let detail = ""
  if (start && end && start <= end) detail = shortDate.formatRange(start, end)
  else if (best) detail = best.v.label + " " + best.v.value
  return type.term.title + (detail ? " · " + detail : "")
}
