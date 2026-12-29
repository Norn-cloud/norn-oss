import { appendFileSync } from "node:fs"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  currentEnv,
  currentProcess,
  repoRoot,
  runCapture,
  runMain,
  writeLine,
} from "./lib/runtime.ts"

export const CI_WORKFLOW_PATH = ".github/workflows/ci.yml"

export const STUDIO_PATHS = [
  "apps/studio",
  ".ael/ui.k",
  "packs",
  "packages/norn-sdk",
  "tools/norn-ts",
  "registry",
  "sdks/openapi",
  "crates/norn-ir/schema",
  "crates/norn-cli/tests/fixtures/v2/weighted_goal.ts",
  "fixtures/demo/explorer",
  "fixtures/examples",
  "scripts/tools/install-exact.py",
  ".github/workflows/ci.yml",
] as const

export const REQUIRED_COMPLETE_JOBS = [
  "plan",
  "gate build",
  "names",
  "core",
  "test (native-1)",
  "test (native-tests)",
  "test (native-aux)",
  "test (checks)",
  "tests run and left out",
  "verus",
  "runtime controls",
  "match runtime controls",
  "batch runtime controls",
  "evolution engine runtime controls",
  "evolution cli runtime controls",
  "spock",
  "engine assurance",
  "ci",
] as const

export const STUDIO_JOB_NAME = "studio"

const SHA_RE = /^[0-9a-f]{40}$/
const EXPLAINED_RUN_RE = /^([1-9][0-9]*):([1-9][0-9]*)$/

export interface WorkflowRunRecord {
  readonly id: number
  readonly run_attempt: number
  readonly path: string
  readonly event: string
  readonly status: string
  readonly conclusion: string | null
  readonly head_sha: string
  readonly head_branch: string
  readonly display_title: string
  readonly html_url?: string
}

export interface WorkflowJobRecord {
  readonly name: string
  readonly status: string
  readonly conclusion: string | null
  readonly run_attempt?: number
}

export interface CandidateRunEvidence {
  readonly run: WorkflowRunRecord
  readonly jobs: readonly WorkflowJobRecord[]
}

export interface ExplainedRunEntry {
  readonly key: string
  readonly runId: number
  readonly runAttempt: number
}

export interface ExplainedRunUsed {
  readonly key: string
  readonly runId: number
  readonly runAttempt: number
  readonly status: string
  readonly conclusion: string | null
  readonly codes: readonly RefusalCode[]
}

export type RefusalCode =
  | "branch-missing-main"
  | "no-candidate-runs"
  | "wrong-workflow-or-event"
  | "head-mismatch"
  | "main-mismatch"
  | "base-mismatch"
  | "missing-prior-attempt"
  | "run-still-going"
  | "non-green-run-on-head"
  | "run-or-job-cancelled"
  | "run-not-succeeded"
  | "job-skipped-or-missing"
  | "invalid-explained-run"
  | "unmatched-explained-run"

export interface CandidateRejection {
  readonly runId: number
  readonly runAttempt: number
  readonly codes: readonly RefusalCode[]
  readonly reasons: readonly string[]
}

export interface PreMergeVerdict {
  readonly ok: boolean
  readonly expectedHeadSha: string
  readonly expectedMainSha: string
  readonly expectedStudioChanged: boolean
  readonly acceptedRunId: number | null
  readonly acceptedRunAttempt: number | null
  readonly codes: readonly RefusalCode[]
  readonly reasons: readonly string[]
  readonly explainedRunsUsed: readonly ExplainedRunUsed[]
  readonly rejectedCandidates: readonly CandidateRejection[]
}

export interface VerifyPreMergeInput {
  readonly expectedHeadSha: string
  readonly expectedMainSha: string
  readonly headContainsMain: boolean
  readonly expectedStudioChanged: boolean
  readonly candidates: readonly CandidateRunEvidence[]
  readonly explainedRuns?: readonly string[]
}

export function requiredCompleteJobs(studioChanged: boolean): readonly string[] {
  return studioChanged ? [...REQUIRED_COMPLETE_JOBS, STUDIO_JOB_NAME] : [...REQUIRED_COMPLETE_JOBS]
}

export function expectedDispatchTitles(
  headBranch: string,
  expectedMainSha: string,
): readonly [string, string] | null {
  if (!headBranch || /\s/.test(headBranch) || !SHA_RE.test(expectedMainSha)) return null
  return [
    `CI ${headBranch} against the point where it left main`,
    `CI ${headBranch} against ${expectedMainSha}`,
  ]
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isPositiveSafeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 1
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0
}

