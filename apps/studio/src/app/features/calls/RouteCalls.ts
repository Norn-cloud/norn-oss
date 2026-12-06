import { Effect, Layer, Option, Schema } from "effect"

import type { NornClient, Refusal, RouteResult } from "../../../../../../packages/norn-sdk/src/client.ts"
import { createIntentKey } from "../../../../../../packages/norn-sdk/src/client.ts"
import { NornHost, ScopeKey } from "#services/NornHost"
import { answerOf, NornCall, type Answer } from "../../../../../../packages/norn-ui/src/index.ts"

export const DECIDE = "norn.decision.decide"
export const START_RUN = "norn.run.start"
export const RUN_APPROVED = "norn.decision.run_approved"

export const DecideInput = Schema.Struct({ id: Schema.String, choice: Schema.String, note: Schema.optional(Schema.String) })
export type DecideInput = typeof DecideInput.Type

export const StartRunInput = Schema.Struct({ flow: Schema.String, runId: Schema.String })
export type StartRunInput = typeof StartRunInput.Type

export const RunApprovedInput = Schema.Struct({ action: Schema.String, encodedInput: Schema.String, idempotencyKey: Schema.String })
export type RunApprovedInput = typeof RunApprovedInput.Type

const refusedAnswer = (refusal: Refusal): Answer => ({
  outcome: "refused",
  category: refusal.category,
  code: refusal.code,
  retryable: refusal.retryable,
  message: refusal.message,
  diagnostics: refusal.diagnostics.map(({ code, message, pointer }) => ({ code, message, pointer })),
})

const routeAnswer = (result: RouteResult<unknown>): Answer => (result.kind === "refused" ? refusedAnswer(result) : { outcome: "accepted" })

const unavailable = (error: unknown): Answer =>
  typeof error === "object" && error !== null && "notServed" in error && error.notServed === true ? { outcome: "not_served" } : { outcome: "network_failure" }

const parsed = <A>(schema: Schema.Codec<A, unknown>, input: string): Option.Option<A> => Schema.decodeUnknownOption(Schema.fromJsonString(schema))(input)

export const encodedInput = (input: string): string => Option.getOrElse(Schema.decodeUnknownOption(Schema.fromJsonString(Schema.String))(input), () => input)

const invalidInput: Answer = { outcome: "refused", category: "invalid", code: "request.invalid", message: "Studio could not read what it was about to send." }

export const sendCall = (client: NornClient, actionId: string, input: string, signal: AbortSignal): Promise<Answer> => {
  if (actionId === DECIDE) {
    return Option.match(parsed(DecideInput, input), {
      onNone: () => Promise.resolve(invalidInput),
      onSome: ({ id, choice, note }) =>
        client.post("/v1/decisions/{id}:decide", { path: { id }, body: { choice, idempotencyKey: createIntentKey(), ...(note === undefined || note === "" ? {} : { note }) }, signal }).then(routeAnswer),
    })
  }
  if (actionId === START_RUN) {
    return Option.match(parsed(StartRunInput, input), {
      onNone: () => Promise.resolve(invalidInput),
      onSome: (body) => client.post("/v1/runs", { body, signal }).then(routeAnswer),
    })
  }
  if (actionId === RUN_APPROVED) {
    return Option.match(parsed(RunApprovedInput, input), {
      onNone: () => Promise.resolve(invalidInput),
      onSome: ({ action, encodedInput, idempotencyKey }) => client.callEncoded(action, encodedInput, { idempotencyKey, signal }).then(answerOf),
    })
  }
  return client.callEncoded(actionId, encodedInput(input), { idempotencyKey: createIntentKey(), signal }).then(answerOf)
}

export const routeCalls = (client: NornClient): Layer.Layer<NornCall> =>
  NornCall.toLayer(({ actionId, input, deadlineMs }) =>
    Effect.tryPromise({ try: (signal) => sendCall(client, actionId, input, signal), catch: unavailable }).pipe(
      Effect.match({ onSuccess: (answer) => answer, onFailure: (answer) => answer }),
      Effect.timeoutOrElse({ duration: deadlineMs, orElse: () => Effect.succeed<Answer>({ outcome: "timeout" }) }),
    ),
  )

export const routeCallsFor = (key: string): Layer.Layer<NornCall, never, NornHost> =>
  Layer.unwrap(
    Effect.gen(function* () {
      const host = yield* NornHost
      const scope = yield* Schema.decodeEffect(ScopeKey)(key).pipe(Effect.orDie)
      return routeCalls(host.client(scope))
    }),
  )
