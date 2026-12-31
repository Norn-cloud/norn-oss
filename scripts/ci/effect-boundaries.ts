import { join } from "node:path"
import {
  type AppError,
  Effect,
  Schema,
  ScriptError,
  currentProcess,
  runCapture,
  runMain,
  writeErrLine,
  writeLine,
} from "./lib/runtime.ts"
import { checkBaseline, tally } from "./lib/shrinking.ts"

const LIST = "scripts/ci/effect-boundaries.json"
const TARGETS = [
  "packages/norn-reconcile/src",
  "packages/norn-sdk/src",
  "scripts/ci",
  "tools/norn-ts/src",
  "tools/norn-ts/test-policy.ts",
]
const TOOLS = join(import.meta.dir, "../../tools/lint")
const DIRECTIVE = "(ox|es)lint-(disable|enable)"
const Report = Schema.fromJsonString(Schema.Struct({
  diagnostics: Schema.Array(Schema.Struct({ message: Schema.String, filename: Schema.String })),
  number_of_files: Schema.Int.check(Schema.isGreaterThan(0)),
}))

export function directives(root: string, targets: readonly string[]): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const search = yield* runCapture(["git", "grep", "--no-index", "-anoiE", DIRECTIVE, "--", ...targets], { cwd: root })
    if (search.exitCode > 1) return yield* Effect.fail(new ScriptError({ message: `git grep exited ${search.exitCode}: ${search.stderr}` }))
    return search.stdout.split("\n").filter(Boolean).map(hit => `${hit}: a lint directive is refused here`)
  })
}

export function lintBoundaries(root: string, targets: readonly string[]) {
  return Effect.gen(function* () {
    const lint = yield* runCapture(
      [join(TOOLS, "node_modules/.bin/oxlint"), "--config", join(TOOLS, "effect.js"), "--disable-nested-config", "--no-ignore", "-f", "json", ...targets],
      { cwd: root },
    )
    const report = yield* Effect.mapError(
      Schema.decodeUnknownEffect(Report)(lint.stdout),
      cause => new ScriptError({ message: `oxlint exited ${lint.exitCode}: ${lint.stderr}${String(cause)}` }),
    )
    const found = tally(report.diagnostics.map(({ filename, message }) => [filename, message.replace(` (${filename})`, "")] as const))
    return { found, files: report.number_of_files, findings: report.diagnostics.length }
  })
}

function runEffectBoundaries(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = currentProcess().cwd()
    const refused = yield* directives(root, TARGETS)
    for (const problem of refused) yield* writeErrLine(`effect boundaries: ${problem}`)
    if (refused.length > 0) return 1
    const { found, files, findings } = yield* lintBoundaries(root, TARGETS)
    if (currentProcess().argv.includes("--print")) {
      yield* writeLine(JSON.stringify(found, null, 2))
      return 0
    }
    const problems = yield* checkBaseline(root, LIST, found)
    for (const problem of problems) yield* writeErrLine(`effect boundaries: ${problem}`)
    if (problems.length > 0) return 1
    yield* writeLine(`effect boundaries: ${files} files, ${findings} listed findings left, none added`)
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runEffectBoundaries()))
}
