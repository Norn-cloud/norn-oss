import type { AppField } from "./blueprint.ts"
import { historyRows, displayText, valueKind } from "./record-surface.ts"
import { stageLabel } from "./record-model.ts"
import type { CellRow, RecordSteps, WorkItem, WorkList } from "./work-items.ts"
import { modelNamespace } from "./blueprint.ts"
import { openWork, record } from "./work-session.ts"

export type VersionField = { id: string; label: string; kind: string; value: string; state: "value" | "empty" | "unknown" | "hidden"; touched: number }
export type VersionStop = {
  version: number; at: string; by: string; step: string; from: string; to: string; source: string; commit: number; action: string
  fields: VersionField[]
}
export type VersionDay = { id: string; day: string; changed: string }
export type RecordVersions = { stops: VersionStop[]; days: VersionDay[]; partial: boolean; truncated: boolean; named: boolean; complete: boolean }

export type CurrentField = Omit<VersionField, "touched">
export type VersionStep = { version: number; at: number; by: string; label: string; from: string; to: string; action?: string; values?: Readonly<Record<string, string>> }

type ActionCall = { id: string; values: Record<string, unknown> }

const callPages = 5
const stepLimit = 40
const dayMs = 86_400_000

export function buildVersions(doc: unknown, type: string, id: string, version: number, current: readonly CurrentField[],
  steps: readonly VersionStep[], locale: string): RecordVersions {
  const rows = historyRows(doc, type, id)
  const { truncated, partial, days } = doc as { truncated?: unknown; partial?: unknown; days?: unknown }
  if (partial === true) {
    if (rows.length || !Array.isArray(days) || days.length > 32) throw Error("Invalid partial history")
    const labels = new Map(current.map(field => [field.id, field.label]))
    return { stops: [], partial: true, truncated: truncated === true, named: false, complete: false, days: days.map((entry): VersionDay => {
      if (!record(entry) || !Number.isSafeInteger(entry.day) || !Array.isArray(entry.changedProperties) ||
          !entry.changedProperties.every(key => typeof key === "string")) throw Error("Invalid partial history")
      const keys = entry.changedProperties as string[]
      return { id: String(entry.day), day: displayText("date", new Date(Number(entry.day) * dayMs).toISOString().slice(0, 10), [], locale),
        changed: keys.flatMap(key => labels.get(key) ?? []).join(", ") }
    }) }
  }
  if (!rows.length || rows[0]!.version !== version || rows.some((row, index) => row.version !== version - index)) throw Error("Record history changed")
  const changes = (doc as { versions: { changedProperties?: unknown }[] }).versions.map(({ changedProperties }) => {
    if (!Array.isArray(changedProperties) || !changedProperties.every(key => typeof key === "string")) throw Error("Invalid history")
    return new Set<string>(changedProperties)
  }).reverse()
  const byVersion = new Map(steps.map(step => [step.version, step]))
  const ascending = [...rows].reverse().map((row, index) => {
    const step = byVersion.get(row.version)
    return { row, changed: changes[index]!, step: step && step.at === Date.parse(row.recordedAt) ? step : undefined }
  })
  const whole = truncated !== true && ascending[0]!.row.version === 1
  const valued = current.map(field => {
    const touched = ascending.flatMap(({ changed }, index) => changed.has(field.id) ? [index] : [])
    return ascending.map((_, index): VersionField => {
      const last = touched.filter(at => at <= index).pop()
      const base = { id: field.id, label: field.label, kind: field.kind, touched: last === undefined ? 0 : ascending[last]!.row.version }
      if (field.state === "hidden") return { ...base, value: "", state: "hidden" }
      if (!touched.some(at => at > index)) return { ...base, value: field.value, state: field.state }
      if (last === undefined) return { ...base, value: "", state: whole ? "empty" : "unknown" }
      const known = ascending[last]!.step?.values?.[field.id]
      return known === undefined ? { ...base, value: "", state: "unknown" } : { ...base, value: known, state: known ? "value" : "empty" }
    })
  })
  const stops = ascending.map(({ row, step }, index): VersionStop => ({
    version: row.version, at: displayText("instant", row.recordedAt, [], locale), by: step?.by ?? "", step: step?.label ?? "",
    from: step && step.from !== step.to ? step.from : "", to: step?.to ?? "", source: row.source, commit: row.commit, action: step?.action ?? "",
    fields: valued.map(field => field[index]!),
  }))
  return { stops, days: [], partial: false, truncated: truncated === true, named: stops.every(stop => stop.by !== ""),
    complete: stops.every(stop => stop.fields.every(field => field.state !== "unknown")) }
}

