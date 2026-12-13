import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "../src/file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import { pinnedBase, untrustedBase } from "../src/worker.ts"
import { Arbitrary, Effect, Schema, checkProperty, literals, matching } from "./property.ts"

type Artifact = { readonly artifactId: string; readonly version: string; readonly dependencies?: ReadonlyArray<{ readonly artifactId: string; readonly version: string | null }> }
const REGISTRY = join(TOOL_ROOT, "..", "..", "registry", "core", "artifacts")
const IDS = ["core.units", "core.Entitlement.entity", "core.AgentRole.interface"] as const
const copies = new Map<string, Artifact>(IDS.map(id => [id, JSON.parse(readFileSync(join(id === "core.AgentRole.interface" ? join(REGISTRY, "../../packs/rea/artifacts") : REGISTRY, `${id}.json`), "utf8"))]))
const envelope = (artifactId: string, dependencies: ReadonlyArray<readonly [string, string | undefined]> = []) => ({
  irVersion: "0.1", artifactId, kind: "entity",
  dependencies: dependencies.map(([id, version]) => ({ artifactId: id, kind: "entity", version: version ?? null, required: true })),
})
const ids = (artifacts: ReadonlyArray<unknown>) => artifacts.map(artifact => (artifact as Artifact).artifactId)

const Version = Schema.String.check(Schema.isPattern(/^[0-9]{1,2}\.[0-9]{1,2}(\.[0-9]{1,2})?$/))
const cases = Arbitrary.flatMap(literals(IDS), id => {
  const copy = copies.get(id)!
  return Arbitrary.all({
    id: Arbitrary.Constant(id),
    key: literals(Object.keys(copy).filter(key => key !== "artifactId")),
    tamper: matching(/^[a-z0-9.]{0,12}$/),
    exact: Arbitrary.schema(Schema.Boolean),
    version: Arbitrary.schema(Schema.UndefinedOr(Version)),
    suffix: matching(/^[a-z]{1,8}$/),
  })
})

test("only exact unshadowed pins resolve, their closure is complete, and changed trusted fields fail closed", () => Effect.runPromise(checkProperty(
  "pinned bases resolve exact trusted copies and nothing else",
  cases,
  ({ id, key, tamper, exact, version, suffix }) => Effect.sync(() => {
    const copy = copies.get(id)!
    assert.equal(untrustedBase([copy]), undefined)
    const value = (copy as unknown as Record<string, unknown>)[key]
    if (JSON.stringify(value) !== JSON.stringify(tamper)) assert(untrustedBase([{ ...copy, [key]: tamper }]), key)
    assert(untrustedBase([envelope(`${id}.${suffix}`)]))
    const pin = exact ? copy.version : version
    const project = envelope("demo.A.entity", [[id, pin], [id, pin]])
    const resolved = pinnedBase([project])
    assert.equal(ids(resolved).filter(value => value === id).length, Number(pin === copy.version))
    assert(!ids(pinnedBase([project, copy])).includes(id))
    const included = new Set(ids(resolved))
    for (const artifact of resolved as Artifact[]) for (const dependency of artifact.dependencies ?? []) {
      if (/^(core|std)\./.test(dependency.artifactId) && dependency.version !== null) assert(included.has(dependency.artifactId), dependency.artifactId)
    }
  }),
  { runs: 60 },
)))
