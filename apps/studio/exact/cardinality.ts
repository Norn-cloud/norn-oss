export type Trait = "status" | "date" | "period" | "files" | "place"
export type Cardinality =
  | { kind: "scalar" }
  | { kind: "fixed"; size: number }
  | { kind: "collection"; has?: readonly Trait[] }
  | { kind: "series" }
  | { kind: "groups"; series: number }
  | { kind: "tree" }
  | { kind: "graph" }
  | { kind: "rules" }
  | { kind: "cross" }
  | { kind: "form"; staged: boolean }
  | { kind: "file"; many: boolean }
  | { kind: "history" }
export type Shape = Cardinality["kind"]
export type Presentation = "metric" | "chart" | "bars" | "pills" | "cards" | "picker" | "grouped-list" | "table" | "list-detail" | "board" |
  "calendar" | "timeline" | "gallery" | "map" | "tree-table" | "graph" | "rule-table" | "grid" | "form" | "steps" | "viewer" | "versions"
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

const traits: readonly Trait[] = ["status", "date", "period", "files", "place"]
const traitViews: readonly (readonly [Trait, Presentation])[] = [["status", "board"], ["date", "calendar"], ["period", "timeline"], ["files", "gallery"], ["place", "map"]]
const collectionViews: readonly Presentation[] = ["list-detail", "table", ...traitViews.map(([, view]) => view)]
export const builtCollectionViews: readonly Presentation[] = ["list-detail", "table", "board"]
const plainShapes: readonly string[] = ["scalar", "collection", "series", "tree", "graph", "rules", "cross", "history"]
const flags: Readonly<Record<string, string>> = { form: "staged", file: "many" }
const views: readonly Presentation[] = ["metric", "chart", "bars", "pills", "cards", "picker", "grouped-list", "table", "list-detail", "board",
  "calendar", "timeline", "gallery", "map", "tree-table", "graph", "rule-table", "grid", "form", "steps", "viewer", "versions"]

function validTraits(value: unknown) {
  return Array.isArray(value) && Object.getPrototypeOf(value) === Array.prototype &&
    Reflect.ownKeys(value).length === value.length + 1 && new Set(value).size === value.length && value.every(item => traits.includes(item))
}

function validateCardinality(source: Cardinality): Cardinality {
  if (!source || typeof source !== "object" || Array.isArray(source)) throw Error("Invalid declared cardinality")
  const kind = Object.getOwnPropertyDescriptor(source,"kind")
  if (!kind || !Object.hasOwn(kind,"value")) throw Error("Invalid declared cardinality")
  if (plainShapes.includes(source.kind) && exactDataKeys(source, ["kind"])) return source
  if (source.kind === "collection" && exactDataKeys(source, ["kind", "has"]) && validTraits(source.has)) return source
  if (source.kind === "fixed" && exactDataKeys(source, ["kind", "size"]) &&
      Number.isSafeInteger(source.size) && source.size >= 0) return source
  if (source.kind === "groups" && exactDataKeys(source, ["kind", "series"]) &&
      Number.isSafeInteger(source.series) && source.series > 0) return source
  const flag = Object.hasOwn(flags, source.kind) ? flags[source.kind]! : ""
  if (flag && exactDataKeys(source, ["kind", flag]) &&
      typeof (source as unknown as Record<string, unknown>)[flag] === "boolean") return source
  throw Error("Invalid declared cardinality")
}

export function presentations(source: Cardinality, limits: Limits = uiLimits()): readonly [Presentation, ...Presentation[]] {
  const bounded = validateLimits(limits)
  const shape = validateCardinality(source)
  switch (shape.kind) {
    case "scalar": return ["metric"]
    case "fixed": {
      const cards: Presentation[] = shape.size > 0 && shape.size <= bounded.cards ? ["cards"] : []
      if (shape.size > 0 && shape.size <= bounded.pills) return ["pills", ...cards, "picker"]
      return ["grouped-list", ...cards, "picker", "table"]
    }
    case "collection": {
      const has = new Set(shape.has)
      return ["list-detail", "table", ...traitViews.flatMap(([trait, view]) => has.has(trait) ? [view] : []), "picker"]
    }
    case "series": return ["chart", "table"]
    case "groups": return shape.series === 1 ? ["bars", "chart", "table"] : ["chart", "table"]
    case "tree": return ["tree-table", "graph", "list-detail", "table"]
    case "graph": return ["graph", "table"]
    case "rules": return ["rule-table"]
    case "cross": return ["grid", "table"]
    case "form": return shape.staged ? ["form", "steps"] : ["form"]
    case "file": return shape.many ? ["viewer", "gallery"] : ["viewer"]
    case "history": return ["versions", "table"]
  }
}

export function requirePresentation(source: Cardinality, view: Presentation, limits: Limits = uiLimits()) {
  const allowed = presentations(source, limits)
  if (!views.includes(view)) throw Error("Unknown presentation")
  if (!allowed.includes(view)) throw Error("UI cardinality: " + source.kind + " cannot use " + view)
}

export function chosenPresentation(source: Cardinality, chosen: string | undefined, limits: Limits = uiLimits()): Presentation {
  const allowed = presentations(source, limits)
  return allowed.find(view => view === chosen) ?? allowed[0]
}

