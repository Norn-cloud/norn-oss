import type { ReleaseStory } from "./release-review.ts"
import type { PastReport, RuleSheet } from "./rule-table.ts"
import type { ReviewReading, ReviewSource } from "./review.ts"
import type { AppTerm } from "./blueprint.ts"
import type { AccessPage } from "./access-matrix.ts"
import type { LayoutPreview } from "./layout-preview.ts"
import type { FlowGraph } from "./flow-graph.ts"
import type { GraphInput } from "./graph.ts"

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

export type Said = { en: string; ar: string }
export type ActionCheck = Selection & { id: string; kind: string; name: Said; requirement: Said; reason: Said }
export type ActionPart = { id: string; group: string; label: Said; detail: Said }
export type ActionPerson = { id: string; label: Said }
export type ActionOverview = { item: string; label: string; people: ActionPerson[]; checks: ActionCheck[]; parts: ActionPart[] }

export type TraceStep = {
  id: string; label: string; person: string; role: string; outcome: "allowed" | "refused" | "waiting"
  code: string; rule: string; reason: string; from: string; to: string; before: string; version: string; values: { label: string; value: string }[]
}

export type Term = { id: string; kind: string; flag: boolean }
export type Selection = { app: string; section: string; item: string }
export type Pick = { id: string; label: string }
export type Entry = Pick & { detail: string; tag: string; at?: string }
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
export type ModelEntry = Pick & { icon: string; count: number }
export type ModelField = Pick & { kind: string; note: string; locked: boolean }
export type ModelAction = Pick & { people: string }
export type ModelRule = Pick & { refusal: boolean; note: string }
export type ModelType = Pick & { icon: string; locked: boolean; fields: ModelField[]; actions: ModelAction[]; rules: ModelRule[]; links: (Selection & { id: string })[]; pages: string[] }
export type ModelHome = { models: ModelEntry[]; chosen: string; drafted: boolean; types: ModelType[]; problem: string }
export type StudioPanel = Selection & {
  home?: ModelHome[]
  leftOut?: string[]
  releaseGroups?: ReleaseGroup[]
  story?: ReleaseStory | null
  starters?: Entry[]
  members?: Entry[]
  actionOverview?: ActionOverview | null
  path?: GraphInput | null
  sheet?: RuleSheet | null
  cases?: Entry[]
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
  access?: AccessPage[]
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
export type Outcome = Selection & { field?: string; outcome:string; stopped:string; observed:string; checks:Entry[]; ok: boolean; message: string; lines: string[]; samples: MappingSample[]; trace?: TraceStep[]; past?: PastReport; restart: boolean }
