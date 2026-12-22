import type { workspace } from "./dashboard.ts"
import { fieldLabel, projectModel } from "./generated-model.ts"
import { installedProjection } from "./objects.ts"

export type AutomaticStep = {
  id: string; kind: "timer" | "connector" | "answer"; domain: string; app: string; action: string; source: string; label: string
  after: string; wait: Wait[]; day: string; connector: string; operation: string; record: string
}

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const rows = (value: unknown) => Array.isArray(value) ? value.filter(dict) : []
const text = (value: unknown) => typeof value === "string" ? value : ""

const units = ["week", "day", "hour", "minute", "second"] as const
export type Wait = { unit: typeof units[number]; count: number }

export function waits(duration: string): Wait[] {
  const parts = /^P(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?$/.exec(duration)?.slice(1) ?? []
  return parts.flatMap((count, at) => count ? [{ unit: units[at]!, count: Number(count) }] : [])
}

function declared(artifacts: readonly unknown[]) {
  return rows(artifacts).flatMap(raw => {
    const artifact = dict(raw.artifact) ? raw.artifact : raw
    const extensions = dict(artifact.payload) && dict(artifact.payload.extensions) ? artifact.payload.extensions["norn.v2/1.0.0"] : undefined
    return artifact.kind === "action" && dict(extensions) && dict(extensions.action) ? [extensions.action] : []
  })
}

export function projectAutomaticSteps(artifacts: readonly unknown[]): AutomaticStep[] {
  const model = projectModel(artifacts)
  const actions = new Map(model.actions.map(action => [action.id, action]))
  const objects = new Map(model.objects.map(object => [object.type, object]))
  const areas = new Map(model.domains.map(domain => [domain.id, domain.label]))
  const named = (id: string) => actions.get(id)?.label ?? fieldLabel(id.slice(id.indexOf(".") + 1))
  return declared(artifacts).flatMap((action): AutomaticStep[] => {
    const source = dict(action.contract) ? text(action.contract.actionId) : ""
    if (!source) return []
    const domain = source.split(".")[0]!
    const base = { domain, app: areas.get(domain) ?? fieldLabel(domain), action: source, source: named(source), label: "", after: "", wait: [], day: "", connector: "", operation: "", record: "" }
    const day = (at: unknown) => {
      if (!dict(at)) return ""
      const type = actions.get(source)?.bindings.find(binding => binding.name === at.binding)?.objectType
      return objects.get(type ?? "")?.fields.find(field => field.key === at.property)?.label ?? fieldLabel(text(at.property))
    }
    return [
      ...rows(action.timers).map(timer => ({ ...base, id: source + "/timer/" + text(timer.id), kind: "timer" as const,
        label: named(text(timer.action)), after: text(timer.after), wait: waits(text(timer.after)), day: day(timer.at) })),
      ...rows(action.commands).map((command, at) => ({ ...base, id: source + "/connector/" + at, kind: "connector" as const,
        connector: text(command.connector), operation: fieldLabel(text(command.operation)), record: fieldLabel(text(command.doctype)) })),
      ...dict(action.acceptReceipt) ? [{ ...base, id: source + "/answer", kind: "answer" as const, label: base.source }] : [],
    ]
  }).sort((a, b) => a.app.localeCompare(b.app) || a.id.localeCompare(b.id))
}

export function stepTitle(step: AutomaticStep): string {
  return step.kind === "connector" ? step.operation + " " + step.record + " in " + step.connector : step.label
}

export function stepStart(step: AutomaticStep): string {
  if (step.kind === "answer") return "When a connector reports its result"
  if (step.kind === "connector") return "Right after “" + step.source + "”"
  const wait = step.wait.map(part => part.count + " " + part.unit + (part.count === 1 ? "" : "s")).join(" ") || step.after
  return wait ? wait + " after “" + step.source + "”" : "The day after " + step.day + ", set by “" + step.source + "”"
}

export async function automaticSteps(send: Parameters<typeof workspace>[0], pin: string) {
  const steps = await installedProjection(send, pin, projectAutomaticSteps)
  return { pin, steps: steps.map(({ app: _app, action: _action, ...step }) => step),
    apps: [...new Map(steps.map(step => [step.domain, step.app]))].map(([id, label]) => ({ id, label })) }
}
