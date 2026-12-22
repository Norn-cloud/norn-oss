import { test } from "bun:test"
import { deepStrictEqual } from "node:assert/strict"
import { join } from "node:path"
import type { Blueprint } from "../../exact/blueprint.ts"
import { accessObjects, cellKey, personAccess, toggleAccess } from "../../scripts/studio-access-map.ts"
import { compileProject } from "../../scripts/studio-compile.ts"
import { createFinancePolicyReader } from "../../scripts/studio-finance.ts"
import { bindNewObject, projectOf } from "../../scripts/studio-ontology.ts"
import { makeDesign } from "../../scripts/studio-project.ts"
import { Arbitrary, between, checkProperty, Effect } from "../../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 8) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 600_000)

const studio = join(import.meta.dir, "../../exact"), readPolicy = createFinancePolicyReader(studio), rae = { id: "u1", name: "Rae" }
const designs = [makeDesign("records", "Requests", "Operations", "requests"), makeDesign("receivables", "Receivables", "Finance", ""), makeDesign("cash-count", "Cash count", "Finance", "")]
for (const design of designs.slice(1)) bindNewObject(design)
const start = projectOf(designs)
const cells = accessObjects(start, readPolicy).filter(object => !object.fixed).flatMap(object => object.actions.map(action => ({ source: object.source, key: action.key })))
type Compiled = { payload: { extensions?: Record<string, { access?: { grants?: Record<string, string[]> } }> } }

law("the access page says for every role and action what the compiled policy says", Arbitrary.array(Arbitrary.all({ cell: between(0, cells.length - 1), duty: between(0, start.duties.length - 1) }), { minLength: 0, maxLength: 4 }), edits => {
  const project: Blueprint = structuredClone(start)
  for (const { cell, duty } of edits) try { toggleAccess(project, [rae], cellKey(cells[cell]!.source, cells[cell]!.key, start.duties[duty]!.id)) } catch { continue }
  const compiled = JSON.parse(compileProject(studio, { id: "local", environmentId: "dev" } as Parameters<typeof compileProject>[1], project, [rae]).artifacts) as Compiled[]
  const policies = compiled.flatMap(item => {
    const grants = item.payload.extensions?.["norn.v2/1.0.0"]?.access?.grants
    return grants ? [grants] : []
  })
  for (const { id: duty } of project.duties) {
    const only = { ...project, groups: [], assignments: [{ user: rae.id, duty }] }, granted = new Set(policies.flatMap(grants => grants[duty] ?? []))
    const known = new Set(policies.flatMap(grants => Object.values(grants).flat()))
    const shown = personAccess(only, only, rae, readPolicy).objects.flatMap(object => object.actions).filter(action => action.allowed && known.has(action.id)).map(action => action.id)
    deepStrictEqual(shown.sort(), [...granted].sort(), duty)
  }
})
