import { expect, test } from "bun:test"
import { compileModule } from "../src/native-compiler.ts"
import { checkPack } from "../src/pack.ts"
import { CPWire, W } from "../src/builder/index.ts"
import { checker } from "./checker.ts"

const scope = { orgId: "o", environmentId: "e" }
const header = `import { Norn } from "@norn/authoring"; import { Schema } from "effect";`
const build = (input: string) => compileModule(header + input, scope)
const verbose = `
const Org = Norn.type({name: "dx.Org", title: "Org", version: "1.0.0", identity: ["id"], properties: Schema.Struct({id: Schema.String})})
const Project = Norn.type({
  name: "dx.Project", title: "Project", version: "1.0.0", identity: ["id"],
  properties: Schema.Struct({id: Schema.String, title: Schema.String, status: Schema.Literals(["open", "closed"])}),
  links: [
    {id: "org", target: Org, cardinality: {to: "one", from: "many", required: true}},
    {id: "related", target: Org, cardinality: {to: "many", from: "one", required: false}},
    {id: "other", target: Org, cardinality: {to: "one", from: "one", required: false}},
  ],
  defaults: {status: "open"}, lifecycles: [{property: "status", initial: ["open"], transitions: [{id: "close", from: ["open"], to: "closed"}]}],
})
const Key = Schema.Struct({id: Schema.String})
const Input = Schema.Struct({id: Schema.String, title: Schema.String})
const Access = {artifactId: "dx.policy.policy", version: "1.0.0"}
const Add = Norn.action({
  id: "dx.add", title: "Add", version: "1.0.0", access: Access, scopeRequired: ["orgId", "environmentId"],
  input: Input, output: Key, idempotent: true, ledgered: true, writes: [{type: Project, change: "created"}],
  effect: {kind: "upsert_input_object", type: Project, objectIdField: "id", writeMode: {kind: "create_only"}},
  derive: [{field: "title", expression: Norn.expression(Schema.Struct({input: Input}), (ctx) => ctx.input.title, {root: "context"})}],
})
const Close = Norn.action({
  id: "dx.close", title: "Close", version: "1.0.0", access: Access, input: Key, output: Key, writes: [{type: Project, change: "modified"}],
  slice: [{name: "target", type: Project, key: {property: {from: "input", property: "id"}}}],
  effect: {kind: "fire_transition", type: Project, objectIdField: "id", lifecycle: "status", transition: "close"},
  preconditions: [(ctx) => ctx.slice.target.status === "open"],
})
const Policy = Norn.access({id: "dx.policy", title: "Policy", version: "1.0.0",
  rules: [{ruleId: "write", resourceType: Project, actions: [Add, Close, "norn.read.slice"], scope: {dimensions: ["org", "environment"]},
    allOf: [{role: {anyOf: ["member"]}}, {resource: {name: "id", op: "ne", value: {principalAttribute: "id"}}}]}]})
`
const concise = `
const domain = Norn.defaults({version: "1.0.0", scope: ["orgId", "environmentId"], access: () => Policy})
const Org = domain.type({name: "dx.Org", title: "Org", properties: Schema.Struct({id: Schema.String})})
const Project = domain.type({
  name: "dx.Project", title: "Project",
  properties: Schema.Struct({id: Schema.String, title: Schema.String, status: Schema.Literals(["open", "closed"])}),
  links: [Norn.belongsTo(Org), Norn.hasMany(Org, {id: "related"}), Norn.hasOne(Org, {id: "other"})],
  defaults: {status: "open"}, lifecycles: [{property: "status", initial: ["open"], transitions: [{id: "close", from: ["open"], to: "closed"}]}],
})
const Add = domain.upsertAction(Project, {
  id: "dx.add", title: "Add", pick: ["id", "title"], writeMode: {kind: "create_only"},
  derive: [{field: "title", expression: (ctx) => ctx.input.title}],
})
const Close = domain.transitionAction(Project, {
  id: "dx.close", title: "Close", from: "open", to: "closed",
  preconditions: [(ctx) => ctx.slice.target.status === "open"],
})
const Policy = domain.access({id: "dx.policy", title: "Policy", rules: [
  Norn.accessRule(Project, {ruleId: "write", actions: [Add, Close, "norn.read.slice"], scope: {dimensions: ["org", "environment"]},
    roles: ["member"], where: (resource, principal) => resource.id !== principal.id}),
]})
`

