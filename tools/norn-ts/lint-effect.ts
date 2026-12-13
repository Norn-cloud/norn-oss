import { Effect, Data, Schema } from "effect"
import { resolve, relative } from "node:path"
import ts from "typescript"

class LintFailure extends Data.TaggedError("LintFailure")<{ message: string }> {}

const report = Schema.fromJsonString(Schema.Struct({
  number_of_files: Schema.Int,
  diagnostics: Schema.Array(Schema.Struct({
    filename: Schema.String,
    message: Schema.String,
    labels: Schema.Array(Schema.Struct({ span: Schema.Struct({ line: Schema.Int, column: Schema.Int }) })),
  })),
}))

const root = resolve(import.meta.dir, "../..")
const files = (directory: string) => Effect.try({
  try: () => {
    const path = resolve(root, directory)
    const config = ts.readConfigFile(resolve(path, "tsconfig.json"), ts.sys.readFile)
    return ts.parseJsonConfigFileContent(config.config, ts.sys, path)
  },
  catch: cause => new LintFailure({ message: String(cause) }),
}).pipe(Effect.flatMap(project => project.errors.length
  ? Effect.fail(new LintFailure({ message: ts.formatDiagnostics(project.errors, ts.createCompilerHost({})) }))
  : Effect.succeed(project.fileNames.map(file => relative(root, file)))))

const lint = Effect.gen(function* () {
  const projects = yield* Effect.forEach([".", "tools/norn-ts", "packages/norn-sdk"], files)
  const paths = [...new Set(projects.flat())].filter(file => file !== "packages/norn-sdk/src/generated/norn-api.ts")
  const run = yield* Effect.try(() => Bun.spawnSync([
    "tools/lint/node_modules/.bin/oxlint", "--config", "tools/lint/effect.js", "--format", "json",
    "--no-ignore", "--disable-nested-config", ...paths,
  ], { cwd: root, stderr: "inherit" }))
  const result = yield* Schema.decodeUnknownEffect(report)(run.stdout.toString())
  if (result.diagnostics.length) {
    return yield* new LintFailure({ message: result.diagnostics.map(({ filename, labels, message }) =>
      `${filename}:${labels[0]?.span.line}:${labels[0]?.span.column} ${message}`).join("\n") })
  }
  if (!run.success || result.number_of_files !== paths.length) {
    return yield* new LintFailure({ message: `Oxlint checked ${result.number_of_files} of ${paths.length} files, exit ${run.exitCode}` })
  }
})

Effect.runSync(lint)
