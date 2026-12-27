import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkProperty, matching } from "../../../tools/norn-ts/test/property.ts"
import { createCompositeTelemetrySink, createNornEventSink, createPostHogSink, createTelemetryEvent, hashTelemetryId, NORN_TELEMETRY_SCHEMA } from "@norn/sdk/telemetry"

const name = matching(/^[A-Z][a-z]{6,12} [A-Z0-9][a-z0-9]{4,8}$/)

test("telemetry excludes every private field", () => Effect.runPromise(checkProperty(
  "no scope, resource or principal reaches a sink unhashed",
  Arbitrary.all({ scope: name, resource: name, principal: name, bytes: between(0, 4096) }),
  ({ scope, resource, principal, bytes }) => Effect.gen(function* () {
    const bodies: string[] = []
    const capture = (_url: string, init: { readonly body: string }) => Promise.resolve().then(() => { bodies.push(init.body) })
    const posthog = createPostHogSink({ apiKey: "phc_test", host: "https://ingest.example", batchSize: 1, flushIntervalMs: 0, fetch: capture })
    const norn = createNornEventSink({ ingestUrl: "https://analytics.norn.example/v1/telemetry", batchSize: 1, flushIntervalMs: 0, fetch: capture })
    const telemetry = createCompositeTelemetrySink([posthog, norn])
    telemetry.emit(createTelemetryEvent({ event: "action.committed", scopeKey: scope, actorKind: "staff", resourceKey: resource, principal, bytes }))
    if (telemetry.flush) yield* Effect.promise(() => telemetry.flush!())
    assert.deepEqual(norn.snapshot().map(event => [event.event, event.bytes]), [["action.committed", bytes]])
    const sent = bodies.join("\n")
    assert.equal(bodies.length, 2)
    for (const secret of [scope, resource, principal]) assert(!sent.includes(secret))
    assert(sent.includes(hashTelemetryId("scope", scope)))
    assert(sent.includes(NORN_TELEMETRY_SCHEMA))
  }),
  { runs: 25 },
)))
