import { Option, Schema } from "effect"

import { Question } from "./Answer.ts"
import { payloadField } from "./Definition.ts"

export const ChartKind = Schema.Literals(["line", "bar", "area", "pie"])
export type ChartKind = typeof ChartKind.Type

export const TileView = Schema.Struct({ kind: Schema.Literals(["chart", "table", "number"]), chart: Schema.optionalKey(ChartKind) })
export type TileView = typeof TileView.Type

export const QuestionJson = Schema.Record(Schema.String, Schema.Unknown)
export type QuestionJson = typeof QuestionJson.Type

export const Tile = Schema.Struct({
  id: Schema.String,
  title: Schema.String,
  question: QuestionJson,
  view: TileView,
  layout: Schema.Struct({ x: Schema.Number, y: Schema.Number, w: Schema.Number, h: Schema.Number }),
})
export type Tile = typeof Tile.Type

export const Origin = Schema.Struct({
  by: Schema.Literals(["studio", "code", "assistant"]),
  proposal: Schema.optionalKey(Schema.String),
  model: Schema.optionalKey(Schema.String),
  request: Schema.optionalKey(Schema.String),
})

export const Dashboard = Schema.Struct({ title: Schema.String, tiles: Schema.Array(Tile), origin: Schema.optionalKey(Origin) })
export type Dashboard = typeof Dashboard.Type

export const EMPTY_DASHBOARD: Dashboard = { title: "", tiles: [] }

export const StoredDashboard = Schema.Struct({ id: Schema.String, version: Schema.Number, dashboard: Dashboard })
export type StoredDashboard = typeof StoredDashboard.Type

export const questionOf = (tile: Pick<Tile, "question">): Option.Option<Question> => Schema.decodeUnknownOption(Question)(tile.question)

export const questionJson = (question: Question): QuestionJson => ({ ...question })

export const tileTitle = (tile: Pick<Tile, "title">): string => tile.title || "Untitled question"

export const dashboardTitle = (dashboard: Pick<Dashboard, "title">): string => dashboard.title || "Untitled dashboard"

export const slugOf = (title: string): string => title.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "") || "untitled"

export const dashboardId = (title: string, unique: string): string => `studio.dashboard.${slugOf(title)}_${unique}`

export const layoutTiles = (tiles: readonly Tile[]): readonly Tile[] => {
  let x = 0
  let y = 0
  return tiles.map((tile) => {
    const w = Math.min(Math.max(tile.layout.w, 1), 2)
    if (x + w > 2) {
      x = 0
      y += 1
    }
    const placed = { ...tile, layout: { x, y, w, h: 1 } }
    x += w
    if (x >= 2) {
      x = 0
      y += 1
    }
    return placed
  })
}

export const freshTileId = (tiles: readonly Pick<Tile, "id">[]): string => {
  const used = new Set(tiles.map(({ id }) => id))
  let index = tiles.length + 1
  while (used.has(`tile_${index}`)) index += 1
  return `tile_${index}`
}

export const duplicateDashboard = (dashboard: Dashboard): Dashboard => ({ title: `${dashboard.title} (copy)`, tiles: dashboard.tiles })

export const dashboardField = (pointer: string | null): string | null => {
  const [head, index] = payloadField(pointer)
  if (head === "title") return "title"
  if (head === "tiles" && index !== undefined && /^\d+$/.test(index)) return `tile.${index}`
  if (head === "tiles") return "tiles"
  return null
}

export const VIEWS = [
  { value: "number", label: "Number" },
  { value: "chart:line", label: "Line chart" },
  { value: "chart:area", label: "Area chart" },
  { value: "chart:bar", label: "Bar chart" },
  { value: "chart:pie", label: "Pie chart" },
  { value: "table", label: "Table" },
] as const

export const viewKey = (view: TileView): string => (view.kind === "chart" ? `chart:${view.chart ?? "line"}` : view.kind)

export const viewOf = (key: string): TileView => {
  if (key === "table" || key === "number") return { kind: key }
  const chart = key.slice("chart:".length)
  return chart === "bar" || chart === "area" || chart === "pie" ? { kind: "chart", chart } : { kind: "chart", chart: "line" }
}

export const viewWords = (view: TileView): string => (view.kind === "number" ? "single number" : view.kind === "table" ? "table" : `${view.chart ?? "line"} chart`)

export const defaultView = (question: Pick<Question, "groupBy">): TileView => {
  const by = question.groupBy?.[0]
  if (by === undefined) return { kind: "number" }
  return by.grain === undefined ? { kind: "chart", chart: "bar" } : { kind: "chart", chart: "line" }
}

export const tileMetrics = (tile: Pick<Tile, "question">): readonly string[] =>
  Option.match(questionOf(tile), { onNone: () => [], onSome: (question) => question.aggregate.map(({ metric }) => metric) })

export const ProposalState = Schema.Literals(["pending", "refused", "accepted", "declined"])
export type ProposalState = typeof ProposalState.Type

export const Proposal = Schema.Struct({
  id: Schema.String,
  request: Schema.String,
  targetId: Schema.String,
  targetVersion: Schema.NullOr(Schema.Number),
  definition: Dashboard,
  verdict: Schema.Struct({
    admitted: Schema.Boolean,
    findings: Schema.Array(Schema.Struct({ code: Schema.String, message: Schema.String, pointer: Schema.NullOr(Schema.String) })),
    restatement: Schema.NullOr(Schema.String),
    note: Schema.String,
  }),
  state: ProposalState,
  model: Schema.String,
  installed: Schema.NullOr(Schema.Struct({ id: Schema.String, version: Schema.Number })),
  costMicroUsd: Schema.Number,
  createdAtMs: Schema.Number,
})
export type Proposal = typeof Proposal.Type

export const ProposalListing = Schema.Struct({ proposals: Schema.Array(Proposal), spentMicroUsd: Schema.Number, capMicroUsd: Schema.Number })
export type ProposalListing = typeof ProposalListing.Type

export const PROPOSAL_STATES: Readonly<Record<ProposalState, { readonly label: string; readonly tone: "success" | "danger" | "neutral" | "info" }>> = {
  pending: { label: "Admitted, awaiting you", tone: "info" },
  refused: { label: "Refused by the checker", tone: "danger" },
  accepted: { label: "Accepted", tone: "success" },
  declined: { label: "Declined", tone: "neutral" },
}

export const dollars = (micro: number): string => (micro < 10_000 ? "under $0.01" : `$${(micro / 1_000_000).toFixed(2)}`)
