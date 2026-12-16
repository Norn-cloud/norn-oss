export type Cardinality = { kind: "scalar" } | { kind: "fixed"; size: number } | { kind: "collection" }
export type Presentation = "metric" | "pills" | "cards" | "picker" | "table" | "list-detail" | "gallery" | "graph"
export type Limits = Readonly<{ pills: number; cards: number; preview: number; graph: number }>

export function uiLimits(env: Readonly<Record<string, string | undefined>> = {}): Limits {
  function setting(name: string, fallback: number, ceiling: number) {
    const raw = env[name]
    if (raw === undefined) return fallback
    if (!/^[1-9]\d*$/.test(raw) || Number(raw) > ceiling) throw Error(name + " must be between 1 and " + ceiling)
    return Number(raw)
  }
  return {
    pills: setting("NORN_UI_MAX_PILLS", 4, 6),
    cards: setting("NORN_UI_MAX_KPI_CARDS", 4, 6),
    preview: setting("NORN_UI_PREVIEW_ROWS", 6, 24),
    graph: setting("NORN_UI_GRAPH_NODES", 60, 200),
  }
}

export function requirePresentation(source: Cardinality, view: Presentation, limits: Limits = uiLimits()) {
  if (source.kind === "scalar" && view === "metric") return
  if (source.kind === "fixed") {
    if (!Number.isSafeInteger(source.size) || source.size < 0) throw Error("Invalid declared cardinality")
    if (source.size > 0 && ((view === "pills" && source.size <= limits.pills) ||
        (view === "cards" && source.size <= limits.cards))) return
  }
  if ((source.kind === "collection" || source.kind === "fixed") &&
      (view === "table" || view === "list-detail" || view === "gallery" || view === "picker" || view === "graph")) return
  throw Error("UI cardinality: " + source.kind + " cannot use " + view)
}

function optionSet<T>(source: Exclude<Cardinality, {kind:"scalar"}>, items: T[], limits: Limits) {
  if (source.kind === "fixed" && source.size !== items.length) throw Error("Declared option count changed")
  const pills = source.kind === "fixed" && items.length > 0 && items.length <= limits.pills
  requirePresentation(source, pills ? "pills" : "picker", limits)
  return { items, pills }
}

export function collectionOptions<T>(items: T[], limits: Limits) {
  return optionSet({kind:"collection"}, items, limits)
}

export function declaredOptions<const T extends readonly unknown[], V>(
  limits: Limits, values: number extends T["length"] ? never : T, project: (value:T[number]) => V,
) {
  return optionSet({kind:"fixed", size:values.length}, values.map(project), limits)
}

export function fixedOptions<const T extends readonly unknown[]>(limits: Limits,
  ...items: number extends T["length"] ? never : T) {
  return optionSet({ kind:"fixed", size:items.length }, [...items] as T[number][], limits)
}
