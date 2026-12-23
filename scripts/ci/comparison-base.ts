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
}

export function comparisonBase(request: BaseRequest, cwd: string): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const refuse = (message: string): Effect.Effect<never, AppError> =>
      Effect.fail(new ScriptError({ message: `comparison base: ${message}`, exitCode: 1 }))
    const git = (...args: readonly string[]) => runCapture(["git", ...args], { cwd, env: currentEnv() })
    const commit = (name: string): Effect.Effect<string, AppError> =>
      Effect.flatMap(git("rev-parse", "--verify", "--quiet", "--end-of-options", `${name}^{commit}`), found =>
        found.exitCode === 0 ? Effect.succeed(found.stdout.trim()) : refuse(`cannot resolve ${name}`),
      )
    const inside = (older: string, newer: string): Effect.Effect<boolean, AppError> =>
      Effect.map(git("merge-base", "--is-ancestor", older, newer), found => found.exitCode === 0)

    const head = yield* commit("HEAD")
    if (request.event === "push" && request.ref === "refs/heads/staging") {
      const main = yield* commit(MAIN)
      if (!(yield* inside(main, head))) {
        return yield* refuse(`staging (${head}) does not contain origin/main (${main}); merge main first`)
      }
      return main === head ? yield* commit("HEAD^") : main
    }
    const byHand = request.event === "workflow_dispatch" || request.event === "schedule"
    if (!ABSENT.test(request.given)) {
      const base = yield* commit(request.given)
      if (base === head) return yield* refuse(`${request.given} is the tested commit itself`)
      if (byHand && !(yield* inside(base, head))) {
        return yield* refuse(`${request.given} is not part of the history of ${head}`)
      }
      return base
    }
    if (!byHand) return yield* refuse(`the ${request.event || "unnamed"} event names no commit to compare with`)
    yield* commit(MAIN)
    const left = yield* git("merge-base", MAIN, head)
    const base = left.stdout.trim()
    if (left.exitCode !== 0 || !base) return yield* refuse(`${head} shares no history with origin/main; give a base`)
    if (base !== head) return base
    if (request.parentOnMain) return yield* commit("HEAD^")
    return yield* refuse(`${head} is already on main, so it left main nowhere; give a base`)
  })
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const base = yield* comparisonBase(
      {
        event: getEnv("EVENT_NAME") ?? "",
        ref: getEnv("REF_NAME") ?? "",
        given: getEnv("GIVEN_BASE") ?? "",
        parentOnMain: argv.includes("--parent-on-main"),
      },
      currentProcess().cwd(),
    )
    yield* writeErrLine(`Comparing with ${base}`)
    yield* writeLine(base)
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
