import { Schema } from "effect"

import { humanize } from "./Words.ts"

const Count = Schema.NumberFromString
const Text = Schema.optionalKey(Schema.NullOr(Schema.String))

export const Risk = Schema.Literals(["low", "medium", "high"])
export type Risk = typeof Risk.Type

export const DecisionOption = Schema.Struct({
  id: Schema.String,
  label: Schema.String,
  scope: Schema.String,
  effect: Schema.Struct({ action: Text, binding: Text }),
})
export type DecisionOption = typeof DecisionOption.Type

export const Decision = Schema.Struct({
  id: Schema.String,
  run: Schema.Struct({ id: Schema.String, generation: Count, state: Text }),
  flow: Schema.Struct({ ruleId: Schema.String, version: Schema.String, title: Text }),
  step: Schema.Struct({ id: Schema.String, label: Text }),
  question: Schema.String,
  risk: Risk,
  options: Schema.Array(DecisionOption),
  agentPick: Text,
  requestedAtMs: Count,
  expiresAtMs: Count,
})
export type Decision = typeof Decision.Type

export const DecisionsPage = Schema.Struct({
  items: Schema.Array(Decision),
  total: Count,
  totalCapped: Schema.optionalKey(Schema.NullOr(Schema.Boolean)),
  serverNowMs: Count,
})
export type DecisionsPage = typeof DecisionsPage.Type

export const DecidedCall = Schema.Struct({
  committed: Schema.Boolean,
  code: Text,
  state: Schema.Literals(["committed", "refused", "not_executed"]),
})
export type DecidedCall = typeof DecidedCall.Type

export const RequestedStatus = Schema.Literals(["pending", "approved", "rejected", "expired", "withdrawn"])
export type RequestedStatus = typeof RequestedStatus.Type

export const RequestedDecision = Schema.Struct({
  id: Schema.String,
  question: Schema.String,
  risk: Risk,
  requestedAtMs: Count,
  expiresAtMs: Count,
  status: RequestedStatus,
  canRun: Schema.Boolean,
  call: Schema.Struct({
    action: Schema.String,
    definition: Schema.String,
    encodedInput: Schema.String,
    idempotencyKey: Schema.String,
    state: Schema.optionalKey(Schema.NullOr(DecidedCall)),
  }),
})
export type RequestedDecision = typeof RequestedDecision.Type

export const RequestedPage = Schema.Struct({
  items: Schema.Array(RequestedDecision),
  serverNowMs: Count,
})
export type RequestedPage = typeof RequestedPage.Type

export const Received = <A>(schema: Schema.Codec<A, unknown>) => Schema.Struct({ page: schema, receivedAtMs: Schema.Number })

export const DECISIONS_UNAVAILABLE = "This cell doesn't serve decisions yet."

export const flowTitle = (decision: Pick<Decision, "flow">): string => decision.flow.title ?? humanize(decision.flow.ruleId.replace(/\.flow\.rule$/, ""))
export const stepTitle = (decision: Pick<Decision, "step">): string => decision.step.label ?? humanize(decision.step.id)
export const badgeText = (page: Pick<DecisionsPage, "total" | "totalCapped">): string => `${page.total}${page.totalCapped === true ? "+" : ""}`

export const needsConfirm = (decision: Pick<Decision, "risk">, option: DecisionOption): boolean => decision.risk === "high" || (option.effect.action ?? null) !== null

export const cellNow = (serverNowMs: number, receivedAtMs: number, nowMs: number): number => serverNowMs + (Math.max(nowMs, receivedAtMs) - receivedAtMs)

export const remaining = (expiresAtMs: number, cellNowMs: number): string | null => {
  const ms = expiresAtMs - cellNowMs
  if (ms <= 0) return null
  const s = Math.floor(ms / 1000)
  const d = Math.floor(s / 86_400)
  const h = Math.floor((s % 86_400) / 3600)
  const m = Math.floor((s % 3600) / 60)
  if (d > 0) return [`${d} ${d === 1 ? "day" : "days"}`, h > 0 ? `${h} h` : ""].filter((part) => part !== "").join(" ")
  if (h > 0) return [`${h} h`, m > 0 ? `${m} min` : ""].filter((part) => part !== "").join(" ")
  if (m > 0) return `${m} min`
  return `${s} s`
}

export const urgent = (expiresAtMs: number, cellNowMs: number): boolean => expiresAtMs - cellNowMs < 3_600_000

export const RISK_LABEL: Readonly<Record<Risk, string>> = { low: "Low risk", medium: "Medium risk", high: "High risk" }

export const requestedWords = (item: RequestedDecision): string => {
  switch (item.status) {
    case "pending":
      return "Waiting for a decider's approval."
    case "rejected":
      return "A decider rejected it. Nothing was changed."
    case "expired":
      return "No one decided in time, so it expired. Nothing was changed."
    case "withdrawn":
      return "It was withdrawn before anyone decided. Nothing was changed."
    case "approved": {
      const state = item.call.state ?? null
      if (state?.state === "committed") return "Approved and run."
      if (state?.state === "refused") return `Approved, but the cell refused it when it ran${(state.code ?? "") === "" ? "" : ` (${state.code ?? ""})`}. This approval never runs it again.`
      return item.canRun ? "Approved. Run it to make the change." : "Approved."
    }
  }
}