export function parseExplainedRuns(
  raw: string | undefined,
): Effect.Effect<readonly ExplainedRunEntry[], ScriptError> {
  const trimmed = (raw ?? "").trim()
  if (trimmed === "") return Effect.succeed([])
  const tokens = trimmed.split(/\s+/)
  const seen = new Set<string>()
  const entries: ExplainedRunEntry[] = []
  for (const token of tokens) {
    const match = EXPLAINED_RUN_RE.exec(token)
    if (!match) {
      return Effect.fail(
        new ScriptError({
          message: `EXPLAINED_RUNS entry ${JSON.stringify(token)} must use exact runId:attempt format`,
          exitCode: 2,
        }),
      )
    }
    const runId = Number(match[1])
    const runAttempt = Number(match[2])
    if (!Number.isSafeInteger(runId) || !Number.isSafeInteger(runAttempt)) {
      return Effect.fail(
        new ScriptError({
          message: `EXPLAINED_RUNS entry ${JSON.stringify(token)} exceeds safe integer bounds`,
          exitCode: 2,
        }),
      )
    }
    if (seen.has(token)) {
      return Effect.fail(
        new ScriptError({
          message: `duplicate EXPLAINED_RUNS entry ${JSON.stringify(token)}`,
          exitCode: 2,
        }),
      )
    }
    seen.add(token)
    entries.push({ key: token, runId, runAttempt })
  }
  return Effect.succeed(entries)
}

export function assertPageComplete(
  totalCount: unknown,
  receivedLength: number,
  label: string,
): Effect.Effect<void, ScriptError> {
  if (typeof totalCount !== "number" || !Number.isInteger(totalCount) || totalCount < 0) {
    return Effect.fail(new ScriptError({ message: `${label}: missing integer total_count`, exitCode: 1 }))
  }
  if (totalCount > receivedLength) {
    return Effect.fail(
      new ScriptError({
        message: `${label}: truncated API response (${receivedLength}/${totalCount} entries); refusing partial evidence`,
        exitCode: 1,
      }),
    )
  }
  return Effect.void
}

export function parseWorkflowRunRecord(
  raw: unknown,
  label: string,
): Effect.Effect<WorkflowRunRecord, ScriptError> {
  if (!isRecord(raw)) {
    return Effect.fail(new ScriptError({ message: `${label}: workflow run entry is not an object`, exitCode: 1 }))
  }
  if (!isPositiveSafeInt(raw.id)) {
    return Effect.fail(new ScriptError({ message: `${label}: workflow run missing positive integer id`, exitCode: 1 }))
  }
  if (!isPositiveSafeInt(raw.run_attempt)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing positive integer run_attempt`, exitCode: 1 }),
    )
  }
  if (!isNonEmptyString(raw.path)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing non-empty path`, exitCode: 1 }),
    )
  }
  if (!isNonEmptyString(raw.event)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing non-empty event`, exitCode: 1 }),
    )
  }
  if (!isNonEmptyString(raw.status)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing non-empty status`, exitCode: 1 }),
    )
  }
  if (raw.conclusion !== null && typeof raw.conclusion !== "string") {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} has non-string/non-null conclusion`, exitCode: 1 }),
    )
  }
  if (!isNonEmptyString(raw.head_sha)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing non-empty head_sha`, exitCode: 1 }),
    )
  }
  if (!isNonEmptyString(raw.head_branch)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing non-empty head_branch`, exitCode: 1 }),
    )
  }
  if (!isNonEmptyString(raw.display_title)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} missing non-empty display_title`, exitCode: 1 }),
    )
  }
  if (raw.html_url !== undefined && typeof raw.html_url !== "string") {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow run #${raw.id} has non-string html_url`, exitCode: 1 }),
    )
  }
  return Effect.succeed({
    id: raw.id,
    run_attempt: raw.run_attempt,
    path: raw.path,
    event: raw.event,
    status: raw.status,
    conclusion: raw.conclusion,
    head_sha: raw.head_sha,
    head_branch: raw.head_branch,
    display_title: raw.display_title,
    ...(typeof raw.html_url === "string" ? { html_url: raw.html_url } : {}),
  })
}

