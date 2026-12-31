import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { Arbitrary, Effect, between, checkProperty, literals } from "../../tools/norn-ts/test/property.ts"
import { Result, repoRootFromScript, runChecked } from "./lib/runtime.ts"
import { discoverScriptTests } from "./python-checks.ts"

const ROOT = repoRootFromScript(import.meta.dir, 2)

const fileEntryArb = Arbitrary.all({
  dir: literals(["scripts", "scripts/ci", "scripts/importers", "scripts/nested/sub", "tools/other"]),
  stem: literals(["alpha", "beta", "gamma", "delta"]),
  suffix: literals([".test.ts", ".ts", ".test.js"]),
  tracked: literals([true, false]),
  index: between(0, 9),
})

interface MoonTaskDef {
  readonly deps?: readonly string[]
  readonly inputs?: readonly string[]
  readonly options?: {
    readonly cache?: boolean
  }
}

interface ScriptsMoonYaml {
  readonly tasks?: Readonly<Record<string, MoonTaskDef>>
}

interface WorkflowStep {
  readonly "working-directory"?: string
  readonly run?: string
}

interface WorkflowJob {
  readonly steps?: readonly WorkflowStep[]
}

interface ParsedWorkflow {
  readonly jobs?: Readonly<Record<string, WorkflowJob>>
}

describe("python-checks script test discovery and CI wiring", () => {
  test("discoverScriptTests returns every git-tracked scripts/**/*.test.ts and fails iff none exist", () =>
    Effect.runPromise(
      checkProperty(
        "discoverScriptTests matches exact sorted tracked scripts/**/*.test.ts set and fails when empty",
        Arbitrary.array(fileEntryArb, { minLength: 0, maxLength: 10 }),
        entries =>
          Effect.gen(function* () {
            const tmp = mkdtempSync(join(tmpdir(), "norn-pychecks-discover-"))
            try {
              yield* runChecked(["git", "init", "-q"], { cwd: tmp, env: process.env })
              const trackedSet = new Set<string>()
              const createdPaths = new Set<string>()

              for (const entry of entries) {
                const relPath = `${entry.dir}/${entry.stem}-${entry.index}${entry.suffix}`
                if (createdPaths.has(relPath)) continue
                createdPaths.add(relPath)
                const absPath = join(tmp, relPath)
                mkdirSync(dirname(absPath), { recursive: true })
                writeFileSync(absPath, "export {}\n")
                if (entry.tracked) {
                  trackedSet.add(relPath)
                }
              }

              if (trackedSet.size > 0) {
                yield* runChecked(["git", "add", "--", ...trackedSet], { cwd: tmp, env: process.env })
              }

              const expected = [...trackedSet]
                .filter(path => path.startsWith("scripts/") && path.endsWith(".test.ts"))
                .sort()

              const outcome = yield* Effect.result(discoverScriptTests(tmp, process.env))
              if (expected.length === 0) {
                assert(Result.isFailure(outcome), "expected failure when no tracked scripts/**/*.test.ts exist")
              } else {
                assert(Result.isSuccess(outcome), "expected success when tracked scripts/**/*.test.ts exist")
                assert.deepEqual(outcome.success, expected)
              }
            } finally {
              rmSync(tmp, { recursive: true, force: true })
            }
          }),
        { seed: 0x50790001, runs: 40 },
      ),
    ))

  test("repo discovery matches all tracked scripts/**/*.test.ts and moon/workflows wire non-cached run and tools/norn-ts deps", async () => {
    const discovered = await Effect.runPromise(discoverScriptTests(ROOT, process.env))
    const wholeRepo = await Effect.runPromise(runChecked(["git", "ls-files", "-z"], { cwd: ROOT, env: process.env }))
    const allRepoScriptTests = wholeRepo.stdout
      .split("\0")
      .filter(path => path.startsWith("scripts/") && path.endsWith(".test.ts"))
      .sort()
    assert(allRepoScriptTests.length > 0)
    assert.deepEqual(discovered, allRepoScriptTests)

    const moonYaml = Bun.YAML.parse(readFileSync(join(ROOT, "scripts/moon.yml"), "utf8")) as ScriptsMoonYaml
    const pythonTask = moonYaml.tasks?.python
    assert(pythonTask !== undefined, "scripts/moon.yml missing python task")
    assert(pythonTask.deps?.includes("lint-ts:install"))
    assert(pythonTask.deps?.includes("authoring:install"))
    assert.equal(pythonTask.options?.cache, false)
    assert.deepEqual(pythonTask.inputs, [])

    for (const [workflowFile, jobId] of [
      ["ci.yml", "core"],
      ["nightly.yml", "group"],
    ] as const) {
      const parsed = Bun.YAML.parse(
        readFileSync(join(ROOT, ".github/workflows", workflowFile), "utf8"),
      ) as ParsedWorkflow
      const steps = parsed.jobs?.[jobId]?.steps ?? []
      const installsEffect = steps.some(
        step =>
          step["working-directory"] === "tools/norn-ts" &&
          String(step.run ?? "").includes("bun install --frozen-lockfile"),
      )
      assert(installsEffect, `${workflowFile}:${jobId} must install tools/norn-ts dependencies`)
    }
  })
})
