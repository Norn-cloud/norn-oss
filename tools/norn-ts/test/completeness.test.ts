import { spawnSync } from "../src/runtime-process.ts"
import { Result } from "effect"
import { environment } from "../src/environment.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { checker } from "./checker.ts"
import { Arbitrary, Effect, checkOracle, literals, matching } from "./property.ts"

const settings = environment("CI", "NORN_BIN", "NORN_CHECKER_WASM_PKG")
const { NORN_BIN: native, NORN_CHECKER_WASM_PKG: pkg } = settings
if (settings.CI && (!native || !pkg || !checker)) assert.fail("Client comparison requires the built CLI and WASM checker")
const ready = Boolean(native && pkg && checker)

type Pins = Record<string, string>
type Window = { readonly coverage: ReadonlyArray<{ readonly assertionId: string }>; gapFree: boolean; throughCommit: number }
type Batch = { pins: Pins; observations: Array<{ readonly keys: Record<string, string> }>; window?: Window }
type Probe = { readonly pins: Pins; readonly evidence: Array<Batch> }
type Finding = Readonly<Record<string, string>>
type Reference = { readonly origin?: string; readonly definitionRevision?: string; readonly findings?: ReadonlyArray<Finding> }
type Report = {
  readonly code?: string
  readonly message?: string
  readonly reference?: Reference
  readonly clients?: ReadonlyArray<{ readonly verdict: string }>
  readonly duplicate?: boolean
}
const JOURNEYS = ["commerce", "commerce-windowed", "operations", "publication"] as const
const MUTATIONS = ["none", "replay", "drift", "foreign", "wider"] as const
const VERDICT = { none: "unknown", replay: "match", drift: "mismatch", foreign: "mismatch", wider: "mismatch" } as const
const PINS = ["profileRevision", "bindingRevision", "definitionRevision", "scopeRef", "runRef", "windowRef", "origin"] as const

const fixture = <T = Probe>(journey: string, suffix: string): T =>
  JSON.parse(readFileSync(join(import.meta.dir, "../../../fixtures/completeness", journey.replace("-windowed", "") + suffix + ".json"), "utf8"))
const load = (journey: string) => {
  const probe = fixture(journey, ""), policy = fixture<unknown>(journey, ".policy")
  const hasWindows = journey !== "commerce"
  if (hasWindows) for (const window of fixture<ReadonlyArray<Window>>(journey, ".windows")) probe.evidence.push({ pins: probe.pins, observations: [], window })
  return { probe, policy, hasWindows }
}

const cases = Arbitrary.all({
  journey: literals(JOURNEYS),
  kind: literals(["empty", "evidence", "paired", "denied", "partial", "duplicate"]),
  plan: Arbitrary.array(literals(MUTATIONS), { minLength: 4, maxLength: 4 }),
  pin: Arbitrary.all({ key: literals([...PINS, ""]), value: matching(/^[a-z0-9-]{1,10}$/) }),
})

const wasm = () => (import.meta.require(join(pkg!, "norn_checker_wasm.js")) as { compareClients: (input: string) => string }).compareClients
const settle = (run: () => Report): Report => {
  const result = Result.try(run)
  if (Result.isSuccess(result)) return result.success.code === "cli.error" ? { duplicate: /duplicate JSON key/.test(result.success.message ?? "") } : result.success
  return { duplicate: /duplicate JSON key/.test(String(result.failure)) }
}

