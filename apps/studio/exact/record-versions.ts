import type { AppField } from "./blueprint.ts"
import { historyRows, displayText, valueKind } from "./record-surface.ts"
import { stageLabel, happened } from "./record-model.ts"
import type { CellRow, RecordSteps, StepStamp, WorkItem, WorkList } from "./work-items.ts"
import { modelNamespace } from "./blueprint.ts"
import { openWork, record } from "./work-session.ts"
import { descending, utcDay } from "./record-history.ts"
import { pageWord, personWord } from "./work-words.ts"

export type VersionField = { id: string; label: string; kind: string; value: string; state: "value" | "empty" | "unknown" | "hidden"; touched: number }
export type VersionStop = {
  position: number; version: number; at: string; moment: string; by: string; step: string; from: string; to: string; source: string; commit: number
  fields: VersionField[]
}
export type VersionDay = { id: string; day: string; changed: string }
export type RecordVersions = { stops: VersionStop[]; days: VersionDay[]; partial: boolean; truncated: boolean; named: boolean; complete: boolean }

export type CurrentField = Omit<VersionField, "touched">
export type VersionStep = { version: number; at: number; by: string; label: string; from: string; to: string; stage: string; recorded: Readonly<Record<string, string>> }

const stepLimit = 40
const bookkeeping = new Set(["id", "code", "label", "reference", "revision", "created_by", "updated_by", "updated_at"])

export function buildVersions(doc: unknown, type: string, id: string, version: number, current: readonly CurrentField[],
  steps: readonly VersionStep[], locale: string): RecordVersions {
  const rows = historyRows(doc, type, id)
  const { truncated, partial, days } = doc as { truncated?: unknown; partial?: unknown; days?: unknown }
  if (typeof truncated !== "boolean") throw Error("Invalid history")
  if (partial === true) {
    if (rows.length || !Array.isArray(days) || days.length > 32) throw Error("Invalid partial history")
    const labels = new Map(current.map(field => [field.id, field.label]))
    if (!days.every(entry => record(entry) && utcDay(entry.day)) || !descending(days.map(entry => entry.day))) throw Error("Invalid partial history")
    return { stops: [], partial: true, truncated, named: false, complete: false, days: days.map((entry): VersionDay => {
      if (!Array.isArray(entry.changedProperties) ||
          !entry.changedProperties.every((key: unknown) => typeof key === "string")) throw Error("Invalid partial history")
      const keys = entry.changedProperties as string[]
      return { id: entry.day, day: displayText("date", entry.day, [], locale),
        changed: keys.flatMap(key => labels.get(key) ?? []).join(", ") }
    }) }
  }
  if (partial !== undefined || days !== undefined || rows.length > 32 || rows.some(row => row.version > version) || !descending(rows.map(row => row.version))) throw Error("Record history changed")
  const changes = (doc as { versions: { changedProperties?: unknown }[] }).versions.map(({ changedProperties }) => {
    if (!Array.isArray(changedProperties) || !changedProperties.every(key => typeof key === "string")) throw Error("Invalid history")
    return new Set<string>(changedProperties)
  }).reverse()
  const byVersion = new Map(steps.map(step => [step.version, step]))
  const ascending = [...rows].reverse().map((row, index) => {
    const step = byVersion.get(row.version), before = Date.parse(rows[rows.length - index]?.recordedAt ?? "") || 0
    return { row, changed: changes[index]!, step: step && step.at <= Date.parse(row.recordedAt) && step.at > before ? step : undefined }
  })
  const edited = new Set(ascending.slice(1).flatMap(({ changed }) => [...changed]))
  const ordered = [...current.filter(field => edited.has(field.id)), ...current.filter(field => !edited.has(field.id))]
  const valued = ordered.map(field => {
    const touched = ascending.flatMap(({ changed }, index) => changed.has(field.id) ? [index] : [])
    return ascending.map((_, index): VersionField => {
      const last = touched.filter(at => at <= index).pop()
      const base = { id: field.id, label: field.label, kind: field.kind, touched: last === undefined ? 0 : last + 1 }
      if (field.state === "hidden") return { ...base, value: "", state: "hidden" }
      if (!touched.some(at => at > index)) return { ...base, value: field.value, state: field.state }
      if (last === undefined) return { ...base, value: "", state: !truncated ? "empty" : "unknown" }
      const step = ascending[last]!.step, known = field.id === "stage" ? step?.stage : step?.recorded[field.id]
      return known === undefined ? { ...base, value: "", state: "unknown" } : { ...base, value: known, state: known ? "value" : "empty" }
    })
  })
  const times = ascending.map(({ row }) => displayText("instant", row.recordedAt, [], locale))
  const stops = ascending.map(({ row, step }, index): VersionStop => ({
    position: index + 1, version: row.version,
    at: times[index]!, moment: times[index]!.replace(/\d\d:\d\d/, "$&" + row.recordedAt.slice(16, 19)), by: step?.by ?? "", step: step?.label ?? "",
    from: step && step.from !== step.to ? step.from : "", to: step?.to ?? "", source: row.source, commit: row.commit,
    fields: valued.map(field => field[index]!),
  }))
  return { stops, days: [], partial: false, truncated, named: stops.every(stop => stop.by !== ""),
    complete: stops.every(stop => stop.fields.every(field => field.state !== "unknown")) }
}

