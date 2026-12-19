import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Effect, checkContract } from "../../../tools/norn-ts/test/property.ts"
import { control, typeErrors, type Rejection } from "../../../tools/norn-ts/test/type-rejections.ts"

const tsconfig = join(import.meta.dir, "../tsconfig.json")
const fixtures = join(import.meta.dir, "../../../tools/norn-ts/fixtures/codegen")

const usage = [
  `import { key, ml, parcel, run, start, tracking } from ${JSON.stringify(join(fixtures, "usage.ts"))}`,
  `import type { ObjectFields } from ${JSON.stringify(join(import.meta.dir, "../src/legacy/index.ts"))}`,
  `import type { ObjectMap as MlObjects } from ${JSON.stringify(join(fixtures, "ml.d.ts"))}`,
  `import type { ObjectMap as TrackingObjects } from ${JSON.stringify(join(fixtures, "tracking.d.ts"))}`,
  "void [key, ml, parcel, run, start, tracking]",
].join("\n")

const resources = [
  `import { scenarios } from ${JSON.stringify(join(import.meta.dir, "../src/legacy/index.ts"))}`,
  `import { body, client, effect, options, parcel, part } from ${JSON.stringify(join(import.meta.dir, "resources.types.ts"))}`,
  "void [scenarios, body, client, effect, options, parcel, part]",
].join("\n")

const generated: ReadonlyArray<Rejection> = [
  { name: "A closed empty input is an object, never a primitive.", source: "void ml.call(\"ml.scheduler.heartbeat\", 42, { idempotencyKey: key })" },
  { name: "Nor text.", source: "void ml.call(\"ml.scheduler.heartbeat\", \"hi\", { idempotencyKey: key })" },
  { name: "Nor an object with a member it does not declare.", source: "void ml.call(\"ml.scheduler.heartbeat\", { extra: 1 }, { idempotencyKey: key })" },
  { name: "An input emptied by actor-field removal is no primitive either.", source: "void ml.call(\"ml.queue.claim\", 42, { idempotencyKey: key })" },
  { name: "An actor-derived member is never sent.", source: "void ml.call(\"ml.queue.claim\", { claimed_by: \"someone-else\" }, { idempotencyKey: key })" },
  { name: "Nor an undeclared member.", source: "void ml.call(\"ml.queue.claim\", { extra: 1 }, { idempotencyKey: key })" },
  { name: "An action id the definitions do not declare.", source: "void tracking.call(\"tracking.parcel.teleport\", parcel, { idempotencyKey: key })" },
  { name: "Another definition set's action is not this client's.", source: "void tracking.call(\"ml.run.record\", parcel, { idempotencyKey: key })" },
  { name: "A field the action's input does not declare.", source: "void tracking.call(\"tracking.parcel.register\", { ...parcel, colour: \"red\" }, { idempotencyKey: key })" },
  { name: "Nor is an actor-derived member of a typed input.", source: "void tracking.call(\"tracking.parcel.register\", { ...parcel, registered_by: \"someone-else\" }, { idempotencyKey: key })" },
  { name: "A required field is missing.", source: "void tracking.call(\"tracking.parcel.register\", { parcel_id: \"p-1\", carrier: \"air\", weight_kg: \"1\", pieces: 1, fragile: true, note: null, scanned_at: null, transit: \"P1D\" }, { idempotencyKey: key })" },
  { name: "An exact decimal is text, never a JS number.", source: "void tracking.call(\"tracking.parcel.register\", { ...parcel, weight_kg: 12.5 }, { idempotencyKey: key })" },
  { name: "A nullable decimal is still text when present.", source: "void ml.call(\"ml.run.record\", { ...run, accuracy: 0.9 }, { idempotencyKey: key })" },
  { name: "A decimal nested in a record is text too.", source: "void ml.call(\"ml.run.start\", { ...start, budget: { max_epochs: 10, max_cost: 25 } }, { idempotencyKey: key })" },
  { name: "A list holds only its declared item type.", source: "void ml.call(\"ml.run.start\", { ...start, tags: [1, 2] }, { idempotencyKey: key })" },
  { name: "An enum admits only its declared values.", source: "void tracking.call(\"tracking.parcel.register\", { ...parcel, carrier: \"rail\" }, { idempotencyKey: key })" },
  { name: "A call names its intent's key; the client never mints or derives one.", source: "void tracking.call(\"tracking.parcel.register\", parcel, {})" },
  { name: "An intent is fixed to a declared action too.", source: "void tracking.intent(\"tracking.parcel.lose\", parcel)" },
  { name: "A subtype carries its supertype's fields: `customs_code` alone is not a stored parcel.", source: "export const partial: ObjectFields<TrackingObjects, \"tracking.CrossBorderParcel\"> = { customs_code: \"HS-1\" }" },
  { name: "A stored decimal is text too.", source: "export const wrongStored: ObjectFields<MlObjects, \"ml.TrainingRun\"> = { run_id: \"r\", model: \"m\", learning_rate: 0.1, epochs: 1, stage: \"queued\", accuracy: null, window: null }" },
  { name: "A stored record holds its members, not free text.", source: "export const wrongWindow: ObjectFields<MlObjects, \"ml.TrainingRun\"> = { run_id: \"r\", model: \"m\", learning_rate: \"0.1\", epochs: 1, stage: \"queued\", accuracy: null, window: \"2026\" }" },
  { name: "An object type the definitions do not declare.", source: "export type Missing = ObjectFields<TrackingObjects, \"tracking.Truck\">" },
]

