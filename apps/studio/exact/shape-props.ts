import type { Cardinality, Presentation, Shape } from "./cardinality.ts"
import type { ChartPoint } from "./view-surfaces.ts"
import type { GridCell, GridColumn, GridRow, SortDir } from "./grid.ts"
import type { WorkFieldOption, WorkFormField } from "./work-items.ts"

export type PartState =
  | { kind: "ready" }
  | { kind: "loading" }
  | { kind: "empty"; text: string }
  | { kind: "error"; text: string; retry: boolean }
  | { kind: "refused"; text: string }
  | { kind: "no-access"; text: string }

export type PartAction = { id: string; label: string; enabled: boolean; reason: string }

type Fits = {
  scalar: "metric"
  fixed: "pills" | "cards" | "picker" | "grouped-list" | "table"
  collection: "list-detail" | "table" | "board" | "calendar" | "timeline" | "gallery" | "map" | "picker"
  series: "chart" | "table"
  groups: "bars" | "chart" | "table"
  tree: "tree-table" | "graph" | "list-detail" | "table"
  graph: "graph" | "table"
  rules: "rule-table"
  cross: "grid" | "table"
  form: "form" | "steps"
  file: "viewer" | "gallery"
  history: "versions" | "table"
}

export type ShapeViews = { [K in Shape]: Extract<Presentation, Fits[K]> }

export type Part<K extends Shape, Data> = {
  id: string
  label: string
  source: Extract<Cardinality, { kind: K }>
  view: ShapeViews[K]
  state: PartState
  data: Data
  actions: readonly PartAction[]
}

export type FigureData = { text: string; full: string; note: string; tone: string }
export type ChoiceData = { items: readonly (WorkFieldOption & { note: string; group: string })[]; selected: string }

export type GridPage = { total: number; hasMore: boolean; sortBy: string; sortDir: SortDir; query: string }
export type CollectionData = {
  columns: readonly GridColumn[]
  rows: readonly GridRow[]
  page: GridPage
  group: { by: string; lanes: readonly { id: string; label: string; rows: readonly string[] }[] } | null
  dates: { start: string; end: string } | null
  image: string
  place: { latitude: string; longitude: string } | null
}

export type SeriesData = { points: readonly ChartPoint[]; axis: string; value: string; chart: "bar" | "line" | "waterfall"; partial: boolean }

export type TreeRow = GridRow & { parent: string; depth: number; branch: "none" | "closed" | "open" }
export type TreeData = { columns: readonly GridColumn[]; rows: readonly TreeRow[]; totals: readonly GridCell[]; page: GridPage }

export type GraphNode = {
  id: string; label: string; kind: string; icon: string; tone: string; group: string
  facts: readonly { label: string; value: string }[]
  port: "both" | "in" | "out"
}
export type GraphEdge = { id: string; from: string; to: string; label: string; tone: string; branch: "" | "refused" | "declined" | "timeout"; insert: boolean }
export type GraphData = { nodes: readonly GraphNode[]; edges: readonly GraphEdge[]; selected: string; reached: readonly string[]; total: number }

export type RuleColumn = { id: string; label: string; part: "condition" | "outcome"; input: WorkFormField["kind"]; options: readonly WorkFieldOption[] }
export type RuleRow = {
  id: string; order: number; cells: readonly GridCell[]; enabled: boolean; matched: number | null; otherwise: boolean; decided: boolean
  problems: readonly { kind: "overlap" | "gap"; text: string }[]
}
export type RuleData = { columns: readonly RuleColumn[]; rows: readonly RuleRow[]; editable: boolean }

export type CrossCell = { row: string; column: string; value: string; text: string; tone: string; reason: string; editable: boolean }
export type CrossData = {
  rows: readonly { id: string; label: string; group: string }[]
  columns: readonly { id: string; label: string; note: string }[]
  cells: readonly CrossCell[]
  values: readonly WorkFieldOption[]
}

export type FormData = {
  fields: readonly WorkFormField[]
  steps: readonly { id: string; label: string; fields: readonly string[] }[]
  missing: readonly string[]
  problems: readonly { field: string; text: string }[]
}

export type FileMedia = "image" | "pdf" | "video" | "audio" | "email"
export type FileMark = { id: string; page: number; x: number; y: number; width: number; height: number; label: string; field: string }
export type FileItem = {
  id: string; name: string; media: FileMedia; address: string; digest: string; pages: number; bytes: number; seconds: number
  download: boolean; marks: readonly FileMark[]; facts: readonly { id: string; label: string; value: string }[]
}
export type FileData = { items: readonly FileItem[]; selected: string }

export type VersionChange = { field: string; label: string; before: string; after: string }
export type VersionItem = { id: string; at: string; by: string; action: string; current: boolean; changes: readonly VersionChange[] }
export type HistoryData = { items: readonly VersionItem[]; left: string; right: string; hasMore: boolean }

export type FigurePart = Part<"scalar", FigureData>
export type ChoicePart = Part<"fixed", ChoiceData>
export type CollectionPart = Part<"collection", CollectionData>
export type SeriesPart = Part<"series", SeriesData>
export type TreePart = Part<"tree", TreeData>
export type GraphPart = Part<"graph", GraphData>
export type RulePart = Part<"rules", RuleData>
export type CrossPart = Part<"cross", CrossData>
export type FormPart = Part<"form", FormData>
export type FilePart = Part<"file", FileData>
export type HistoryPart = Part<"history", HistoryData>
export type ShapePart = FigurePart | ChoicePart | CollectionPart | SeriesPart | TreePart | GraphPart | RulePart | CrossPart | FormPart | FilePart | HistoryPart
