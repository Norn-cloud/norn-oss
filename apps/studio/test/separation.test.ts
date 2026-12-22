import { test } from "bun:test"
import { deepStrictEqual, doesNotThrow, ok, strictEqual, throws } from "node:assert/strict"
import type { Blueprint } from "../exact/blueprint.ts"
import { modelProgram } from "../scripts/model-source.ts"
import { impact } from "../scripts/studio-compile.ts"
import { bindNewObject, projectOf, resolveApps } from "../scripts/studio-ontology.ts"
import { appsForGrants, checkAccessChange, checkBlueprint, makeDesign } from "../scripts/studio-project.ts"
import { duplicateProjection } from "../scripts/studio-reuse.ts"
import { exportStudioApp, importStudioApp } from "../scripts/studio-transfer.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.sync(() => holds(value)), { runs })), 60_000)

type Made<T> = T extends Arbitrary.Arbitrary<infer A> ? A : never
const designs = ["Repairs", "Returns", "Visits"].map(title => makeDesign("records", title, "Operations", title.toLowerCase()))
for (const design of designs) bindNewObject(design)
const start = projectOf(designs), sources = start.objects.map(object => object.source)
const reason = Arbitrary.map(between(1, 999_999), number => "Private reason " + number)
const split = Arbitrary.all({ at: between(0, 2), to: between(0, 2), reason })
const apart = ({ at, to, reason }: Made<typeof split>, project: Blueprint = start) => {
  const next = structuredClone(project)
  next.objects[at]!.independentOf = { source: sources[to]!, reason }
  return next
}
const real = Arbitrary.map(Arbitrary.all({ at: between(0, 2), step: between(1, 2), reason }), ({ at, step, reason }) => ({ at, to: (at + step) % 3, reason }))

law("records are kept separate only from another record type of the company, with a reason",
  Arbitrary.all({ split, bad: literals(["none", "gone", "silent"]) }), ({ split, bad }) => {
    const next = apart(split), held = next.objects[split.at]!.independentOf!
    if (bad === "gone") held.source = "app_gone"
    if (bad === "silent") held.reason = " "
    if (bad === "none" && split.at !== split.to) doesNotThrow(() => checkBlueprint(next, []))
    else throws(() => checkBlueprint(next, []), bad === "silent" && split.at !== split.to ? /reason for separate records/ : /different company record type/)
  })

law("keeping records separate, or no longer doing so, needs permission to assign roles",
  Arbitrary.all({ from: real, to: real, add: literals(["add", "remove", "change"]) }), ({ from, to, add }) => {
    const before = add === "add" ? start : apart(from), after = add === "remove" ? start : apart(to)
    const editor = (assign: boolean) => ({ edit: true, publish: true, assign }) as unknown as Parameters<typeof checkAccessChange>[2]
    doesNotThrow(() => checkAccessChange(before, after, editor(true)))
    if (JSON.stringify(before.objects) === JSON.stringify(after.objects)) doesNotThrow(() => checkAccessChange(before, after, editor(false)))
    else throws(() => checkAccessChange(before, after, editor(false)), /permission to assign roles/)
  })

law("the reason stays with the people who design the company", Arbitrary.all({ split: real, granted: Arbitrary.array(constantFrom(sources), { minLength: 1, maxLength: 3 }) }), ({ split, granted }) => {
  const project = apart(split), app = resolveApps(project)[split.at]!
  strictEqual(app.independentOf?.reason, split.reason)
  const shown = appsForGrants({ blueprint: project, pages: [] }, granted.map(source => ({ source, role: "editor" })))
  deepStrictEqual(shown.catalog.objects.map(object => object.source).sort(), [...new Set(granted)].sort())
  const file = exportStudioApp(app)
  for (const output of [shown, file, duplicateProjection(app, "copy", "Copy", "Operations")]) {
    const text = JSON.stringify(output)
    ok(!text.includes(split.reason) && !text.includes("independentOf"))
  }
  const identity = { id: "copy", title: "Copy", space: "Operations", existingIds: [], existingSources: [] }
  strictEqual(importStudioApp(file, identity).independentOf, undefined)
  const forged = JSON.parse(file) as { app: Record<string, unknown> }
  forged.app.independentOf = { source: sources[split.to], reason: split.reason }
  throws(() => importStudioApp(JSON.stringify(forged), identity), /unsupported properties/)
}, 100)

law("the compiled model and the release review state each separation once, and its removal", Arbitrary.all({ from: real, to: real }), ({ from, to }) => {
  const before = apart(from), after = apart(to), written = modelProgram(after.objects)
  strictEqual(written.split("distinctFrom").length, 2)
  ok(written.includes(`distinctFrom: [{ target: ${JSON.stringify(sources[to.to] + ".Record")}, reason: ${JSON.stringify(to.reason)} }]`))
  ok(!modelProgram(start.objects).includes("distinctFrom"))
  const keep = (split: typeof to) => `Keep ${sources[split.at]}.Record separate from ${sources[split.to]}.Record · ${split.reason}`
  const drop = (split: typeof to) => `Remove the separation reason for ${sources[split.at]}.Record and ${sources[split.to]}.Record.`
  const told = (live: Blueprint, draft: Blueprint) => impact(live, draft).filter(line => /separat/.test(line))
  deepStrictEqual([told(start, after), told(after, start), told(after, after)], [[keep(to)], [drop(to)], []])
  const same = from.at === to.at && from.to === to.to
  deepStrictEqual(told(before, after).sort(), [...same ? [] : [drop(from)], ...same && from.reason === to.reason ? [] : [keep(to)]].sort())
})
