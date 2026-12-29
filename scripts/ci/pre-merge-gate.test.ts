import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { Arbitrary, Effect, between, checkProperty, literals } from "../../tools/norn-ts/test/property.ts"
import { Plan, directlyChangedCrates, type MoonTasksMap } from "./affected.ts"
import { repoRootFromScript, runCapture, runChecked, withTempDir } from "./lib/runtime.ts"
import {
  CI_WORKFLOW_PATH,
  type CandidateRunEvidence,
  REQUIRED_COMPLETE_JOBS,
  STUDIO_JOB_NAME,
  STUDIO_PATHS,
  type WorkflowJobRecord,
  assertPageComplete,
  expectedDispatchTitles,
  interpretGitDiffQuietExit,
  interpretGitIsAncestorExit,
  parseExplainedRuns,
  parseWorkflowJobRecord,
  parseWorkflowJobsPage,
  parseWorkflowRunRecord,
  parseWorkflowRunsPage,
  requiredCompleteJobs,
  verifyCompleteAllTiersRun,
} from "./pre-merge-gate.ts"

const REPO = repoRootFromScript(import.meta.dir, 2)

function shaFromSeed(prefix: string, n: number): string {
  const hex = `${prefix}${Math.abs(n).toString(16).padStart(36, "0")}`
  return hex.slice(0, 40)
}

function makePassingCandidate(opts: {
  readonly runId: number
  readonly runAttempt: number
  readonly headSha: string
  readonly mainSha: string
  readonly studioChanged: boolean
  readonly headBranch?: string
  readonly titleMode?: "default" | "main-sha"
}): CandidateRunEvidence {
  const headBranch = opts.headBranch ?? "feat/example"
  const title =
    opts.titleMode === "main-sha"
      ? `CI ${headBranch} against ${opts.mainSha}`
      : `CI ${headBranch} against the point where it left main`
  const jobs: WorkflowJobRecord[] = [
    ...REQUIRED_COMPLETE_JOBS.map(name => ({
      name,
      status: "completed",
      conclusion: "success",
      run_attempt: opts.runAttempt,
    })),
    {
      name: STUDIO_JOB_NAME,
      status: "completed",
      conclusion: opts.studioChanged ? "success" : "skipped",
      run_attempt: opts.runAttempt,
    },
    {
      name: "cache (native-2)",
      status: "completed",
      conclusion: "skipped",
      run_attempt: opts.runAttempt,
    },
  ]
  return {
    run: {
      id: opts.runId,
      run_attempt: opts.runAttempt,
      path: CI_WORKFLOW_PATH,
      event: "workflow_dispatch",
      status: "completed",
      conclusion: "success",
      head_sha: opts.headSha,
      head_branch: headBranch,
      display_title: title,
    },
    jobs,
  }
}

function makePassingAttemptChain(opts: {
  readonly runId: number
  readonly maxAttempt: number
  readonly headSha: string
  readonly mainSha: string
  readonly studioChanged: boolean
  readonly headBranch?: string
  readonly titleMode?: "default" | "main-sha"
}): readonly CandidateRunEvidence[] {
  const out: CandidateRunEvidence[] = []
  for (let attempt = 1; attempt <= opts.maxAttempt; attempt += 1) {
    out.push(
      makePassingCandidate({
        ...opts,
        runAttempt: attempt,
      }),
    )
  }
  return out
}

