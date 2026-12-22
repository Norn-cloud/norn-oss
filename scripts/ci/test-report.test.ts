import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, checkProperty, constantFrom, literals, matching } from "../../tools/norn-ts/test/property.ts"
import { type Case, SUITES, type Suite, account, casesOf, casesRun, render, rustId } from "./test-report.ts"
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

  test("every test kept back in the workspace says why", () => {
    const inventory = Effect.runSync(scanWorkspaceTests(REPO))
    const cases = new Map(casesOf(inventory).map(each => [each.id, each]))
    const back = inventory.rustTests.filter(each => each.ignored || each.gates.includes("kernel_trace"))
    return run(checkProperty("a test kept back has a reason", constantFrom(back), each => Effect.sync(() => assert(cases.get(rustId(each))?.kept))))
  })
})
