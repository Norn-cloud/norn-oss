import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, Schema, between, checkProperty, literals } from "../../tools/norn-ts/test/property.ts"
import { comparisonBase } from "./comparison-base.ts"
import { type AppError, Result, ScriptError, runCapture, withTempDir } from "./lib/runtime.ts"

const BOOL = Arbitrary.schema(Schema.Boolean)

const git = (cwd: string, ...args: readonly string[]): Effect.Effect<string, AppError> =>
  Effect.flatMap(
    runCapture(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", ...args], { cwd }),
    done =>
      done.exitCode === 0
        ? Effect.succeed(done.stdout.trim())
        : Effect.fail(new ScriptError({ message: `git ${args.join(" ")}: ${done.stderr}`, exitCode: done.exitCode })),
  )

const grow = (root: string, name: string, count: number) =>
  Effect.gen(function* () {
    const made: string[] = []
    for (let at = 0; at < count; at += 1) {
      yield* git(root, "commit", "-q", "--allow-empty", "-m", `${name} ${at}`)
      made.push(yield* git(root, "rev-parse", "HEAD"))
    }
    return made
  })

test("a run by hand compares with everything its branch added, or fails", () =>
  Effect.runPromise(
    checkProperty(
      "the base is a real ancestor that leaves every commit of the branch in view; without one there is no run",
      Arbitrary.all({
        before: between(1, 3),
        added: between(0, 4),
        after: between(0, 2),
        joined: BOOL,
        later: between(0, 2),
        event: literals(["workflow_dispatch", "schedule", "pull_request", "push"]),
        given: literals(["none", "zeros", "start", "head", "foreign", "missing"]),
        parentOnMain: BOOL,
      }),
      ({ before, added, after, joined, later, event, given, parentOnMain }) =>
        withTempDir("base-", root =>
          Effect.gen(function* () {
            yield* git(root, "init", "-q", "-b", "main")
            const start = (yield* grow(root, "main", before)).at(-1)!
            yield* git(root, "switch", "-qc", "work")
            const own = yield* grow(root, "work", added)
            yield* git(root, "switch", "-q", "main")
            const tip = (yield* grow(root, "newer main", after)).at(-1) ?? start
            yield* git(root, "switch", "-q", "work")
            if (joined && added > 0) yield* git(root, "merge", "-q", "--no-ff", "-m", "join", "main")
            own.push(...(yield* grow(root, "later work", added > 0 ? later : 0)))
            const head = yield* git(root, "rev-parse", "HEAD")
            const foreign = yield* git(root, "commit-tree", `${start}^{tree}`, "-m", "foreign")
            yield* git(root, "update-ref", "refs/remotes/origin/main", tip)

            const name = { none: "", zeros: "0".repeat(40), start, head, foreign, missing: "1".repeat(40) }[given]
            const result = yield* Effect.result(
              comparisonBase({ event, ref: "refs/heads/work", given: name, parentOnMain }, root),
            )
            const byHand = event === "workflow_dispatch" || event === "schedule"
            const unnamed = given === "none" || given === "zeros"
            const allowed = unnamed
              ? byHand && (added > 0 || (parentOnMain && before > 1))
              : given === "foreign"
                ? !byHand
                : given === "start" && start !== head
            assert.equal(Result.isSuccess(result), allowed, JSON.stringify(result))
            if (!Result.isSuccess(result) || given === "foreign") return
            const base = result.success
            assert.notEqual(base, head)
            const seen = (yield* git(root, "rev-list", `${base}..${head}`)).split("\n")
            assert(own.every(each => seen.includes(each)))
            if (unnamed && added > 0) assert.equal(base, joined ? tip : start)
          }),
        ),
      { runs: 60 },
    ),
  ))

test("staging compares with main and must contain it", () =>
  Effect.runPromise(
    checkProperty(
      "a push to staging takes main as its base, or its own parent when it is main, and fails when it lacks main",
      Arbitrary.all({ added: between(0, 3), ahead: BOOL }),
      ({ added, ahead }) =>
        withTempDir("staging-", root =>
          Effect.gen(function* () {
            yield* git(root, "init", "-q", "-b", "main")
            const [parent, start] = yield* grow(root, "main", 2)
            const newer = (yield* grow(root, "newer main", ahead ? 1 : 0)).at(-1) ?? start!
            yield* git(root, "switch", "-qc", "staging", start!)
            yield* grow(root, "staging", added)
            yield* git(root, "update-ref", "refs/remotes/origin/main", newer)
            const result = yield* Effect.result(
              comparisonBase({ event: "push", ref: "refs/heads/staging", given: start!, parentOnMain: false }, root),
            )
            assert.equal(Result.isSuccess(result), !ahead)
            if (Result.isSuccess(result)) assert.equal(result.success, added === 0 ? parent : start)
          }),
        ),
      { runs: 16 },
    ),
  ))
