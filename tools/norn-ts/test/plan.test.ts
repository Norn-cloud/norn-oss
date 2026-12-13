import { test } from "bun:test"
import assert from "node:assert/strict"
import type { Json } from "../src/canonical.ts"
import { planDiff, renderPlan } from "../src/plan.ts"
import { Arbitrary, Effect, Schema, between, checkProperty, shuffled } from "./property.ts"

function envelope(
  artifactId: string,
  kind: string,
  dependencies: ReadonlyArray<{ readonly artifactId: string; readonly kind: string; readonly version: string; readonly required: boolean }>,
  payload: Record<string, unknown>,
  version = "0.1.0",
): Json {
  return {
    irVersion: "0.1", artifactId, kind,
    namespace: artifactId.split(".")[0] ?? "demo", name: artifactId.split(".").pop() ?? artifactId,
    version, lifecycle: "draft", scope: { orgId: "org_demo", environmentId: "dev" },
    dependencies, provenance: { source: "authoring_sdk" }, payload,
  } as unknown as Json
}

const dep = (artifactId: string, kind: string) => ({ artifactId, kind, version: "0.1.0", required: true })

function entity(artifactId: string, name: string, opts: { extends?: string; props?: Array<Record<string, unknown>>; deps?: ReturnType<typeof dep>[] } = {}): Json {
  return envelope(artifactId, "entity", opts.deps ?? [], {
    entityVersion: "2.0",
    objectType: { name, ...(opts.extends ? { extends: opts.extends } : {}), properties: opts.props ?? [{ id: "id", type: { kind: "text" } }] },
  })
}


test("cyclic ripple closure is order independent and over-budget plans never report partial closure", () => Effect.runPromise(checkProperty(
  "ripples are a function of the graph, not its order, and budgets fail to unknown",
  Arbitrary.flatMap(Arbitrary.all({ ring: Arbitrary.schema(Schema.Boolean), size: between(2, 12) }), ({ ring, size }) =>
    Arbitrary.all({ ring: Arbitrary.Constant(ring), size: Arbitrary.Constant(size), order: shuffled(Array.from({ length: size }, (_, i) => i)), changed: between(0, size - 1) })),
  ({ ring, size, order, changed }) => Effect.sync(() => {
    const graph = Array.from({ length: size }, (_, i) => {
      const id = "cycle.N" + i
      const deps = i || ring ? [dep("cycle.N" + ((i + size - 1) % size), "entity")] : []
      return entity(id, id, { deps })
    })
    const after = structuredClone(graph)
    const target = after[changed] as { payload: { objectType: { properties: unknown[] } } }
    target.payload.objectType.properties.push({ id: "v", type: { kind: "integer" } })
    const forward = planDiff(after, graph)
    assert(forward.rippleStatus === "exact")
    assert.deepEqual(forward.ripples, planDiff(order.map(i => after[i]!), order.map(i => graph[i]!)).ripples)
    if (!ring && changed > 0) return
    const limited = planDiff(after, graph, { budget: { maxNodes: size - 1, maxEdges: 100, maxSteps: 1000 } })
    assert.equal(limited.rippleStatus, "unknown")
    assert.deepEqual(limited.ripples, [])
    assert.equal(limited.rippleBudgetExceeded?.resource, "nodes")
    assert(renderPlan(limited).includes("transitive ripples: UNKNOWN"))
  }),
)))
