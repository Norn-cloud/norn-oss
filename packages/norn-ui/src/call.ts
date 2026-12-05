import { Command } from "@effect/ui"
import { Effect, Layer, Schema } from "effect"

import { createIntentKey, type CallResult, type NornClient } from "../../norn-sdk/src/client.ts"

export const ACTION_OUTCOMES = ["accepted", "refused", "pending_approval", "network_failure", "not_served", "timeout"] as const
export type ActionOutcome = (typeof ACTION_OUTCOMES)[number]

const ANSWER_MOVED_CODES: ReadonlySet<string> = new Set(["core.projection.answer_moved", "object.snapshot_moved"])

export const REFUSAL_CATEGORIES = ["visibility", "permission", "precondition", "conflict", "invalid", "limit", "internal"] as const

export const AnswerDiagnostic = Schema.Struct({ code: Schema.String, message: Schema.String, pointer: Schema.NullOr(Schema.String) })
export type AnswerDiagnostic = typeof AnswerDiagnostic.Type

export const Answer = Schema.Struct({
  outcome: Schema.Literals([...ACTION_OUTCOMES, "answer_moved"]),
  category: Schema.optional(Schema.Literals(REFUSAL_CATEGORIES)),
  code: Schema.optional(Schema.String),
  message: Schema.optional(Schema.String),
  diagnostics: Schema.optional(Schema.Array(AnswerDiagnostic)),
  retryable: Schema.optional(Schema.Boolean),
  decisionId: Schema.optional(Schema.String),
})
export type Answer = typeof Answer.Type

export function answerOf(result: CallResult): Answer {
  switch (result.kind) {
    case "receipt":
      return { outcome: "accepted" }
    case "pending":
      return { outcome: "pending_approval", decisionId: result.decision.id }
    case "refused":
      return ANSWER_MOVED_CODES.has(result.code)
        ? { outcome: "answer_moved", code: result.code }
        : {
            outcome: "refused",
            category: result.category,
            code: result.code,
            retryable: result.retryable,
            message: result.message,
            diagnostics: result.diagnostics.map(({ code, message, pointer }) => ({ code, message, pointer })),
          }
  }
}

function unavailable(error: unknown): Answer {
  return typeof error === "object" && error !== null && "notServed" in error && error.notServed === true
    ? { outcome: "not_served" }
    : { outcome: "network_failure" }
}

export class NornCall extends Command.Service<NornCall>()("norn/NornCall", {
  args: { actionId: Schema.String, input: Schema.String, deadlineMs: Schema.Number },
  success: Answer,
}) {
  static readonly client = (client: NornClient): Layer.Layer<NornCall> =>
    NornCall.toLayer(({ actionId, input, deadlineMs }) =>
      Effect.tryPromise({
        try: (signal) => client.callEncoded(actionId, input, { idempotencyKey: createIntentKey(), signal }),
        catch: unavailable,
      }).pipe(
        Effect.match({ onSuccess: answerOf, onFailure: (answer) => answer }),
        Effect.timeoutOrElse({ duration: deadlineMs, orElse: () => Effect.succeed<Answer>({ outcome: "timeout" }) }),
      ),
    )
}
