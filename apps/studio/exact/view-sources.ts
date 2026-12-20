type ViewSource = { kind: string; field: string }

const unknown: ViewSource = { kind: "unknown", field: "" }
const record = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value)
const identifier = (value: unknown): value is string =>
  typeof value === "string" && /^[A-Za-z_][A-Za-z0-9_-]*$/.test(value)
const qualified = (value: unknown): value is string =>
  typeof value === "string" && value.split(".").length === 2 && value.split(".").every(identifier)
const exactKeys = (value: Record<string, unknown>, keys: string[]) =>
  Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key))

export function viewSource(raw: unknown, from: string): ViewSource {
  if (!qualified(from) || !record(raw) || !identifier(raw.name) || !record(raw.ty) ||
      typeof raw.ty.kind !== "string" || !record(raw.value)) return unknown

  const value = raw.value
  if (value.kind === "field" && exactKeys(value, ["kind", "path"]) && record(value.path) &&
      exactKeys(value.path, ["property"]) && identifier(value.path.property))
    return { kind: "field", field: value.path.property }

  if (value.kind !== "aggregate" || typeof value.fun !== "string") return unknown
  if (value.fun === "count" && exactKeys(value, ["kind", "fun"]))
    return { kind: "count", field: "" }
  if ((value.fun === "sum" || value.fun === "min" || value.fun === "max") &&
      exactKeys(value, ["kind", "fun", "path"]) && record(value.path) &&
      exactKeys(value.path, ["property"]) && identifier(value.path.property))
    return { kind: value.fun, field: value.path.property }

  return unknown
}
