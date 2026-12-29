import { appendFileSync } from "node:fs"
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  ensureDir,
  isRegularFile,
  readFileText,
  removePath,
  runMain,
  writeLine,
} from "./lib/runtime.ts"
import { SHARD_1_CRATES } from "./affected.ts"
import {
  REPO,
  type RustTestCase,
  type TestTier,
  type TsPackage,
  type WorkspaceTestInventory,
  parseChangedCrates,
  parseTestTier,
  scanWorkspaceTests,
} from "./test-tiers.ts"

export const SUITES = ["rust:tests-1", "rust:tests-2", "authoring:suite", "sdk:test", "reconcile:test"] as const
export type Suite = (typeof SUITES)[number]

export const DEFERRED_HEAVY_REASON =
  "heavy-tier test deferred to the complete all-tiers pre-merge run (crate not directly changed)"

const TS_SUITES: Readonly<Record<TsPackage, Suite>> = {
  authoring: "authoring:suite",
  sdk: "sdk:test",
  reconcile: "reconcile:test",
}

export const GATED: Readonly<Record<string, string>> = {
  kernel_trace: "built only with --cfg kernel_trace, which the nightly spock-protocols job sets",
}

export const ELSEWHERE = [
  "The nightly repeats these tests with more generated cases per law.",
  "The nightly repeats norn-canonical, norn-ir, norn-checker and norn-ui-checker with non-default features.",
  "The nightly runs documentation tests and the DataFusion feature tests.",
] as const

export interface Selection {
  readonly crates: string
  readonly targets: Readonly<Record<string, readonly string[]>>
}

export interface Case {
  readonly id: string
  readonly group: string
  readonly suite: Suite
  readonly kept: string | null
}

export interface Left {
  readonly id: string
  readonly group: string
  readonly reason: string
}

export interface Account {
  readonly ran: ReadonlyMap<string, readonly string[]>
  readonly left: readonly Left[]
  readonly unexplained: readonly Left[]
}

const recordFile = (suite: Suite) => `${suite.replace(":", "-")}.xml`

export function recordPath(root: string, suite: Suite): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const dir = join(root, "target/tests")
    const path = join(dir, recordFile(suite))
    yield* ensureDir(dir)
    yield* removePath(path)
    return path
  })
}

const unescape = (text: string) =>
  text
    .replaceAll("&quot;", '"')
    .replaceAll("&apos;", "'")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&amp;", "&")

const attribute = (attrs: string, name: string) => unescape(new RegExp(`(?:^|\\s)${name}="([^"]*)"`).exec(attrs)?.[1] ?? "")

