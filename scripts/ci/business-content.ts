import { dirname, join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  getEnv,
  readFileText,
  runCapture,
  runChecked,
  runMain,
  writeErrLine,
  writeLine,
} from "./lib/runtime.ts"

const LIST = "scripts/ci/business-content.json"
const WORDS = new Set([
  "attendance", "billing", "cashier", "commission", "customer", "drawer", "employee", "inventory", "invoice",
  "journal", "leave", "merchant", "overtime", "payable", "payout", "payroll", "payslip", "procurement", "purchase",
  "purchasing", "receivable", "refund", "reorder", "retail", "roster", "salary", "sales", "shift", "shipment", "sku",
  "stock", "supplier", "tax", "till", "timesheet", "treasury", "vendor", "wage", "warehouse",
])
const DECLARATION = /Norn\s*\.\s*(?:object|type|entity|interfaceType|domain|vocabulary|ontologyPack)\s*\(/g
const ARTIFACT = /([^/]+)\.(?:entity|interface|object-type)\.json$/

type Listed = { readonly packs: readonly string[]; readonly types: Readonly<Record<string, readonly string[]>> }

const isBusiness = (name: string) =>
  (name.match(/[A-Z]+(?![a-z])|[A-Z]?[a-z]+/g) ?? [])
    .map(word => word.toLowerCase())
    .some(word => WORDS.has(word) || (word.endsWith("s") && WORDS.has(word.slice(0, -1))))

function declared(path: string, source: string): readonly string[] {
  const artifact = ARTIFACT.exec(path)?.[1]
  if (artifact !== undefined) return [artifact].filter(isBusiness)
  const names = Array.from(source.matchAll(DECLARATION), match => {
    const head = source.slice(match.index + match[0].length, match.index + match[0].length + 300)
    return (/^\s*\\?"([^"\\]+)/.exec(head) ?? /\b(?:name|namespace|id)\s*:\s*\\?"([^"\\]+)/.exec(head))?.[1] ?? ""
  })
  return names.filter(isBusiness)
}

function packOf(path: string): string | undefined {
  const app = /^(?:.*\/)?app-[^/]+(?=\/)/.exec(path)?.[0]
  if (app !== undefined) return app
  const folder = dirname(path)
  return path.startsWith("apps/studio/") && path.endsWith("/norn.json") && folder !== "apps/studio" ? folder
    : /^registry\/packs\/business-[^/]+(?=\/)/.exec(path)?.[0]
}

function parse(text: string): Effect.Effect<Listed, ScriptError> {
  return Effect.try({
    try: () => {
      const value = JSON.parse(text) as Listed
      if (!Array.isArray(value.packs) || Object.values(value.types).some(names => !Array.isArray(names))) throw new Error("wrong shape")
      return value
    },
    catch: cause => new ScriptError({ message: `${LIST}: ${String(cause)}` }),
  })
}

const entries = (listed: Listed) =>
  new Set([
    ...listed.packs.map(pack => `pack ${pack}`),
    ...Object.entries(listed.types).flatMap(([folder, names]) => names.map(name => `type ${name} in ${folder}`)),
  ])

const missing = (left: ReadonlySet<string>, right: ReadonlySet<string>) => [...left].filter(entry => !right.has(entry)).sort()

function published(root: string): Effect.Effect<Listed | undefined, AppError> {
  return Effect.gen(function* () {
    const named = getEnv("NORN_CI_BASE")
    const refs = named === undefined || named === "" ? ["refs/remotes/oss/main", "refs/remotes/origin/main"] : [named]
    for (const ref of refs) {
      const base = yield* runCapture(["git", "merge-base", "HEAD", ref], { cwd: root })
      if (base.exitCode !== 0) continue
      const commit = base.stdout.trim()
      const held = yield* runChecked(["git", "ls-tree", "--name-only", commit, "--", LIST], { cwd: root })
      if (held.stdout.trim() === "") return undefined
      const listed = yield* runChecked(["git", "show", `${commit}:${LIST}`], { cwd: root })
      return yield* parse(listed.stdout)
    }
    return yield* Effect.fail(new ScriptError({ message: `no commit to compare with, tried ${refs.join(", ")}` }))
  })
}

function runBusinessContent(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = currentProcess().cwd()
    const tracked = yield* runChecked(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], { cwd: root })
    const paths = tracked.stdout.split("\0").filter(Boolean)
    const packs = new Set(paths.map(packOf).filter(pack => pack !== undefined))
    const types = new Map<string, Set<string>>()
    for (const path of paths.filter(name => /\.(?:tsx?|rs)$/.test(name) || ARTIFACT.test(name))) {
      const text = yield* Effect.orElseSucceed(readFileText(join(root, path)), () => "")
      const folder = dirname(path)
      for (const name of declared(path, text)) types.set(folder, (types.get(folder) ?? new Set()).add(name))
    }
    const found: Listed = {
      packs: [...packs].sort(),
      types: Object.fromEntries([...types].sort(([a], [b]) => (a < b ? -1 : 1)).map(([folder, names]) => [folder, [...names].sort()])),
    }
    if (currentProcess().argv.includes("--print")) {
      yield* writeLine(JSON.stringify(found, null, 2))
      return 0
    }
    const listed = entries(yield* parse(yield* readFileText(join(root, LIST))))
    const present = entries(found)
    const before = yield* published(root)
    const problems = [
      ...missing(present, listed).map(entry => `${entry}: business packs and company models belong in a private pack repository; engine samples use neutral names`),
      ...missing(listed, present).map(entry => `${entry}: gone, so delete it from ${LIST}`),
      ...(before === undefined ? [] : missing(listed, entries(before)).map(entry => `${entry}: added to ${LIST}, which may only shrink`)),
    ]
    for (const problem of problems) yield* writeErrLine(`business content: ${problem}`)
    if (problems.length > 0) return 1
    yield* writeLine(`business content: ${listed.size} listed entries left, none added`)
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runBusinessContent()))
}