test("domain actions, identity, links and expressions preserve native artifact bytes", () => {
  const original = build(verbose), ergonomic = build(concise)
  if (!original.ok || !ergonomic.ok) throw new Error(JSON.stringify({ original, ergonomic }))
  expect(ergonomic.artifacts).toHaveLength(5)
  expect(JSON.stringify(ergonomic.artifacts)).toBe(JSON.stringify(original.artifacts))
  if (checker) {
    const report = checkPack(checker, ergonomic.artifacts)
    expect(report.receiptSha256 ?? report.diagnostics).toMatch(/^[a-f0-9]{64}$/)
    expect(report.receiptSha256).toBe(checkPack(checker, original.artifacts).receiptSha256)
  }
  const callback = build(concise.replace('ctx.input.title', '(console.log("unexpected"), ctx.input.title)'))
  expect(callback.ok ? [] : callback.diagnostics.map((d) => d.code)).toEqual(expect.arrayContaining([expect.stringMatching(/^NORN-FLOW-/)]))
  const unsafe = build(concise.replace("() => Policy", "() => { console.log('unexpected'); return Policy }"))
  expect(unsafe.ok ? [] : unsafe.diagnostics.map((d) => d.message)).toContain("Use () => PolicyName for a lazy access reference")
}, 30_000)

test("source dataset and ontology defaults preserve native artifact bytes", () => {
  const source = `const Import = Norn.sourceSchema({id: "dx.source", title: "Sheet", version: "1.0.0",
    source: {system: "example", instance: "local"}, observedAt: "2026-01-01T00:00:00Z",
    adapter: {name: "example", version: "1"}, rawMetadata: {uri: "file:sheet", sha256: "${"0".repeat(64)}"}, DATASET })
    const Ontology = Norn.ontologyPack({id: "norn.ontology-pack.dx", title: "DX", version: "1.0.0",
      sources: [], shapes: [], mappings: [], terms: [{termId: "dx.project", label: "Project", definition: "A project.",
        termKind: "class", status: "active", AUTHORITY }]})`
  const readable = build(source.replace("DATASET", 'datasets: {projects: {fields: {id: "string", amount: "integer?", title: "text"}}}').replace("AUTHORITY", ""))
  const fields = ["string", "integer", "text"].map((type, ordinal) => ({
    dataset: "projects", name: ["id", "amount", "title"][ordinal], ordinal, nativeType: type,
    typeCandidate: { type, origin: "declared" }, required: ordinal !== 1,
  }))
  const full = build(source.replace("DATASET", `datasets: [{id: "projects", nativeName: "projects", kind: "table"}], fields: ${JSON.stringify(fields)}`)
    .replace("AUTHORITY", 'semanticAuthority: "semantic_only"'))
  if (!readable.ok || !full.ok) throw new Error(JSON.stringify({ readable, full }))
  expect(JSON.stringify(readable.artifacts)).toBe(JSON.stringify(full.artifacts))
  expect(build(source.replace("DATASET", `datasets: {projects: {fields: {id: JSON.parse('"string"')}}}`).replace("AUTHORITY", "")).ok).toBe(false)
})

test("widget helpers preserve the artifact and check machine references", () => {
  const states = [{ stateId: "idle", role: "idle" }, { stateId: "pending", role: "pending" }] as const
  const events = [W.outcome("accepted", "accepted")] as const
  const machine = W.machine({ states, events, initialStateId: "idle",
    transitions: [{ transitionId: "done", from: "pending", on: "accepted", target: "idle" }] })
  const spec = { id: "demo.widget", version: "1.0.0", title: "Demo" }
  const page = { pageId: "one", name: "One", machine }
  const literal = W.uiSdk("layer", "alert-dialog", { props: { pendingAnnouncement: W.literal("Sending") }, heldIn: ["pending"] })
  const manual = W.uiSdk("layer", "alert-dialog", { props: { pendingAnnouncement: CPWire.coreConstText("Sending") }, heldIn: ["pending"] })
  const options = { scope, sourcePath: "widget.ts" }
  expect(JSON.stringify(W.lowerWidget(W.widget({ ...spec, pages: [W.page({ ...page, root: literal })] }), options)))
    .toBe(JSON.stringify(W.lowerWidget(W.widget({ ...spec, pages: [{ ...page, root: manual }] }), options)))
  // @ts-expect-error a machine event must come from the declared events
  W.machine({ states, events, initialStateId: "idle", transitions: [{ transitionId: "typo", from: "pending", on: "typo", target: "idle" }] })
  // @ts-expect-error transition source and target must name declared states
  W.machine({ states, events, initialStateId: "idle", transitions: [{ transitionId: "typo", from: "unknown", on: "accepted", target: "typo" }] })
  // @ts-expect-error heldIn must name a state in this page's machine
  W.page({ ...page, root: W.uiSdk("layer", "alert-dialog", { heldIn: ["typo"] }) })
})
