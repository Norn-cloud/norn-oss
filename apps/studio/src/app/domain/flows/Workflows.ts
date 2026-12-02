import { Schema } from "effect"

import type { Catalog } from "../../../lib/catalog.ts"
import { words } from "../../../lib/format.ts"
import type { Artifact } from "../../../lib/wire.ts"
import type { Lifecycle, Transition } from "./Tree.ts"

type Action = Extract<Artifact, { kind: "action" }>
type Law = Extract<Artifact, { kind: "law" }>

export interface Step {
  readonly transition: Transition
  readonly actions: readonly Action["payload"][]
}

export interface Workflow {
  readonly objectType: string
  readonly description: string | undefined
  readonly lifecycle: Lifecycle
  readonly steps: readonly Step[]
  readonly laws: readonly Law["payload"][]
}

export function workflows(definitions: readonly Artifact[]): Workflow[] {
  const actions = definitions.flatMap((envelope) => (envelope.kind === "action" ? [envelope.payload] : []))
  const laws = definitions.flatMap((envelope) => (envelope.kind === "law" ? [envelope.payload] : []))
  return definitions.flatMap((envelope) => {
    if (envelope.kind !== "entity" || !("objectType" in envelope.payload)) return []
    const { name, description, lifecycles } = envelope.payload.objectType
    return (lifecycles ?? []).map((lifecycle) => ({
      objectType: name,
      description,
      lifecycle,
      steps: (lifecycle.transitions ?? []).map((transition) => ({
        transition,
        actions: actions.filter(
          ({ effectProgram }) =>
            effectProgram?.kind === "fire_transition" && effectProgram.objectKind === name && effectProgram.lifecycle === lifecycle.property && effectProgram.transition === transition.id,
        ),
      })),
      laws: laws.filter(({ scope }) => scope.objectTypes.includes(name)),
    }))
  })
}

export const workflowKey = (workflow: Pick<Workflow, "objectType" | "lifecycle">): string => `${workflow.objectType}:${workflow.lifecycle.property}`

export const workflowAnchor = (workflow: Pick<Workflow, "objectType" | "lifecycle">): string => `workflow-${workflow.objectType}-${workflow.lifecycle.property}`

export const guardedFields = (guards: readonly string[]): string[] => [
  ...new Set(guards.flatMap((guard) => [...guard.matchAll(/\bself\.([A-Za-z_][A-Za-z0-9_]*)/g)].map(([, field = ""]) => field.replaceAll("_", " ")))),
]

export interface RunFlow {
  readonly title: string
  readonly steps: ReadonlyMap<string, string>
}

export interface WorkflowHeading {
  readonly title: string | undefined
  readonly titleLang: string | undefined
  readonly property: string | undefined
  readonly propertyLang: string | undefined
}

export function workflowHeading(workflow: Pick<Workflow, "objectType" | "lifecycle">, flows: ReadonlyMap<string, RunFlow>, catalog: Pick<Catalog, "byName"> | undefined): WorkflowHeading {
  const flow = flows.get(workflow.objectType)
  const concept = catalog?.byName.get(workflow.objectType)
  const field = concept?.fields.find(({ id }) => id === workflow.lifecycle.property)
  return {
    title: flow?.title ?? concept?.title,
    titleLang: flow === undefined ? concept?.titleLang : undefined,
    property: field?.label,
    propertyLang: field?.labelLang,
  }
}

const optionalText = Schema.optional(Schema.NullOr(Schema.String))

export const FlowItem = Schema.Struct({
  id: Schema.String,
  title: optionalText,
  flow: Schema.optional(Schema.NullOr(Schema.Struct({ flowId: optionalText, version: optionalText, title: optionalText }))),
  canStart: Schema.optional(Schema.NullOr(Schema.Boolean)),
})
export type FlowItem = typeof FlowItem.Type

export const FlowList = Schema.Struct({ items: Schema.Array(FlowItem) })
export type FlowList = typeof FlowList.Type

