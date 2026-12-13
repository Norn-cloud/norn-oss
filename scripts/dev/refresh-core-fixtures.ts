import assert from "node:assert/strict"
import { dirname, join, resolve, sep } from "node:path"
import type { LawIR } from "../../tools/norn-ts/src/builder/law.ts"
import { canonicalJson, parseArtifactJson } from "../../tools/norn-ts/src/canonical.ts"
import { accessSync, constants, existsSync, lstatSync, statSync } from "../../tools/norn-ts/src/file-system.ts"
import { fromStatement, parseStatement, serializeStatement, toStatement } from "../../tools/norn-ts/src/law-statement.ts"
import { compileDefinitions, runNativeCompilePackJson } from "../../tools/norn-ts/src/native-compiler.ts"
import { compilePack } from "../../tools/norn-ts/src/pack.ts"
import { INTRINSICS_PATH, PROFILE_PATH, TOOL_ROOT } from "../../tools/norn-ts/src/profile.ts"
import { Data, Effect, environment } from "../../tools/norn-ts/src/script-runtime.ts"
import {
  demoScope,
  read,
  refreshConstitution,
  refreshFlowGoldens,
  refreshCore,
  refreshInventory,
  refreshJewelryDemo,
  refreshPacks,
  refreshStress,
  root,
  writeLike,
} from "./fixture-producers.ts"

type Entry = {
  artifactId: string
  kind?: string
  version: string
  provenance: { sourcePath: string }
  payload: unknown
  dependencies?: { required?: boolean; artifactId: string }[]
}

class RefreshError extends Data.TaggedError("RefreshError")<{ message: string }> {}

export const BUSINESS_PACKS = [
  "business-party-org",
  "business-accounting",
  "business-treasury",
  "business-commerce",
  "business-work-hr",
  "business-xpa",
] as const

const ACTION_WRITER_SOURCE = "tools/norn-ts/fixtures/decisions/action-writer.source.ts"
const ORDERED_FOLD_SOURCE = "tools/norn-ts/fixtures/decisions/ordered-fold.source.ts"
const JEWELRY_FOLDS_SOURCE = "tools/norn-ts/fixtures/jewelry/cp3-folds.source.ts"
const STOCK_SOURCE = "tools/norn-ts/fixtures/stock/stock.source.ts"
const DELIVERY_RACE_SOURCE = "tools/norn-ts/fixtures/decisions/delivery-race.source.ts"
const CUSTODY_TRANSFER_SOURCE = "tools/norn-ts/fixtures/decisions/custody-transfer.source.ts"
const GOVERNED_CREATE_SOURCE = "tools/norn-ts/fixtures/decisions/governed-create.source.ts"
const PRINCIPAL_INPUTS_SOURCE = "tools/norn-ts/fixtures/decisions/principal-inputs.source.ts"

export type IdentityFixture = {
  target: string
  source: string
  modules: readonly string[]
  namespace?: string
  expectedArtifactIds?: readonly string[]
}

export const IDENTITY_FIXTURES: readonly IdentityFixture[] = [
  { target: "crates/norn-kernel/tests/fixtures/action-writer.json", source: ACTION_WRITER_SOURCE, modules: [ACTION_WRITER_SOURCE] },
  { target: "crates/norn-expr/tests/fixtures/decision/typed-ordered-fold.json", source: ORDERED_FOLD_SOURCE, modules: [ORDERED_FOLD_SOURCE] },
  {
    target: "crates/norn-expr/tests/fixtures/decision/jewelry-folds.json",
    source: JEWELRY_FOLDS_SOURCE,
    modules: [STOCK_SOURCE, JEWELRY_FOLDS_SOURCE],
    namespace: "jewelry",
  },
  { target: "crates/norn-cell/tests/fixtures/delivery-race.json", source: DELIVERY_RACE_SOURCE, modules: [DELIVERY_RACE_SOURCE] },
  { target: "crates/norn-cell/tests/fixtures/custody-transfer.json", source: CUSTODY_TRANSFER_SOURCE, modules: [CUSTODY_TRANSFER_SOURCE] },
  { target: "crates/norn-cell/tests/fixtures/governed-create.json", source: GOVERNED_CREATE_SOURCE, modules: [GOVERNED_CREATE_SOURCE] },
  {
    target: "crates/norn-cell/tests/fixtures/principal-inputs.json",
    source: PRINCIPAL_INPUTS_SOURCE,
    modules: [PRINCIPAL_INPUTS_SOURCE],
    expectedArtifactIds: [
      "expense.Expense.entity",
      "expense.Advance.entity",
      "expense.Expense.approved_by_approver.law",
      "expense.Advance.filed_by_approver.law",
      "expense.approval.decide.rule",
      "expense.advance.decide.rule",
      "expense.approve.action",
      "expense.advance.file.action",
      "expense.access.policy",
    ],
  },
]

