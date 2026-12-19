import { createNornClient, scenarios, type ExactDocument } from "@norn/sdk/legacy"
import { createEffectNornClient } from "@norn/sdk/legacy/effect"
import type { components, paths, Schemas } from "@norn/sdk/legacy/schema"
import * as Effect from "effect/Effect"
import type { ActionMap, NornDefinitions } from "../../../tools/norn-ts/fixtures/codegen/tracking.d.ts"

declare function expectType<T>(value: T): void
export declare const parcel: ActionMap["tracking.parcel.register"]["input"]
export const scope = { orgId: "org", environmentId: "dev" }
export const client = createNornClient<NornDefinitions>({ scope })
export const options = { idempotencyKey: "key" }
export const effect = createEffectNornClient(client)
export const part = "/v1/definitions:stage/{stageId}/parts/{index}" satisfies keyof paths
export const body: components["schemas"]["StagePartRequest"] = { data: "part" }

void function checkTypes(question: Schemas["NornIrQuestion"] & { filter?: never }) { return Effect.gen(function* () {
  ;(yield* Effect.promise(() => createNornClient<ActionMap>({ scope }).call("tracking.parcel.register", parcel, options)))
  ;(yield* Effect.promise(() => createNornClient({ scope }).call("another.action", { value: 1 }, options)))
  ;(yield* Effect.promise(() => client.intent("tracking.parcel.register", parcel, { definitionsVersion: 4, trace: { traceId: "trace" } }).send()))
  ;(yield* Effect.promise(() => scenarios(client).call("fork", "tracking.parcel.register", parcel, options)))
  const record = (yield* Effect.promise(() => client.objects.get("tracking.Parcel", "parcel")))
  if (record.kind === "document" && !record.document.withheld && !record.document.masked) {
    expectType<{ values: { fragile: boolean; pieces: string }; version: number }>(record.document)
  }
  const scenario = (yield* Effect.promise(() => client.scenarios.object("fork", "tracking.CrossBorderParcel", "parcel")))
  if (scenario.kind === "document") expectType<string | null | undefined>(scenario.document.values?.customs_code)
  const page = (yield* Effect.promise(() => client.objects.query("tracking.Parcel", { filter: { all: [{ property: "pieces", op: "gte", value: "2" }] } })))
  if (page.kind === "document") expectType<number | undefined>(page.document.total?.count)
  const answer = (yield* Effect.promise(() => client.questions.answer(question.name)))
  ;(yield* Effect.promise(() => client.questions.evaluate(question)))
  if (answer.kind === "document" && "rows" in answer.document) {
    expectType<number>(answer.document.knownAsOf)
    expectType<string | null | undefined>(answer.document.rows.parcel?.value)
  }
  const decisions = (yield* Effect.promise(() => client.decisions.list({ limit: 1 })))
  if (decisions.kind === "document") expectType<number>(decisions.document.total)
  ;(yield* Effect.promise(() => client.decisions.decide("decision", { choice: "approve", ...options })))
  ;(yield* Effect.promise(() => client.put(part, { path: { stageId: "stage", index: 0 }, body })))
  ;(yield* Effect.promise(() => client.delete("/v1/definitions:stage/{stageId}:abort", { path: { stageId: "stage" } })))
  expectType<ExactDocument<{ version: number; pages: readonly [number, number] }>>({ version: 3, pages: [1, 2] })
  void Effect.gen(function* () {
    return (yield* effect.call("tracking.parcel.register", parcel, options)).kind
  })
}) }
