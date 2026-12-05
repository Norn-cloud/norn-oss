import { Schema } from "effect"

export const ActionSummary = Schema.Struct({
  actionId: Schema.String,
  title: Schema.String,
  description: Schema.optionalKey(Schema.NullOr(Schema.String)),
  objectKind: Schema.String,
  objectIdField: Schema.String,
  effect: Schema.String,
  toState: Schema.optionalKey(Schema.NullOr(Schema.String)),
  inputSchema: Schema.Record(Schema.String, Schema.Unknown),
  uiEffects: Schema.Struct({ irreversible: Schema.Boolean, destructive: Schema.Boolean }),
})
export type ActionSummary = typeof ActionSummary.Type

export type Spec =
  | { readonly kind: "text" | "date" | "date-time" | "time" | "integer" | "number" | "boolean" | "json" }
  | { readonly kind: "decimal"; readonly scale: number | null; readonly unit: string | null }
  | { readonly kind: "fixed"; readonly value: string }
  | { readonly kind: "choice"; readonly values: readonly string[] }
  | { readonly kind: "object"; readonly node: unknown }
  | { readonly kind: "array"; readonly item: unknown; readonly itemTitle: string | null }
  | { readonly kind: "unsupported"; readonly reason: string }

export interface FormField {
  readonly name: string
  readonly label: string
  readonly description: string | null
  readonly pointer: string
  readonly required: boolean
  readonly nullable: boolean
  readonly spec: Spec
}

export interface Group {
  readonly id: string
  readonly title: string
  readonly fields: readonly string[]
}

export interface Section {
  readonly id: string | null
  readonly title: string | null
  readonly fields: readonly FormField[]
}

export const FormDraft = Schema.Struct({
  values: Schema.Record(Schema.String, Schema.NullOr(Schema.String)),
  counts: Schema.Record(Schema.String, Schema.Number),
})
export type FormDraft = typeof FormDraft.Type

export interface Problem {
  readonly code: string
  readonly message: string
  readonly pointer: string | null
}

const JSON_DOMAIN = "array,boolean,null,number,object,string"
const NUMBER_TOKEN = /^-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?$/

const isRecord = (value: unknown): value is Readonly<Record<string, unknown>> => typeof value === "object" && value !== null && !Array.isArray(value)
const member = (value: unknown, name: string): unknown => (isRecord(value) ? value[name] : undefined)
const words = (value: unknown, max: number): string | null => (typeof value === "string" && value.length > 0 && value.length <= max ? value : null)
const strings = (value: unknown): readonly string[] | null => (Array.isArray(value) && value.every((item) => typeof item === "string") ? value.filter((item) => typeof item === "string") : null)

export const escapePointer = (name: string): string => name.replaceAll("~", "~0").replaceAll("/", "~1")
export const fieldLabel = (name: string): string => {
  const spaced = name.replaceAll("_", " ")
  return spaced.charAt(0).toUpperCase() + spaced.slice(1)
}

const specOf = (node: unknown): { readonly spec: Spec; readonly nullable: boolean } => {
  const type = member(node, "type")
  const types = strings(type)
  if (types !== null) {
    const names = [...new Set(types)].sort()
    if (names.join(",") === JSON_DOMAIN) return { spec: { kind: "json" }, nullable: false }
    const inner = names.filter((name) => name !== "null")
    const only = inner[0]
    if (names.includes("null") && inner.length === 1 && only !== undefined) return { spec: specOf({ ...(isRecord(node) ? node : {}), type: only }).spec, nullable: true }
    return { spec: { kind: "unsupported", reason: `type union ${names.join(" | ")}` }, nullable: false }
  }
  switch (type) {
    case "string": {
      const values = strings(member(node, "enum"))
      const first = values?.[0]
      if (values !== null && first !== undefined) return { spec: values.length === 1 ? { kind: "fixed", value: first } : { kind: "choice", values }, nullable: false }
      const format = member(node, "format")
      return { spec: format === "date" || format === "date-time" || format === "time" ? { kind: format } : { kind: "text" }, nullable: false }
    }
    case "integer":
      return { spec: { kind: "integer" }, nullable: false }
    case "number": {
      const norn = member(node, "nornType")
      if (member(norn, "kind") === "decimal") {
        const scale = member(norn, "scale")
        const unit = member(member(norn, "unit"), "code")
        return { spec: { kind: "decimal", scale: typeof scale === "number" ? scale : null, unit: typeof unit === "string" ? unit : null }, nullable: false }
      }
      return { spec: { kind: "number" }, nullable: false }
    }
    case "boolean":
      return { spec: { kind: "boolean" }, nullable: false }
    case "object":
      return { spec: { kind: "object", node }, nullable: false }
    case "array": {
      const item = member(node, "items")
      return { spec: { kind: "array", item, itemTitle: words(member(item, "title"), 120) }, nullable: false }
    }
    default:
      return { spec: { kind: "unsupported", reason: `type ${String(type)}` }, nullable: false }
  }
}

