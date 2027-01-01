import { appendFileSync } from "node:fs"
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  ensureDir,
  existsSync,
  isRegularFile,
  readFileText,
  readdirSync,
  removePath,
  runMain,
  writeLine,
} from "./lib/runtime.ts"
import { SHARD_1_CRATES } from "./affected.ts"
import { REPO, type RustTestCase, type TsPackage, type WorkspaceTestInventory, scanWorkspaceTests } from "./test-tiers.ts"

export const SUITES = ["rust:tests-1", "rust:tests-2", "authoring:suite", "sdk:test", "reconcile:test", "lang:test"] as const
export type Suite = (typeof SUITES)[number]

const TS_SUITES: Readonly<Record<TsPackage, Suite>> = {
  authoring: "authoring:suite",
  sdk: "sdk:test",
  reconcile: "reconcile:test",
  lang: "lang:test",
}

export const GATED: Readonly<Record<string, string>> = {
  kernel_trace: "built only with --cfg kernel_trace, which the nightly spock-protocols job sets",
}

export const ELSEWHERE = [
  "The nightly repeats these tests with more generated cases per law.",
  "The nightly repeats norn-canonical, norn-ir and norn-checker with non-default features.",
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
const shardRecordFile = (suite: Suite, index: number, total: number) =>
  `${suite.replace(":", "-")}-shard-${index}-of-${total}.xml`
const shardExpectedFile = (suite: Suite, index: number, total: number) =>
  `${suite.replace(":", "-")}-expected-${index}-of-${total}.json`

export function recordPath(root: string, suite: Suite): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const dir = join(root, "target/tests")
    const path = join(dir, recordFile(suite))
    yield* ensureDir(dir)
    yield* removePath(path)
    return path
  })
}

export function shardRecordPath(root: string, suite: Suite, index: number, total: number): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const dir = join(root, "target/tests")
    const path = join(dir, shardRecordFile(suite, index, total))
    yield* ensureDir(dir)
    yield* removePath(path)
    return path
  })
}

export function shardExpectedPath(root: string, suite: Suite, index: number, total: number): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const dir = join(root, "target/tests")
    const path = join(dir, shardExpectedFile(suite, index, total))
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

