import type { ObjectDef, QualifiedId, ViewColumn } from "@norn/authoring/v2"
import { workQueue, interaction } from "./work-pages.ts"
import { requirePresentation, uiLimits, validateLimits, type Cardinality, type Limits } from "./cardinality.ts"
import {
  calendar,
  gallery,
  roster,
  timeline,
  boundWidget,
  type ChartOptions,
  type ChartWidget,
  type ExactMetricsOptions,
  type ExactOptions,
  type LiteralViewId,
  type MetricsOptions,
  type MetricsWidget,
  type StrictView,
  type ViewColumnKey,
  type ViewWidget,
} from "./view-widgets.ts"

const sources = {
  total: { kind:"scalar" }, due: { kind:"scalar" }, received: { kind:"scalar" }, unpaid: { kind:"scalar" },
  orders: { kind:"collection" },
} as const satisfies Record<string, Cardinality>
const accents = ["norn", "indigo", "emerald", "violet", "amber"] as const
type Binding = { [K in keyof typeof sources]: typeof sources[K]["kind"] extends "scalar" ? K : never }[keyof typeof sources]
export type MetricValues = Record<Binding, { label: string; value: string; tone: string; share: number }>
type Accent = typeof accents[number]
type Block = { kind: "drawer" } | { kind: "heading"; text: string } | { kind: "chart"; view?: never } | { kind: "row"; keys: Binding[] } | { kind: "note"; text: string } | { kind: "review" } | { kind: "orders"; filter: "all" | "open" | "flagged" }

function label(value: string, limit: number) {
  if (typeof value !== "string" || !value.trim() || value.length > limit || /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value)) throw Error("Invalid text")
  return value
}
function exactObject(value: unknown, keys: string[]) {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw Error("Invalid screen structure")
  const prototype = Object.getPrototypeOf(value)
  const properties = Reflect.ownKeys(value)
  if ((prototype !== Object.prototype && prototype !== null) || properties.length !== keys.length ||
      properties.some(key => typeof key !== "string" || !keys.includes(key) ||
        !Object.hasOwn(Object.getOwnPropertyDescriptor(value, key)!, "value")) ||
      keys.some(key => !Object.hasOwn(value, key))) throw Error("Invalid screen structure")
}
function denseArray(value: unknown, minimum: number, maximum: number) {
  if (!Array.isArray(value) || value.length < minimum || value.length > maximum ||
      Object.getPrototypeOf(value) !== Array.prototype || Reflect.ownKeys(value).length !== value.length + 1)
    throw Error("Invalid screen structure")
  for (let i=0;i<value.length;i++) {
    const field = Object.getOwnPropertyDescriptor(value,i)
    if (!field || !Object.hasOwn(field,"value")) throw Error("Invalid screen structure")
  }
}
function checkKind(value:unknown) {
  const descriptor = value && typeof value === "object" && Object.getOwnPropertyDescriptor(value,"kind")
  if (!descriptor || !Object.hasOwn(descriptor,"value")) throw Error("Invalid screen structure")
}
export function row(...keys: Binding[]): Block {
  if (!keys.length || new Set(keys).size !== keys.length) throw Error("Expected distinct registered metrics")
  for (const key of keys) {
    if (typeof key !== "string" || !Object.hasOwn(sources,key)) throw Error("Unknown metric")
    requirePresentation(sources[key], "metric")
  }
  return { kind: "row", keys }
}
export function note(text: string): Block {
  return { kind: "note", text: label(text, 240) }
}
export function orders(filter: "all" | "open" | "flagged"): Block {
  if (filter !== "all" && filter !== "open" && filter !== "flagged") throw Error("Unknown order filter")
  requirePresentation(sources.orders, "table")
  return { kind: "orders", filter }
}
export function metrics(...keys: readonly [Binding, ...Binding[]]): Block
export function metrics<
  const Id extends QualifiedId,
  D extends ObjectDef,
  S extends Readonly<Record<string, ViewColumn<D>>>,
  const O extends MetricsOptions<ViewColumnKey<NoInfer<S>>>,
>(
  view: StrictView<Id, D, S>,
  options: ExactMetricsOptions<O, ViewColumnKey<NoInfer<S>>>,
): MetricsWidget<LiteralViewId<Id>, O["columns"]>
export function metrics(...args: unknown[]): Block | ViewWidget {
  if (!args.length || typeof args[0] === "string") return row(...args as Binding[])
  if (args.length !== 2) throw Error("Invalid view widget")
  return boundWidget("metrics", args[0], args[1])
}
export function chart(): Block
export function chart<
  const Id extends QualifiedId,
  D extends ObjectDef,
  S extends Readonly<Record<string, ViewColumn<D>>>,
  const O extends ChartOptions<ViewColumnKey<NoInfer<S>>>,
>(
  view: StrictView<Id, D, S>,
  options: ExactOptions<O, ChartOptions<ViewColumnKey<NoInfer<S>>>>,
): ChartWidget<LiteralViewId<Id>, O>
export function chart(...args: unknown[]): Block | ViewWidget {
  if (!args.length) return { kind: "chart" }
  if (args.length !== 2) throw Error("Invalid view widget")
  return boundWidget("chart", args[0], args[1])
}
export function review(): Block { return { kind: "review" } }

type Band = Block | { kind: "columns"; children: Block[] }
export function heading(text: string): Block {
  return { kind: "heading", text: label(text, 64) }
}
export function cashDesk(): Block { return { kind: "drawer" } }
export { calendar, roster, timeline, gallery }
export function checkReason(reason: string) {
  if (typeof reason !== "string" || reason.trim() !== reason || reason.length < 12 || reason.length > 200) throw Error("Say why this departs from the default")
  return reason
}
export function override<const T>(value: T, reason: string): T { checkReason(reason); return value }
export function custom<const T>(value: T, reason: string): T { checkReason(reason); return value }
export const UI = { override, custom, metrics, chart, calendar, roster, timeline, gallery, orders, review, heading, note, columns, workQueue, interaction }