const sdk: ReadonlyArray<Rejection> = [
  { name: "Scenario action ids are closed.", source: "void scenarios(client).call(\"fork\", \"tracking.unknown\", parcel, options)" },
  { name: "Scenario action inputs still enforce exact decimals.", source: "void client.pinned(2).scenarios.call(\"fork\", \"tracking.parcel.register\", { ...parcel, weight_kg: 12.5 }, options)" },
  { name: "The fields come from the requested object type.", source: "void client.objects.get(\"tracking.Parcel\", \"parcel\").then(record => record.kind === \"document\" && !record.document.withheld && !record.document.masked ? record.document.values.customs_code : undefined)" },
  { name: "A subtype field is absent from the queried base type.", source: "void client.objects.query(\"tracking.Parcel\", { filter: { all: [{ property: \"customs_code\", op: \"eq\", value: \"HS-1\" }] } })" },
  { name: "Boolean filter values are JSON booleans.", source: "void client.objects.query(\"tracking.Parcel\", { filter: { all: [{ property: \"fragile\", op: \"eq\", value: \"false\" }] } })" },
  { name: "Ad-hoc evaluation takes QuestionIR.", source: "void client.questions.evaluate({ query: \"SELECT * FROM parcels\" })" },
  { name: "A decision requires an idempotency key.", source: "void client.decisions.decide(\"decision\", { choice: \"approve\" })" },
  { name: "The stage index is numeric.", source: "void client.put(part, { path: { stageId: \"stage\", index: \"0\" }, body })" },
  { name: "The native Effect adapter preserves the generated actions map.", source: "void effect.scenarios.call(\"fork\", \"tracking.unknown\", parcel, options)" },
]

const suites = [
  { prelude: usage, cases: [control, ...generated] },
  { prelude: resources, cases: [control, ...sdk] },
]

test("every rejected client call and stored shape is a compile error located in its own line", () => Effect.runPromise(checkContract(
  "tsrs rejects each case after a prelude that compiles alone",
  suites,
  suite => typeErrors(tsconfig, suite.prelude, suite.cases),
  (suite, results) => Effect.sync(() => {
    for (const result of results) {
      assert.deepEqual(result.misplaced, [], result.name)
      assert.equal(result.codes.length > 0, result.name !== control.name, `${result.name}: ${result.codes.join(", ")}`)
    }
    assert.equal(results.length, suite.cases.length)
  }),
)), 60_000)
