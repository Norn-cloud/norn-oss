import { requirePresentation, uiLimits, type Cardinality, type Limits } from "./cardinality.ts"

const sources = {
  total: { kind:"scalar" }, due: { kind:"scalar" }, received: { kind:"scalar" }, unpaid: { kind:"scalar" },
  orders: { kind:"collection" },
} as const satisfies Record<string, Cardinality>
const accents = ["norn", "indigo", "emerald", "violet", "amber"] as const
type Binding = { [K in keyof typeof sources]: typeof sources[K]["kind"] extends "scalar" ? K : never }[keyof typeof sources]
export type MetricValues = Record<Binding, { label: string; value: string; tone: string; share: number }>
type Accent = typeof accents[number]
type Block = { kind: "drawer" } | { kind: "heading"; text: string } | { kind: "chart" } | { kind: "row"; keys: Binding[] } | { kind: "note"; text: string } | { kind: "review" } | { kind: "orders"; filter: "all" | "open" | "flagged" }

function label(value: string, limit: number) {
  if (typeof value !== "string" || !value.trim() || value.length > limit || /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value)) throw Error("Invalid text")
  return value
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
export function chart(): Block { return { kind: "chart" } }
export function review(): Block { return { kind: "review" } }

type Band = Block | { kind: "columns"; children: Block[] }
export function heading(text: string): Block {
  return { kind: "heading", text: label(text, 64) }
}
export function cashDesk(): Block { return { kind: "drawer" } }
function validate(b: Block): Block {
  if (Object.hasOwn(b, "cardinality") || Object.hasOwn(b, "limits") || Object.hasOwn(b, "source"))
    throw Error("A layout cannot override binding metadata")
  if (b.kind === "drawer") return cashDesk()
  if (b.kind === "row" && Array.isArray(b.keys)) return row(...b.keys)
  if (b.kind === "heading") return heading(b.text)
  if (b.kind === "note") return note(b.text)
  if (b.kind === "orders") return orders(b.filter)
  if (b.kind === "chart") return chart()
  if (b.kind === "review") return review()
  throw Error("Unknown block")
}
export function columns(left: Block, right: Block): Band {
  return { kind: "columns", children: [validate(left), validate(right)] }
}

export function screen(id: string, title: string, accent: Accent, ...blocks: Band[]) {
  if (typeof id !== "string" || !/^[a-z][a-z0-9-]{0,39}$/.test(id) || !accents.includes(accent)) throw Error("Invalid screen id or accent")
  if (!blocks.length || blocks.length > 12) throw Error("Expected 1–12 blocks")
  const checked = blocks.map(b => {
    if (b.kind !== "columns") return validate(b)
    if (!Array.isArray(b.children) || b.children.length !== 2) throw Error("Expected two columns")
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
  if (!Number.isSafeInteger(limits.cards) || limits.cards < 1 || limits.cards > 6) throw Error("Invalid card limit")
  if (!Array.isArray(input) || input.length > 24) throw Error("Invalid screen list")
  const seen = new Set<string>()
  return input.map((item: ReturnType<typeof screen> & { revision: number; ticket?: string }) => {
    if (!Array.isArray(item.blocks) || !Number.isSafeInteger(item.revision) || item.revision < 1 || seen.has(item.id)) throw Error("Invalid revision or duplicate screen")
    const s = screen(item.id, item.title, item.accent, ...item.blocks)
    seen.add(s.id)
    const drawer = s.blocks[0]?.kind === "drawer"
    const page = { id: "dashboard-" + s.id, label: s.title, short: s.title, owner: "dashboards",
      icon: drawer ? "symbol:document" : s.blocks.some(b => b.kind === "chart") ? "symbol:chart" : "symbol:list",
      tone: drawer ? "amber" : s.accent === "norn" ? "violet" : s.accent }
    if (item.ticket !== undefined && !/^[a-f0-9-]{36}$/.test(item.ticket)) throw Error("Invalid page ticket")
    return { drawer, page, ticket: item.ticket ?? "", id: s.id, title: s.title, revision: item.revision, bands: s.blocks.filter(b => b.kind !== "drawer").flatMap((b): Band[] => {
      if (b.kind !== "columns") return metricRows(b, limits)
      const cards = b.children.reduce((n, child) => n + (child.kind === "row" ? child.keys.length : 0), 0)
      return cards > limits.cards ? b.children.flatMap(child => metricRows(child, limits)) : [b]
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
