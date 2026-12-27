import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  getEnv,
  runCapture,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"

interface Entry {
  readonly artifactId: string
  readonly version: string
  readonly sha256: string
}

interface Finding {
  readonly artifactId: string | null
  readonly code: string
  readonly message: string
}

interface ArtifactSet {
  readonly artifacts: readonly Entry[]
  readonly base: readonly Entry[]
}

interface Report {
  readonly admitted: boolean
  readonly diagnostics: { readonly diagnostics: readonly Finding[] }
  readonly receipt: { readonly artifactSet: ArtifactSet } | null
}

const fail = (message: string) => Effect.fail(new ScriptError({ message, exitCode: 1 }))

function admitted(norn: string, args: readonly string[]): Effect.Effect<ArtifactSet, AppError> {
  return Effect.gen(function* () {
    const result = yield* runCapture([norn, "check", "--no-cache", "--json", ...args])
    const parsed = yield* Effect.try({
      try: () => JSON.parse(result.stdout) as Partial<Report>,
      catch: () => new ScriptError({ message: `norn check gave no report: ${result.stdout}${result.stderr}`, exitCode: 1 }),
    })
    if (parsed.admitted === false && parsed.diagnostics) {
      const findings = parsed.diagnostics.diagnostics.map(found => `${found.artifactId ?? "(set)"}: ${found.code}: ${found.message}`)
      return yield* fail(`the foundation does not pass its own check:\n${findings.join("\n")}`)
    }
    if (parsed.admitted !== true || !parsed.receipt || result.exitCode !== 0) {
      return yield* fail(`norn check ended with ${result.exitCode}: ${result.stdout}${result.stderr}`)
    }
    return parsed.receipt.artifactSet
  })
}

function definitions(registry: string): Map<string, string[]> {
  const found = new Map<string, string[]>()
  for (const file of readdirSync(registry, { recursive: true, encoding: "utf8" })) {
    if (!/(?:^|\/)artifacts\/[^/]+\.json$/.test(file)) continue
    const text = readFileSync(join(registry, file), "utf8")
    const { artifactId } = JSON.parse(text) as { readonly artifactId: string }
    found.set(artifactId, [...(found.get(artifactId) ?? []), text])
  }
  return found
}

const key = (entry: Entry) => `${entry.artifactId} ${entry.version} ${entry.sha256}`

export function runFoundationCheck(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const norn = getEnv("NORN_BIN") || join(cwd, "target/moon/native/norn")
    return yield* withTempDir("norn-foundation.", dir =>
      Effect.gen(function* () {
        const [empty, context, own] = ["empty.json", "context.json", "own.json"].map(name => join(dir, name)) as [string, string, string]
        yield* writeFileText(empty, "[]")
        yield* writeFileText(context, "{\"registry\":[],\"base\":[]}")
        const shipped = (yield* admitted(norn, ["--artifacts", empty, "--org", "org_demo", "--env", "dev", "--foundation"])).base
        if (shipped.length === 0) return yield* fail("norn ships no foundation definitions")
        const files = definitions(join(cwd, "registry"))
        const texts: string[] = []
        for (const { artifactId } of shipped) {
          const matches = files.get(artifactId) ?? []
          if (matches.length !== 1) return yield* fail(`${artifactId} is in ${matches.length} registry files, expected 1`)
          texts.push(...matches)
        }
        yield* writeFileText(own, `[${texts.join(",")}]`)
        const checked = yield* admitted(norn, ["--artifacts", own, "--context", context])
        const [ships, holds] = [new Set(shipped.map(key)), new Set(checked.artifacts.map(key))]
        const other = [...ships].filter(entry => !holds.has(entry)).concat([...holds].filter(entry => !ships.has(entry)))
        if (other.length > 0) {
          return yield* fail(`the registry differs from the foundation norn ships: ${other.join(", ")}`)
        }
        yield* writeLine(`ok: ${shipped.length} foundation definitions pass as a project's own definitions`)
        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runFoundationCheck()))
}