describe("pre-merge all-tiers gate", () => {
  test("accepts an exact matching complete workflow_dispatch run and refuses wrong commit, moved main, skipped job, cancelled run/job, and non-green peer", () =>
    Effect.runPromise(
      checkProperty(
        "exact match passes; wrong commit, moved main, skipped job, cancelled run/job, or any non-green peer always fails",
        Arbitrary.all({
          runId: between(1000, 999999),
          runAttempt: between(1, 3),
          headSeed: between(1, 100000),
          mainSeed: between(1, 100000),
          studioChanged: literals([true, false]),
          titleMode: literals(["default", "main-sha"] as const),
          headBranch: literals(["ci/fast-pr", "feat/example-1", "deps/rivet-3.1.6"] as const),
          skippedJobIndex: between(0, REQUIRED_COMPLETE_JOBS.length),
          skipMode: literals(["skipped", "missing"] as const),
          cancelTarget: literals(["run", "job"] as const),
          redOrder: literals(["newer-red", "older-red"] as const),
          redConclusion: literals(["failure", "cancelled", "timed_out"] as const),
        }),
        input =>
          Effect.sync(() => {
            const headSha = shaFromSeed("aaaa", input.headSeed)
            const otherHeadSha = shaFromSeed("bbbb", input.headSeed + 1)
            const mainSha = shaFromSeed("cccc", input.mainSeed)

            const chain = makePassingAttemptChain({
              runId: input.runId,
              maxAttempt: input.runAttempt,
              headSha,
              mainSha,
              studioChanged: input.studioChanged,
              headBranch: input.headBranch,
              titleMode: input.titleMode,
            })
            const latest = chain[chain.length - 1]!

            const pass = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: chain,
            })
            assert.equal(pass.ok, true)
            assert.equal(pass.acceptedRunId, input.runId)
            assert.equal(pass.acceptedRunAttempt, input.runAttempt)
            assert.deepEqual(pass.codes, [])
            assert.deepEqual(pass.explainedRunsUsed, [])

            const wrongCommit = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [{ ...latest, run: { ...latest.run, run_attempt: 1, head_sha: otherHeadSha } }],
            })
            assert.equal(wrongCommit.ok, false)
            assert(wrongCommit.codes.includes("head-mismatch"))

            const movedMain = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: false,
              expectedStudioChanged: input.studioChanged,
              candidates: chain,
            })
            assert.equal(movedMain.ok, false)
            assert(movedMain.codes.includes("main-mismatch"))

            const reqJobs = requiredCompleteJobs(input.studioChanged)
            const targetJob = reqJobs[input.skippedJobIndex % reqJobs.length]!
            const singleValid = makePassingCandidate({
              runId: input.runId,
              runAttempt: 1,
              headSha,
              mainSha,
              studioChanged: input.studioChanged,
              headBranch: input.headBranch,
              titleMode: input.titleMode,
            })
            const skippedJobs =
              input.skipMode === "missing"
                ? singleValid.jobs.filter(j => j.name !== targetJob)
                : singleValid.jobs.map(j => (j.name === targetJob ? { ...j, conclusion: "skipped" } : j))
            const skipped = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [{ ...singleValid, jobs: skippedJobs }],
            })
            assert.equal(skipped.ok, false)
            assert(skipped.codes.includes("job-skipped-or-missing"))

            const cancelledCandidate: CandidateRunEvidence =
              input.cancelTarget === "run"
                ? { ...singleValid, run: { ...singleValid.run, conclusion: "cancelled" } }
                : {
                    ...singleValid,
                    jobs: singleValid.jobs.map(j =>
                      j.name === targetJob ? { ...j, conclusion: "cancelled" } : j,
                    ),
                  }
            const cancelled = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [cancelledCandidate],
            })
            assert.equal(cancelled.ok, false)
            assert(cancelled.codes.includes("run-or-job-cancelled"))

            const badRunId = input.redOrder === "newer-red" ? input.runId + 1 : input.runId - 1
            const nonGreenPeer: CandidateRunEvidence = {
              run: {
                ...singleValid.run,
                id: badRunId,
                run_attempt: 1,
                conclusion: input.redConclusion,
              },
              jobs: singleValid.jobs.map(j =>
                j.name === targetJob ? { ...j, run_attempt: 1, conclusion: input.redConclusion } : { ...j, run_attempt: 1 },
              ),
            }
            const mixed = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [singleValid, nonGreenPeer],
            })
            assert.equal(mixed.ok, false)
            assert(mixed.codes.includes("non-green-run-on-head"))
            assert(mixed.reasons.some(r => r.includes(`#${badRunId}`)))
          }),
        { seed: 0x50220001, runs: 150 },
      ),
    ))

  test("refuses hidden red prior attempts, missing prior attempts, still-going runs, wrong comparison bases, and enforces EXPLAINED_RUNS invariants", () =>
    Effect.runPromise(
      checkProperty(
        "prior attempts, still-going runs, exact display_title comparison base, and EXPLAINED_RUNS all fail closed",
        Arbitrary.all({
          runId: between(2000, 999999),
          maxAttempt: between(2, 4),
          headSeed: between(1, 100000),
          mainSeed: between(1, 100000),
          studioChanged: literals([true, false]),
          redConclusion: literals(["failure", "cancelled", "timed_out"] as const),
          liveStatus: literals(["in_progress", "queued", "waiting", "requested", "pending"] as const),
          badBaseMode: literals([
            "other-sha",
            "short-sha",
            "wrong-branch",
            "spoofed-suffix",
            "extra-prefix",
            "empty-branch",
          ] as const),
        }),
        input =>
          Effect.sync(() => {
            const headSha = shaFromSeed("1234", input.headSeed)
            const mainSha = shaFromSeed("5678", input.mainSeed)
            const wrongBaseSha = shaFromSeed("9abc", input.mainSeed + 7)
            const headBranch = "feat/demo-branch"

            const fullChain = makePassingAttemptChain({
              runId: input.runId,
              maxAttempt: input.maxAttempt,
              headSha,
              mainSha,
              studioChanged: input.studioChanged,
              headBranch,
            })

            const missingPrior = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [fullChain[fullChain.length - 1]!],
            })
            assert.equal(missingPrior.ok, false)
            assert(missingPrior.codes.includes("missing-prior-attempt"))

            const redAttempt = 1
            const redPriorChain = fullChain.map(c =>
              c.run.run_attempt === redAttempt
                ? {
                    ...c,
                    run: { ...c.run, conclusion: input.redConclusion },
                    jobs: c.jobs.map((j, idx) => (idx === 0 ? { ...j, conclusion: input.redConclusion } : j)),
                  }
                : c,
            )
            const hiddenRed = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: redPriorChain,
            })
            assert.equal(hiddenRed.ok, false)
            assert(hiddenRed.codes.includes("non-green-run-on-head"))
            assert(hiddenRed.reasons.some(r => r.includes(`#${input.runId} (attempt ${redAttempt})`)))

            const explainedKey = `${input.runId}:${redAttempt}`
            const explainedPass = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: redPriorChain,
              explainedRuns: [explainedKey],
            })
            assert.equal(explainedPass.ok, true)
            assert.equal(explainedPass.acceptedRunId, input.runId)
            assert.equal(explainedPass.acceptedRunAttempt, input.maxAttempt)
            assert.equal(explainedPass.explainedRunsUsed.length, 1)
            assert.equal(explainedPass.explainedRunsUsed[0]!.key, explainedKey)
            assert.equal(explainedPass.explainedRunsUsed[0]!.status, "completed")
            assert.equal(explainedPass.explainedRunsUsed[0]!.conclusion, input.redConclusion)
            assert(explainedPass.explainedRunsUsed[0]!.codes.length > 0)

            const onlyExplained = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [redPriorChain[0]!],
              explainedRuns: [explainedKey],
            })
            assert.equal(onlyExplained.ok, false)
            assert(onlyExplained.codes.includes("no-candidate-runs"))

            const singleGreen = makePassingCandidate({
              runId: input.runId,
              runAttempt: 1,
              headSha,
              mainSha,
              studioChanged: input.studioChanged,
              headBranch,
            })
            const unmatchedExplained = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [singleGreen],
              explainedRuns: [`${input.runId + 50}:1`],
            })
            assert.equal(unmatchedExplained.ok, false)
            assert(unmatchedExplained.codes.includes("unmatched-explained-run"))

            const explainingGreenRun = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [singleGreen],
              explainedRuns: [`${input.runId}:1`],
            })
            assert.equal(explainingGreenRun.ok, false)
            assert(explainingGreenRun.codes.includes("unmatched-explained-run"))

            const liveRunId = input.runId + 1
            const stillGoingCandidate: CandidateRunEvidence = {
              run: {
                ...singleGreen.run,
                id: liveRunId,
                status: input.liveStatus,
                conclusion: null,
              },
              jobs: singleGreen.jobs.map((j, idx) =>
                idx === 0 ? { ...j, status: input.liveStatus, conclusion: null } : j,
              ),
            }
            const withStillGoing = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [singleGreen, stillGoingCandidate],
            })
            assert.equal(withStillGoing.ok, false)
            assert(withStillGoing.codes.includes("run-still-going"))

            const waiveStillGoing = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [singleGreen, stillGoingCandidate],
              explainedRuns: [`${liveRunId}:1`],
            })
            assert.equal(waiveStillGoing.ok, false)
            assert(waiveStillGoing.codes.includes("run-still-going"))
            assert(waiveStillGoing.codes.includes("unmatched-explained-run"))

            let badBranch = headBranch
            let badTitle = singleGreen.run.display_title
            switch (input.badBaseMode) {
              case "other-sha":
                badTitle = `CI ${headBranch} against ${wrongBaseSha}`
                break
              case "short-sha":
                badTitle = `CI ${headBranch} against ${mainSha.slice(0, 12)}`
                break
              case "wrong-branch":
                badTitle = `CI other-branch against the point where it left main`
                break
              case "spoofed-suffix":
                badTitle = `CI ${headBranch} against ${wrongBaseSha} against the point where it left main`
                break
              case "extra-prefix":
                badTitle = `prefix CI ${headBranch} against the point where it left main`
                break
              case "empty-branch":
                badBranch = ""
                badTitle = "CI  against the point where it left main"
                break
            }
            const wrongBaseCandidate: CandidateRunEvidence = {
              ...singleGreen,
              run: {
                ...singleGreen.run,
                head_branch: badBranch,
                display_title: badTitle,
              },
            }
            const wrongBase = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [wrongBaseCandidate],
            })
            assert.equal(wrongBase.ok, false)
            assert(wrongBase.codes.includes("base-mismatch"))

            const waiveWrongBaseOnly = verifyCompleteAllTiersRun({
              expectedHeadSha: headSha,
              expectedMainSha: mainSha,
              headContainsMain: true,
              expectedStudioChanged: input.studioChanged,
              candidates: [wrongBaseCandidate],
              explainedRuns: [`${input.runId}:1`],
            })
            assert.equal(waiveWrongBaseOnly.ok, false)
            assert(waiveWrongBaseOnly.codes.includes("no-candidate-runs"))
          }),
        { seed: 0x50220007, runs: 150 },
      ),
    ))

  test("refuses every required job individually when skipped or missing, and refuses non-dispatch runs", () => {
    const headSha = shaFromSeed("1111", 1)
    const mainSha = shaFromSeed("2222", 2)
    const allRequired = requiredCompleteJobs(true)

    return Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty(
          "skipping or removing any single required job fails the gate",
          allRequired,
          jobName =>
            Effect.sync(() => {
              const valid = makePassingCandidate({
                runId: 42,
                runAttempt: 1,
                headSha,
                mainSha,
                studioChanged: true,
              })
              for (const mode of ["skipped", "missing"] as const) {
                const jobs =
                  mode === "missing"
                    ? valid.jobs.filter(j => j.name !== jobName)
                    : valid.jobs.map(j => (j.name === jobName ? { ...j, conclusion: "skipped" } : j))
                const res = verifyCompleteAllTiersRun({
                  expectedHeadSha: headSha,
                  expectedMainSha: mainSha,
                  headContainsMain: true,
                  expectedStudioChanged: true,
                  candidates: [{ ...valid, jobs }],
                })
                assert.equal(res.ok, false, `${jobName} (${mode}) must be refused`)
                assert(res.codes.includes("job-skipped-or-missing"))
              }
            }),
        )

        yield* checkProperty(
          "non-dispatch events or wrong workflow paths never pass",
          [
            { event: "pull_request", path: CI_WORKFLOW_PATH },
            { event: "push", path: CI_WORKFLOW_PATH },
            { event: "workflow_dispatch", path: ".github/workflows/nightly.yml" },
          ] as const,
          wrong =>
            Effect.sync(() => {
              const valid = makePassingCandidate({
                runId: 77,
                runAttempt: 1,
                headSha,
                mainSha,
                studioChanged: false,
              })
              const res = verifyCompleteAllTiersRun({
                expectedHeadSha: headSha,
                expectedMainSha: mainSha,
                headContainsMain: true,
                expectedStudioChanged: false,
                candidates: [{ ...valid, run: { ...valid.run, event: wrong.event, path: wrong.path } }],
              })
              assert.equal(res.ok, false)
              assert(res.codes.includes("wrong-workflow-or-event"))
            }),
        )
      }),
    )
  })

  test("fail-closed parsers refuse malformed EXPLAINED_RUNS, unreadable runs/jobs, truncated pages, and git errors", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        yield* checkProperty(
          "parseExplainedRuns rejects slash syntax, bare runIds, wildcards, zeros, junk, and duplicates",
          [
            "12345/1",
            "12345",
            "12345:*",
            "*:1",
            "*:*",
            "0:1",
            "12345:0",
            "0123:1",
            "123:01",
            "abc:1",
            "123:1,456:1",
            "123:1 123:1",
          ] as const,
          bad =>
            Effect.gen(function* () {
              const res = yield* Effect.result(parseExplainedRuns(bad))
              assert.equal(res._tag, "Failure", `expected parseExplainedRuns(${JSON.stringify(bad)}) to fail`)
            }),
        )

        yield* checkProperty(
          "parseWorkflowRunRecord and parseWorkflowRunsPage refuse every unreadable run field",
          [
            "not-object",
            "missing-id",
            "zero-id",
            "missing-attempt",
            "zero-attempt",
            "missing-path",
            "missing-event",
            "missing-status",
            "bad-conclusion",
            "missing-head-sha",
            "missing-head-branch",
            "missing-display-title",
            "bad-html-url",
          ] as const,
          defect =>
            Effect.gen(function* () {
              const base: Record<string, unknown> = {
                id: 500,
                run_attempt: 1,
                path: CI_WORKFLOW_PATH,
                event: "workflow_dispatch",
                status: "completed",
                conclusion: "success",
                head_sha: shaFromSeed("aaaa", 1),
                head_branch: "feat/x",
                display_title: "CI feat/x against the point where it left main",
              }
              let corrupted: unknown = { ...base }
              switch (defect) {
                case "not-object":
                  corrupted = "bad"
                  break
                case "missing-id":
                  delete (corrupted as Record<string, unknown>).id
                  break
                case "zero-id":
                  ;(corrupted as Record<string, unknown>).id = 0
                  break
                case "missing-attempt":
                  delete (corrupted as Record<string, unknown>).run_attempt
                  break
                case "zero-attempt":
                  ;(corrupted as Record<string, unknown>).run_attempt = 0
                  break
                case "missing-path":
                  ;(corrupted as Record<string, unknown>).path = ""
                  break
                case "missing-event":
                  delete (corrupted as Record<string, unknown>).event
                  break
                case "missing-status":
                  ;(corrupted as Record<string, unknown>).status = " "
                  break
                case "bad-conclusion":
                  ;(corrupted as Record<string, unknown>).conclusion = 42
                  break
                case "missing-head-sha":
                  ;(corrupted as Record<string, unknown>).head_sha = ""
                  break
                case "missing-head-branch":
                  ;(corrupted as Record<string, unknown>).head_branch = null
                  break
                case "missing-display-title":
                  delete (corrupted as Record<string, unknown>).display_title
                  break
                case "bad-html-url":
                  ;(corrupted as Record<string, unknown>).html_url = 123
                  break
              }
              const single = yield* Effect.result(parseWorkflowRunRecord(corrupted, "run"))
              assert.equal(single._tag, "Failure", `expected defect ${defect} to fail`)
              const page = yield* Effect.result(
                parseWorkflowRunsPage({ total_count: 2, workflow_runs: [base, corrupted] }, "workflow_runs"),
              )
              assert.equal(page._tag, "Failure", `expected page defect ${defect} to fail instead of skipping`)
            }),
        )

        yield* checkProperty(
          "parseWorkflowJobRecord and parseWorkflowJobsPage refuse every unreadable job field",
          [
            "not-object",
            "missing-name",
            "empty-name",
            "missing-status",
            "bad-conclusion",
            "bad-attempt",
          ] as const,
          defect =>
            Effect.gen(function* () {
              const base: Record<string, unknown> = {
                name: "plan",
                status: "completed",
                conclusion: "success",
                run_attempt: 1,
              }
              let corrupted: unknown = { ...base }
              switch (defect) {
                case "not-object":
                  corrupted = null
                  break
                case "missing-name":
                  delete (corrupted as Record<string, unknown>).name
                  break
                case "empty-name":
                  ;(corrupted as Record<string, unknown>).name = "  "
                  break
                case "missing-status":
                  delete (corrupted as Record<string, unknown>).status
                  break
                case "bad-conclusion":
                  ;(corrupted as Record<string, unknown>).conclusion = true
                  break
                case "bad-attempt":
                  ;(corrupted as Record<string, unknown>).run_attempt = 0
                  break
              }
              const single = yield* Effect.result(parseWorkflowJobRecord(corrupted, "job"))
              assert.equal(single._tag, "Failure", `expected job defect ${defect} to fail`)
              const page = yield* Effect.result(
                parseWorkflowJobsPage({ total_count: 2, jobs: [base, corrupted] }, "jobs"),
              )
              assert.equal(page._tag, "Failure", `expected jobs page defect ${defect} to fail instead of filtering`)
            }),
        )

        yield* checkProperty(
          "expectedDispatchTitles returns exact templates for valid branches and null for whitespace or non-SHA main",
          Arbitrary.all({
            mainSeed: between(1, 10000),
            branch: literals(["feat/a", "ci/fast-pr-2", "branch with space", ""] as const),
            badMain: literals([false, true]),
          }),
          ({ mainSeed, branch, badMain }) =>
            Effect.sync(() => {
              const mainSha = badMain ? "origin/main" : shaFromSeed("dddd", mainSeed)
              const titles = expectedDispatchTitles(branch, mainSha)
              const expectValid = !badMain && branch.length > 0 && !/\s/.test(branch)
              if (expectValid) {
                assert.deepEqual(titles, [
                  `CI ${branch} against the point where it left main`,
                  `CI ${branch} against ${mainSha}`,
                ])
              } else {
                assert.equal(titles, null)
              }
            }),
          { seed: 0x50220008, runs: 40 },
        )

        yield* checkProperty(
          "git exit interpreters succeed only on 0/1 and fail closed on git error exit codes",
          Arbitrary.all({ exitCode: literals([0, 1, 2, 128, 129, 255]) }),
          ({ exitCode }) =>
            Effect.gen(function* () {
              const diffRes = yield* Effect.result(interpretGitDiffQuietExit(exitCode, "fatal"))
              const ancRes = yield* Effect.result(interpretGitIsAncestorExit(exitCode, "fatal"))
              if (exitCode === 0 || exitCode === 1) {
                assert.equal(diffRes._tag, "Success")
                assert.equal(diffRes.success, exitCode === 1)
                assert.equal(ancRes._tag, "Success")
                assert.equal(ancRes.success, exitCode === 0)
              } else {
                assert.equal(diffRes._tag, "Failure")
                assert.equal(ancRes._tag, "Failure")
              }
            }),
          { seed: 0x50220005, runs: 24 },
        )

        yield* checkProperty(
          "assertPageComplete fails closed whenever total_count exceeds received items or is non-integer",
          Arbitrary.all({
            received: between(0, 120),
            delta: between(-1, 5),
            malformed: literals([false, true]),
          }),
          ({ received, delta, malformed }) =>
            Effect.gen(function* () {
              const total = malformed ? "100" : Math.max(0, received + delta)
              const res = yield* Effect.result(assertPageComplete(total, received, "jobs"))
              const expectOk = !malformed && typeof total === "number" && total <= received
              assert.equal(res._tag === "Success", expectOk)
            }),
          { seed: 0x50220006, runs: 80 },
        )
      }),
    ))

  test("required job names, run-name template, studio paths, directlyChangedCrates, and subprocess CLI match ci.yml", () => {
    const ciRaw = readFileSync(join(REPO, ".github/workflows/ci.yml"), "utf8")
    const ciDoc = Bun.YAML.parse(ciRaw) as {
      readonly "run-name"?: string
      readonly jobs?: Record<
        string,
        {
          readonly name?: string
          readonly strategy?: { readonly matrix?: { readonly part?: string } }
        }
      >
    }
    assert.equal(
      ciDoc["run-name"],
      "${{ github.event_name == 'workflow_dispatch' && format('CI {0} against {1}', github.ref_name, inputs.base || 'the point where it left main') || '' }}",
    )

    const scriptsMoon = Bun.YAML.parse(readFileSync(join(REPO, "scripts/moon.yml"), "utf8")) as {
      readonly tasks?: Record<string, { readonly deps?: readonly string[] }>
    }

    const toDeps = (taskId: string) =>
      (scriptsMoon.tasks?.[taskId]?.deps ?? []).map(target => ({ target }))
    const synthTasks: MoonTasksMap = {
      scripts: {
        "core-checks": { deps: toDeps("core-checks") },
        "native-1": { deps: toDeps("native-1") },
        "native-2": { deps: toDeps("native-2") },
        checks: { deps: toDeps("checks") },
      },
    }
    const fullGroups = Effect.runSync(new Plan(synthTasks, [], null, null, { root: REPO }).groups({ splitChecks: true }))
    const expectedFullJobNames = new Set<string>()
    for (const [jobId, job] of Object.entries(ciDoc.jobs ?? {})) {
      if (jobId === "cache") continue
      if (jobId === "core") {
        assert(String(job.name).includes("matrix.part == 'all' && 'core'"))
        assert(String(job.strategy?.matrix?.part).includes("github.event_name == 'pull_request'"))
        assert(String(job.strategy?.matrix?.part).includes("'[\"all\"]'"))
        expectedFullJobNames.add("core")
      } else if (jobId === "test") {
        assert.equal(job.name, "test (${{ matrix.task }})")
        for (const group of fullGroups) {
          expectedFullJobNames.add(`test (${group})`)
        }
      } else if (jobId === "studio") {
        assert.equal(job.name, STUDIO_JOB_NAME)
      } else {
        if (typeof job.name !== "string" || job.name.includes("${{")) {
          assert.fail(`unexpected dynamic job name for ${jobId}`)
        }
        expectedFullJobNames.add(job.name)
      }
    }
    assert.deepEqual([...REQUIRED_COMPLETE_JOBS].sort(), [...expectedFullJobNames].sort())

    const studioMatch = ciRaw.match(/studio_paths=\(\n([\s\S]*?)\n\s*\)/)
    assert(studioMatch, "ci.yml missing studio_paths array")
    const ciStudioPaths = studioMatch[1]!.trim().split(/\s+/).filter(Boolean)
    assert.deepEqual(ciStudioPaths, [...STUDIO_PATHS])

    return Effect.runPromise(
      Effect.gen(function* () {
        const scriptPath = join(REPO, "scripts/ci/pre-merge-gate.ts")
        yield* checkProperty(
          "CLI rejects unexpected args, missing/symbolic SHAs, and malformed EXPLAINED_RUNS with exit 2",
          [
            { args: ["--unexpected"], env: {} },
            { args: [], env: { GITHUB_REPOSITORY: "Norn-cloud/norn-oss" } },
            {
              args: [],
              env: {
                GITHUB_REPOSITORY: "Norn-cloud/norn-oss",
                EXPECTED_HEAD_SHA: "HEAD",
                EXPECTED_MAIN_SHA: shaFromSeed("aaaa", 1),
              },
            },
            {
              args: [],
              env: {
                GITHUB_REPOSITORY: "Norn-cloud/norn-oss",
                EXPECTED_HEAD_SHA: shaFromSeed("aaaa", 1),
                EXPECTED_MAIN_SHA: "origin/main",
              },
            },
            {
              args: [],
              env: {
                GITHUB_REPOSITORY: "Norn-cloud/norn-oss",
                EXPECTED_HEAD_SHA: shaFromSeed("aaaa", 1),
                EXPECTED_MAIN_SHA: shaFromSeed("bbbb", 2),
                EXPLAINED_RUNS: "123/1",
              },
            },
          ] as const,
          caseItem =>
            Effect.gen(function* () {
              const res = yield* runCapture(["bun", scriptPath, ...caseItem.args], {
                cwd: REPO,
                env: { PATH: process.env.PATH ?? "", ...caseItem.env },
              })
              assert.equal(res.exitCode, 2)
            }),
        )

        yield* withTempDir("pre-merge-gate-e2e-", root =>
          Effect.gen(function* () {
            const write = (rel: string, text: string) => {
              const abs = join(root, rel)
              mkdirSync(dirname(abs), { recursive: true })
              writeFileSync(abs, text)
            }
            const git = (...args: readonly string[]) =>
              runChecked(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", ...args], { cwd: root })

            const crateNames = ["crate-a", "crate-b", "crate-c"] as const
            write("Cargo.toml", `[workspace]\nmembers = [${crateNames.map(c => JSON.stringify(`crates/${c}`)).join(", ")}]\n`)
            for (const c of crateNames) {
              write(`crates/${c}/Cargo.toml`, `[package]\nname = "${c}"\n`)
              write(`crates/${c}/src/lib.rs`, "pub fn f() {}\n")
            }
            write("docs/readme.md", "base\n")
            yield* git("init", "-q")
            yield* git("add", ".")
            yield* git("commit", "-q", "-m", "base")
            const baseSha = (yield* git("rev-parse", "HEAD")).stdout.trim()

            yield* checkProperty(
              "directlyChangedCrates returns exactly the workspace crates with modified files",
              between(0, (1 << crateNames.length) - 1),
              mask =>
                Effect.gen(function* () {
                  yield* git("reset", "--hard", "-q", baseSha)
                  const expected: string[] = []
                  for (let i = 0; i < crateNames.length; i += 1) {
                    if ((mask & (1 << i)) !== 0) {
                      const c = crateNames[i]!
                      write(`crates/${c}/src/lib.rs`, `pub fn f() -> u32 { ${mask + i} }\n`)
                      expected.push(c)
                    }
                  }
                  write("docs/readme.md", `touched ${mask}\n`)
                  yield* git("add", ".")
                  yield* git("commit", "-q", "-m", `mask-${mask}`)
                  const got = yield* directlyChangedCrates(baseSha, root)
                  assert.deepEqual(got, expected.sort())
                }),
              { seed: 0x50220004, runs: 8 },
            )

            const headSha = (yield* git("rev-parse", "HEAD")).stdout.trim()
            const binDir = join(root, "stub-bin")
            const fixturesDir = join(root, "gh-fixtures")
            mkdirSync(binDir, { recursive: true })
            mkdirSync(fixturesDir, { recursive: true })

            const runId = 70001
            const attempt2 = makePassingCandidate({
              runId,
              runAttempt: 2,
              headSha,
              mainSha: baseSha,
              studioChanged: false,
              headBranch: "feat/rerun",
            })
            const attempt1Base = makePassingCandidate({
              runId,
              runAttempt: 1,
              headSha,
              mainSha: baseSha,
              studioChanged: false,
              headBranch: "feat/rerun",
            })
            const attempt1 = {
              run: { ...attempt1Base.run, conclusion: "failure" },
              jobs: attempt1Base.jobs.map((j, idx) => (idx === 0 ? { ...j, conclusion: "failure" } : j)),
            }

            const responses: Record<string, unknown> = {
              [`repos/Norn-cloud/norn-oss/actions/workflows/ci.yml/runs?event=workflow_dispatch&head_sha=${headSha}&per_page=100`]:
                { total_count: 1, workflow_runs: [attempt2.run] },
              [`repos/Norn-cloud/norn-oss/actions/runs/${runId}/attempts/1`]: attempt1.run,
              [`repos/Norn-cloud/norn-oss/actions/runs/${runId}/attempts/1/jobs?per_page=100`]: {
                total_count: attempt1.jobs.length,
                jobs: attempt1.jobs,
              },
              [`repos/Norn-cloud/norn-oss/actions/runs/${runId}/attempts/2/jobs?per_page=100`]: {
                total_count: attempt2.jobs.length,
                jobs: attempt2.jobs,
              },
            }
            writeFileSync(join(fixturesDir, "responses.json"), JSON.stringify(responses))
            const stubGh = join(binDir, "gh")
            writeFileSync(
              stubGh,
              [
                "#!/usr/bin/env bun",
                'import { readFileSync } from "node:fs"',
                "const args = process.argv.slice(2)",
                'if (args[0] !== "api") process.exit(2)',
                `const data = JSON.parse(readFileSync(${JSON.stringify(join(fixturesDir, "responses.json"))}, "utf8"))`,
                "const endpoint = args[1]",
                "if (!(endpoint in data)) { console.error(`missing fixture: ${endpoint}`); process.exit(1) }",
                "process.stdout.write(JSON.stringify(data[endpoint]))",
              ].join("\n"),
            )
            chmodSync(stubGh, 0o755)

            const baseEnv = {
              PATH: `${binDir}:${process.env.PATH ?? ""}`,
              GITHUB_REPOSITORY: "Norn-cloud/norn-oss",
              EXPECTED_HEAD_SHA: headSha,
              EXPECTED_MAIN_SHA: baseSha,
            }

            const refusedRedAttempt = yield* runCapture(["bun", scriptPath], { cwd: root, env: baseEnv })
            assert.equal(refusedRedAttempt.exitCode, 1)
            assert(refusedRedAttempt.stdout.includes("non-green-run-on-head"))
            assert(refusedRedAttempt.stdout.includes(`#${runId} (attempt 1)`))

            const passedWithExplained = yield* runCapture(["bun", scriptPath], {
              cwd: root,
              env: { ...baseEnv, EXPLAINED_RUNS: `${runId}:1` },
            })
            assert.equal(passedWithExplained.exitCode, 0, passedWithExplained.stderr || passedWithExplained.stdout)
            assert(passedWithExplained.stdout.includes("Pre-merge all-tiers gate: PASS"))
            assert(passedWithExplained.stdout.includes(`\`${runId}:1\``))
            assert(passedWithExplained.stdout.includes("status=`completed`"))
            assert(passedWithExplained.stdout.includes("conclusion=`failure`"))
            assert(passedWithExplained.stdout.includes("`run-not-succeeded`"))
          }),
        )
      }),
    )
  })
})
