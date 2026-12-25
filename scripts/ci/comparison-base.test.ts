import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, Schema, between, checkProperty, literals } from "../../tools/norn-ts/test/property.ts"
import { comparisonBase } from "./comparison-base.ts"
import { Result, runChecked, withTempDir } from "./lib/runtime.ts"

const BOOL = Arbitrary.schema(Schema.Boolean)

function history(root: string, before: number, added: number, after: number, joined = false, later = 0) {
  return Effect.gen(function* () {
    yield* runChecked(["git", "init", "-q", "-b", "work"], { cwd: root })
    const commands: string[] = []
    let mark = 0
    const commit = (branch: string, parent?: number, merge?: number) => {
      mark += 1
      const message = `${branch} ${mark}`
      commands.push(`commit refs/heads/${branch}`, `mark :${mark}`, "committer CI <ci@example.invalid> 1 +0000", `data ${message.length}`, message)
      if (parent) commands.push(`from :${parent}`)
      if (merge) commands.push(`merge :${merge}`)
      commands.push("", `get-mark :${mark}`)
      return mark
    }
    const grow = (branch: string, count: number, parent = 0) => {
      const made: number[] = []
      for (let at = 0; at < count; at += 1) made.push(commit(branch, made.at(-1) ?? parent))
      return made
    }
    const main = grow("main", before)
    const start = main.at(-1)!
    const own = grow("work", added, start)
    const tip = grow("main", after, start).at(-1) ?? start
    if (joined && added && after) own.push(commit("work", own.at(-1), tip))
    if (added) own.push(...grow("work", later, own.at(-1)))
    const head = own.at(-1) ?? start
    const foreign = commit("foreign")
    commands.push("reset refs/remotes/origin/main", `from :${tip}`, "")
    if (!added) commands.push("reset refs/heads/work", `from :${start}`, "")
    commands.push("done", "")
    const imported = yield* runChecked(["git", "fast-import", "--quiet"], { cwd: root, stdin: commands.join("\n") })
    const ids = imported.stdout.trim().split("\n")
    assert.equal(ids.length, mark)
    const id = (index: number) => ids[index - 1]!
    return { start: id(start), tip: id(tip), head: id(head), foreign: id(foreign), own: own.map(id), parent: before > 1 ? id(start - 1) : undefined }
  })
}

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
            const { start, tip, head, foreign, own } = yield* history(root, before, added, after, joined, later)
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
            const log = yield* runChecked(["git", "rev-list", `${base}..${head}`], { cwd: root })
            const seen = log.stdout.trim().split("\n")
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
            const { parent, start } = yield* history(root, 2, added, ahead ? 1 : 0)
            const result = yield* Effect.result(
              comparisonBase({ event: "push", ref: "refs/heads/staging", given: start, parentOnMain: false }, root),
            )
            assert.equal(Result.isSuccess(result), !ahead)
            if (Result.isSuccess(result)) assert.equal(result.success, added === 0 ? parent : start)
          }),
        ),
      { runs: 16 },
    ),
  ))