export function casesRun(suite: Suite, xml: string): readonly string[] {
  const ran: string[] = []
  for (const [, attrs = "", body = ""] of xml.matchAll(/<testcase\b((?:[^>"]|"[^"]*")*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g)) {
    if (/<skipped\b/.test(body)) continue
    ran.push(suite.startsWith("rust:") ? `${attribute(attrs, "classname")} ${attribute(attrs, "name")}` : attribute(attrs, "file"))
  }
  return [...new Set(ran)]
}

export function rustId(test: Pick<RustTestCase, "package" | "targetKind" | "targetName" | "fullName">): string {
  const binary = test.targetKind === "lib" ? test.package : `${test.package}::${test.targetKind === "bin" ? "bin/" : ""}${test.targetName}`
  return `${binary} ${test.fullName}`
}

export interface CasesOfOptions {
  readonly tier?: TestTier
  readonly changedCrates?: ReadonlySet<string>
}

export function casesOf(inventory: WorkspaceTestInventory, opts?: CasesOfOptions): readonly Case[] {
  const tier = opts?.tier ?? "all"
  const changedCrates = opts?.changedCrates
  return [
    ...inventory.rustTests.map(test => {
      const gated = test.gates.map(gate => GATED[gate]).find(reason => reason !== undefined) ?? null
      const deferred =
        tier === "fast" && test.bucket === "heavy" && !(changedCrates?.has(test.package) ?? false)
          ? DEFERRED_HEAVY_REASON
          : null
      return {
        id: rustId(test),
        group: test.package,
        suite: SHARD_1_CRATES.has(test.package) ? ("rust:tests-1" as const) : ("rust:tests-2" as const),
        kept: test.ignored ? test.ignoreReason : gated ?? deferred,
      }
    }),
    ...inventory.tsTests.map(test => ({ id: test.packageRelPath, group: test.package, suite: TS_SUITES[test.package], kept: null })),
  ]
}

export function account(
  cases: readonly Case[],
  records: ReadonlyMap<Suite, readonly string[]>,
  selection: Selection | null,
): Account {
  const crates = selection === null || selection.crates === "" ? null : new Set(selection.crates.split(/\s+/))
  const chosen = selection === null ? null : new Set(Object.values(selection.targets).flat())
  const done = new Map([...records].map(([suite, ids]) => [suite, new Set(ids)]))
  const ran = new Map<string, string[]>()
  const left: Left[] = []
  const unexplained: Left[] = []
  for (const { id, group, suite, kept } of cases) {
    if (done.get(suite)?.has(id)) {
      ran.set(group, [...(ran.get(group) ?? []), id])
    } else if (kept !== null) {
      left.push({ id, group, reason: kept })
    } else if (chosen !== null && !chosen.has(suite)) {
      left.push({ id, group, reason: "nothing this suite reads was changed" })
    } else if (suite.startsWith("rust:") && crates !== null && !crates.has(group)) {
      left.push({ id, group, reason: "neither this crate nor anything it depends on was changed" })
    } else {
      unexplained.push({ id, group, reason: done.has(suite) ? "selected, but it did not run" : `${suite} left no record of what it ran` })
    }
  }
  return { ran, left, unexplained }
}

const details = (title: string, ids: readonly string[]) => [`<details><summary>${title}</summary>`, "", ...ids.map(id => `- \`${id}\``), "", "</details>", ""]

export function render({ ran, left, unexplained }: Account): string {
  const total = [...ran.values()].reduce((sum, ids) => sum + ids.length, 0)
  const byReason = Map.groupBy(left, each => each.reason)
  return [
    `## Tests: ${total} ran, ${left.length} left out${unexplained.length > 0 ? `, ${unexplained.length} missing without a reason` : ""}`,
    "",
    ...(unexplained.length > 0 ? ["### Missing without a reason", "", ...unexplained.map(each => `- \`${each.id}\`: ${each.reason}`), ""] : []),
    ...(left.length > 0 ? ["### Left out", ""] : []),
    ...[...byReason].flatMap(([reason, each]) => details(`${each.length}: ${reason}`, each.map(({ id }) => id))),
    "### Ran",
    "",
    ...[...ran].sort(([a], [b]) => a.localeCompare(b)).flatMap(([group, ids]) => details(`${group}: ${ids.length}`, ids)),
    "### Only in the nightly",
    "",
    ...ELSEWHERE.map(line => `- ${line}`),
    "",
  ].join("\n")
}

const parseSelection = (raw: string | undefined) =>
  Effect.try({
    try: () => (raw ? (JSON.parse(raw) as Selection) : null),
    catch: cause => new ScriptError({ message: `invalid CI selection JSON: ${String(cause)}`, exitCode: 1 }),
  })

export function readRecords(dir: string): Effect.Effect<ReadonlyMap<Suite, readonly string[]>, AppError> {
  return Effect.gen(function* () {
    const records = new Map<Suite, readonly string[]>()
    for (const suite of SUITES) {
      const path = join(dir, recordFile(suite))
      if (isRegularFile(path)) records.set(suite, casesRun(suite, yield* readFileText(path)))
    }
    return records
  })
}

export function runTestReport(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const dir = argv[0]
    if (dir === undefined || argv.length !== 1) {
      return yield* Effect.fail(new ScriptError({ message: "usage: test-report.ts <folder with the test records>", exitCode: 2 }))
    }
    const env = currentEnv()
    const tier = yield* parseTestTier(env.NORN_TEST_TIER)
    const changedCrates = new Set(yield* parseChangedCrates(env.NORN_CI_CHANGED_CRATES, tier))
    const records = yield* readRecords(dir)
    const result = account(
      casesOf(yield* scanWorkspaceTests(REPO), { tier, changedCrates }),
      records,
      yield* parseSelection(env.NORN_CI_SELECTION),
    )
    const report = render(result)
    const summary = env.GITHUB_STEP_SUMMARY
    if (summary) yield* Effect.sync(() => appendFileSync(summary, `${report}\n`, "utf8"))
    else yield* writeLine(report)
    const title = report.slice(3, report.indexOf("\n"))
    yield* writeLine(`::${result.unexplained.length > 0 ? "error" : "notice"} title=Tests::${title.slice("Tests: ".length)}`)
    for (const each of result.unexplained) yield* writeLine(`missing: ${each.id}: ${each.reason}`)
    return result.unexplained.length > 0 ? 1 : 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runTestReport(currentProcess().argv.slice(2))))
}