export function rawCasesRun(suite: Suite, xml: string): readonly string[] {
  const ran: string[] = []
  for (const [, attrs = "", body = ""] of xml.matchAll(/<testcase\b((?:[^>"]|"[^"]*")*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g)) {
    if (/<skipped\b/.test(body)) continue
    ran.push(suite.startsWith("rust:") ? `${attribute(attrs, "classname")} ${attribute(attrs, "name")}` : attribute(attrs, "file"))
  }
  return ran
}

export function casesRun(suite: Suite, xml: string): readonly string[] {
  return [...new Set(rawCasesRun(suite, xml))]
}

export interface ShardedReconciliation {
  readonly ids: readonly string[]
  readonly errors: readonly string[]
}

export function reconcileShardedRecords(
  suite: Suite,
  total: number,
  shardRan: ReadonlyMap<number, readonly string[]>,
  shardExpected: ReadonlyMap<number, readonly string[]>,
): ShardedReconciliation {
  const errors: string[] = []
  if (total < 1) {
    return { ids: [], errors: [`${suite}: invalid shard total ${total}`] }
  }
  for (let i = 1; i <= total; i += 1) {
    if (!shardRan.has(i)) errors.push(`${suite}: missing JUnit record for shard ${i}/${total}`)
    if (!shardExpected.has(i)) errors.push(`${suite}: missing nextest expected list for shard ${i}/${total}`)
  }
  for (const key of shardRan.keys()) {
    if (key < 1 || key > total) errors.push(`${suite}: unexpected shard JUnit index ${key}/${total}`)
  }
  for (const key of shardExpected.keys()) {
    if (key < 1 || key > total) errors.push(`${suite}: unexpected shard expected list index ${key}/${total}`)
  }

  let canonicalExpected: readonly string[] | null = null
  for (let i = 1; i <= total; i += 1) {
    const list = shardExpected.get(i)
    if (!list) continue
    const sorted = [...new Set(list)].sort((a, b) => a.localeCompare(b))
    if (sorted.length === 0) {
      errors.push(`${suite}: empty nextest expected list for shard ${i}/${total}`)
      continue
    }
    if (canonicalExpected === null) {
      canonicalExpected = sorted
    } else if (
      canonicalExpected.length !== sorted.length ||
      canonicalExpected.some((id, idx) => id !== sorted[idx])
    ) {
      errors.push(`${suite}: shard ${i}/${total} nextest expected list differs from earlier shards`)
    }
  }

  const seenCounts = new Map<string, number>()
  const allRan: string[] = []
  for (let i = 1; i <= total; i += 1) {
    const ran = shardRan.get(i) ?? []
    for (const id of ran) {
      allRan.push(id)
      seenCounts.set(id, (seenCounts.get(id) ?? 0) + 1)
    }
  }

  const duplicates = [...seenCounts.entries()].filter(([, count]) => count > 1).map(([id]) => id).sort()
  for (const id of duplicates) {
    errors.push(`${suite}: duplicate test executed across shards: ${id}`)
  }

  if (canonicalExpected !== null) {
    const expectedSet = new Set(canonicalExpected)
    const missing = canonicalExpected.filter(id => !seenCounts.has(id))
    for (const id of missing) {
      errors.push(`${suite}: test in nextest list did not run in any shard: ${id}`)
    }
    const unknown = [...seenCounts.keys()].filter(id => !expectedSet.has(id)).sort()
    for (const id of unknown) {
      errors.push(`${suite}: unknown test ran outside nextest list: ${id}`)
    }
  }

  return { ids: [...seenCounts.keys()].sort((a, b) => a.localeCompare(b)), errors }
}

export function rustId(test: Pick<RustTestCase, "package" | "targetKind" | "targetName" | "fullName">): string {
  const binary = test.targetKind === "lib" ? test.package : `${test.package}::${test.targetKind === "bin" ? "bin/" : ""}${test.targetName}`
  return `${binary} ${test.fullName}`
}

export function casesOf(inventory: WorkspaceTestInventory): readonly Case[] {
  return [
    ...inventory.rustTests.map(test => ({
      id: rustId(test),
      group: test.package,
      suite: SHARD_1_CRATES.has(test.package) ? "rust:tests-1" as const : "rust:tests-2" as const,
      kept: test.ignored ? test.ignoreReason : test.gates.map(gate => GATED[gate]).find(reason => reason !== undefined) ?? null,
    })),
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

export interface ReadRecordsResult {
  readonly records: ReadonlyMap<Suite, readonly string[]>
  readonly shardErrors: readonly string[]
}

export function plannedNativeTestShardCount(selection: Selection | null): number | null {
  if (selection === null) return null
  const shardGroups = Object.keys(selection.targets).filter(name => /^native-tests-[1-9]\d*$/.test(name))
  return shardGroups.length > 0 ? shardGroups.length : null
}

export function newestRecordFiles(dir: string): { readonly files: ReadonlyMap<string, string>; readonly errors: readonly string[] } {
  const files = new Map<string, string>()
  const errors: string[] = []
  const newest = new Map<string, number>()
  for (const name of existsSync(dir) ? readdirSync(dir).sort() : []) {
    if (isRegularFile(join(dir, name))) {
      files.set(name, join(dir, name))
      continue
    }
    const match = /^tests-(.+)-([1-9]\d*)$/.exec(name)
    if (match) newest.set(match[1]!, Math.max(newest.get(match[1]!) ?? 0, Number(match[2])))
  }
  for (const [job, attempt] of newest) {
    const folder = join(dir, `tests-${job}-${attempt}`)
    for (const name of readdirSync(folder).sort()) {
      if (files.has(name)) errors.push(`${job}: a second job wrote ${name}`)
      else files.set(name, join(folder, name))
    }
  }
  return { files, errors }
}

export function readRecordsDetailed(
  dir: string,
  selection: Selection | null = null,
): Effect.Effect<ReadRecordsResult, AppError> {
  return Effect.gen(function* () {
    const records = new Map<Suite, readonly string[]>()
    const { files, errors } = newestRecordFiles(dir)
    const shardErrors: string[] = [...errors]

    for (const suite of SUITES) {
      const prefix = suite.replace(":", "-")
      const shardXmlRe = new RegExp(`^${prefix}-shard-([1-9]\\d*)-of-([1-9]\\d*)\\.xml$`)
      const shardExpRe = new RegExp(`^${prefix}-expected-([1-9]\\d*)-of-([1-9]\\d*)\\.json$`)
      const plannedTotal = suite === "rust:tests-2" ? plannedNativeTestShardCount(selection) : null

      const shardRan = new Map<number, readonly string[]>()
      const shardExpected = new Map<number, readonly string[]>()
      const totals = new Set<number>()

      for (const [name, filePath] of files) {
        const xm = shardXmlRe.exec(name)
        if (xm) {
          const idx = Number.parseInt(xm[1]!, 10)
          const tot = Number.parseInt(xm[2]!, 10)
          totals.add(tot)
          if (isRegularFile(filePath)) {
            shardRan.set(idx, rawCasesRun(suite, yield* readFileText(filePath)))
          }
          continue
        }
        const em = shardExpRe.exec(name)
        if (em) {
          const idx = Number.parseInt(em[1]!, 10)
          const tot = Number.parseInt(em[2]!, 10)
          totals.add(tot)
          if (isRegularFile(filePath)) {
            const rawText = yield* readFileText(filePath)
            const parsed = yield* Effect.try({
              try: () => JSON.parse(rawText) as { shard?: unknown; total?: unknown; tests?: unknown },
              catch: cause => new ScriptError({ message: `invalid expected shard file ${name}: ${String(cause)}`, exitCode: 1 }),
            })
            if (
              parsed.shard !== idx ||
              parsed.total !== tot ||
              !Array.isArray(parsed.tests) ||
              parsed.tests.some(t => typeof t !== "string")
            ) {
              shardErrors.push(`${suite}: malformed expected shard file ${name}`)
            } else {
              shardExpected.set(idx, parsed.tests as readonly string[])
            }
          }
        }
      }

      if (shardRan.size > 0 || shardExpected.size > 0 || plannedTotal !== null) {
        if (totals.size > 1) {
          shardErrors.push(`${suite}: conflicting shard totals found (${[...totals].sort().join(", ")})`)
        }
        const effectiveTotal = plannedTotal ?? [...totals][0] ?? 0
        if (plannedTotal !== null && totals.size > 0 && !totals.has(plannedTotal)) {
          shardErrors.push(`${suite}: planned ${plannedTotal} shards but found totals ${[...totals].sort().join(", ")}`)
        }
        const reconciled = reconcileShardedRecords(suite, effectiveTotal, shardRan, shardExpected)
        shardErrors.push(...reconciled.errors)
        if (shardRan.size > 0) {
          records.set(suite, reconciled.ids)
        }
        continue
      }

      const path = files.get(recordFile(suite))
      if (path !== undefined && isRegularFile(path)) records.set(suite, casesRun(suite, yield* readFileText(path)))
    }
    return { records, shardErrors }
  })
}

export function readRecords(dir: string): Effect.Effect<ReadonlyMap<Suite, readonly string[]>, AppError> {
  return Effect.map(readRecordsDetailed(dir), res => res.records)
}

export function runTestReport(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const dir = argv[0]
    if (dir === undefined || argv.length !== 1) {
      return yield* Effect.fail(new ScriptError({ message: "usage: test-report.ts <folder with the test records>", exitCode: 2 }))
    }
    const env = currentEnv()
    const selection = yield* parseSelection(env.NORN_CI_SELECTION)
    const { records, shardErrors } = yield* readRecordsDetailed(dir, selection)
    const result = account(casesOf(yield* scanWorkspaceTests(REPO)), records, selection)
    const extraSection =
      shardErrors.length > 0
        ? ["### Shard reconciliation errors", "", ...shardErrors.map(err => `- ${err}`), ""].join("\n")
        : ""
    const report = extraSection ? `${render(result)}\n${extraSection}` : render(result)
    const summary = env.GITHUB_STEP_SUMMARY
    if (summary) yield* Effect.sync(() => appendFileSync(summary, `${report}\n`, "utf8"))
    else yield* writeLine(report)
    const title = report.slice(3, report.indexOf("\n"))
    const failed = result.unexplained.length > 0 || shardErrors.length > 0
    yield* writeLine(`::${failed ? "error" : "notice"} title=Tests::${title.slice("Tests: ".length)}`)
    for (const each of result.unexplained) yield* writeLine(`missing: ${each.id}: ${each.reason}`)
    for (const err of shardErrors) yield* writeLine(`shard error: ${err}`)
    return failed ? 1 : 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runTestReport(currentProcess().argv.slice(2))))
}