export function parseWorkflowJobRecord(
  raw: unknown,
  label: string,
): Effect.Effect<WorkflowJobRecord, ScriptError> {
  if (!isRecord(raw)) {
    return Effect.fail(new ScriptError({ message: `${label}: workflow job entry is not an object`, exitCode: 1 }))
  }
  if (!isNonEmptyString(raw.name)) {
    return Effect.fail(new ScriptError({ message: `${label}: workflow job missing non-empty name`, exitCode: 1 }))
  }
  if (!isNonEmptyString(raw.status)) {
    return Effect.fail(
      new ScriptError({ message: `${label}: workflow job ${JSON.stringify(raw.name)} missing non-empty status`, exitCode: 1 }),
    )
  }
  if (raw.conclusion !== null && typeof raw.conclusion !== "string") {
    return Effect.fail(
      new ScriptError({
        message: `${label}: workflow job ${JSON.stringify(raw.name)} has non-string/non-null conclusion`,
        exitCode: 1,
      }),
    )
  }
  if (raw.run_attempt !== undefined && !isPositiveSafeInt(raw.run_attempt)) {
    return Effect.fail(
      new ScriptError({
        message: `${label}: workflow job ${JSON.stringify(raw.name)} has invalid run_attempt`,
        exitCode: 1,
      }),
    )
  }
  return Effect.succeed({
    name: raw.name,
    status: raw.status,
    conclusion: raw.conclusion,
    ...(typeof raw.run_attempt === "number" ? { run_attempt: raw.run_attempt } : {}),
  })
}

export function parseWorkflowRunsPage(
  raw: unknown,
  label: string,
): Effect.Effect<readonly WorkflowRunRecord[], ScriptError> {
  return Effect.gen(function* () {
    if (!isRecord(raw) || !Array.isArray(raw.workflow_runs)) {
      return yield* Effect.fail(new ScriptError({ message: `${label}: malformed API response`, exitCode: 1 }))
    }
    yield* assertPageComplete(raw.total_count, raw.workflow_runs.length, label)
    const runs: WorkflowRunRecord[] = []
    for (let i = 0; i < raw.workflow_runs.length; i += 1) {
      runs.push(yield* parseWorkflowRunRecord(raw.workflow_runs[i], `${label}[${i}]`))
    }
    return runs
  })
}

export function parseWorkflowJobsPage(
  raw: unknown,
  label: string,
): Effect.Effect<readonly WorkflowJobRecord[], ScriptError> {
  return Effect.gen(function* () {
    if (!isRecord(raw) || !Array.isArray(raw.jobs)) {
      return yield* Effect.fail(new ScriptError({ message: `${label}: malformed API response`, exitCode: 1 }))
    }
    yield* assertPageComplete(raw.total_count, raw.jobs.length, label)
    const jobs: WorkflowJobRecord[] = []
    for (let i = 0; i < raw.jobs.length; i += 1) {
      jobs.push(yield* parseWorkflowJobRecord(raw.jobs[i], `${label}[${i}]`))
    }
    return jobs
  })
}

export function interpretGitDiffQuietExit(exitCode: number, stderr: string): Effect.Effect<boolean, ScriptError> {
  if (exitCode === 0) return Effect.succeed(false)
  if (exitCode === 1) return Effect.succeed(true)
  return Effect.fail(
    new ScriptError({
      message: `git diff --quiet failed with exit ${exitCode}: ${stderr.trim() || "unknown git error"}`,
      exitCode: 1,
    }),
  )
}

export function interpretGitIsAncestorExit(exitCode: number, stderr: string): Effect.Effect<boolean, ScriptError> {
  if (exitCode === 0) return Effect.succeed(true)
  if (exitCode === 1) return Effect.succeed(false)
  return Effect.fail(
    new ScriptError({
      message: `git merge-base --is-ancestor failed with exit ${exitCode}: ${stderr.trim() || "unknown git error"}`,
      exitCode: 1,
    }),
  )
}

