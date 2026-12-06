export type FieldKind = "text" | "enum" | "integer" | "number" | "boolean" | "date" | "datetime" | "json"

export interface FormField {
  readonly name: string
  readonly label: string
  readonly kind: FieldKind
  readonly required: boolean
  readonly description: string | null
  readonly options: readonly string[]
}

type JsonSchema = Readonly<Record<string, unknown>>

const isSchema = (value: unknown): value is JsonSchema => typeof value === "object" && value !== null && !Array.isArray(value)

const unwrap = (schema: JsonSchema): JsonSchema => {
  const type = schema["type"]
  if (Array.isArray(type)) {
    const rest = type.filter((name) => name !== "null")
    return rest.length === 1 ? { ...schema, type: rest[0] } : schema
  }
  const members = Array.isArray(schema["anyOf"]) ? schema["anyOf"].filter(isSchema) : []
  const nonNull = members.filter((member) => member["type"] !== "null")
  const only = nonNull[0]
  return nonNull.length === 1 && only !== undefined && members.length === 2 ? only : schema
}

const kindOf = (schema: JsonSchema): { readonly kind: FieldKind; readonly options: readonly string[] } => {
  const values: readonly unknown[] | null = Array.isArray(schema["enum"]) ? schema["enum"] : schema["const"] !== undefined ? [schema["const"]] : null
  if (values !== null) {
    const options = values.filter((value): value is string => typeof value === "string")
    return options.length === values.length ? { kind: "enum", options } : { kind: "json", options: [] }
  }
  switch (schema["type"]) {
    case "string":
      return { kind: schema["format"] === "date" ? "date" : schema["format"] === "date-time" ? "datetime" : "text", options: [] }
    case "integer":
      return { kind: "integer", options: [] }
    case "number":
      return { kind: "number", options: [] }
    case "boolean":
      return { kind: "boolean", options: [] }
    default:
      return { kind: "json", options: [] }
  }
}

export const formFields = (inputSchema: unknown): readonly FormField[] => {
  if (!isSchema(inputSchema) || inputSchema["type"] !== "object") return []
  const properties = isSchema(inputSchema["properties"]) ? inputSchema["properties"] : {}
  const required = new Set(Array.isArray(inputSchema["required"]) ? inputSchema["required"].filter((name): name is string => typeof name === "string") : [])
  return Object.entries(properties)
    .flatMap(([name, raw]): readonly FormField[] => {
      if (!isSchema(raw)) return []
      const schema = unwrap(raw)
      const title = schema["title"]
      const description = schema["description"]
      return [{ name, label: typeof title === "string" ? title : name, required: required.has(name), description: typeof description === "string" ? description : null, ...kindOf(schema) }]
    })
    .toSorted((a, b) => Number(b.required) - Number(a.required) || a.name.localeCompare(b.name))
}

export type Parsed = { readonly ok: true; readonly value: unknown } | { readonly ok: false; readonly error: string }

const parseJson = (text: string): unknown => JSON.parse(text)

export const parseField = (field: FormField, text: string): Parsed => {
  if (text.trim() === "") return field.required ? { ok: false, error: `${field.label} is required.` } : { ok: true, value: undefined }
  switch (field.kind) {
    case "integer":
      return /^-?\d+$/.test(text.trim()) ? { ok: true, value: Number(text) } : { ok: false, error: `${field.label} must be a whole number.` }
    case "number":
      return Number.isFinite(Number(text)) ? { ok: true, value: Number(text) } : { ok: false, error: `${field.label} must be a number.` }
    case "boolean":
      return text === "true" || text === "false" ? { ok: true, value: text === "true" } : { ok: false, error: `${field.label} must be true or false.` }
    case "enum":
      return field.options.includes(text) ? { ok: true, value: text } : { ok: false, error: `${field.label} must be one of ${field.options.join(", ")}.` }
    case "datetime":
      return Number.isNaN(Date.parse(text)) ? { ok: false, error: `${field.label} must be a date and time.` } : { ok: true, value: new Date(text).toISOString() }
    case "json":
      try {
        return { ok: true, value: parseJson(text) }
      } catch {
        return { ok: false, error: `${field.label} must be JSON.` }
      }
    default:
      return { ok: true, value: text }
  }
}

export const buildInput = (fields: readonly FormField[], texts: Readonly<Record<string, string>>): Parsed => {
  const input: Record<string, unknown> = {}
  for (const field of fields) {
    const parsed = parseField(field, texts[field.name] ?? "")
    if (!parsed.ok) return parsed
    if (parsed.value !== undefined) input[field.name] = parsed.value
  }
  return { ok: true, value: input }
}

export const buildMapping = (fields: readonly FormField[], fixed: Readonly<Record<string, string>>): { readonly ok: true; readonly value: Readonly<Record<string, { readonly fixed: unknown }>> } | { readonly ok: false; readonly error: string } => {
  const mapping: Record<string, { readonly fixed: unknown }> = {}
  for (const field of fields) {
    const text = fixed[field.name]
    if (text === undefined) continue
    const parsed = parseField({ ...field, required: true }, text)
    if (!parsed.ok) return parsed
    mapping[field.name] = { fixed: parsed.value }
  }
  return { ok: true, value: mapping }
}