const shown = (field: AppField, value: unknown, locale: string) => displayText(valueKind(field.kind), value, [], locale)

export function appFields(fields: readonly AppField[], values: Readonly<Record<string, unknown>>, staged: boolean, locale: string): CurrentField[] {
  return [
    ...fields.map((field): CurrentField => {
      const value = shown(field, values[field.key], locale)
      return { id: field.key, label: field.label, kind: valueKind(field.kind), value, state: value ? "value" : "empty" }
    }),
    ...staged ? [{ id: "stage", label: "", kind: "stage", value: pageWord(locale, stageLabel(String(values.stage ?? ""))), state: "value" as const }] : [],
  ]
}

export function generatedFields(item: Pick<WorkItem, "facts" | "groups">): CurrentField[] {
  const kinds = new Map((item.groups ?? []).flatMap(group => group.values.map(value => [value.id, value.kind] as const)))
  return item.facts.filter(fact => fact.id && !fact.technical).map(fact => {
    const hidden = fact.value === "Protected" || fact.value === "Not shared with you", empty = fact.value === "—"
    return { id: fact.id!, label: fact.label, kind: kinds.get(fact.id!) ?? "text", value: hidden || empty ? "" : fact.value,
      state: hidden ? "hidden" : empty ? "empty" : "value" }
  })
}

export function appSteps(events: readonly CellRow[], reference: string, revision: number, version: number,
  names: ReadonlyMap<string, string>, words: Pick<RecordSteps, "stages" | "labels" | "recorded"> = {}, locale = "en"): VersionStep[] {
  const stage = (key: string) => words.stages?.[key] ?? pageWord(locale, stageLabel(key))
  const told = (key: string, label: string) => {
    if (["create", "edit"].includes(key)) return pageWord(locale, happened(label))
    const own = pageWord(locale, label)
    return own === label ? happened(label) : own
  }
  return events.slice(0, stepLimit).flatMap(({ values }) => {
    if (values.record_ref !== reference || !Number.isSafeInteger(values.revision) || typeof values.actor_id !== "string" ||
        typeof values.step_label !== "string" || typeof values.from_stage !== "string" || typeof values.to_stage !== "string" ||
        typeof values.occurred_at !== "string") return []
    return [{ version: version - revision + Number(values.revision), at: Date.parse(values.occurred_at), label: told(String(values.step_key), values.step_label !== "Created" && words.labels?.[String(values.step_key)] || values.step_label),
      by: personWord(values.actor_id, names, locale), from: values.from_stage && stage(values.from_stage), to: stage(values.to_stage),
      stage: stage(values.to_stage), recorded: words.recorded?.(values) ?? {} }]
  })
}

