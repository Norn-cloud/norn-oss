import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { checkPack, compilePack } from "../src/pack.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { RETAINED_HOMES } from "../src/registry-homes.ts"
import { checker } from "./checker.ts"

// Regenerate the artifacts after changing registry/core/src: write each
// compiled artifact as `JSON.stringify(artifact, null, 2) + "\n"` to
// registry/core/artifacts/<artifactId>.json.
const REPO = resolve(TOOL_ROOT, "../..")

function corePack() {
  const result = compilePack(join(REPO, "registry/core/src"), { scope: {}, registry: "registry/core", root: REPO })
  if (!result.ok) throw new Error(JSON.stringify(result.failures))
  return result
}

function reaPack() {
  const homes = [...RETAINED_HOMES].map(([module, home]) => [join(REPO, module), home] as const)
  const result = compilePack(join(REPO, "registry/packs/rea"), {
    scope: {},
    registry: "registry/packs/rea",
    root: REPO,
    moduleSourcePaths: new Map(homes.map(([file, home]) => [file, home.sourcePath])),
    moduleRegistryPaths: new Map(homes.map(([file, home]) => [file, home.registryPackagePath])),
  })
  if (!result.ok) throw new Error(JSON.stringify(result.failures))
  return result
}

/** The artifacts compiled from one module of a registry source directory. */
function fromModule(compiled: ReturnType<typeof corePack>, module: string) {
  return compiled.artifacts.filter((artifact) => compiled.sources.get((artifact as { artifactId: string }).artifactId)?.endsWith(module))
}

const PRIMITIVES = [
  "core.Agent",
  "core.AgentRole",
  "core.BalancedConversion",
  "core.Claim",
  "core.Commitment",
  "core.Conversion",
  "core.DualityExchange",
  "core.EconomicEvent",
  "core.Exchange",
  "core.Hold",
  "core.HoldableResource",
  "core.LedgerEffect",
  "core.Process",
  "core.Resource",
  "core.ReversibleEvent",
  "core.ValuedEvent",
  "core.ValuedLedgerEffect",
]

const CORE_LAWS = [
  "core.BalancedConversion.inputs_and_outputs",
  "core.DualityExchange.duality_transfers",
  "core.DualityExchange.participation_agents",
  "core.EconomicEvent.reversal_matches_original",
  "core.Hold.measure_matches_resource",
  "core.HoldableResource.open_holds_within_quantity",
  "core.ReversibleEvent.no_reversal_of_reversal",
  "core.ReversibleEvent.reversal_flag_requires_link",
  "core.ValuedEvent.effects_balance",
  "core.ValuedLedgerEffect.currency_matches_event",
]

test("the L2 REA profile pack declares exactly its primitives and executable REA laws", () => {
  const compiled = reaPack()
  const ids = [...fromModule(compiled, "rea.ts"), ...fromModule(compiled, "exchange.ts")]
    .map((artifact) => (artifact as { artifactId: string }).artifactId)
    .sort()
  const expected = [
    ...PRIMITIVES.map((name) => `${name}.interface`),
    ...CORE_LAWS.map((name) => `${name}.law`),
  ].sort()
  expect(ids).toEqual(expected)
})

test("checked-in core and REA artifacts are exactly the compiler's output", () => {
  for (const artifact of corePack().artifacts) {
    const id = (artifact as { artifactId: string }).artifactId
    expect(readFileSync(join(REPO, "registry/core/artifacts", `${id}.json`), "utf8")).toBe(`${JSON.stringify(artifact, null, 2)}\n`)
  }
  for (const artifact of reaPack().artifacts) {
    const id = (artifact as { artifactId: string }).artifactId
    expect(readFileSync(join(REPO, "registry/packs/rea/artifacts", `${id}.json`), "utf8")).toBe(`${JSON.stringify(artifact, null, 2)}\n`)
  }
})

// The primitives depend only on the shared value types.
const VALUE_TYPES = new Set(["core.value_types.entity", "std.value_types.entity", "core.time"])

test.skipIf(!checker)("Rust admits the L2 REA profile and temporal interfaces over the shared value types", () => {
  const compiledCore = corePack()
  const compiledRea = reaPack()
  const base = compiledCore.baseArtifacts.filter((artifact) => VALUE_TYPES.has((artifact as { artifactId: string }).artifactId))
  expect(base.length).toBe(VALUE_TYPES.size)
  const interfaces = [...fromModule(compiledRea, "rea.ts"), ...fromModule(compiledCore, "time.ts")]
  const report = checkPack(checker!, JSON.parse(JSON.stringify(interfaces)), JSON.parse(JSON.stringify(base)))
  expect(report.diagnostics.diagnostics).toEqual([])
  expect(report.admitted).toBe(true)
})

// Commitment ⊓ Claim = ∅. Until the checker enforces disjoint primitives, this
// holds the published registry to it: no type implements both, directly or
// through interface parents.
type Payload = { payload?: { objectType?: { name: string; extends?: string; implements?: string[] }; interface?: { name: string; extends?: string[] } } }

function bothCommitmentAndClaim(artifacts: ReadonlyArray<Payload>): string[] {
  const parents = new Map<string, string[]>()
  for (const { payload } of artifacts) {
    if (payload?.interface) parents.set(payload.interface.name, payload.interface.extends ?? [])
    if (payload?.objectType) {
      const { name, extends: supertype, implements: implemented = [] } = payload.objectType
      parents.set(name, supertype === undefined ? [...implemented] : [supertype, ...implemented])
    }
  }
  const ancestors = (name: string, seen: Set<string>): Set<string> => {
    for (const parent of parents.get(name) ?? []) if (!seen.has(parent)) ancestors(parent, seen.add(parent))
    return seen
  }
  return [...parents.keys()].filter((name) => {
    const kinds = ancestors(name, new Set([name]))
    return kinds.has("core.Commitment") && kinds.has("core.Claim")
  })
}

test("no registry type is both a core.Commitment and a core.Claim", () => {
  const compiled = reaPack()
  const claim = compiled.artifacts.find((artifact) => (artifact as { artifactId: string }).artifactId === "core.Claim.interface") as { payload?: { interface?: { disjointWith?: string[] } } }
  expect(claim?.payload?.interface?.disjointWith).toEqual(["core.Commitment"])
  const all = [...compiled.artifacts, ...compiled.baseArtifacts] as Payload[]
  expect(bothCommitmentAndClaim(all)).toEqual([])
  // The check bites: a type implementing both, even through a parent, is found.
  const bad: Payload[] = [
    { payload: { interface: { name: "x.Promise", extends: ["core.Commitment"] } } },
    { payload: { objectType: { name: "x.Both", implements: ["x.Promise", "core.Claim"] } } },
    { payload: { objectType: { name: "x.Order", implements: ["core.Commitment"] } } },
    { payload: { objectType: { name: "x.InvoicedOrder", extends: "x.Order", implements: ["core.Claim"] } } },
  ]
  expect(bothCommitmentAndClaim([...all, ...bad])).toEqual(["x.Both", "x.InvoicedOrder"])
})
