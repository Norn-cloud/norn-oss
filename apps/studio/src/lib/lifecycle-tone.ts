import type { DotTone } from "@/components/system/status-dot"
import type { Concept, Lifecycle } from "./catalog.ts"
import type { ObjectRecord } from "./transport.ts"

export const stateOf = (record: ObjectRecord, lifecycle: Lifecycle | undefined): string | undefined => {
  const value = lifecycle === undefined ? undefined : record.values?.[lifecycle.property]
  return typeof value === "string" ? value : undefined
}

export function toneOf(lifecycle: Lifecycle | undefined, state: string | undefined): DotTone {
  if (lifecycle === undefined || state === undefined) return "accent"
  const ending = (lifecycle.endings ?? []).find((entry) => entry.state === state)?.outcome
  if (ending === "resting") return "live"
  if (ending === "completed") return "quiet"
  if (ending !== undefined) return "bad"
  if (lifecycle.initial.includes(state)) return "quiet"
  return "held"
}

export function stateWord(concept: Concept, lifecycle: Lifecycle | undefined, state: string | undefined): string {
  if (lifecycle === undefined || state === undefined) return concept.title
  const field = concept.fields.find(({ id }) => id === lifecycle.property)
  return field?.valueLabels?.get(state) ?? state.replaceAll("_", " ")
}