export function collectionSwitch<V>(source: Cardinality, limits: Limits, project: (view: Presentation) => V, built: readonly Presentation[] = builtCollectionViews) {
  const offered = presentations(source, limits).filter(view => collectionViews.includes(view) && built.includes(view))
  return optionSet({ kind: "fixed", size: offered.length }, offered.map(project), limits)
}

type ShapedType = { kind: string; inner?: ShapedType; values?: readonly string[] }
type ShapedFields = { fields: readonly { key: string; type: ShapedType; marking: string }[] }
type ShapedObject = ShapedFields & { type: string; links: readonly { target: string; many: boolean }[]; lifecycle: { property: string; transitions: readonly { action: string }[] } | null }
export type RelationShape = { through: string; target: string; shape: Extract<Cardinality, { kind: "tree" | "graph" }> }

const inner = (type: ShapedType): ShapedType => type.kind === "option" && type.inner ? inner(type.inner) : type

export function fieldShape(type: ShapedType): Cardinality | null {
  const plain = inner(type)
  if (plain.kind === "bool") return { kind: "fixed", size: 2 }
  if (plain.kind === "enum") return { kind: "fixed", size: plain.values?.length ?? 0 }
  if (plain.kind === "list") return { kind: "collection" }
  return plain.kind === "int" || plain.kind === "decimal" || plain.kind === "quantity" ? { kind: "scalar" } : null
}

export function isFile(object: ShapedFields) {
  const text = (name: RegExp) => object.fields.some(field => inner(field.type).kind === "text" && name.test(field.key))
  return text(/^(media|content|mime)_type$/) && text(/(^|_)(uri|url|digest)$/)
}

const starts = /(^|_)(start|starts|started|from|begin|begins|opens|opened|check_in)(_|$)/
const ends: Readonly<Record<string, readonly string[]>> = { start: ["end"], starts: ["ends"], started: ["ended", "finished"], from: ["to", "until"],
  begin: ["end"], begins: ["ends"], opens: ["closes"], opened: ["closed"], check_in: ["check_out"] }

export function periodOf(object: ShapedFields): { start: string; end: string } | null {
  const dates = object.fields.filter(field => !field.marking && ["date", "instant"].includes(inner(field.type).kind))
  for (const { key, type } of dates) {
    const word = starts.exec(key)?.[2]
    const wanted = word ? ends[word]!.map(end => key.replace(starts, (_, before, __, after) => before + end + after)) : []
    const end = dates.find(field => wanted.includes(field.key) && inner(field.type).kind === inner(type).kind)
    if (end) return { start: key, end: end.key }
  }
  return null
}

export function hasPlace(object: ShapedFields) {
  const numbers = object.fields.filter(field => !field.marking && ["decimal", "quantity"].includes(inner(field.type).kind)).map(field => field.key)
  return numbers.some(key => /(^|_)(latitude|lat)$/.test(key) &&
    [key.replace(/latitude$/, "longitude"), key.replace(/lat$/, "lng"), key.replace(/lat$/, "lon")].some(other => other !== key && numbers.includes(other)))
}

export function objectShape(object: ShapedObject, may: (action: string) => boolean = () => true): Extract<Cardinality, { kind: "collection" | "tree" }> {
  if (object.links.some(link => link.target === object.type && !link.many)) return { kind: "tree" }
  const has: Trait[] = []
  const moves = object.lifecycle
  if (moves?.transitions.some(move => may(move.action)) && object.fields.some(field => field.key === moves.property && !field.marking)) has.push("status")
  if (object.fields.some(field => (inner(field.type).kind === "date" || inner(field.type).kind === "instant") && !field.marking)) has.push("date")
  if (periodOf(object)) has.push("period")
  if (isFile(object)) has.push("files")
  if (hasPlace(object)) has.push("place")
  return has.length ? { kind: "collection", has } : { kind: "collection" }
}

export function relationShapes(objects: readonly ShapedObject[]): RelationShape[] {
  return objects.flatMap(object => {
    const single = object.links.filter(link => !link.many)
    return [...new Set(single.map(link => link.target))].flatMap((target): RelationShape[] => {
      const count = single.filter(link => link.target === target).length
      if (target === object.type) return [{ through: object.type, target, shape: { kind: count === 1 ? "tree" : "graph" } }]
      if (count < 2) return []
      const parts = count === 2 && object.fields.some(field => inner(field.type).kind === "quantity")
      return [{ through: object.type, target, shape: { kind: parts ? "tree" : "graph" } }]
    })
  })
}

export function actionShape(action: { needs: readonly { binding: string; other: { binding: string } | null }[] }): Extract<Cardinality, { kind: "form" }> {
  return { kind: "form", staged: action.needs.some(need => !!need.other && need.other.binding !== need.binding) }
}

export function recordFile(object: ShapedFields): Extract<Cardinality, { kind: "file" }> | null {
  return isFile(object) ? { kind: "file", many: false } : null
}

export const declaredShapes = {
  access: { kind: "cross" },
  rules: { kind: "rules" },
  workflow: { kind: "graph" },
  lineage: { kind: "graph" },
  relations: { kind: "graph" },
  versions: { kind: "history" },
} as const satisfies Readonly<Record<string, Cardinality>>

function optionSet<T>(source: Extract<Cardinality, {kind:"fixed" | "collection"}>, items: T[], limits: Limits) {
  const cardinality = validateCardinality(source) as Extract<Cardinality, {kind:"fixed" | "collection"}>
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