export const fieldsOf = (node: unknown, base = ""): readonly FormField[] => {
  const properties = member(node, "properties")
  const required = new Set(strings(member(node, "required")) ?? [])
  const fields = Object.entries(isRecord(properties) ? properties : {}).map(([name, child]): FormField => {
    const { spec, nullable } = specOf(child)
    return {
      name,
      label: words(member(child, "title"), 120) ?? fieldLabel(name),
      description: words(member(child, "description"), 2000),
      pointer: `${base}/${escapePointer(name)}`,
      required: required.has(name),
      nullable,
      spec,
    }
  })
  return [...fields.filter((field) => field.required), ...fields.filter((field) => !field.required)]
}

export const itemSpec = (spec: Extract<Spec, { readonly kind: "array" }>): Spec => specOf(spec.item).spec

export const groupsOf = (node: unknown): readonly Group[] => {
  const groups = member(member(node, "x-norn"), "groups")
  if (!Array.isArray(groups)) return []
  return groups.flatMap((group: unknown) => {
    const id = member(group, "id")
    const title = member(group, "title")
    const fields = member(group, "fields")
    return typeof id === "string" && typeof title === "string" && Array.isArray(fields) ? [{ id, title, fields: fields.map(String) }] : []
  })
}

export const unsupported = (fields: readonly FormField[]): string | null => {
  for (const field of fields) {
    const spec = field.spec
    if (spec.kind === "unsupported") return `${field.name}: ${spec.reason}`
    if (spec.kind === "object") {
      const inner = unsupported(fieldsOf(spec.node, field.pointer))
      if (inner !== null) return `${field.name}.${inner}`
    }
    if (spec.kind === "array") {
      const item = itemSpec(spec)
      if (item.kind === "unsupported") return `${field.name}: items ${item.reason}`
      if (item.kind === "object") {
        const inner = unsupported(fieldsOf(item.node, `${field.pointer}/0`))
        if (inner !== null) return `${field.name}[].${inner}`
      }
    }
  }
  return null
}

export const sectionsOf = (fields: readonly FormField[], groups: readonly Group[]): readonly Section[] => {
  const byPointer = new Map(fields.map((field) => [field.pointer, field]))
  const named = groups.map((group) => ({ id: group.id, title: group.title, fields: group.fields.flatMap((pointer) => byPointer.get(pointer) ?? []) })).filter((section) => section.fields.length > 0)
  const taken = new Set(named.flatMap((section) => section.fields.map((field) => field.pointer)))
  const rest = fields.filter((field) => !taken.has(field.pointer))
  return rest.length === 0 ? named : [...named, { id: null, title: null, fields: rest }]
}

export const seedDraft = (seed: Readonly<Record<string, string>>): FormDraft => ({
  values: Object.fromEntries(Object.entries(seed).map(([name, value]) => [`/${escapePointer(name)}`, value])),
  counts: {},
})

export const valueAt = (draft: FormDraft, field: FormField): string | null => {
  const value = draft.values[field.pointer]
  if (value !== undefined) return value
  return field.spec.kind === "fixed" ? field.spec.value : ""
}

export const countAt = (draft: FormDraft, pointer: string): number => draft.counts[pointer] ?? 0

export const withValue = (draft: FormDraft, pointer: string, value: string | null): FormDraft => ({ ...draft, values: { ...draft.values, [pointer]: value } })

export const withItem = (draft: FormDraft, pointer: string): FormDraft => ({ ...draft, counts: { ...draft.counts, [pointer]: countAt(draft, pointer) + 1 } })

const shift = (key: string, prefix: string, index: number): string | null => {
  if (!key.startsWith(prefix)) return key
  const rest = key.slice(prefix.length)
  const slash = rest.indexOf("/")
  const at = Number(slash === -1 ? rest : rest.slice(0, slash))
  if (!Number.isInteger(at)) return key
  if (at === index) return null
  return at < index ? key : `${prefix}${at - 1}${slash === -1 ? "" : rest.slice(slash)}`
}

const shifted = <A>(record: Readonly<Record<string, A>>, prefix: string, index: number): Record<string, A> =>
  Object.fromEntries(Object.entries(record).flatMap(([key, value]) => {
    const next = shift(key, prefix, index)
    return next === null ? [] : [[next, value]]
  }))

