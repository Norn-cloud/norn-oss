import { appendFileSync } from "node:fs"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  getEnv,
  runCapture,
  runMain,
  writeErrLine,
  writeLine,
} from "./lib/runtime.ts"

const MAIN = "refs/remotes/origin/main"
const ABSENT = /^0*$/

export interface BaseRequest {
  readonly event: string
  readonly ref: string
  readonly given: string
  readonly parentOnMain: boolean
  readonly baseRef?: string
  readonly draft?: boolean
}

export interface ComparisonBaseOutcome {
  readonly base: string
  readonly warning: string | null
}

export function resolveComparisonBase(
  request: BaseRequest,
  cwd: string,
): Effect.Effect<ComparisonBaseOutcome, AppError> {
  return Effect.gen(function* () {
    const refuse = (message: string): Effect.Effect<never, AppError> =>
      Effect.fail(new ScriptError({ message: `comparison base: ${message}`, exitCode: 1 }))
    const git = (...args: readonly string[]) => runCapture(["git", ...args], { cwd, env: currentEnv() })
    const commit = (name: string, advice?: string): Effect.Effect<string, AppError> =>
      Effect.flatMap(git("rev-parse", "--verify", "--quiet", "--end-of-options", `${name}^{commit}`), found =>
        found.exitCode === 0
          ? Effect.succeed(found.stdout.trim())
          : refuse(advice ? `cannot resolve ${name}; ${advice}` : `cannot resolve ${name}`),
      )
    const maybeCommit = (name: string): Effect.Effect<string | null, AppError> =>
      Effect.map(git("rev-parse", "--verify", "--quiet", "--end-of-options", `${name}^{commit}`), found =>
        found.exitCode === 0 ? found.stdout.trim() : null,
      )
    const inside = (older: string, newer: string): Effect.Effect<boolean, AppError> =>
      Effect.map(git("merge-base", "--is-ancestor", older, newer), found => found.exitCode === 0)

    const head = yield* commit("HEAD")
    if (request.event === "push" && request.ref === "refs/heads/staging") {
      const main = yield* commit(MAIN)
      if (!(yield* inside(main, head))) {
        return yield* refuse(`staging (${head}) does not contain origin/main (${main}); merge main first`)
      }
      return { base: main === head ? yield* commit("HEAD^") : main, warning: null }
    }
    if (request.event === "pull_request" && request.baseRef !== undefined && request.baseRef.trim() !== "") {
      const trimmedRef = request.baseRef.trim()
      if (trimmedRef.includes("..") || trimmedRef.startsWith("-") || /\s/.test(trimmedRef)) {
        return yield* refuse(`invalid base branch ref ${request.baseRef}`)
      }
      const originBase = yield* commit(
        `refs/remotes/origin/${trimmedRef}`,
        "update the pull request base branch or trigger a new pull request event",
      )
      const secondParent = yield* maybeCommit("HEAD^2")
      if (secondParent !== null) {
        const firstParent = yield* commit("HEAD^1")
        if (firstParent !== originBase && (yield* inside(firstParent, originBase))) {
          return {
            base: firstParent,
            warning: `${trimmedRef} moved from ${firstParent.slice(0, 12)} to ${originBase.slice(0, 12)} after this run was queued. This run tests the pull request on the earlier commit and compares with it.`,
          }
        }
        if (firstParent !== originBase) {
          const message = `${trimmedRef} (now ${originBase.slice(0, 12)}) was rewritten and no longer contains ${firstParent.slice(0, 12)}, which this run tests. Re-running it won't help. Close and reopen the pull request, or merge ${trimmedRef} into the branch.`
          if (request.draft === true) {
            return { base: firstParent, warning: message }
          }
          return yield* refuse(message)
        }
        return { base: firstParent, warning: null }
      }
      if (!(yield* inside(originBase, head))) {
        const message = `This run tests an older ${trimmedRef} (${head.slice(0, 12)}, now ${originBase.slice(0, 12)}). Re-running it won't help. Close and reopen the pull request, or merge ${trimmedRef} into the branch.`
        if (request.draft === true) {
          if (!ABSENT.test(request.given)) {
            const givenCommit = yield* commit(request.given)
            if (givenCommit !== head) {
              return { base: givenCommit, warning: message }
            }
          }
          const left = yield* git("merge-base", originBase, head)
          const mb = left.stdout.trim()
          if (left.exitCode === 0 && mb && mb !== head) {
            return { base: mb, warning: message }
          }
        }
        return yield* refuse(message)
      }
      if (originBase === head) {
        return yield* refuse(`origin/${trimmedRef} is the tested commit itself`)
      }
      return { base: originBase, warning: null }
    }
    const byHand = request.event === "workflow_dispatch" || request.event === "schedule"
    if (!ABSENT.test(request.given)) {
      const base = yield* commit(request.given)
      if (base === head) return yield* refuse(`${request.given} is the tested commit itself`)
      if (byHand && !(yield* inside(base, head))) {
        return yield* refuse(`${request.given} is not part of the history of ${head}`)
      }
      return { base, warning: null }
    }
    if (!byHand) return yield* refuse(`the ${request.event || "unnamed"} event names no commit to compare with`)
    yield* commit(MAIN)
    const left = yield* git("merge-base", MAIN, head)
    const base = left.stdout.trim()
    if (left.exitCode !== 0 || !base) return yield* refuse(`${head} shares no history with origin/main; give a base`)
    if (base !== head) return { base, warning: null }
    if (request.parentOnMain) return { base: yield* commit("HEAD^"), warning: null }
    return yield* refuse(`${head} is already on main, so it left main nowhere; give a base`)
  })
}

export function comparisonBase(request: BaseRequest, cwd: string): Effect.Effect<string, AppError> {
  return Effect.map(resolveComparisonBase(request, cwd), outcome => outcome.base)
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const baseRef = getEnv("BASE_REF")
    const draftRaw = getEnv("PR_DRAFT")
    const outcome = yield* resolveComparisonBase(
      {
        event: getEnv("EVENT_NAME") ?? "",
        ref: getEnv("REF_NAME") ?? "",
        given: getEnv("GIVEN_BASE") ?? "",
        parentOnMain: argv.includes("--parent-on-main"),
        ...(baseRef !== undefined ? { baseRef } : {}),
        ...(draftRaw !== undefined ? { draft: draftRaw === "true" } : {}),
      },
      currentProcess().cwd(),
    )
    if (outcome.warning !== null) {
      yield* writeErrLine(`::warning title=Outdated base branch::${outcome.warning}`)
      const summaryPath = getEnv("GITHUB_STEP_SUMMARY")
      if (summaryPath && summaryPath.trim() !== "") {
        yield* Effect.try({
          try: () => appendFileSync(summaryPath, `> [!WARNING]\n> ${outcome.warning}\n\n`, "utf8"),
          catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
        })
      }
    }
    yield* writeErrLine(`Comparing with ${outcome.base}`)
    yield* writeLine(outcome.base)
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
