import { Schema } from "effect"

export const Quarantined = Schema.Struct({
  objectType: Schema.String,
  items: Schema.Array(Schema.Struct({ id: Schema.String, openFindings: Schema.NumberFromString })),
  approximate: Schema.Boolean,
  scanLimit: Schema.NumberFromString,
})
export type Quarantined = typeof Quarantined.Type

export type QuarantineState =
  | { readonly kind: "pending" }
  | { readonly kind: "not-served" }
  | { readonly kind: "not-read"; readonly message: string }
  | { readonly kind: "read"; readonly document: Quarantined }

export interface HeldRecord {
  readonly objectType: string
  readonly title: string
  readonly id: string
  readonly openFindings: number
}

export interface QuarantineSummary {
  readonly pending: boolean
  readonly held: readonly HeldRecord[]
  readonly unchecked: readonly string[]
  readonly checked: number
  readonly bounded: boolean
  readonly typesHolding: number
  readonly openFindings: number
}

export const summarize = (states: readonly { readonly name: string; readonly title: string; readonly state: QuarantineState }[]): QuarantineSummary => {
  const held = states.flatMap(({ name, title, state }) => (state.kind === "read" ? state.document.items.map((item) => ({ objectType: name, title, id: item.id, openFindings: item.openFindings })) : []))
  return {
    pending: states.some(({ state }) => state.kind === "pending"),
    held,
    unchecked: states.filter(({ state }) => state.kind === "not-served" || state.kind === "not-read").map(({ title }) => title),
    checked: states.filter(({ state }) => state.kind === "read").length,
    bounded: states.some(({ state }) => state.kind === "read" && state.document.approximate),
    typesHolding: new Set(held.map(({ objectType }) => objectType)).size,
    openFindings: held.reduce((sum, { openFindings }) => sum + openFindings, 0),
  }
}

export const atLeast = (summary: Pick<QuarantineSummary, "bounded" | "unchecked">, count: number): string =>
  `${summary.bounded || summary.unchecked.length > 0 ? "At least " : ""}${count.toLocaleString("en")}`