const shown = (field: AppField, value: unknown, locale: string) => displayText(valueKind(field.kind), value, [], locale)

export const appText = (fields: readonly AppField[], locale: string): RecordSteps["text"] => (key, raw) => {
  const field = fields.find(entry => entry.key === key)
  return field ? shown(field, raw, locale) : key === "stage" && typeof raw === "string" ? stageLabel(raw) : undefined
}

export function appFields(fields: readonly AppField[], values: Readonly<Record<string, unknown>>, staged: boolean, locale: string): CurrentField[] {
  return [
    ...fields.map((field): CurrentField => {
      const value = shown(field, values[field.key], locale)
      return { id: field.key, label: field.label, kind: valueKind(field.kind), value, state: value ? "value" : "empty" }
    }),
    ...staged ? [{ id: "stage", label: "", kind: "stage", value: stageLabel(String(values.stage ?? "")), state: "value" as const }] : [],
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

export function appSteps(events: readonly CellRow[], calls: readonly ActionCall[], reference: string, revision: number, version: number,
  text: RecordSteps["text"], names: ReadonlyMap<string, string>): VersionStep[] {
  const byEvent = new Map<string, ActionCall>()
  for (const call of calls) {
    const { input, object } = call.values
    if (record(input) && record(input.ids) && typeof input.ids.event === "string" && record(object) && object.key === reference)
      byEvent.set(input.ids.event, call)
  }
  return events.slice(0, stepLimit).flatMap(({ id, values }) => {
    if (values.record_ref !== reference || !Number.isSafeInteger(values.revision) || typeof values.actor_id !== "string" ||
        typeof values.step_label !== "string" || typeof values.from_stage !== "string" || typeof values.to_stage !== "string" ||
        typeof values.occurred_at !== "string") return []
    const call = byEvent.get(id), input = call && record(call.values.input) ? call.values.input.input : undefined
    const written = call?.values.actor === values.actor_id && record(input) ? input : undefined
    return [{ version: version - revision + Number(values.revision), at: Date.parse(values.occurred_at), label: values.step_label,
      by: names.get(values.actor_id) ?? values.actor_id.replace(/^user:/, ""), from: values.from_stage && stageLabel(values.from_stage), to: stageLabel(values.to_stage),
      ...written ? { action: call!.id } : {},
      values: Object.fromEntries(Object.entries({ ...written, stage: values.to_stage }).flatMap(([key, raw]) => {
        const value = text(key, raw)
        return value === undefined ? [] : [[key, value]]
      })) }]
  })
}

async function actionCalls(read: (path: string) => Promise<string>, actors: readonly string[]): Promise<ActionCall[]> {
  const found: ActionCall[] = []
  for (const actor of actors) {
    const path = "/v1/objects/norn.ActionCall?limit=200&filter=" + encodeURIComponent(JSON.stringify({ all: [{ property: "actor", op: "eq", value: actor }] }))
    let after = ""
    for (let page = 0; page < callPages; page++) {
      const doc: unknown = JSON.parse(await read(path + (after && "&after=" + encodeURIComponent(after))))
      if (!record(doc) || doc.objectType !== "norn.ActionCall" || !Array.isArray(doc.records)) throw Error("Invalid action page")
      for (const call of doc.records)
        if (record(call) && typeof call.id === "string" && call.withheld === false && record(call.values)) found.push({ id: call.id, values: call.values })
      if (typeof doc.next !== "string" || !doc.next) break
      after = doc.next
    }
  }
  return found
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
  const own = app && design!.history && typeof values!.reference === "string" && Number.isSafeInteger(values!.revision)
    ? { reference: values!.reference, revision: Number(values!.revision), text: appText(app.fields, locale) } : selected.steps
  if (own && !(record(doc) && doc.partial === true)) {
    const events = await work.timeline(own.reference).catch(() => undefined)
    const actors = [...new Set((events?.rows ?? []).slice(0, stepLimit).flatMap(row => typeof row.values.actor_id === "string" ? [row.values.actor_id] : []))].slice(0, 6)
    const read = async (path: string) => {
      const answer = await work.request(path, {})
      if (!answer.ok) throw Error("Read unavailable")
      return answer.text()
    }
    const calls = await actionCalls(read, actors).catch(() => [])
    steps = appSteps(events?.rows ?? [], calls, own.reference, own.revision, selected.version, own.text, work.context.names ?? new Map())
  }
  const current = app ? appFields(app.fields, app.values, app.staged, locale) : generatedFields(selected)
  return [{ ...buildVersions(doc, type, id, selected.version, current, steps, locale), state: "ready" }]
}
