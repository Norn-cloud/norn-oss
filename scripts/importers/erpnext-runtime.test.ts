import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  Arbitrary,
  Effect,
  between,
  checkProperty,
  constantFrom,
  literals,
  oneOf,
} from "../../tools/norn-ts/test/property.ts"
import { Result, ScriptError, sha256Bytes } from "../ci/lib/runtime.ts"
import {
  type InteropPin,
  type LockFile,
  MAX_RETRY_AFTER_MS,
  ROOT,
  computeRetryDelayMs,
  fetchBytes,
  loadPin,
  parseRetryAfterMs,
  runInteropCli,
  verifyCache,
} from "./erpnext-runtime.ts"

const encoder = new TextEncoder()

type HeaderSpec =
  | { readonly kind: "none" }
  | { readonly kind: "delta"; readonly seconds: number }
  | { readonly kind: "http-date"; readonly offsetSec: number }
  | { readonly kind: "unreadable"; readonly raw: string }

const headerSpecArb: Arbitrary.Arbitrary<HeaderSpec> = oneOf(
  constantFrom<HeaderSpec>([{ kind: "none" }]),
  Arbitrary.map(between(0, 1200), (seconds): HeaderSpec => ({ kind: "delta", seconds })),
  Arbitrary.map(between(-600, 1200), (offsetSec): HeaderSpec => ({ kind: "http-date", offsetSec })),
  Arbitrary.map(
    oneOf(
      literals(["", "   ", "+1", "+42", "12.5", "not-a-date", "2026-12-29", "NaN", "Infinity"]),
      Arbitrary.map(between(1, 500), n => `-${n}`),
    ),
    (raw): HeaderSpec => ({ kind: "unreadable", raw }),
  ),
)

type StepSpec =
  | { readonly kind: "ok"; readonly tag: number }
  | { readonly kind: "http"; readonly status: number; readonly retryAfter: string | null }
  | { readonly kind: "network" }

const stepSpecArb: Arbitrary.Arbitrary<StepSpec> = oneOf(
  Arbitrary.map(between(0, 10_000), (tag): StepSpec => ({ kind: "ok", tag })),
  Arbitrary.all({
    kind: literals(["http"]),
    status: literals([429, 503, 500, 502, 504, 404]),
    retryAfter: oneOf(
      constantFrom<string | null>([null, "not-a-date", "-5", ""]),
      Arbitrary.map(between(0, 180), seconds => String(seconds)),
    ),
  }),
  constantFrom<StepSpec>([{ kind: "network" }]),
)

const pinScenarioArb = Arbitrary.all({
  cacheState: literals(["correct", "damaged", "missing", "directory"]),
  upstreamState: literals(["ok", "wrong-digest", "error"]),
  contentSeed: between(0, 100_000),
})

interface WorkflowStep {
  readonly id?: string
  readonly name?: string
  readonly uses?: string
  readonly if?: string
  readonly run?: string
  readonly env?: Readonly<Record<string, unknown>>
  readonly with?: Readonly<Record<string, unknown>>
}

interface WorkflowJob {
  readonly steps?: readonly WorkflowStep[]
}

interface ParsedWorkflow {
  readonly jobs?: Readonly<Record<string, WorkflowJob>>
}