export const withoutItem = (draft: FormDraft, pointer: string, index: number): FormDraft => {
  const prefix = `${pointer}/`
  const counts = shifted(draft.counts, prefix, index)
  return { values: shifted(draft.values, prefix, index), counts: { ...counts, [pointer]: Math.max(0, countAt(draft, pointer) - 1) } }
}

const localInstant = (value: string): string => {
  const at = Date.parse(value)
  if (Number.isNaN(at) || /(Z|[+-]\d{2}:\d{2})$/.test(value)) return value
  const offset = -new Date(at).getTimezoneOffset()
  const sign = offset < 0 ? "-" : "+"
  const minutes = Math.abs(offset)
  const two = (n: number) => String(n).padStart(2, "0")
  const seconds = /T\d{2}:\d{2}$/.test(value) ? `${value}:00` : value
  return offset === 0 ? `${seconds}Z` : `${seconds}${sign}${two(Math.floor(minutes / 60))}:${two(minutes % 60)}`
}

const encodeLeaf = (spec: Spec, value: string): string => {
  switch (spec.kind) {
    case "integer":
    case "number":
      return NUMBER_TOKEN.test(value.trim()) ? value.trim() : JSON.stringify(value)
    case "decimal":
      return JSON.stringify(value.trim())
    case "boolean":
      return value === "true" || value === "false" ? value : JSON.stringify(value)
    case "json":
      try {
        JSON.parse(value)
        return value.trim()
      } catch {
        return JSON.stringify(value)
      }
    case "date-time":
      return JSON.stringify(localInstant(value))
    case "time":
      return JSON.stringify(/^\d{2}:\d{2}$/.test(value) ? `${value}:00` : value)
    default:
      return JSON.stringify(value)
  }
}

const encodeAt = (spec: Spec, pointer: string, draft: FormDraft): string | undefined => {
  const raw = draft.values[pointer]
  if (raw === null) return "null"
  if (spec.kind === "object") return encodeObject(fieldsOf(spec.node, pointer), draft)
  if (spec.kind === "array") {
    const item = itemSpec(spec)
    const items = Array.from({ length: countAt(draft, pointer) }, (_, index) => encodeAt(item, `${pointer}/${index}`, draft) ?? "null")
    return `[${items.join(",")}]`
  }
  const text = raw ?? (spec.kind === "fixed" ? spec.value : "")
  return text === "" ? undefined : encodeLeaf(spec, text)
}

export const encodeObject = (fields: readonly FormField[], draft: FormDraft): string => {
  const members = fields.flatMap((field) => {
    const value = encodeAt(field.spec, field.pointer, draft)
    return value === undefined ? [] : [`${JSON.stringify(field.name)}:${value}`]
  })
  return `{${members.join(",")}}`
}

export const inputPointer = (problem: Problem): string | null => {
  const pointer = problem.pointer
  if (pointer === null || !(pointer === "/input" || pointer.startsWith("/input/"))) return null
  const inner = pointer.slice("/input".length)
  return inner === "" ? null : inner
}

export const problemsAt = (problems: readonly Problem[], pointer: string): readonly Problem[] => problems.filter((problem) => inputPointer(problem) === pointer)

const pointersOf = (fields: readonly FormField[], draft: FormDraft): readonly string[] =>
  fields.flatMap((field) => {
    const spec = field.spec
    if (spec.kind === "object") return [field.pointer, ...pointersOf(fieldsOf(spec.node, field.pointer), draft)]
    if (spec.kind === "array") {
      const item = itemSpec(spec)
      return [
        field.pointer,
        ...Array.from({ length: countAt(draft, field.pointer) }, (_, index) => {
          const at = `${field.pointer}/${index}`
          return item.kind === "object" ? [at, ...pointersOf(fieldsOf(item.node, at), draft)] : [at]
        }).flat(),
      ]
    }
    return [field.pointer]
  })

export const unplaced = (problems: readonly Problem[], fields: readonly FormField[], draft: FormDraft): readonly Problem[] => {
  const placed = new Set(pointersOf(fields, draft))
  return problems.filter((problem) => {
    const at = inputPointer(problem)
    return at === null || !placed.has(at)
  })
}

export const risky = (action: ActionSummary): boolean => action.uiEffects.destructive || action.uiEffects.irreversible

export const decimalExample = (scale: number | null): string => (scale === null || scale === 0 ? "e.g. 12" : `e.g. 12.${"5".padEnd(scale, "0")}`)

export const itemNoun = (itemTitle: string | null, listLabel: string): string => {
  if (itemTitle !== null) return itemTitle.toLowerCase()
  const lower = listLabel.toLowerCase()
  return lower.endsWith("s") ? lower.slice(0, -1) : "item"
}