const REA_BUNDLE_INTERFACES = ["Claim", "Commitment", "EconomicEvent", "Hold", "LedgerEffect", "Resource"] as const
const REA_BUNDLE_LAWS = [
  "core.BalancedConversion.inputs_and_outputs.law",
  "core.DualityExchange.duality_transfers.law",
  "core.DualityExchange.participation_agents.law",
  "core.EconomicEvent.reversal_matches_original.law",
  "core.Hold.measure_matches_resource.law",
  "core.HoldableResource.open_holds_within_quantity.law",
  "core.ReversibleEvent.no_reversal_of_reversal.law",
  "core.ReversibleEvent.reversal_flag_requires_link.law",
  "core.ValuedEvent.effects_balance.law",
  "core.ValuedLedgerEffect.currency_matches_event.law",
] as const

function requireFile(path: string, label: string = path): void {
  const stat = lstatSync(path, { throwIfNoEntry: false })
  assert(stat !== undefined, `missing required generator dependency: ${label}`)
  assert(stat.isFile() && !stat.isSymbolicLink(), `generator dependency must be a regular file: ${label}`)
}

export function assertGeneratorDependencies(nornBin: string | undefined): string {
  assert(nornBin, "missing required generator dependency: NORN_BIN (set to the matching native CLI)")
  requireFile(nornBin, `NORN_BIN (${nornBin})`)
  accessSync(nornBin, constants.X_OK)
  for (const dep of ["effect", "tsrs"]) {
    assert(statSync(join(TOOL_ROOT, "node_modules", dep, "package.json"), { throwIfNoEntry: false })?.isFile(), `missing tools/norn-ts/node_modules/${dep}`)
  }
  requireFile(INTRINSICS_PATH, "tools/norn-ts/profile/norn-authoring.d.ts")
  requireFile(PROFILE_PATH, "tools/norn-ts/profile/norn-effect-1.json")
  for (const file of [
    "tools/norn-ts/fixtures/jewelry/cp1-inventory.source.ts",
    "fixtures/law-ir/laws.source.ts",
    "fixtures/stress/purchase.ts",
    "fixtures/packs/single-currency-clearing/clearing.ts",
    "scripts/demo/jewelry.source.ts",
    "scripts/demo/constitution.source.ts",
    ...IDENTITY_FIXTURES.flatMap(fixture => [
      ...(fixture.expectedArtifactIds === undefined ? [fixture.target] : []),
      fixture.source,
      ...fixture.modules,
    ]),
    ...BUSINESS_PACKS.flatMap(pack => [
      `registry/packs/${pack}/norn.json`,
      `registry/packs/${pack}/src/${pack.slice("business-".length)}.ts`,
      `registry/packs/${pack}/compiled/artifacts.json`,
    ]),
  ]) requireFile(join(root, file), file)
  return nornBin
}

function refresh(file: string, sources: Record<string, string>): void {
  const bundle = read(file) as Entry[]
  const ids = new Set(bundle.map(artifact => artifact.artifactId))
  for (const entry of bundle) {
    if (entry.kind === "law") assert(Object.hasOwn(sources, entry.artifactId), `${file}: unrefreshed bundled law ${entry.artifactId}`)
  }
  for (const [id, pack] of Object.entries(sources)) {
    const path = `registry/${pack}/artifacts/${id}.json`
    const matches = bundle.filter(entry => entry.artifactId === id)
    assert.equal(matches.length, 1, id)
    const target = matches[0]
    assert(target)
    assert.equal(target.provenance.sourcePath, id === "core.profile" ? "registry/core/src/constitution.rs" : path)
    const source = read(path) as Entry
    assert.equal(source.artifactId, id)
    assert.equal(source.kind, target.kind, id)
    assert.equal(source.version, target.version)
    for (const dep of source.dependencies ?? []) {
      if (dep.required) assert(ids.has(dep.artifactId), dep.artifactId)
    }
    target.payload = source.payload
  }
  writeLike(file, bundle)
}