export function evaluateCandidateRun(
  candidate: CandidateRunEvidence,
  expectedHeadSha: string,
  expectedMainSha: string,
  expectedStudioChanged: boolean,
): CandidateRejection | null {
  const { run, jobs } = candidate
  const codes = new Set<RefusalCode>()
  const reasons: string[] = []

  if (run.path !== CI_WORKFLOW_PATH || run.event !== "workflow_dispatch") {
    codes.add("wrong-workflow-or-event")
    reasons.push(`expected ${CI_WORKFLOW_PATH} workflow_dispatch run, got ${run.path} (${run.event})`)
  }

  if (run.head_sha !== expectedHeadSha) {
    codes.add("head-mismatch")
    reasons.push(`run head_sha ${run.head_sha} does not match expected head ${expectedHeadSha}`)
  }

  const allowedTitles = expectedDispatchTitles(run.head_branch, expectedMainSha)
  if (allowedTitles === null || (run.display_title !== allowedTitles[0] && run.display_title !== allowedTitles[1])) {
    codes.add("base-mismatch")
    reasons.push(
      `workflow run #${run.id} (attempt ${run.run_attempt}) display_title ${JSON.stringify(run.display_title)} does not match expected comparison base for branch ${JSON.stringify(run.head_branch)} against main ${expectedMainSha}`,
    )
  }

  if (run.status !== "completed") {
    codes.add("run-still-going")
    reasons.push(`workflow run #${run.id} (attempt ${run.run_attempt}) is still going (status=${run.status})`)
  } else if (run.conclusion === "cancelled") {
    codes.add("run-or-job-cancelled")
    reasons.push(`workflow run #${run.id} (attempt ${run.run_attempt}) was cancelled`)
  } else if (run.conclusion !== "success") {
    codes.add("run-not-succeeded")
    reasons.push(
      `workflow run #${run.id} (attempt ${run.run_attempt}) ended status=${run.status} conclusion=${String(run.conclusion)}`,
    )
  }

  const attemptJobs = jobs.filter(
    job => job.run_attempt === undefined || job.run_attempt === run.run_attempt,
  )

  for (const job of attemptJobs) {
    if (job.status !== "completed") {
      codes.add("run-still-going")
      reasons.push(`job "${job.name}" is still going (status=${job.status})`)
    } else if (job.conclusion === "cancelled") {
      codes.add("run-or-job-cancelled")
      reasons.push(`job "${job.name}" was cancelled`)
    } else if (job.conclusion !== "success" && job.conclusion !== "skipped") {
      codes.add("run-not-succeeded")
      reasons.push(`job "${job.name}" ended status=${job.status} conclusion=${String(job.conclusion)}`)
    }
  }

  const required = requiredCompleteJobs(expectedStudioChanged)
  const jobsByName = new Map<string, WorkflowJobRecord[]>()
  for (const job of attemptJobs) {
    const list = jobsByName.get(job.name) ?? []
    list.push(job)
    jobsByName.set(job.name, list)
  }

  for (const name of required) {
    const matches = jobsByName.get(name) ?? []
    if (matches.length === 0) {
      codes.add("job-skipped-or-missing")
      reasons.push(`required job "${name}" did not run`)
      continue
    }
    for (const match of matches) {
      if (match.status !== "completed") {
        codes.add("run-still-going")
        reasons.push(`required job "${name}" is still going (status=${match.status})`)
      } else if (match.conclusion === "cancelled") {
        codes.add("run-or-job-cancelled")
        reasons.push(`required job "${name}" was cancelled`)
      } else if (match.conclusion === "skipped") {
        codes.add("job-skipped-or-missing")
        reasons.push(`required job "${name}" was skipped`)
      } else if (match.conclusion !== "success") {
        codes.add("run-not-succeeded")
        reasons.push(`required job "${name}" ended status=${match.status} conclusion=${String(match.conclusion)}`)
      }
    }
  }

  if (codes.size === 0) return null
  return {
    runId: run.id,
    runAttempt: run.run_attempt,
    codes: [...codes].sort(),
    reasons,
  }
}