function validate(b: Block): Block {
  checkKind(b)
  if (["cardinality", "limits", "source", "size"].some(key => Object.hasOwn(b, key)))
    throw Error("UI cardinality: layouts cannot override binding metadata")
  if (b.kind === "drawer") { exactObject(b, ["kind"]); return cashDesk() }
  if (b.kind === "row") {
    exactObject(b, ["kind", "keys"])
    denseArray(b.keys, 1, 4)
    return row(...b.keys)
  }
  if (b.kind === "heading") { exactObject(b, ["kind", "text"]); return heading(b.text) }
  if (b.kind === "note") { exactObject(b, ["kind", "text"]); return note(b.text) }
  if (b.kind === "orders") { exactObject(b, ["kind", "filter"]); return orders(b.filter) }
  if (b.kind === "chart") { exactObject(b, ["kind"]); return chart() }
  if (b.kind === "review") { exactObject(b, ["kind"]); return review() }
  throw Error("Unknown block")
}
export function columns(left: Block, right: Block): Band {
  return { kind: "columns", children: [validate(left), validate(right)] }
}

export function screen(id: string, title: string, accent: Accent, ...blocks: Band[]) {
  if (typeof id !== "string" || !/^[a-z][a-z0-9-]{0,39}$/.test(id) || !accents.includes(accent)) throw Error("Invalid screen id or accent")
  label(title, 64)
  denseArray(blocks, 1, 12)
  const checked = blocks.map(b => {
    checkKind(b)
    if (b.kind !== "columns") return validate(b)
    exactObject(b, ["kind", "children"])
    denseArray(b.children, 2, 2)
    return columns(b.children[0]!, b.children[1]!)
  })
  if (checked.some((b, i) => b.kind === "drawer" ? i !== 0 : b.kind === "columns" && b.children.some(child => child.kind === "drawer")))
    throw Error("The cash desk must appear once at the top")
  const flat = checked.flatMap(b => b.kind === "columns" ? b.children : [b])
  const keys = flat.flatMap(b => b.kind === "row" ? b.keys : [])
  if (new Set(keys).size !== keys.length) throw Error("Duplicate metric binding")
  for (const kind of ["chart", "orders", "review"]) {
    if (flat.filter(b => b.kind === kind).length > 1) throw Error("Duplicate " + kind)
  }
  return { id, title: label(title, 64), accent, blocks: checked }
}

function metricRows(b: Block, limits: Limits): Block[] {
  if (b.kind !== "row") return [b]
  const chunks: Block[] = []
  for (let i = 0; i < b.keys.length; i += limits.cards) {
    const keys = b.keys.slice(i, i + limits.cards)
    requirePresentation({kind:"fixed", size:keys.length}, "cards", limits)
    chunks.push(row(...keys))
  }
  return chunks
}
export function present(input: unknown, limits: Limits = uiLimits()) {
  const bounded = validateLimits(limits)
  if (!Array.isArray(input)) throw Error("Invalid screen list")
  denseArray(input,0,24)
  const seen = new Set<string>()
  return input.map((item: unknown) => {
    exactObject(item, ["id", "title", "accent", "blocks", "revision",
      ...(item && typeof item === "object" && Object.hasOwn(item, "ticket") ? ["ticket"] : []),
      ...(item && typeof item === "object" && Object.hasOwn(item, "page") ? ["page"] : [])])
    const saved = item as ReturnType<typeof screen> & { revision: number; ticket?: string }
    if (!Number.isSafeInteger(saved.revision) || saved.revision < 1 || seen.has(saved.id)) throw Error("Invalid revision or duplicate screen")
    denseArray(saved.blocks,1,12)
    const s = screen(saved.id, saved.title, saved.accent, ...saved.blocks)
    seen.add(s.id)
    const drawer = s.blocks[0]?.kind === "drawer"
    const page = { id: "dashboard-" + s.id, label: s.title, short: s.title, owner: "dashboards",
      icon: drawer ? "symbol:document" : s.blocks.some(b => b.kind === "chart") ? "symbol:chart" : "symbol:list",
      tone: drawer ? "amber" : s.accent === "norn" ? "violet" : s.accent }
    if (saved.ticket !== undefined && (typeof saved.ticket !== "string" || !/^[a-f0-9-]{36}$/.test(saved.ticket))) throw Error("Invalid page ticket")
    return { drawer, page, ticket: saved.ticket ?? "", id: s.id, title: s.title, revision: saved.revision, bands: s.blocks.filter(b => b.kind !== "drawer").flatMap((b): Band[] => {
      if (b.kind !== "columns") return metricRows(b, bounded)
      const cards = b.children.reduce((n, child) => n + (child.kind === "row" ? child.keys.length : 0), 0)
      return cards > bounded.cards ? b.children.flatMap(child => metricRows(child, bounded)) : [b]
    }).map((band, i) => ({
      id: s.id + "-" + i,
      blocks: (band.kind === "columns" ? band.children : [band]).map((b, j) => ({
        id: s.id + "-" + i + "-" + j, kind: b.kind,
        text: b.kind === "note" || b.kind === "heading" ? b.text : b.kind === "orders" ? b.filter : "",
        tiles: b.kind === "row" ? b.keys.map(k => ({
          id: k, tone: s.accent,
        })) : [],
      })),
    })) }
  })
}