const shared: Record<string, string> = {
  "core.analytics.RestatementEvidence.interface": "core",
  "core.analytics.Restatement.entity": "core",
  "core.analytics.restatement_policy.law": "core",
  "canon.StockValuation.interface": "packs/canon",
  "canon.ItemizedDocument.total_matches_lines.law": "packs/canon",
}

export function refreshBundles(): void {
  refresh("crates/norn-cell/tests/fixtures/mapping-bundle-main-definitions.json", shared)
  refresh("fixtures/demo/explorer/three-systems.definitions.json", {
    ...shared,
    "core.profile": "core",
    "core.TimeInterval.interface": "core",
    ...Object.fromEntries(REA_BUNDLE_INTERFACES.map(name => [`core.${name}.interface`, "packs/rea"])),
    ...Object.fromEntries(REA_BUNDLE_LAWS.map(id => [id, "packs/rea"])),
  })
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) && !JSON.isRawJSON?.(value)
}

function payloadId(kind: unknown, payload: Record<string, unknown>): unknown {
  if (kind === "rule") return payload.ruleId
  if (kind === "entity") return isRecord(payload.objectType) ? payload.objectType.name : null
  if (kind === "action") return payload.actionId
  return payload.id ?? null
}

export function identities(
  artifacts: unknown,
  label: string,
  options?: { ignoreDependencies?: boolean },
): { artifactId: unknown; envelope: string; payloadId: unknown }[] {
  assert(Array.isArray(artifacts) && artifacts.length > 0, `${label} must be a non-empty artifact array`)
  return artifacts.map((entry: unknown, index) => {
    const where = `${label}[${index}]`
    assert(isRecord(entry), `${where} must be an object`)
    const { payload, ...rawEnvelope } = entry
    const envelope = options?.ignoreDependencies
      ? Object.fromEntries(Object.entries(rawEnvelope).filter(([key]) => key !== "dependencies"))
      : rawEnvelope
    assert(typeof entry.artifactId === "string" && entry.artifactId.length > 0, `${where}.artifactId`)
    assert(isRecord(payload), `${where}.payload must be an object`)
    assert(!JSON.stringify(envelope).includes("\"signature"), `${where} must not contain signing fields`)
    return { artifactId: entry.artifactId, envelope: canonicalJson(envelope), payloadId: payloadId(entry.kind, payload) }
  })
}

function commonParentDir(paths: readonly string[]): string {
  const dirs = paths.map(file => resolve(dirname(file)).split(sep))
  let prefix = dirs[0] ?? []
  for (const parts of dirs.slice(1)) {
    let index = 0
    while (index < prefix.length && index < parts.length && prefix[index] === parts[index]) index++
    prefix = prefix.slice(0, index)
  }
  const joined = prefix.join(sep)
  return joined.length > 0 ? joined : sep
}

function verifyIdentityCandidate(fixture: IdentityFixture, rawArtifacts: readonly unknown[]): unknown[] {
  const candidate = fixture.namespace === undefined
    ? [...rawArtifacts]
    : rawArtifacts.filter(artifact => isRecord(artifact) && artifact.namespace === fixture.namespace)
  const targetPath = join(root, fixture.target)
  const actual = identities(candidate, `regenerated ${fixture.target}`)
  if (existsSync(targetPath)) {
    assert.deepEqual(
      actual,
      identities(read(fixture.target), `baseline ${fixture.target}`),
      `${fixture.target} must retain exact non-payload envelope and payload identities`,
    )
  } else {
    assert(fixture.expectedArtifactIds !== undefined, `${fixture.target} baseline missing and no expectedArtifactIds declared`)
    assert.deepEqual(
      actual.map(entry => entry.artifactId),
      [...fixture.expectedArtifactIds],
      `${fixture.target} bootstrap artifact ids must match declared scenario contract`,
    )
  }
  return candidate
}

