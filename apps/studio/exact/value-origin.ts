import type { LimitLine } from "./value-limit.ts"

export type AsOf = { commit: number; at: string } | null

export type ValueRef =
  | { kind: "field"; source: string; type: string; id: string; field: string; asOf: AsOf }
  | { kind: "count"; source: string; metric: string; asOf: AsOf }
  | { kind: "cell"; source: string; snapshot: string; row: string; column: string; asOf: AsOf }
  | { kind: "result"; source: string; certificate: string; part: string; asOf: AsOf }

export type KnownState = "shown" | "hidden" | "not-recorded" | "unavailable" | "empty"
export type Known = { state: KnownState; text: string }

export type OriginMethod = "stored" | "step" | "entered" | "copied" | "count" | "total" | "difference" | "product" | "sum" | "running" | "calculated" | "model" | "estimate"
export type OriginStep = { id: "is" | "amount" | "from" | "rule" | "fields" | "add" | "by" | "who" | "doer" | "step" | "filled"; label: string; text: string }
export type OriginInput = { id: string; label: string; detail: string; value: Known; ref: OriginRef }
export type OriginSource = { id: string; field: string; system: string; record: string; version: string; fields: string; rule: string; at: Known }
export type OriginChange = {
  id: string; version: number; commit: number; at: string; first: boolean; fields: string
  who: Known; act: Known; why: Known; before: Known; after: Known
}
export type OriginUse = { id: string; kind: "action" | "field" | "view" | "count"; label: string; how: "checks" | "reads" | "changes" | "currency" | "counts" | "shows" | "adds" | "calculates" }

export type OriginDetail = { id: "type" | "record" | "field" | "action" | "version" | "commit" | "time" | "limit-then" | "limit-now"; text: string }

type Section<T> = { state: KnownState; items: T[]; more: boolean }

export type ValueOrigin = {
  available: boolean
  label: string
  subject: string
  value: Known
  trueAt: Known
  learnedAt: Known
  method: { state: KnownState; kind: OriginMethod; name: string; version: string; steps: OriginStep[] }
  limits: LimitLine[]
  asked: boolean
  unseen: "" | "who" | "how"
  capped: { applies: boolean; name: string; page: string }
  inputs: Section<OriginInput>
  sources: Section<OriginSource>
  changes: Section<OriginChange>
  uses: Section<OriginUse>
  record: { type: string; id: string }
  technical: OriginDetail[]
}

export type OriginRef = { kind: string; source: string; type: string; id: string; field: string; commit: number; at: string }

export const noRef: OriginRef = { kind: "", source: "", type: "", id: "", field: "", commit: 0, at: "" }
export const originLimit = 240
export const noCap = { applies: false, name: "", page: "" }

export const shown = (text: string): Known => ({ state: "shown", text })
export const known = (state: Exclude<KnownState, "shown">): Known => ({ state, text: "" })
export const section = <T>(state: KnownState, items: T[] = [], more = false): Section<T> => ({ state, items, more })

export function flatRef(ref: ValueRef): OriginRef {
  const when = { commit: ref.asOf?.commit ?? 0, at: ref.asOf?.at ?? "" }
  if (ref.kind === "count") return { kind: ref.kind, source: ref.source, type: "", id: "", field: ref.metric, ...when }
  if (ref.kind === "cell") return { kind: ref.kind, source: ref.source, type: ref.snapshot, id: ref.row, field: ref.column, ...when }
  if (ref.kind === "result") return { kind: ref.kind, source: ref.source, type: "", id: ref.certificate, field: ref.part, ...when }
  return { kind: ref.kind, source: ref.source, type: ref.type, id: ref.id, field: ref.field, ...when }
}

const printable = (value: unknown, limit: number): value is string => typeof value === "string" && value.length <= limit && !/[\x00-\x1f\x7f]/.test(value)

export function valueRef(raw: unknown): ValueRef {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw Error("Invalid value reference")
  const { kind, source, type, id, field, commit, at } = raw as Record<string, unknown>
  if (!printable(source, 256) || !source || !printable(type, 256) || !printable(id, 512) || !printable(field, 256) || !field ||
      !Number.isSafeInteger(commit) || Number(commit) < 0 || !printable(at, 40)) throw Error("Invalid value reference")
  const asOf = Number(commit) > 0 ? { commit: Number(commit), at } : null
  if (kind === "count") return { kind, source, metric: field, asOf }
  if (!id) throw Error("Invalid value reference")
  if (kind === "field") return { kind, source, type, id, field, asOf }
  if (kind === "cell") return { kind, source, snapshot: type, row: id, column: field, asOf }
  if (kind === "result") return { kind, source, certificate: id, part: field, asOf }
  throw Error("Invalid value reference")
}

export function unavailableOrigin(): ValueOrigin {
  return { available: false, label: "", subject: "", value: known("unavailable"), trueAt: known("unavailable"), learnedAt: known("unavailable"),
    method: { state: "unavailable", kind: "stored", name: "", version: "", steps: [] }, unseen: "", limits: [], asked: false, capped: noCap, inputs: section("unavailable"),
    sources: section("unavailable"), changes: section("unavailable"), uses: section("unavailable"), record: { type: "", id: "" }, technical: [] }
}