export function verifyCompleteAllTiersRun(input: VerifyPreMergeInput): PreMergeVerdict {
  const { expectedHeadSha, expectedMainSha, headContainsMain, expectedStudioChanged, candidates } = input
  const rawExplained = input.explainedRuns ?? []
  const explainedKeys: string[] = []
  const explainedSet = new Set<string>()
  const invalidExplainedReasons: string[] = []

  for (const token of rawExplained) {
    const match = EXPLAINED_RUN_RE.exec(token)
    if (!match || !Number.isSafeInteger(Number(match[1])) || !Number.isSafeInteger(Number(match[2]))) {
      invalidExplainedReasons.push(
        `EXPLAINED_RUNS entry ${JSON.stringify(token)} must use exact runId:attempt format`,
      )
      continue
    }
    if (explainedSet.has(token)) {
      invalidExplainedReasons.push(`duplicate EXPLAINED_RUNS entry ${JSON.stringify(token)}`)
      continue
    }
    explainedSet.add(token)
    explainedKeys.push(token)
  }

  if (invalidExplainedReasons.length > 0) {
    return {
      ok: false,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
      acceptedRunId: null,
      acceptedRunAttempt: null,
      codes: ["invalid-explained-run"],
      reasons: invalidExplainedReasons,
      explainedRunsUsed: [],
      rejectedCandidates: [],
    }
  }

  if (!SHA_RE.test(expectedHeadSha)) {
    return {
      ok: false,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
      acceptedRunId: null,
      acceptedRunAttempt: null,
      codes: ["head-mismatch"],
      reasons: [`expectedHeadSha is not a 40-hex commit SHA: ${expectedHeadSha}`],
      explainedRunsUsed: [],
      rejectedCandidates: [],
    }
  }
  if (!SHA_RE.test(expectedMainSha) || !headContainsMain) {
    return {
      ok: false,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
      acceptedRunId: null,
      acceptedRunAttempt: null,
      codes: ["branch-missing-main", "main-mismatch"],
      reasons: [
        `head ${expectedHeadSha} does not contain current origin/main ${expectedMainSha}; merge main first and run the complete all-tiers workflow`,
      ],
      explainedRunsUsed: [],
      rejectedCandidates: [],
    }
  }

  if (candidates.length === 0) {
    const codes: RefusalCode[] =
      explainedKeys.length > 0 ? ["no-candidate-runs", "unmatched-explained-run"] : ["no-candidate-runs"]
    const reasons = [
      `no workflow_dispatch CI run found for head ${expectedHeadSha} on main ${expectedMainSha}`,
      ...explainedKeys.map(k => `EXPLAINED_RUNS entry ${k} did not match any completed non-green attempt`),
    ]
    return {
      ok: false,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
      acceptedRunId: null,
      acceptedRunAttempt: null,
      codes,
      reasons,
      explainedRunsUsed: [],
      rejectedCandidates: [],
    }
  }

  const ordered = [...candidates].sort((a, b) =>
    b.run.id !== a.run.id ? b.run.id - a.run.id : b.run.run_attempt - a.run.run_attempt,
  )

  const seenAttemptKeys = new Set<string>()
  const duplicateAttemptReasons: string[] = []
  const maxAttemptByRunId = new Map<number, number>()
  const attemptsByRunId = new Map<number, Set<number>>()

  for (const candidate of ordered) {
    const key = `${candidate.run.id}:${candidate.run.run_attempt}`
    if (seenAttemptKeys.has(key)) {
      duplicateAttemptReasons.push(`duplicate candidate entry for workflow run ${key}`)
    }
    seenAttemptKeys.add(key)

    const isDispatchedOnHead =
      candidate.run.path === CI_WORKFLOW_PATH &&
      candidate.run.event === "workflow_dispatch" &&
      candidate.run.head_sha === expectedHeadSha
    if (isDispatchedOnHead) {
      const prevMax = maxAttemptByRunId.get(candidate.run.id) ?? 0
      if (candidate.run.run_attempt > prevMax) {
        maxAttemptByRunId.set(candidate.run.id, candidate.run.run_attempt)
      }
      const attempts = attemptsByRunId.get(candidate.run.id) ?? new Set<number>()
      attempts.add(candidate.run.run_attempt)
      attemptsByRunId.set(candidate.run.id, attempts)
    }
  }

  const missingPriorReasons: string[] = []
  for (const [runId, maxAttempt] of maxAttemptByRunId) {
    const present = attemptsByRunId.get(runId) ?? new Set<number>()
    for (let attempt = 1; attempt < maxAttempt; attempt += 1) {
      if (!present.has(attempt)) {
        missingPriorReasons.push(
          `workflow run #${runId} has attempt ${maxAttempt} on ${expectedHeadSha} but prior attempt ${attempt} is missing from checked evidence`,
        )
      }
    }
  }

  const rejectedCandidates: CandidateRejection[] = []
  const passingCandidates: CandidateRunEvidence[] = []
  const stillGoingOnHead: CandidateRunEvidence[] = []
  const unexplainedNonGreenOnHead: CandidateRejection[] = []
  const explainedRunsUsed: ExplainedRunUsed[] = []
  const matchedExplainedKeys = new Set<string>()

  for (const candidate of ordered) {
    const key = `${candidate.run.id}:${candidate.run.run_attempt}`
    const isDispatchedOnHead =
      candidate.run.path === CI_WORKFLOW_PATH &&
      candidate.run.event === "workflow_dispatch" &&
      candidate.run.head_sha === expectedHeadSha
    const rejection = evaluateCandidateRun(
      candidate,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
    )

    const isStillGoing =
      candidate.run.status !== "completed" ||
      (rejection !== null && rejection.codes.includes("run-still-going"))
    if (isDispatchedOnHead && isStillGoing) {
      stillGoingOnHead.push(candidate)
      if (rejection !== null) rejectedCandidates.push(rejection)
      continue
    }

    if (rejection === null) {
      if (!explainedSet.has(key)) {
        passingCandidates.push(candidate)
      }
      continue
    }

    rejectedCandidates.push(rejection)
    if (isDispatchedOnHead && candidate.run.status === "completed") {
      if (explainedSet.has(key)) {
        matchedExplainedKeys.add(key)
        explainedRunsUsed.push({
          key,
          runId: candidate.run.id,
          runAttempt: candidate.run.run_attempt,
          status: candidate.run.status,
          conclusion: candidate.run.conclusion,
          codes: rejection.codes,
        })
      } else {
        unexplainedNonGreenOnHead.push(rejection)
      }
    }
  }

  const unmatchedExplained = explainedKeys.filter(key => !matchedExplainedKeys.has(key))

  if (
    duplicateAttemptReasons.length > 0 ||
    missingPriorReasons.length > 0 ||
    stillGoingOnHead.length > 0 ||
    unexplainedNonGreenOnHead.length > 0 ||
    unmatchedExplained.length > 0
  ) {
    const allCodes = new Set<RefusalCode>()
    const allReasons: string[] = []

    if (duplicateAttemptReasons.length > 0) {
      allCodes.add("run-not-succeeded")
      allReasons.push(...duplicateAttemptReasons)
    }
    if (missingPriorReasons.length > 0) {
      allCodes.add("missing-prior-attempt")
      allReasons.push(...missingPriorReasons)
    }
    if (stillGoingOnHead.length > 0) {
      allCodes.add("run-still-going")
      for (const c of stillGoingOnHead) {
        allReasons.push(
          `all-tiers run #${c.run.id} (attempt ${c.run.run_attempt}) on ${expectedHeadSha} is still going (status=${c.run.status})`,
        )
      }
    }
    if (unexplainedNonGreenOnHead.length > 0) {
      allCodes.add("non-green-run-on-head")
      for (const rej of unexplainedNonGreenOnHead) {
        for (const c of rej.codes) allCodes.add(c)
        allReasons.push(
          `completed all-tiers run #${rej.runId} (attempt ${rej.runAttempt}) on ${expectedHeadSha} is not green: ${rej.reasons.join("; ")}`,
        )
      }
    }
    if (unmatchedExplained.length > 0) {
      allCodes.add("unmatched-explained-run")
      for (const key of unmatchedExplained) {
        allReasons.push(
          `EXPLAINED_RUNS entry ${key} did not match any completed non-green attempt on ${expectedHeadSha}`,
        )
      }
    }
    return {
      ok: false,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
      acceptedRunId: null,
      acceptedRunAttempt: null,
      codes: [...allCodes].sort(),
      reasons: allReasons,
      explainedRunsUsed,
      rejectedCandidates,
    }
  }

  if (passingCandidates.length > 0) {
    const accepted = passingCandidates[0]!
    return {
      ok: true,
      expectedHeadSha,
      expectedMainSha,
      expectedStudioChanged,
      acceptedRunId: accepted.run.id,
      acceptedRunAttempt: accepted.run.run_attempt,
      codes: [],
      reasons: [],
      explainedRunsUsed,
      rejectedCandidates,
    }
  }

  const allCodes = new Set<RefusalCode>()
  const allReasons: string[] = []
  if (explainedRunsUsed.length > 0) {
    allCodes.add("no-candidate-runs")
    allReasons.push(
      `no passing complete all-tiers run found for head ${expectedHeadSha} on main ${expectedMainSha} (explained attempts never count as green)`,
    )
  }
  for (const rej of rejectedCandidates) {
    if (explainedSet.has(`${rej.runId}:${rej.runAttempt}`)) continue
    for (const c of rej.codes) allCodes.add(c)
    allReasons.push(`run #${rej.runId} (attempt ${rej.runAttempt}): ${rej.reasons.join("; ")}`)
  }
  if (allCodes.size === 0) {
    allCodes.add("no-candidate-runs")
    allReasons.push(`no passing complete all-tiers run found for head ${expectedHeadSha} on main ${expectedMainSha}`)
  }
  return {
    ok: false,
    expectedHeadSha,
    expectedMainSha,
    expectedStudioChanged,
    acceptedRunId: null,
    acceptedRunAttempt: null,
    codes: [...allCodes].sort(),
    reasons: allReasons,
    explainedRunsUsed,
    rejectedCandidates,
  }
}

