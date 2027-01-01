import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { Arbitrary, Effect, Schema, between, checkProperty, literals } from "../../tools/norn-ts/test/property.ts"
import { comparisonBase, resolveComparisonBase } from "./comparison-base.ts"
import { Result, runCapture, runChecked, withTempDir } from "./lib/runtime.ts"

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

test("pull requests use HEAD^1, warn when the base moved on, and fail when it was rewritten", () =>
  Effect.runPromise(
    withTempDir("pr-freshness-", root =>
      Effect.gen(function* () {
        yield* runChecked(["git", "init", "-q", "-b", "pr-merge"], { cwd: root })
        const commands = [
          "commit refs/heads/main",
          "mark :1",
          "committer CI <ci@example.invalid> 1 +0000",
          "data 6",
          "main 1",
          "",
          "get-mark :1",
          "commit refs/heads/main",
          "mark :2",
          "committer CI <ci@example.invalid> 2 +0000",
          "data 6",
          "main 2",
          "from :1",
          "",
          "get-mark :2",
          "commit refs/heads/pr-branch",
          "mark :3",
          "committer CI <ci@example.invalid> 3 +0000",
          "data 4",
          "pr 1",
          "from :1",
          "",
          "get-mark :3",
          "commit refs/heads/pr-merge",
          "mark :4",
          "committer CI <ci@example.invalid> 4 +0000",
          "data 11",
          "merge fresh",
          "from :2",
          "merge :3",
          "",
          "get-mark :4",
          "commit refs/heads/main",
          "mark :5",
          "committer CI <ci@example.invalid> 5 +0000",
          "data 6",
          "main 3",
          "from :2",
          "",
          "get-mark :5",
          "commit refs/heads/rebased-pr",
          "mark :6",
          "committer CI <ci@example.invalid> 6 +0000",
          "data 10",
          "pr rebased",
          "from :5",
          "",
          "get-mark :6",
          "reset refs/remotes/origin/main",
          "from :2",
          "",
          "done",
          "",
        ]
        const imported = yield* runChecked(["git", "fast-import", "--quiet"], { cwd: root, stdin: commands.join("\n") })
        const [main1, main2, pr1, merged, main3, rebasedPr] = imported.stdout.trim().split("\n")

        const fresh = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(fresh), true, JSON.stringify(fresh))
        if (Result.isSuccess(fresh)) {
          assert.equal(fresh.success.base, main2)
          assert.equal(fresh.success.warning, null)
          const diffCommits = (yield* runChecked(["git", "rev-list", `${fresh.success.base}..HEAD`], { cwd: root }))
            .stdout.trim()
            .split("\n")
          assert(diffCommits.includes(pr1!))
          assert(!diffCommits.includes(main2!))
        }

        yield* runChecked(["git", "update-ref", "refs/remotes/origin/main", main3!], { cwd: root })
        const movedReady = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(movedReady), true, JSON.stringify(movedReady))
        if (Result.isSuccess(movedReady)) {
          assert.equal(movedReady.success.base, main2)
          assert.match(movedReady.success.warning!, /main moved from [0-9a-f]{12} to [0-9a-f]{12} after this run was queued/)
          const seen = (yield* runChecked(["git", "rev-list", `${movedReady.success.base}..HEAD`], { cwd: root })).stdout.trim().split("\n")
          assert.deepEqual(seen.sort(), [merged!, pr1!].sort())
        }

        yield* runChecked(["git", "update-ref", "refs/remotes/origin/main", main1!], { cwd: root })
        const rewound = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(rewound), false)

        yield* runChecked(["git", "update-ref", "refs/remotes/origin/main", pr1!], { cwd: root })
        const staleReady = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(staleReady), false)
        if (!Result.isSuccess(staleReady)) {
          assert.match(staleReady.failure.message, /was rewritten and no longer contains/)
          assert.match(staleReady.failure.message, /Re-running it won't help/)
          assert.match(staleReady.failure.message, /Close and reopen the pull request, or merge main into the branch/)
        }

        const staleDraft = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: true,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(staleDraft), true, JSON.stringify(staleDraft))
        if (Result.isSuccess(staleDraft)) {
          assert.equal(staleDraft.success.base, main2)
          assert.notEqual(staleDraft.success.warning, null)
          assert.match(staleDraft.success.warning!, /was rewritten and no longer contains/)
          assert.match(staleDraft.success.warning!, /Close and reopen the pull request, or merge main into the branch/)
        }

        const summaryPath = join(root, "summary.md")
        const scriptPath = join(import.meta.dir, "comparison-base.ts")
        const cliDraft = yield* runCapture(["bun", scriptPath], {
          cwd: root,
          env: {
            ...process.env,
            EVENT_NAME: "pull_request",
            REF_NAME: "refs/pull/1/merge",
            BASE_REF: "main",
            PR_DRAFT: "true",
            GIVEN_BASE: main1!,
            GITHUB_STEP_SUMMARY: summaryPath,
          },
        })
        assert.equal(cliDraft.exitCode, 0, cliDraft.stderr)
        assert.equal(cliDraft.stdout.trim(), main2)
        assert.match(cliDraft.stderr, /::warning title=Outdated base branch::/)
        assert.match(readFileSync(summaryPath, "utf8"), /was rewritten and no longer contains/)

        const cliReady = yield* runCapture(["bun", scriptPath], {
          cwd: root,
          env: {
            ...process.env,
            EVENT_NAME: "pull_request",
            REF_NAME: "refs/pull/1/merge",
            BASE_REF: "main",
            PR_DRAFT: "false",
            GIVEN_BASE: main1!,
          },
        })
        assert.equal(cliReady.exitCode, 1)
        assert.match(cliReady.stderr, /Close and reopen the pull request, or merge main into the branch/)

        yield* runChecked(["git", "update-ref", "refs/remotes/origin/main", main3!], { cwd: root })
        const cliMoved = yield* runCapture(["bun", scriptPath], {
          cwd: root,
          env: {
            ...process.env,
            EVENT_NAME: "pull_request",
            REF_NAME: "refs/pull/1/merge",
            BASE_REF: "main",
            PR_DRAFT: "false",
            GIVEN_BASE: main1!,
            GITHUB_STEP_SUMMARY: summaryPath,
          },
        })
        assert.equal(cliMoved.exitCode, 0, cliMoved.stderr)
        assert.equal(cliMoved.stdout.trim(), main2)
        assert.match(readFileSync(summaryPath, "utf8"), /main moved from/)

        const invalidRef = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main2!,
              parentOnMain: false,
              baseRef: "../main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(invalidRef), false)

        const missingBaseBranch = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main2!,
              parentOnMain: false,
              baseRef: "deleted-stack",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(missingBaseBranch), false)
        if (!Result.isSuccess(missingBaseBranch)) {
          assert.match(missingBaseBranch.failure.message, /update the pull request base branch or trigger a new pull request event/)
        }

        yield* runChecked(["git", "update-ref", "HEAD", rebasedPr!], { cwd: root })
        const nonMergeFresh = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(nonMergeFresh), true)
        if (Result.isSuccess(nonMergeFresh)) {
          assert.equal(nonMergeFresh.success.base, main3)
          assert.equal(nonMergeFresh.success.warning, null)
        }

        yield* runChecked(["git", "update-ref", "HEAD", main3!], { cwd: root })
        const sameAsBase = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main2!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(sameAsBase), false)

        yield* runChecked(["git", "update-ref", "HEAD", main2!], { cwd: root })
        const nonMergeBehind = yield* Effect.result(
          resolveComparisonBase(
            {
              event: "pull_request",
              ref: "refs/pull/1/merge",
              given: main1!,
              parentOnMain: false,
              baseRef: "main",
              draft: false,
            },
            root,
          ),
        )
        assert.equal(Result.isSuccess(nonMergeBehind), false)
        if (!Result.isSuccess(nonMergeBehind)) {
          assert.match(nonMergeBehind.failure.message, /This run tests an older main/)
        }
      }),
    ),
  ))
