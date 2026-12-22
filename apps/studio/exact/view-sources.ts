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
  const average = value.fun === "avg" && raw.ty.kind === "option" && record(raw.ty.inner) &&
    (raw.ty.inner.kind === "decimal" || raw.ty.inner.kind === "quantity")
  if ((value.fun === "sum" || average || value.fun === "min" || value.fun === "max") &&
      exactKeys(value, ["kind", "fun", "path"]) && record(value.path) &&
      exactKeys(value.path, ["property"]) && identifier(value.path.property))
    return { kind: value.fun, field: value.path.property }

  return unknown
}

const properties = (value: unknown) => Array.isArray(value) ? value.filter(record) : []

export const mixedCurrencies = "Not split by currency"

export function currencyOf(source: ViewSource, declared: unknown): string | null {
  if (!["field", "sum", "avg", "min", "max"].includes(source.kind)) return null
  const all = properties(declared), type = all.find(item => item.id === source.field)?.type
  if (record(type) && record(type.currencySource) && typeof type.currencySource.property === "string")
    return Array.isArray(type.currencySource.links) && type.currencySource.links.length ? "" : type.currencySource.property
  if (!/_minor$/.test(source.field)) return null
  const own = all.find(item => typeof item.id === "string" && /(?:^|_)currency(?:_code)?$/.test(item.id))
  return own ? String(own.id) : null
}

export const purchasingViewIds = ["purchasing.balances","purchasing.outstanding"] as const

function unpaidFilter(filter:unknown) {
  if (!record(filter) || !Array.isArray(filter.slice) || filter.slice.length !== 1 ||
      !record(filter.program) || !record(filter.program.body)) return false
  const binding:unknown = filter.slice[0]
  if (!record(binding) || binding.objectType !== "purchasing.Order" || !identifier(binding.name) ||
      binding.key !== "triggerObject") return false
  const body = filter.program.body
  if (!Array.isArray(body.lets) || body.lets.length !== 3) return false
  const ops = new Map<number,Record<string,unknown>>()
  for (const step of body.lets) {
    if (!record(step) || typeof step.id !== "number" || ops.has(step.id) || !record(step.op)) return false
    ops.set(step.id,step.op)
  }
  function reads(id:unknown,field:string) {
    const op = typeof id === "number" ? ops.get(id) : undefined
    return op?.kind === "read" && record(op.path) && exactKeys(op.path,["alias","property"]) &&
      op.path.alias === bindingName && op.path.property === field
  }
  const bindingName = binding.name
  const predicate = typeof body.result === "number" ? ops.get(body.result) : undefined
  return predicate?.kind === "bin" && predicate.fun === "lt" && reads(predicate.lhs,"received") &&
    reads(predicate.rhs,"amount")
}

export function purchasingIssue(raw:unknown) {
  if (!record(raw) || !purchasingViewIds.some(id=>id===raw.viewId) || raw.from !== "purchasing.Order" ||
      raw.access !== "purchasing.review" || raw.groupBy !== undefined || !Array.isArray(raw.select) ||
      (raw.joins !== undefined && (!Array.isArray(raw.joins) || raw.joins.length))) return "view"
  const outstanding = raw.viewId === "purchasing.outstanding"
  if (outstanding ? !unpaidFilter(raw.filter) : raw.filter !== undefined) return "filter"
  const fields = outstanding ? {unpaid:""} : {total:"amount",received:"received",orders:""}
  if (raw.select.length !== Object.keys(fields).length) return "columns"
  for (const [name,property] of Object.entries(fields)) {
    const columns = raw.select.filter((column:unknown)=>record(column) && column.name === name)
    const column:unknown = columns[0]
    const source = viewSource(column,raw.from)
    if (columns.length !== 1 || !record(column) || !record(column.ty) || column.ty.kind !== "int" ||
        source.kind !== (property ? "sum" : "count") || source.field !== property) return name
  }
  return ""
}