export function stampedSteps(doc: unknown, stamps: readonly StepStamp[]): VersionStep[] {
  const versions = record(doc) && Array.isArray(doc.versions) ? doc.versions.flatMap((entry: unknown) =>
    record(entry) && Number.isSafeInteger(entry.version) && Number.isSafeInteger(entry.logicalTime) && Array.isArray(entry.changedProperties) ?
      [{ version: Number(entry.version), time: Number(entry.logicalTime), changed: entry.changedProperties as unknown[], imported: !!entry.reportedSource }] : []) : []
  const newest = (field: string, below = Infinity) => versions.find(entry => entry.version < below && entry.changed.includes(field))?.version ?? 0
  const placed = stamps.flatMap(stamp => {
    const version = newest(stamp.at), index = versions.findIndex(entry => entry.version === version)
    return version && !versions[index]!.imported && stamp.time <= versions[index]!.time && stamp.time > (versions[index + 1]?.time ?? 0) && (!stamp.signed || newest(stamp.signed) === version) && stamp.holds.every(field => newest(field) <= version) ? [{ version, stamp }] : []
  })
  const clear = placed.filter(({ version }) => placed.filter(other => other.version === version).length === 1)
  return clear.map(({ version, stamp }) => ({ version, at: stamp.time, by: stamp.by, label: stamp.label, to: stamp.to, stage: stamp.to,
    from: stamp.state ? clear.find(other => other.stamp.state === stamp.state && other.version === newest(stamp.state, version))?.stamp.to ?? "" : "",
    recorded: stamp.state ? { [stamp.state]: stamp.to } : {} }))
}

export async function recordVersions(work: Awaited<ReturnType<typeof openWork>>, list: WorkList, selected: WorkItem, locale: string): Promise<(RecordVersions & { state: string })[]> {
  const nothing = (state: string) => [{ stops: [], days: [], partial: false, truncated: false, named: false, complete: false, state }]
  if (work.incomplete) return nothing("unavailable")
  const { id } = selected
  const design = work.active.designs.find(app => app.id === work.page.id)
  const values = list.records?.find(row => row.id === id)?.values
  const app = design?.kind === "records" && values ? { fields: design.model.fields, values, staged: design.model.steps.length > 0 } : undefined
  const type = app ? modelNamespace(design!) + ".Record" : selected.activity
  if (!type) return nothing("none")
  const response = await work.request("/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + "/lineage", {})
  if (!response.ok) return nothing(response.status === 403 ? "denied" : response.status === 404 && selected.guarded ? "protected" : response.status === 413 ? "long" : "unavailable")
  const doc: unknown = JSON.parse(await response.text())
  let steps: VersionStep[] = []
  const own: RecordSteps | undefined = app && design!.history && typeof values!.reference === "string" && Number.isSafeInteger(values!.revision)
    ? { reference: values!.reference, revision: Number(values!.revision) } : selected.steps
  if (own && !(record(doc) && doc.partial === true)) {
    const events = await work.timeline(own.reference).catch(() => undefined)
    steps = appSteps(events?.rows ?? [], own.reference, own.revision, selected.version, work.context.names ?? new Map(), own, work.context.locale)
  } else if (!own) steps = stampedSteps(doc, selected.stamps ?? [])
  const current = app ? appFields(app.fields, app.values, app.staged, locale) : generatedFields(selected).filter(field => !selected.steps || !bookkeeping.has(field.id))
    .map(field => selected.steps && field.id === "stage" ? { ...field, label: "", kind: "stage", value: stageLabel(field.value) } : field)
  return [{ ...buildVersions(doc, type, id, selected.version, current, steps, locale), state: "ready" }]
}
