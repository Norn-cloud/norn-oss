import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Arbitrary, Effect, checkProperty, constantFrom, literals, matching } from "../../tools/norn-ts/test/property.ts"
import {
  type Case,
  SUITES,
  type Suite,
  account,
  casesOf,
  casesRun,
  readRecords,
  readRecordsDetailed,
  reconcileShardedRecords,
  recordPath,
  render,
  rustId,
  shardExpectedPath,
  shardRecordPath,
} from "./test-report.ts"
import {
  buildNextestBuildArgs,
  buildNextestListArgs,
  buildNextestRunArgs,
  parseNextestListIds,
  parseNextestShard,
} from "./rust-nextest.ts"
import { withTempDir, writeFileText } from "./lib/runtime.ts"
import { REPO, scanWorkspaceTests } from "./test-tiers.ts"

const BOOL = literals([true, false])
const suite = literals(SUITES)
const planned = Arbitrary.array(
  Arbitrary.all({ suite, crate: literals(["a", "b", "c"]), ran: BOOL, kept: BOOL }),
  { maxLength: 24 },
)
const run = <A, E>(law: Effect.Effect<A, E>) => Effect.runPromise(law)

describe("tests run and left out", () => {
  test("every test is either run, left out with its reason, or reported missing", () =>
    run(checkProperty(
      "nothing disappears from the list",
      Arbitrary.all({ planned, narrowed: BOOL, crates: literals(["", "none", "a", "a b", "a b c"]), chosen: Arbitrary.array(suite, { maxLength: 5 }), recorded: Arbitrary.array(suite, { maxLength: 5 }) }),
      input => Effect.sync(() => {
        const cases: readonly Case[] = input.planned.map((each, index) => ({ id: `t${index}`, group: each.crate, suite: each.suite, kept: each.kept ? "kept back on purpose" : null }))
        const records = new Map<Suite, readonly string[]>(input.recorded.map(name => [name, cases.filter((each, index) => each.suite === name && input.planned[index]!.ran).map(each => each.id)]))
        const selection = input.narrowed ? { crates: input.crates, targets: { group: input.chosen } } : null
        const result = account(cases, records, selection)
        const ran = [...result.ran.values()].flat()
        assert.deepEqual([...ran, ...result.left.map(each => each.id), ...result.unexplained.map(each => each.id)].sort(), cases.map(each => each.id).sort())
        for (const [index, each] of cases.entries()) {
          const wasRun = input.recorded.includes(each.suite) && input.planned[index]!.ran
          const reached = selection === null || input.chosen.includes(each.suite) && (!each.suite.startsWith("rust:") || input.crates === "" || input.crates.split(" ").includes(each.group))
          assert.equal(ran.includes(each.id), wasRun)
          assert.equal(result.unexplained.some(missing => missing.id === each.id), !wasRun && each.kept === null && reached)
        }
        const text = render(result)
        for (const each of cases) assert(text.includes(`\`${each.id}\``))
      }),
      { runs: 400 },
    )))

  test("a record names the tests that ran and never one that was skipped", () => {
    const word = matching(/^[a-z][a-z_:<>&"']{0,10}$/)
    const escape = (text: string) => text.replaceAll("&", "&amp;").replaceAll('"', "&quot;").replaceAll("'", "&apos;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
    return run(checkProperty(
      "a record is read back exactly",
      Arbitrary.array(Arbitrary.all({ name: word, outcome: literals(["passed", "failed", "skipped"]) }), { maxLength: 12 }),
      cases => Effect.sync(() => {
        const bodies = { passed: "/>", failed: '><failure message="a &gt; b">text</failure></testcase>', skipped: "><skipped/></testcase>" }
        const xml = `<testsuites>${cases.map(each => `<testcase name="${escape(each.name)}" classname="crate::suites" time="0.1"${bodies[each.outcome]}`).join("\n")}</testsuites>`
        assert.deepEqual(casesRun("rust:tests-1", xml), [...new Set(cases.filter(each => each.outcome !== "skipped").map(each => `crate::suites ${each.name}`))])
      }),
      { runs: 300 },
    ))
  })

  test("restored Moon outputs count only recorded tests and a fresh run must replace stale evidence", () =>
    run(withTempDir("report-", root => Effect.gen(function* () {
      const dir = join(root, "target/tests")
      const selection = { crates: "", targets: { core: ["sdk:test", "reconcile:test"] } }
      const cases: Case[] = [
        { id: "test/client.test.ts", group: "sdk", suite: "sdk:test", kept: null },
        { id: "test/plan.test.ts", group: "reconcile", suite: "reconcile:test", kept: null },
      ]
      const report = () => Effect.map(readRecords(dir), records => account(cases, records, selection))
      assert.equal((yield* report()).unexplained.length, 2)
      for (const { id, suite } of cases) {
        const path = yield* recordPath(root, suite)
        assert.equal(path, join(dir, suite === "sdk:test" ? "sdk-test.xml" : "reconcile-test.xml"))
        yield* writeFileText(path, `<testsuite><testcase file="${id}"/></testsuite>`)
      }
      assert.equal((yield* report()).unexplained.length, 0)
      const path = yield* recordPath(root, "sdk:test")
      assert.deepEqual((yield* report()).unexplained.map(each => each.reason), ["sdk:test left no record of what it ran"])
      yield* writeFileText(path, '<testsuite><testcase file="test/other.test.ts"/></testsuite>')
      assert.deepEqual((yield* report()).unexplained.map(each => each.reason), ["selected, but it did not run"])
    }))))

  test("every test kept back in the workspace says why", () => {
    const inventory = Effect.runSync(scanWorkspaceTests(REPO))
    const cases = new Map(casesOf(inventory).map(each => [each.id, each]))
    const back = inventory.rustTests.filter(each => each.ignored || each.gates.includes("kernel_trace"))
    return run(checkProperty("a test kept back has a reason", constantFrom(back), each => Effect.sync(() => assert(cases.get(rustId(each))?.kept))))
  })

  test("sharded nextest reconciliation accepts exact partitions and rejects missing, duplicate, unknown, or mismatched shards", () =>
    run(
      Effect.gen(function* () {
        yield* checkProperty(
          "sharded reconciliation exact covering law",
          Arbitrary.all({
            names: Arbitrary.array(matching(/^[a-z][a-z0-9_]{0,10}$/), { minLength: 2, maxLength: 18 }),
            total: literals([2, 3, 4]),
          }),
          ({ names, total }) =>
            Effect.sync(() => {
              const expected = [...new Set(names.map(n => `norn-api::suites ${n}`))].sort((a, b) => a.localeCompare(b))
              if (expected.length < 2) return
              const shardRan = new Map<number, string[]>()
              const shardExp = new Map<number, readonly string[]>()
              for (let i = 1; i <= total; i += 1) {
                shardRan.set(i, [])
                shardExp.set(i, expected)
              }
              for (let idx = 0; idx < expected.length; idx += 1) {
                const bucket = (idx % total) + 1
                shardRan.get(bucket)!.push(expected[idx]!)
              }
              const ok = reconcileShardedRecords("rust:tests-2", total, shardRan, shardExp)
              assert.deepEqual(ok.errors, [])
              assert.deepEqual(ok.ids, expected)

              const droppedRan = new Map([...shardRan].map(([k, v]) => [k, [...v]]))
              droppedRan.set(1, droppedRan.get(1)!.slice(1))
              const missingRes = reconcileShardedRecords("rust:tests-2", total, droppedRan, shardExp)
              assert(missingRes.errors.some(e => e.includes("did not run in any shard")))

              const dupRan = new Map([...shardRan].map(([k, v]) => [k, [...v]]))
              dupRan.get(2)!.push(expected[0]!)
              const dupRes = reconcileShardedRecords("rust:tests-2", total, dupRan, shardExp)
              assert(dupRes.errors.some(e => e.includes("duplicate test")))

              const unkRan = new Map([...shardRan].map(([k, v]) => [k, [...v]]))
              unkRan.get(1)!.push("norn-api::suites __extra_unknown_test__")
              const unkRes = reconcileShardedRecords("rust:tests-2", total, unkRan, shardExp)
              assert(unkRes.errors.some(e => e.includes("unknown test")))

              const missingShard = new Map(shardRan)
              missingShard.delete(total)
              const missingShardRes = reconcileShardedRecords("rust:tests-2", total, missingShard, shardExp)
              assert(missingShardRes.errors.some(e => e.includes(`missing JUnit record for shard ${total}/${total}`)))

              const divergedExp = new Map(shardExp)
              divergedExp.set(2, expected.slice(1))
              const divergedRes = reconcileShardedRecords("rust:tests-2", total, shardRan, divergedExp)
              assert(divergedRes.errors.some(e => e.includes("differs from earlier shards")))
            }),
          { runs: 150 },
        )

        const parsedList = yield* parseNextestListIds(
          JSON.stringify({
            "rust-suites": {
              "norn-api::suites": {
                "binary-id": "norn-api::suites",
                testcases: {
                  alpha: { ignored: false, "filter-match": { status: "matches" } },
                  beta: { ignored: true, "filter-match": { status: "matches" } },
                  gamma: { ignored: false, "filter-match": { status: "mismatch" } },
                  delta: { ignored: false, "filter-match": { status: "matches" } },
                },
              },
            },
          }),
        )
        assert.deepEqual(parsedList, ["norn-api::suites alpha", "norn-api::suites delta"])
        assert.deepEqual(yield* parseNextestShard("2/3"), { index: 2, total: 3 })
        assert.equal(yield* parseNextestShard(""), null)
        const fakePlan = { scope: ["--workspace"], activePackages: ["norn-api"], packageFilter: "package(=norn-api)" }
        const listCmd = buildNextestListArgs("shard-2", fakePlan, null)
        assert(listCmd.includes("list") && listCmd.includes("--message-format") && listCmd.includes("json"))
        assert(!listCmd.some(arg => arg.startsWith("--no-tests")), "nextest list must not pass --no-tests")
        const buildCmd = buildNextestBuildArgs("shard-2", fakePlan)
        assert.deepEqual(buildCmd, [
          "cargo", "nextest", "--profile", "ci", "list", "--list-type", "binaries-only", "--locked", ...fakePlan.scope,
        ])
        const partRunCmd = buildNextestRunArgs("shard-2", fakePlan, null, { index: 2, total: 3 })
        assert(partRunCmd.includes("--no-tests=pass") && partRunCmd.includes("--partition") && partRunCmd.includes("hash:2/3"))

        yield* withTempDir("sharded-report-", root =>
          Effect.gen(function* () {
            const selection = {
              crates: "norn-api",
              targets: {
                "native-tests-1": ["rust:tests-2"],
                "native-tests-2": ["rust:tests-2"],
                "native-tests-3": ["rust:tests-2"],
              },
            }
            const tests = ["norn-api::suites t1", "norn-api::suites t2", "norn-api::suites t3"]
            for (const i of [1, 2, 3] as const) {
              const expPath = yield* shardExpectedPath(root, "rust:tests-2", i, 3)
              yield* writeFileText(expPath, JSON.stringify({ shard: i, total: 3, tests }))
              const xmlPath = yield* shardRecordPath(root, "rust:tests-2", i, 3)
              yield* writeFileText(
                xmlPath,
                `<testsuites><testsuite><testcase classname="norn-api::suites" name="t${i}" time="0.1"/></testsuite></testsuites>`,
              )
            }
            const dir = join(root, "target/tests")
            const ok = yield* readRecordsDetailed(dir, selection)
            assert.deepEqual(ok.shardErrors, [])
            assert.deepEqual(ok.records.get("rust:tests-2"), tests)

            const missingTwo = yield* readRecordsDetailed(dir, {
              crates: "norn-api",
              targets: {
                "native-tests-1": ["rust:tests-2"],
                "native-tests-2": ["rust:tests-2"],
                "native-tests-3": ["rust:tests-2"],
                "native-tests-4": ["rust:tests-2"],
              },
            })
            assert(missingTwo.shardErrors.some(e => e.includes("missing JUnit record for shard 4/4")))
          }),
        )

        yield* withTempDir("report-attempts-", root =>
          Effect.gen(function* () {
            const selection = { crates: "norn-api", targets: { "native-tests-1": ["rust:tests-2"] } }
            const tests = ["norn-api::suites t1", "norn-api::suites t2"]
            const save = (job: string, ran: readonly string[] | null) =>
              Effect.gen(function* () {
                const folder = join(root, job)
                yield* writeFileText(
                  join(folder, "rust-tests-2-expected-1-of-1.json"),
                  JSON.stringify({ shard: 1, total: 1, tests }),
                )
                if (ran === null) return
                yield* writeFileText(
                  join(folder, "rust-tests-2-shard-1-of-1.xml"),
                  `<testsuites><testsuite>${ran.map(name => `<testcase classname="norn-api::suites" name="${name}" time="0.1"/>`).join("")}</testsuite></testsuites>`,
                )
              })
            yield* save("tests-native-tests-1-2", ["t1"])
            yield* save("tests-native-tests-1-10", ["t1", "t2"])
            assert.deepEqual((yield* readRecordsDetailed(root, selection)).shardErrors, [])
            yield* save("tests-native-tests-1-11", null)
            const stale = yield* readRecordsDetailed(root, selection)
            assert(stale.shardErrors.some(e => e.includes("missing JUnit record for shard 1/1")))
            yield* writeFileText(join(root, "tests-native-tests-1-12/attempt-native-tests-1.txt"), "12\n")
            const empty = yield* readRecordsDetailed(root, selection)
            assert(empty.shardErrors.some(e => e.includes("missing JUnit record for shard 1/1")))
            yield* save("tests-native-tests-1-13", ["t1", "t2"])
            yield* save("tests-core-1", ["t1", "t2"])
            const twice = yield* readRecordsDetailed(root, selection)
            assert(twice.shardErrors.some(e => e.includes("a second job wrote rust-tests-2-expected-1-of-1.json")))
          }),
        )
      }),
    ))
})
