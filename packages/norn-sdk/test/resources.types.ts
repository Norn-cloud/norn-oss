import { createNornClient, scenarios, type ExactDocument } from "@norn/sdk"
import { createEffectNornClient } from "@norn/sdk/effect"
import type { components, paths, Schemas } from "@norn/sdk/schema"
import * as Effect from "effect/Effect"
import type { ActionMap, NornDefinitions } from "../../../tools/norn-ts/fixtures/codegen/tracking.d.ts"

declare function expectType<T>(value: T): void
void async function checkTypes(parcel: ActionMap["tracking.parcel.register"]["input"], question: Schemas["NornIrQuestion"] & { filter?: never }) {
  const scope = { orgId: "org", environmentId: "dev" }
  const client = createNornClient<NornDefinitions>({ scope })
  const options = { idempotencyKey: "key" }
  await createNornClient<ActionMap>({ scope }).call("tracking.parcel.register", parcel, options)
  await createNornClient({ scope }).call("another.action", { value: 1 }, options)
  await client.intent("tracking.parcel.register", parcel, { definitionsVersion: 4, trace: { traceId: "trace" } }).send()
  await scenarios(client).call("fork", "tracking.parcel.register", parcel, options)
  // @ts-expect-error Scenario action ids are closed.
  await scenarios(client).call("fork", "tracking.unknown", parcel, options)
  // @ts-expect-error Scenario action inputs still enforce exact decimals.
  await client.pinned(2).scenarios.call("fork", "tracking.parcel.register", { ...parcel, weight_kg: 12.5 }, options)
  const record = await client.objects.get("tracking.Parcel", "parcel")
  if (record.kind === "document" && !record.document.withheld && !record.document.masked) {
    expectType<{ values: { fragile: boolean; pieces: string }; version: number }>(record.document)
    // @ts-expect-error The fields come from the requested object type.
    void record.document.values.customs_code
  }
  const scenario = await client.scenarios.object("fork", "tracking.CrossBorderParcel", "parcel")
  if (scenario.kind === "document") expectType<string | null | undefined>(scenario.document.values?.customs_code)
  const page = await client.objects.query("tracking.Parcel", { filter: { all: [{ property: "pieces", op: "gte", value: "2" }] } })
  if (page.kind === "document") expectType<number | undefined>(page.document.total?.count)
  // @ts-expect-error A subtype field is absent from the queried base type.
  await client.objects.query("tracking.Parcel", { filter: { all: [{ property: "customs_code", op: "eq", value: "HS-1" }] } })
  // @ts-expect-error Boolean filter values are JSON booleans.
  await client.objects.query("tracking.Parcel", { filter: { all: [{ property: "fragile", op: "eq", value: "false" }] } })
  const answer = await client.questions.answer(question.name)
  await client.questions.evaluate(question)
  // @ts-expect-error Ad-hoc evaluation takes QuestionIR.
  await client.questions.evaluate({ query: "SELECT * FROM parcels" })
  if (answer.kind === "document" && "rows" in answer.document) {
    expectType<number>(answer.document.knownAsOf)
    expectType<string | null | undefined>(answer.document.rows.parcel?.value)
  }
  const decisions = await client.decisions.list({ limit: 1 })
  if (decisions.kind === "document") expectType<number>(decisions.document.total)
  await client.decisions.decide("decision", { choice: "approve", ...options })
  // @ts-expect-error A decision requires an idempotency key.
  await client.decisions.decide("decision", { choice: "approve" })
  const part = "/v1/definitions:stage/{stageId}/parts/{index}" satisfies keyof paths
  const body: components["schemas"]["StagePartRequest"] = { data: "part" }
  await client.put(part, { path: { stageId: "stage", index: 0 }, body })
  await client.delete("/v1/definitions:stage/{stageId}:abort", { path: { stageId: "stage" } })
  // @ts-expect-error The stage index is numeric.
  await client.put(part, { path: { stageId: "stage", index: "0" }, body })
  expectType<ExactDocument<{ version: number; pages: readonly [number, number] }>>({ version: 3, pages: [1, 2] })
  const effect = createEffectNornClient(client)
  void Effect.gen(function* () {
    return (yield* effect.call("tracking.parcel.register", parcel, options)).kind
  })
  // @ts-expect-error The native Effect adapter preserves the generated actions map.
  void effect.scenarios.call("fork", "tracking.unknown", parcel, options)
}
