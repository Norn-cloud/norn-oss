export type Cardinality = { kind: "scalar" } | { kind: "fixed"; size: number } | { kind: "collection" }
export type Presentation = "metric" | "pills" | "cards" | "picker" | "table" | "list-detail" | "gallery" | "graph"
export type Limits = Readonly<{ pills: number; cards: number; preview: number; graph: number }>

const limitBounds = { pills: 6, cards: 6, preview: 24, graph: 200 } as const
const limitNames = Object.keys(limitBounds) as (keyof Limits)[]

function exactDataKeys(value: object, expected: string[]) {
  const prototype = Object.getPrototypeOf(value)
  const keys = Reflect.ownKeys(value)
  return (prototype === Object.prototype || prototype === null) && keys.length === expected.length &&
    keys.every(key => typeof key === "string" && expected.includes(key) &&
      Object.hasOwn(Object.getOwnPropertyDescriptor(value, key)!, "value"))
}

export function validateLimits(limits: Limits): Limits {
  if (!limits || typeof limits !== "object" || Array.isArray(limits) ||
      !exactDataKeys(limits, limitNames))
    throw Error("Invalid UI limits")
  for (const key of limitNames) {
    const value = limits[key]
    if (!Number.isSafeInteger(value) || value < 1 || value > limitBounds[key])
      throw Error("Invalid UI limit " + key)
  }
  return limits
}

export function uiLimits(env: Readonly<Record<string, string | undefined>> = {}): Limits {
  function setting(name: string, fallback: number, ceiling: number) {
    const raw = env[name]
    if (raw === undefined) return fallback
    if (typeof raw !== "string" || !/^[1-9]\d*$/.test(raw) || Number(raw) > ceiling)
      throw Error(name + " must be between 1 and " + ceiling)
    return Number(raw)
  }
  return validateLimits({
    pills: setting("NORN_UI_MAX_PILLS", 4, limitBounds.pills),
    cards: setting("NORN_UI_MAX_KPI_CARDS", 4, limitBounds.cards),
    preview: setting("NORN_UI_PREVIEW_ROWS", 6, limitBounds.preview),
    graph: setting("NORN_UI_GRAPH_NODES", 60, limitBounds.graph),
  })
}

function validateCardinality(source: Cardinality): Cardinality {
  if (!source || typeof source !== "object" || Array.isArray(source)) throw Error("Invalid declared cardinality")
  const kind = Object.getOwnPropertyDescriptor(source,"kind")
  if (!kind || !Object.hasOwn(kind,"value")) throw Error("Invalid declared cardinality")
  if (source.kind === "scalar" && exactDataKeys(source, ["kind"])) return source
  if (source.kind === "collection" && exactDataKeys(source, ["kind"])) return source
  if (source.kind === "fixed" && exactDataKeys(source, ["kind", "size"]) &&
      Number.isSafeInteger(source.size) && source.size >= 0) return source
  throw Error("Invalid declared cardinality")
}

export function requirePresentation(source: Cardinality, view: Presentation, limits: Limits = uiLimits()) {
  const bounded = validateLimits(limits)
  const cardinality = validateCardinality(source)
  if (!("metric pills cards picker table list-detail gallery graph".split(" ").includes(view)))
    throw Error("Unknown presentation")
  if (cardinality.kind === "scalar" && view === "metric") return
  if (cardinality.kind === "fixed") {
    if (cardinality.size > 0 && ((view === "pills" && cardinality.size <= bounded.pills) ||
        (view === "cards" && cardinality.size <= bounded.cards))) return
  }
  if ((cardinality.kind === "collection" || cardinality.kind === "fixed") &&
      (view === "table" || view === "list-detail" || view === "gallery" || view === "picker" || view === "graph")) return
  throw Error("UI cardinality: " + cardinality.kind + " cannot use " + view)
}

function optionSet<T>(source: Exclude<Cardinality, {kind:"scalar"}>, items: T[], limits: Limits) {
  const cardinality = validateCardinality(source) as Exclude<Cardinality, {kind:"scalar"}>
  const bounded = validateLimits(limits)
  if (!Array.isArray(items)) throw Error("Expected option array")
  if (cardinality.kind === "fixed" && cardinality.size !== items.length) throw Error("Declared option count changed")
  const pills = cardinality.kind === "fixed" && items.length > 0 && items.length <= bounded.pills
  requirePresentation(cardinality, pills ? "pills" : "picker", bounded)
  return { items: [...items], pills }
}

export function collectionOptions<T>(items: T[], limits: Limits) {
  return optionSet({kind:"collection"}, items, limits)
}

export function declaredOptions<const T extends readonly unknown[], V>(
  limits: Limits, values: number extends T["length"] ? never : T, project: (value:T[number]) => V,
) {
  if (!Array.isArray(values) || typeof project !== "function") throw Error("Invalid declared options")
  return optionSet({kind:"fixed", size:values.length}, values.map(project), limits)
}

export function fixedOptions<const T extends readonly unknown[]>(limits: Limits,
  ...items: number extends T["length"] ? never : T) {
  return optionSet({ kind:"fixed", size:items.length }, [...items] as T[number][], limits)
}
