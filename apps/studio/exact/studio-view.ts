import type { AppTerm } from "./blueprint.ts"
import type { AccessMatrix } from "./access-matrix.ts"
import type { LayoutPreview } from "./layout-preview.ts"
import type { FlowGraph } from "./flow-graph.ts"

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
export type StudioPanel = Selection & {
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
export type StudioAction = { command: string; values: string[]; digest: string }
export type Outcome = Selection & { ok: boolean; message: string; lines: string[]; restart: boolean }