const scenario = (input: { journey: string; kind: string; plan: ReadonlyArray<typeof MUTATIONS[number]>; pin: { key: string; value: string } }) => {
  const { probe, policy, hasWindows } = load(input.journey)
  const empty = JSON.stringify({ probe, policy, exercises: [] })
  const reference = (JSON.parse(wasm()(empty)) as Report).reference
  const exercise = (outcomes: Record<string, unknown>, access: Record<string, string> = {}) => JSON.stringify({ probe, policy,
    exercises: Object.entries(outcomes).map(([surface, outcome]) => ({ surface, expectedAccess: access[surface] ?? "allowed", outcome })),
  })
  const paired = exercise({ cli: { projection: reference }, web: { projection: reference } })
  if (input.kind === "empty") return { text: empty, verdicts: null, golden: input.journey === "commerce" ? fixture<unknown>("commerce", ".report") : null }
  if (input.kind === "paired") return { text: paired, verdicts: ["match", "unknown", "match", "unknown"], golden: null }
  if (input.kind === "duplicate") return { text: paired.replace('"pins":', '"pins":{},"pins":'), verdicts: null, golden: null }
  if (input.kind === "partial" && input.journey === "commerce-windowed") {
    const partial = structuredClone(probe.evidence)
    const incomplete = structuredClone(partial.find(batch => batch.window?.coverage.some(c => c.assertionId === "settlement")))
    if (incomplete?.window === undefined) return assert.fail("the windowed commerce fixture has no settlement window")
    incomplete.window.gapFree = false
    partial.push(incomplete)
    const text = JSON.stringify({ probe: { ...probe, evidence: partial }, policy, exercises: [
      { surface: "cli", expectedAccess: "allowed", outcome: { evidence: partial.toReversed() } },
      { surface: "web", expectedAccess: "allowed", outcome: { evidence: probe.evidence } },
    ] })
    return { text, verdicts: ["match", "unknown", "mismatch", "unknown"], golden: null, settlement: true }
  }
  if (input.kind === "denied") {
    const pins = { ...probe.pins }
    if (input.pin.key) pins[input.pin.key] = input.pin.key === "origin" ? "live" : `other-${input.pin.value}`
    const expected = input.pin.key ? "mismatch" : "match"
    const text = exercise({
      cli: { deniedRead: { pins, citation: { ref: "denial", origin: pins.origin, grade: "runtime-enforced" } } },
      web: { projection: { ...reference, ...pins } },
    }, { cli: "denied" })
    return { text, verdicts: [expected, "unknown", expected, "unknown"], golden: null }
  }
  const plan = input.plan.map(mutation => (mutation === "wider" && !hasWindows ? "drift" : mutation))
  const mutate = (mutation: typeof MUTATIONS[number]) => {
    const evidence = structuredClone(probe.evidence)
    const [first, second] = evidence
    if (first === undefined) return assert.fail(`${input.journey} has no evidence`)
    if (mutation === "replay") { first.observations.reverse(); evidence.push(structuredClone(first)) }
    if (mutation === "drift") for (const batch of evidence) for (const event of batch.observations) event.keys.extra = "changed"
    if (mutation === "foreign") first.pins.scopeRef = "other-scope"
    if (mutation === "wider") {
      if (second?.window === undefined) return assert.fail(`${input.journey} has no second window`)
      second.window.throughCommit++
    }
    return { evidence }
  }
  const outcomes = Object.fromEntries((["cli", "hosted", "web", "native"] as const).flatMap((surface, index) =>
    plan[index] === "none" ? [] : [[surface, mutate(plan[index]!)]]))
  return { text: exercise(outcomes), verdicts: plan.map(mutation => VERDICT[mutation]), golden: null }
}

test.skipIf(!ready)("the native CLI completeness comparison matches the WASM checker on generated exercises", () => Effect.runPromise(checkOracle(
  "CLI and WASM client comparisons agree and report the planned verdicts",
  Arbitrary.map(cases, input => ({ input, built: scenario(input) })),
  {
    oracle: ({ input, built }) => Effect.sync(() => {
      const report = settle(() => JSON.parse(wasm()(built.text)))
      const duplicate = input.kind === "duplicate"
      return { report, verdicts: built.verdicts, golden: built.golden, settlement: "settlement" in built, origin: duplicate ? null : "synthetic", revision: duplicate ? null : load(input.journey).probe.pins.definitionRevision }
    }),
    subject: ({ built }) => Effect.acquireUseRelease(
      Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-comparison-"))),
      dir => Effect.sync(() => {
        const file = join(dir, "comparison.json")
        writeFileSync(file, built.text)
        const run = spawnSync(native!, ["completeness", file, "--clients"], { encoding: "utf8" })
        assert.equal(run.status, 1)
        const report = settle(() => JSON.parse(run.stdout))
        const verdicts = built.verdicts !== null && "clients" in report ? report.clients.map((c: { verdict: string }) => c.verdict) : null
        const reference = "reference" in report ? report.reference : null
        const settlement = Array.isArray(reference?.findings) && reference.findings.some((f: Record<string, string>) => f.assertionId === "settlement" &&
          f.triggerRef === "instance-5" && f.verdict === "missing_evidence" && f.reason === "incomplete_window")
        return {
          report, verdicts, golden: built.golden === null ? null : reference, settlement: "settlement" in built && settlement,
          origin: reference?.origin ?? null, revision: reference?.definitionRevision ?? null,
        }
      }),
      dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
    ),
  },
  { runs: 40, maxShrinks: 10 },
)), 120_000)