function ghApiJson(endpoint: string, cwd: string, env: EnvMap): Effect.Effect<unknown, AppError> {
  return Effect.gen(function* () {
    const res = yield* runCapture(["gh", "api", endpoint], { cwd, env })
    if (res.exitCode !== 0) {
      return yield* Effect.fail(
        new ScriptError({ message: `gh api ${endpoint} failed: ${res.stderr.trim()}`, exitCode: 1 }),
      )
    }
    return yield* Effect.try({
      try: () => JSON.parse(res.stdout) as unknown,
      catch: cause => new ScriptError({ message: `invalid JSON from ${endpoint}: ${String(cause)}`, exitCode: 1 }),
    })
  })
}

function validateRequiredShaFormat(
  envName: "EXPECTED_HEAD_SHA" | "EXPECTED_MAIN_SHA",
  rawValue: string | undefined,
): Effect.Effect<string, ScriptError> {
  const raw = (rawValue ?? "").trim()
  if (!SHA_RE.test(raw)) {
    return Effect.fail(
      new ScriptError({
        message: `${envName} must be set to a full 40-hex commit SHA (got ${JSON.stringify(raw)})`,
        exitCode: 2,
      }),
    )
  }
  return Effect.succeed(raw)
}

function verifyCommitExists(
  envName: "EXPECTED_HEAD_SHA" | "EXPECTED_MAIN_SHA",
  sha: string,
  cwd: string,
  env: EnvMap,
): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const res = yield* runCapture(["git", "rev-parse", "--verify", "--quiet", `${sha}^{commit}`], { cwd, env })
    if (res.exitCode !== 0 || res.stdout.trim() !== sha) {
      return yield* Effect.fail(
        new ScriptError({ message: `${envName} ${sha} does not resolve to a commit in this checkout`, exitCode: 1 }),
      )
    }
    return sha
  })
}