export function compileIdentityFixturesOnce(fixtures: readonly IdentityFixture[]): readonly (readonly [string, unknown[]])[] {
  const singles = fixtures.filter(fixture => fixture.modules.length === 1 && fixture.modules[0] === fixture.source)
  const compiledByTarget = new Map<string, unknown[]>()
  if (singles.length > 0) {
    const absPaths = singles.map(fixture => join(root, fixture.source))
    const batch = runNativeCompilePackJson({
      target: commonParentDir(absPaths),
      root,
      scope: demoScope,
      allowEmpty: false,
      modules: singles.map((fixture, index) => ({
        path: absPaths[index]!,
        scope: demoScope,
        sourcePath: fixture.source,
      })),
    })
    assert.equal(batch.modules.length, singles.length, "compile-once batch module count mismatch")
    singles.forEach((fixture, index) => {
      const mod = batch.modules[index]
      if (!mod || !mod.ok) assert.fail(`${fixture.target} compile failed: ${JSON.stringify(mod?.diagnostics ?? batch)}`)
      compiledByTarget.set(fixture.target, verifyIdentityCandidate(fixture, mod.artifacts))
    })
  }
  for (const fixture of fixtures) {
    if (compiledByTarget.has(fixture.target)) continue
    const pack = compilePack(join(root, fixture.source), {
      scope: demoScope,
      root,
      modules: fixture.modules.map(module => join(root, module)),
    })
    if (!pack.ok) assert.fail(`${fixture.target} compile failed: ${JSON.stringify(pack.failures)}`)
    compiledByTarget.set(fixture.target, verifyIdentityCandidate(fixture, pack.artifacts))
  }
  return fixtures.map(fixture => [fixture.target, compiledByTarget.get(fixture.target)!] as const)
}

export function refreshIdentityFixtures(): void {
  for (const [target, artifacts] of compileIdentityFixturesOnce(IDENTITY_FIXTURES)) writeLike(target, artifacts)
}

export const refreshBusinessPacks = (nornBin: string) => Effect.forEach(BUSINESS_PACKS, pack => Effect.gen(function* () {
  const manifestPath = `registry/packs/${pack}/norn.json`
  const manifest = read(manifestPath) as { format?: string; name?: string; scope?: { orgId?: string; environmentId?: string } }
  assert.equal(manifest.format, "norn-project/1", manifestPath)
  assert.equal(manifest.name, pack, manifestPath)
  assert.equal(manifest.scope?.orgId, "org_demo", manifestPath)
  assert.equal(manifest.scope?.environmentId, "env_test", manifestPath)
  const sourceRel = `registry/packs/${pack}/src/${pack.slice("business-".length)}.ts`
  const outRel = `registry/packs/${pack}/compiled/artifacts.json`
  const before = identities(read(outRel), `baseline ${outRel}`, { ignoreDependencies: true })
  const run = Bun.spawnSync([nornBin, "compile", sourceRel, "--org", "org_demo", "--env", "env_test", "--out", outRel], { cwd: root, stdout: "pipe", stderr: "pipe" })
  if (!run.success) {
    return yield* new RefreshError({ message: `norn compile failed for ${pack} (exit ${run.exitCode}): ${run.stderr.toString("utf8")}${run.stdout.toString("utf8")}` })
  }
  const compiled = read(outRel)
  assert.deepEqual(identities(compiled, `regenerated ${outRel}`, { ignoreDependencies: true }), before, `${outRel} must retain artifact identities`)
  writeLike(outRel, compiled)
}), { discard: true })

export function refreshLawIrFixtures(): void {
  const sourcePath = "fixtures/law-ir/laws.source.ts"
  const compiled = compileDefinitions(join(root, sourcePath), { scope: demoScope, sourcePath })
  if (!compiled.ok) assert.fail(`fixtures/law-ir compile failed: ${JSON.stringify(compiled.diagnostics)}`)
  assert(compiled.artifacts.length > 0, `${sourcePath} produced no artifacts`)
  const statements = compiled.artifacts.map(artifact => {
    const payload = (artifact as unknown as { payload: LawIR }).payload
    const serialized = serializeStatement(toStatement(payload))
    assert.equal(canonicalJson(fromStatement(parseStatement(serialized))), canonicalJson(payload))
    return parseArtifactJson(serialized)
  })
  writeLike("fixtures/law-ir/laws.json", compiled.artifacts)
  writeLike("fixtures/law-ir/statements.json", statements)
}

if (import.meta.main) await Effect.runPromise(Effect.gen(function* () {
  const nornBin = assertGeneratorDependencies(environment("NORN_BIN").NORN_BIN)
  refreshCore()
  refreshPacks()
  refreshInventory()
  refreshIdentityFixtures()
  refreshStress()
  yield* refreshBusinessPacks(nornBin)
  refreshLawIrFixtures()
  refreshJewelryDemo()
  refreshConstitution()
  refreshFlowGoldens()
  refreshBundles()
}))