describe("erpnext-runtime interop cache and Retry-After laws", () => {
  test("retry delay stays within [backoff, 60s], matches Retry-After in range on 429/503, and ignores unreadable headers", () =>
    Effect.runPromise(
      checkProperty(
        "retry delay respects backoff floor, 60s cap, Retry-After on 429/503, and ignores unreadable headers",
        Arbitrary.all({
          attempt: between(0, 12),
          status: constantFrom<number | undefined>([429, 503, 500, 502, 504, 408, 404, 403, 200, undefined]),
          nowSec: between(1_700_000_000, 1_900_000_000),
          header: headerSpecArb,
        }),
        ({ attempt, status, nowSec, header }) =>
          Effect.sync(() => {
            const nowMs = nowSec * 1000
            let rawHeader: string | null = null
            let expectedParsed: number | null = null
            if (header.kind === "delta") {
              rawHeader = String(header.seconds)
              expectedParsed = Math.min(MAX_RETRY_AFTER_MS, header.seconds * 1000)
            } else if (header.kind === "http-date") {
              rawHeader = new Date(nowMs + header.offsetSec * 1000).toUTCString()
              expectedParsed = Math.max(0, Math.min(MAX_RETRY_AFTER_MS, header.offsetSec * 1000))
            } else if (header.kind === "unreadable") {
              rawHeader = header.raw
              expectedParsed = null
            }

            const parsed = parseRetryAfterMs(rawHeader, nowMs)
            assert.equal(parsed, expectedParsed)

            const baseMs = Math.min(MAX_RETRY_AFTER_MS, 2 ** (attempt + 1) * 1000)
            const delay = computeRetryDelayMs(attempt, status, rawHeader, nowMs)
            assert(delay >= baseMs, `delay ${delay} fell below backoff ${baseMs}`)
            assert(delay <= MAX_RETRY_AFTER_MS, `delay ${delay} exceeded cap ${MAX_RETRY_AFTER_MS}`)

            if ((status === 429 || status === 503) && expectedParsed !== null) {
              if (expectedParsed >= baseMs && expectedParsed <= MAX_RETRY_AFTER_MS) {
                assert.equal(delay, expectedParsed)
              } else {
                assert.equal(delay, Math.min(MAX_RETRY_AFTER_MS, Math.max(baseMs, expectedParsed)))
              }
            } else {
              assert.equal(delay, baseMs)
            }
          }),
        { seed: 0x10429001, runs: 200 },
      ),
    ))

  test("fetchBytes bounds attempts and succeeds if and only if an allowed attempt succeeds", () =>
    Effect.runPromise(
      checkProperty(
        "fetchBytes makes at most allowed attempts, sleeps per computeRetryDelayMs, and succeeds iff one attempt succeeds",
        Arbitrary.all({
          attempts: between(1, 6),
          sequence: Arbitrary.array(stepSpecArb, { minLength: 1, maxLength: 8 }),
        }),
        ({ attempts, sequence }) =>
          Effect.gen(function* () {
            const nowMs = 1_798_500_000_000
            const sleeps: number[] = []
            let calls = 0
            const stepFor = (idx: number): StepSpec => sequence[Math.min(idx, sequence.length - 1)]!

            const outcome = yield* Effect.result(
              fetchBytes("https://example.test/schema.ttl", "text/turtle", attempts, {
                nowMs: () => nowMs,
                sleepFn: ms =>
                  Effect.sync(() => {
                    sleeps.push(ms)
                  }),
                requestFn: () => {
                  const step = stepFor(calls)
                  calls += 1
                  if (step.kind === "network") {
                    return Effect.fail(new ScriptError({ message: "network failure" }))
                  }
                  if (step.kind === "http") {
                    const init: ResponseInit = {
                      status: step.status,
                      statusText: `Status ${step.status}`,
                      ...(step.retryAfter !== null ? { headers: { "Retry-After": step.retryAfter } } : {}),
                    }
                    return Effect.succeed(new Response("err", init))
                  }
                  return Effect.succeed(new Response(encoder.encode(`payload-${step.tag}`), { status: 200 }))
                },
              }),
            )

            const window = Array.from({ length: attempts }, (_, i) => stepFor(i))
            const firstOk = window.findIndex(step => step.kind === "ok")

            assert(calls >= 1 && calls <= attempts, `calls ${calls} out of [1, ${attempts}]`)
            assert.equal(sleeps.length, calls - 1)

            if (firstOk !== -1) {
              assert(Result.isSuccess(outcome), "expected success when an allowed attempt returns 200")
              assert.equal(calls, firstOk + 1)
              const okStep = window[firstOk]
              assert(okStep && okStep.kind === "ok")
              assert.equal(new TextDecoder().decode(outcome.success), `payload-${okStep.tag}`)
            } else {
              assert(Result.isFailure(outcome), "expected failure when no allowed attempt succeeds")
              assert.equal(calls, attempts)
            }

            for (let i = 0; i < sleeps.length; i++) {
              const failedStep = window[i]!
              const expectedDelay =
                failedStep.kind === "http"
                  ? computeRetryDelayMs(i, failedStep.status, failedStep.retryAfter, nowMs)
                  : computeRetryDelayMs(i, undefined, null, nowMs)
              assert.equal(sleeps[i], expectedDelay)
            }
          }),
        { seed: 0x10429002, runs: 150 },
      ),
    ))

  test("loadPin downloads only unverified entries and --verify-cache accepts only exact complete caches", () =>
    Effect.runPromise(
      checkProperty(
        "loadPin returns pinned bytes or fails, fetches only non-matching entries, and --verify-cache requires exact completeness",
        Arbitrary.all({
          pins: Arbitrary.array(pinScenarioArb, { minLength: 1, maxLength: 5 }),
          extraEntry: literals(["none", "extra-file", "temp-dir", "symlink"]),
        }),
        ({ pins, extraEntry }) =>
          Effect.gen(function* () {
            const tmp = mkdtempSync(join(tmpdir(), "norn-interop-prop-"))
            try {
              const interop: Record<string, InteropPin> = {}
              const expectedBytes = new Map<string, Uint8Array>()

              for (let i = 0; i < pins.length; i++) {
                const spec = pins[i]!
                const name = `pin-${i}.ttl`
                const bytes = encoder.encode(`pinned-${i}-${spec.contentSeed}`)
                const digest = sha256Bytes(bytes)
                interop[name] = { url: `https://example.test/${name}`, sha256: digest }
                expectedBytes.set(name, bytes)

                if (spec.cacheState === "correct") {
                  writeFileSync(join(tmp, name), bytes)
                } else if (spec.cacheState === "damaged") {
                  writeFileSync(join(tmp, name), encoder.encode(`corrupt-${i}-${spec.contentSeed}`))
                } else if (spec.cacheState === "directory") {
                  mkdirSync(join(tmp, name))
                }
              }

              if (extraEntry === "extra-file") {
                writeFileSync(join(tmp, "stray.txt"), "extra")
              } else if (extraEntry === "temp-dir") {
                mkdirSync(join(tmp, ".norn-interop-leftover"))
              } else if (extraEntry === "symlink") {
                symlinkSync(join(tmp, "pin-0.ttl"), join(tmp, "link-extra.ttl"))
              }

              const lock: LockFile = { interop }
              const env = { NORN_INTEROP_CACHE: tmp }

              const readyBefore = yield* verifyCache({ root: ROOT, env, lock })
              const allCorrectBefore = pins.every(p => p.cacheState === "correct") && extraEntry === "none"
              assert.equal(readyBefore, allCorrectBefore)

              const cliBefore = yield* Effect.result(runInteropCli(["--verify-cache"], { root: ROOT, env, lock }))
              assert.equal(Result.isSuccess(cliBefore), allCorrectBefore)
              if (Result.isSuccess(cliBefore)) {
                assert.equal(cliBefore.success, 0)
              }

              const fetched: string[] = []
              for (let i = 0; i < pins.length; i++) {
                const spec = pins[i]!
                const name = `pin-${i}.ttl`
                const pin = interop[name]!
                const pinned = expectedBytes.get(name)!

                const res = yield* Effect.result(
                  loadPin(name, pin, {
                    root: ROOT,
                    env,
                    fetchFn: () => {
                      fetched.push(name)
                      if (spec.upstreamState === "error") {
                        return Effect.fail(new ScriptError({ message: `upstream failed for ${name}` }))
                      }
                      if (spec.upstreamState === "wrong-digest") {
                        return Effect.succeed(encoder.encode(`wrong-upstream-${i}`))
                      }
                      return Effect.succeed(pinned)
                    },
                  }),
                )

                if (spec.cacheState === "correct") {
                  assert(Result.isSuccess(res))
                  assert.deepEqual(res.success[2], pinned)
                } else if (spec.upstreamState === "ok") {
                  assert(Result.isSuccess(res))
                  assert.deepEqual(res.success[2], pinned)
                } else {
                  assert(Result.isFailure(res))
                }
              }

              const expectedFetched = pins
                .map((spec, i) => (spec.cacheState === "correct" ? null : `pin-${i}.ttl`))
                .filter((name): name is string => name !== null)
              assert.deepEqual(fetched, expectedFetched)

              const readyAfter = yield* verifyCache({ root: ROOT, env, lock })
              const allCorrectAfter =
                extraEntry === "none" &&
                pins.every(
                  p =>
                    p.cacheState === "correct" ||
                    (p.cacheState !== "directory" && p.upstreamState === "ok"),
                )
              assert.equal(readyAfter, allCorrectAfter)

              const cliAfter = yield* Effect.result(runInteropCli(["--verify-cache"], { root: ROOT, env, lock }))
              assert.equal(Result.isSuccess(cliAfter), allCorrectAfter)
              if (Result.isSuccess(cliAfter)) {
                assert.equal(cliAfter.success, 0)
              }
            } finally {
              rmSync(tmp, { recursive: true, force: true })
            }
          }),
        { seed: 0x10429003, runs: 120 },
      ),
    ))

  test("--verify-cache subprocess exits non-zero on missing, partial, or polluted caches", () => {
    const lock = JSON.parse(
      readFileSync(join(ROOT, "scripts/importers/erpnext-runtime.lock.json"), "utf8"),
    ) as LockFile
    const expectedCount = Object.keys(lock.interop).length
    assert(expectedCount > 0)

    const batchArb = Arbitrary.array(
      Arbitrary.all({
        presentCount: between(0, expectedCount),
        extraEntry: literals(["none", "extra-file", "temp-dir"]),
      }),
      { minLength: 4, maxLength: 4 },
    )

    return Effect.runPromise(
      checkProperty(
        "--verify-cache subprocess refuses missing, partial, or polluted cache folders",
        batchArb,
        batch =>
          Effect.all(
            batch.map(({ presentCount, extraEntry }) =>
              Effect.tryPromise({
                try: async () => {
                  const tmp = mkdtempSync(join(tmpdir(), "norn-interop-cli-"))
                  try {
                    const names = Object.keys(lock.interop)
                    for (let i = 0; i < presentCount; i++) {
                      writeFileSync(join(tmp, names[i]!), encoder.encode(`placeholder-${i}`))
                    }
                    if (extraEntry === "extra-file") {
                      writeFileSync(join(tmp, "extra.bin"), "x")
                    } else if (extraEntry === "temp-dir") {
                      mkdirSync(join(tmp, ".norn-interop-temp"))
                    }
                    const proc = Bun.spawn(
                      ["bun", join(ROOT, "scripts/importers/erpnext-runtime.ts"), "--verify-cache"],
                      {
                        cwd: ROOT,
                        env: { ...process.env, NORN_INTEROP_CACHE: tmp },
                        stdout: "ignore",
                        stderr: "ignore",
                      },
                    )
                    const exitCode = await proc.exited
                    assert.equal(exitCode, 1)
                  } finally {
                    rmSync(tmp, { recursive: true, force: true })
                  }
                },
                catch: cause => new ScriptError({ message: String(cause) }),
              }),
            ),
            { concurrency: 4 },
          ),
        { seed: 0x10429004, runs: 5 },
      ),
    )
  })

  test("every workflow saving norn-interop-cache enforces exact main-only gating and --verify-cache", () => {
    const workflowsDir = join(ROOT, ".github/workflows")
    const workflowFiles = readdirSync(workflowsDir)
      .filter(name => name.endsWith(".yml") || name.endsWith(".yaml"))
      .sort()
    assert(workflowFiles.length > 0)

    const pinnedCacheAction = "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9"
    const pinnedSaveAction = "actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9"
    const expectedKey = "interop-fixtures-${{ hashFiles('scripts/importers/erpnext-runtime.lock.json') }}"
    const expectedPath = "${{ runner.temp }}/norn-interop-cache"

    const exactSaveCondByWorkflow: Readonly<Record<string, string>> = {
      "ci.yml":
        "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && steps.interop-cache-ready.outputs.ready == 'true' }}",
      "nightly.yml":
        "${{ github.ref == 'refs/heads/main' && steps.interop-cache-ready.outputs.ready == 'true' }}",
    }

    const exactReadyCondByWorkflowJob: Readonly<Record<string, string>> = {
      "ci.yml:test":
        "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && matrix.task == 'native-1' && steps.interop-cache.outputs.cache-hit != 'true' }}",
      "nightly.yml:group":
        "${{ github.ref == 'refs/heads/main' && matrix.task == 'native-1' && steps.interop-cache.outputs.cache-hit != 'true' }}",
      "nightly.yml:deep-property-shard":
        "${{ github.ref == 'refs/heads/main' && matrix.shard == 0 && steps.interop-cache.outputs.cache-hit != 'true' }}",
    }

    const restoredInWorkflow = new Set<string>()
    let saveStepCount = 0

    for (const file of workflowFiles) {
      const parsed = Bun.YAML.parse(readFileSync(join(workflowsDir, file), "utf8")) as ParsedWorkflow
      for (const [jobId, job] of Object.entries(parsed.jobs ?? {})) {
        const steps = job.steps ?? []
        const combinedCacheSteps = steps.filter(
          step =>
            typeof step.uses === "string" &&
            step.uses.startsWith("actions/cache@") &&
            String(step.with?.path ?? "").includes("norn-interop-cache"),
        )
        assert.equal(
          combinedCacheSteps.length,
          0,
          `${file}:${jobId} must not use combined actions/cache@ for norn-interop-cache`,
        )

        const restoreSteps = steps.filter(
          step =>
            typeof step.uses === "string" &&
            step.uses.startsWith("actions/cache/restore@") &&
            String(step.with?.path ?? "").includes("norn-interop-cache"),
        )
        const saveSteps = steps.filter(
          step =>
            typeof step.uses === "string" &&
            step.uses.startsWith("actions/cache/save@") &&
            String(step.with?.path ?? "").includes("norn-interop-cache"),
        )

        for (const step of restoreSteps) {
          restoredInWorkflow.add(file)
          assert.equal(step.uses, pinnedCacheAction, `${file}:${jobId} restore must use pinned actions/cache/restore`)
          assert.equal(step.with?.path, expectedPath)
          assert.equal(step.with?.key, expectedKey)
          assert.equal(step.with?.["restore-keys"], undefined)
        }

        for (const step of saveSteps) {
          saveStepCount += 1
          const expectedCond = exactSaveCondByWorkflow[file]
          assert(expectedCond !== undefined, `${file}:${jobId} must not save norn-interop-cache`)
          assert.equal(step.uses, pinnedSaveAction, `${file}:${jobId} save must use pinned actions/cache/save`)
          assert.equal(step.with?.path, expectedPath)
          assert.equal(step.with?.key, "${{ steps.interop-cache.outputs.cache-primary-key }}")
          assert.equal(String(step.if ?? "").trim(), expectedCond)

          const readyStep = steps.find(s => s.id === "interop-cache-ready")
          assert(readyStep !== undefined, `${file}:${jobId} missing interop-cache-ready verification step`)
          const expectedReadyCond = exactReadyCondByWorkflowJob[`${file}:${jobId}`]
          assert(expectedReadyCond !== undefined, `${file}:${jobId} unexpected interop-cache-ready job`)
          assert.equal(String(readyStep.if ?? "").trim(), expectedReadyCond)
          assert.equal(readyStep.env?.NORN_INTEROP_CACHE, expectedPath)
          assert(
            String(readyStep.run ?? "").includes("bun scripts/importers/erpnext-runtime.ts --verify-cache"),
            `${file}:${jobId} interop-cache-ready must run --verify-cache`,
          )
        }
      }
    }

    assert(restoredInWorkflow.has("ci.yml"))
    assert(restoredInWorkflow.has("nightly.yml"))
    assert(restoredInWorkflow.has("release.yml"))
    assert.equal(saveStepCount, 3)
  })
})
