import type { ReviewReading, ReviewSource } from "./review.ts"
import type { AppTerm } from "./blueprint.ts"
import type { AccessMatrix } from "./access-matrix.ts"
import type { LayoutPreview } from "./layout-preview.ts"
import type { FlowGraph } from "./flow-graph.ts"

export type MappingSample = { source: ReviewSource; line: string; reference: string; error: string; steps: ReviewReading[] }
export type DecisionRow = {
  id:string
  action:string
  scope:string
  when:string
  requirement:string
  reason:string
  section:string
  item:string
  code:string
}

export type Term = { id: string; kind: string; flag: boolean }
export type Selection = { app: string; section: string; item: string }
export type Pick = { id: string; label: string }
export type Entry = Pick & { detail: string; tag: string }
export type Section = Pick & { count: string }
export type Input = {
  index: number
  key: string
  label: string
  hint: string
  value: string
  options: Pick[]
  multiline: boolean
}
export type Control = Pick & { tone: "primary" | "quiet" | "danger" }
export type ReleaseGroup = { label:string; tone:"normal"|"warning"|"caution"|"grant"|"remove"|"receipt"; rows:Pick[] }
export type ViewResultColumn = Pick & { detail: string }
export type ViewResultRow = { id: string; cells: string[]; link: string; share: number }
export type ViewResult = { kind: "view" | "stat" | "chart" | "table"; title: string; labelColumn: number; valueColumn: number; state: "idle" | "empty" | "ready" | "refused" | "stale"; message: string; sample: string; columns: ViewResultColumn[]; rows: ViewResultRow[] }
export type StudioPanel = Selection & {
  results?: ViewResult[]
  releaseGroups?: ReleaseGroup[]
  starters?: Entry[]
  actionOverview?: { item: string; label: string; key: string; english: string; arabic: string } | null
  stamp: string
  release: string
  state: string
  stale: boolean
  saved: boolean
  apps: Entry[]
  tools: Section[]
  title: string
  caption: string
  group: string
  rows: Entry[]
  heading: string
  description: string
  samples?: MappingSample[]
  decisions?: DecisionRow[]
  matrices: AccessMatrix[]
  graphs: FlowGraph[]
  layouts: LayoutPreview[]
  terms: Term[]
  vocabulary: AppTerm[]
  fields: Input[]
  controls: Control[]
  notes: string[]
  review: string
  testing: string
}
export type { StudioAction } from "./studio-boundary.ts"
export type Outcome = Selection & { outcome:string; stopped:string; observed:string; checks:Entry[]; ok: boolean; message: string; lines: string[]; samples: MappingSample[]; restart: boolean }
