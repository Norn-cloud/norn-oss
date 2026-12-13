import { test } from "bun:test"
import assert from "node:assert/strict"
import { compileModule } from "../src/native-compiler.ts"
import { checkPack } from "../src/pack.ts"
import { checker } from "./checker.ts"
import { Arbitrary, Effect, Schema, checkContract, checkOracle, literals, matching } from "./property.ts"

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

const domain = (source: string, ns: string, version: string) => source.replaceAll("dx.", `${ns}.`).replaceAll('"1.0.0"', `"${version}"`)
const naming = Arbitrary.all({ ns: matching(/^x[a-z]{1,7}$/), version: matching(/^[1-9]\.[0-9]\.[0-9]$/) })
const artifactsOf = (input: string) => Effect.sync(() => {
  const result = build(input)
  if (!result.ok) assert.fail(JSON.stringify(result.diagnostics))
  return { bytes: JSON.stringify(result.artifacts), receipt: checker ? checkPack(checker, result.artifacts).receiptSha256 : null, count: result.artifacts.length }
})

test("domain sugar and verbose actions, identity, links and expressions emit identical artifact bytes", () => Effect.runPromise(checkOracle(
  "the concise domain surface lowers to the verbose surface's artifacts and receipt",
  naming,
  { oracle: ({ ns, version }) => artifactsOf(domain(verbose, ns, version)), subject: ({ ns, version }) => artifactsOf(domain(concise, ns, version)) },
  { runs: 6, maxShrinks: 3 },
)), 120_000)

test("host effects inside an authored expression are refused", () => Effect.runPromise(checkContract(
  "an expression calling a host effect does not compile",
  Arbitrary.all({ naming, effect: literals(["console.log", "Math.random", "Date.now"]) }),
  ({ naming: { ns, version }, effect }) => Effect.sync(() => build(domain(concise, ns, version).replace("ctx.input.title", `(${effect}(), ctx.input.title)`))),
  (_input, callback) => Effect.sync(() => assert(!callback.ok && callback.diagnostics.some(d => d.code.startsWith("NORN-FLOW-")))),
  { runs: 6, maxShrinks: 3 },
)), 120_000)

const source = `const Import = Norn.sourceSchema({id: "dx.source", title: "Sheet", version: "1.0.0",
  source: {system: "example", instance: "local"}, observedAt: "2026-01-01T00:00:00Z",
  adapter: {name: "example", version: "1"}, rawMetadata: {uri: "file:sheet", sha256: "${"0".repeat(64)}"}, DATASET })
  const Ontology = Norn.ontologyPack({id: "norn.ontology-pack.dx", title: "DX", version: "1.0.0",
    sources: [], shapes: [], mappings: [], terms: [{termId: "dx.project", label: "Project", definition: "A project.",
      termKind: "class", status: "active", AUTHORITY }]})`
const datasets = Arbitrary.all({
  dataset: matching(/^[a-z][a-z_]{0,10}$/),
  fields: Arbitrary.map(Arbitrary.array(Arbitrary.all({ name: matching(/^[a-z][a-z0-9_]{0,10}$/), type: literals(["string", "integer", "text"]), optional: Arbitrary.schema(Schema.Boolean) }), { minLength: 1, maxLength: 6 }),
    fields => fields.filter((field, index) => fields.findIndex(other => other.name === field.name) === index)),
})

test("readable source datasets and ontology defaults equal the full declaration", () => Effect.runPromise(checkOracle(
  "the readable dataset map lowers to the explicit dataset and field lists",
  datasets,
  {
    oracle: ({ dataset, fields }) => artifactsOf(source.replace("DATASET", `datasets: [{id: "${dataset}", nativeName: "${dataset}", kind: "table"}], fields: ${JSON.stringify(fields.map((field, ordinal) => ({
      dataset, name: field.name, ordinal, nativeType: field.type, typeCandidate: { type: field.type, origin: "declared" }, required: !field.optional,
    })))}`).replace("AUTHORITY", 'semanticAuthority: "semantic_only"')),
    subject: ({ dataset, fields }) => artifactsOf(source.replace("DATASET", `datasets: {${dataset}: {fields: {${fields.map(field => `${field.name}: "${field.type}${field.optional ? "?" : ""}"`).join(", ")}}}}`).replace("AUTHORITY", "")),
  },
  { runs: 8, maxShrinks: 4 },
)), 120_000)

test("a computed dataset field type is refused", () => Effect.runPromise(checkContract(
  "dataset field types must be literal",
  datasets,
  ({ dataset, fields }) => Effect.sync(() => build(source.replace("DATASET", `datasets: {${dataset}: {fields: {${fields[0]!.name}: JSON.parse('"${fields[0]!.type}"')}}}`).replace("AUTHORITY", ""))),
  (_input, result) => Effect.sync(() => assert.equal(result.ok, false)),
  { runs: 4, maxShrinks: 2 },
)), 60_000)