function formatExplainedLines(explainedRunsUsed: readonly ExplainedRunUsed[]): readonly string[] {
  if (explainedRunsUsed.length === 0) return []
  return [
    "- Explained completed non-green attempts (waived, never counted as green):",
    ...explainedRunsUsed.map(
      entry =>
        `  - \`${entry.key}\` (status=\`${entry.status}\`, conclusion=\`${String(entry.conclusion)}\`, codes=${entry.codes.map(c => `\`${c}\``).join(", ")})`,
    ),
  ]
}

export function runPreMergeGate(
  argv: readonly string[],
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    if (argv.length > 0) {
      return yield* Effect.fail(
        new ScriptError({
          message:
            "usage: pre-merge-gate.ts (reads GITHUB_REPOSITORY, EXPECTED_HEAD_SHA, EXPECTED_MAIN_SHA, optional EXPLAINED_RUNS)",
          exitCode: 2,
        }),
      )
    }
    const cwd = opts?.cwd ?? (yield* repoRoot())
    const env = opts?.env ?? currentEnv()
    const repo = (env.GITHUB_REPOSITORY ?? "").trim()
    if (!repo || !/^[\w.-]+\/[\w.-]+$/.test(repo)) {
      return yield* Effect.fail(new ScriptError({ message: "GITHUB_REPOSITORY must be set to owner/repo", exitCode: 2 }))
    }

    const explainedEntries = yield* parseExplainedRuns(env.EXPLAINED_RUNS)
    const headSha = yield* validateRequiredShaFormat("EXPECTED_HEAD_SHA", env.EXPECTED_HEAD_SHA)
    const mainSha = yield* validateRequiredShaFormat("EXPECTED_MAIN_SHA", env.EXPECTED_MAIN_SHA)
    const expectedHeadSha = yield* verifyCommitExists("EXPECTED_HEAD_SHA", headSha, cwd, env)
    const expectedMainSha = yield* verifyCommitExists("EXPECTED_MAIN_SHA", mainSha, cwd, env)

    const ancestorRes = yield* runCapture(
      ["git", "merge-base", "--is-ancestor", expectedMainSha, expectedHeadSha],
      { cwd, env },
    )
    const headContainsMain = yield* interpretGitIsAncestorExit(ancestorRes.exitCode, ancestorRes.stderr)

    let expectedStudioChanged = false
    if (headContainsMain) {
      const studioRes = yield* runCapture(
        ["git", "diff", "--quiet", expectedMainSha, expectedHeadSha, "--", ...STUDIO_PATHS],
        { cwd, env },
      )
      expectedStudioChanged = yield* interpretGitDiffQuietExit(studioRes.exitCode, studioRes.stderr)
    }

    const candidates: CandidateRunEvidence[] = []
    if (headContainsMain) {
      const runsRaw = yield* ghApiJson(
        `repos/${repo}/actions/workflows/ci.yml/runs?event=workflow_dispatch&head_sha=${expectedHeadSha}&per_page=100`,
        cwd,
        env,
      )
      const latestRuns = yield* parseWorkflowRunsPage(runsRaw, "workflow_runs")

      for (const latestRun of latestRuns) {
        const attemptsToInspect: WorkflowRunRecord[] = []
        for (let attempt = 1; attempt < latestRun.run_attempt; attempt += 1) {
          const priorRaw = yield* ghApiJson(
            `repos/${repo}/actions/runs/${latestRun.id}/attempts/${attempt}`,
            cwd,
            env,
          )
          const priorRun = yield* parseWorkflowRunRecord(priorRaw, `run #${latestRun.id} attempt ${attempt}`)
          if (priorRun.id !== latestRun.id || priorRun.run_attempt !== attempt) {
            return yield* Effect.fail(
              new ScriptError({
                message: `run #${latestRun.id} attempt ${attempt}: API returned mismatched run #${priorRun.id} attempt ${priorRun.run_attempt}`,
                exitCode: 1,
              }),
            )
          }
          attemptsToInspect.push(priorRun)
        }
        attemptsToInspect.push(latestRun)

        for (const run of attemptsToInspect) {
          const jobsRaw = yield* ghApiJson(
            `repos/${repo}/actions/runs/${run.id}/attempts/${run.run_attempt}/jobs?per_page=100`,
            cwd,
            env,
          )
          const jobs = yield* parseWorkflowJobsPage(jobsRaw, `run #${run.id} attempt ${run.run_attempt} jobs`)
          candidates.push({ run, jobs })
        }
      }
    }

    const verdict = verifyCompleteAllTiersRun({
      expectedHeadSha,
      expectedMainSha,
      headContainsMain,
      expectedStudioChanged,
      candidates,
      explainedRuns: explainedEntries.map(e => e.key),
    })

    const explainedLines = formatExplainedLines(verdict.explainedRunsUsed)
    const summaryLines = verdict.ok
      ? [
          "### Pre-merge all-tiers gate: PASS",
          "",
          `- Head commit: \`${verdict.expectedHeadSha}\``,
          `- Main commit: \`${verdict.expectedMainSha}\``,
          `- Verified complete \`workflow_dispatch\` run: \`#${verdict.acceptedRunId}\` (attempt \`${verdict.acceptedRunAttempt}\`)`,
          `- Studio required: \`${verdict.expectedStudioChanged}\``,
          ...explainedLines,
          "",
        ]
      : [
          "### Pre-merge all-tiers gate: REFUSED",
          "",
          `- Head commit: \`${verdict.expectedHeadSha}\``,
          `- Main commit: \`${verdict.expectedMainSha}\``,
          `- Studio required: \`${verdict.expectedStudioChanged}\``,
          `- Refusal codes: ${verdict.codes.map(c => `\`${c}\``).join(", ")}`,
          ...verdict.reasons.map(r => `- ${r}`),
          ...explainedLines,
          "",
          "Merge current `main` into the branch and start one complete all-tiers run via `workflow_dispatch` on `ci.yml` for this exact commit.",
          "",
        ]

    for (const line of summaryLines) {
      yield* writeLine(line)
    }
    const summaryPath = env.GITHUB_STEP_SUMMARY
    if (summaryPath) {
      yield* Effect.sync(() => appendFileSync(summaryPath, `${summaryLines.join("\n")}\n`, "utf8"))
    }
    if (!verdict.ok) {
      yield* writeLine(`::error title=Pre-merge all-tiers gate::${verdict.reasons[0] ?? "complete all-tiers run missing"}`)
      return 1
    }
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runPreMergeGate(currentProcess().argv.slice(2))))
}