export const FlowPayload = Schema.Struct({
  flow: Schema.optional(Schema.NullOr(Schema.Struct({ title: optionalText, steps: Schema.optional(Schema.NullOr(Schema.Array(Schema.Struct({ id: optionalText, label: optionalText })))) }))),
  artifacts: Schema.optional(
    Schema.NullOr(Schema.Array(Schema.Struct({ kind: optionalText, payload: Schema.optional(Schema.NullOr(Schema.Struct({ objectType: Schema.optional(Schema.NullOr(Schema.Struct({ name: optionalText }))) }))) }))),
  ),
})
export type FlowPayload = typeof FlowPayload.Type

export const FlowDefinition = Schema.Struct({ payload: FlowPayload })

export const RunTypeFlow = Schema.Struct({ objectType: Schema.String, title: Schema.String, steps: Schema.Array(Schema.Struct({ id: Schema.String, label: Schema.String })) })
export type RunTypeFlow = typeof RunTypeFlow.Type

export function runTypeFlows(payloads: readonly FlowPayload[]): readonly RunTypeFlow[] {
  return payloads.flatMap(({ flow, artifacts }) => {
    const title = flow?.title ?? ""
    if (title === "") return []
    const steps = (flow?.steps ?? []).flatMap(({ id, label }) => (id !== undefined && id !== null && id !== "" && label !== undefined && label !== null && label !== "" ? [{ id, label }] : []))
    return (artifacts ?? []).flatMap(({ kind, payload }) => {
      const name = payload?.objectType?.name ?? ""
      return kind === "entity" && name !== "" ? [{ objectType: name, title, steps }] : []
    })
  })
}

export const runFlowsByType = (flows: readonly RunTypeFlow[]): ReadonlyMap<string, RunFlow> =>
  new Map(flows.map(({ objectType, title, steps }) => [objectType, { title, steps: new Map(steps.map(({ id, label }) => [id, label])) }]))

const sentence = (text: string): string => text.charAt(0).toUpperCase() + text.slice(1)
const plain = (name: string): string => sentence(name.replaceAll("_", " "))

export function flowName(flow: RunFlow, name: string): string | undefined {
  const step = (id: string) => flow.steps.get(id) ?? plain(id)
  const state = (id: string): string | undefined => {
    if (id === "started") return "Started"
    if (id === "completed") return "Completed"
    const perform = /^awaiting_perform_(.+)$/.exec(id)
    if (perform !== null) return `Waiting: ${step(perform[1] ?? "")}`
    const awaiting = /^awaiting_retry_(.+)_attempt_(\d+)$/.exec(id)
    if (awaiting !== null) return `Waiting to retry: ${step(awaiting[1] ?? "")} (attempt ${awaiting[2] ?? ""})`
    const retrying = /^retrying_(.+)_attempt_(\d+)$/.exec(id)
    if (retrying !== null) return `Retrying: ${step(retrying[1] ?? "")} (attempt ${retrying[2] ?? ""})`
    const sleeping = /^sleeping_(.+)$/.exec(id)
    if (sleeping !== null) return `Paused: ${step(sleeping[1] ?? "")}`
    const failed = /^failed_(.+)$/.exec(id)
    if (failed !== null) return plain(failed[1] ?? "")
    return undefined
  }
  if (!name.startsWith("to_")) return state(name)
  const target = name.slice("to_".length)
  const into = /^awaiting_perform_(.+)$/.exec(target)
  return into === null ? state(target) : step(into[1] ?? "")
}

export const namer = (flow: RunFlow | undefined, technical: boolean) => (name: string): string =>
  (technical || flow === undefined ? undefined : flowName(flow, name)) ?? words(name)

export type Prose = readonly { readonly code: boolean; readonly text: string }[]

export const proseOf = (text: string): Prose => text.split(/`([^`]+)`/).map((part, index) => ({ code: index % 2 === 1, text: part }))
