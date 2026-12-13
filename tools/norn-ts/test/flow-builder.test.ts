import { test } from "bun:test"
import assert from "node:assert/strict"
import { readdirSync } from "../src/file-system.ts"
import { join } from "node:path"
import { lowerFlow, type FlowDef } from "../src/builder/index.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import retry from "../fixtures/flows/retry-timer.builder.ts"

const INVALID: Record<string, string> = {
  "undeclared-tag": "NORN-FLOW-TAG",
  "unbounded-retry": "NORN-FLOW-UNBOUNDED",
  "over-bound-retry": "NORN-FLOW-UNBOUNDED",
  "undeclared-read": "NORN-FLOW-SLICE",
  "wrong-input": "NORN-FLOW-VALUE",
  "no-result": "NORN-FLOW-RESULT",
  "duplicate-step": "NORN-FLOW-UNSUPPORTED-SYNTAX",
  "reused-step-object": "NORN-FLOW-UNSUPPORTED-SYNTAX",
}
interface RuleRow {
  readonly _id: string
  readonly c_when: string
  readonly o_commands: string
  readonly o_facts: string
  readonly o_timers: string
}

function decisionRows(artifacts: ReadonlyArray<unknown>): ReadonlyArray<RuleRow> {
  const rule = artifacts[1] as {
    payload: {
      graph: {
        nodes: ReadonlyArray<{ type: string; content?: { rules?: ReadonlyArray<RuleRow> } }>
      }
    }
  }
  return rule.payload.graph.nodes.find((node) => node.type === "decisionTableNode")?.content?.rules ?? []
}

test("every invalid fixture has an expected code", () => {
  const dir = join(TOOL_ROOT, "fixtures/flows/invalid")
  const files = readdirSync(dir).filter(f => f.endsWith(".builder.ts"))
  assert.deepEqual(files.sort(), Object.keys(INVALID).map(name => name + ".builder.ts").sort())
  for (const file of files) {
    const definition = import.meta.require(join(dir, file)).default as FlowDef
    const built = lowerFlow(definition, { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath: file })
    assert(!built.ok)
    assert.deepEqual(built.diagnostics.map(d => d.code), [INVALID[file.replace(/\.builder\.ts$/, "")]])
    assert.equal(built.diagnostics[0]?.at?.file, "fixtures/flows/invalid/" + file)
  }
})

test("every retry receipt, failure and timer is fenced to its originating attempt", () => {
  const built = lowerFlow(retry, { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath: "retry-timer.flow.ts" })
  if (!built.ok) assert.fail(JSON.stringify(built.diagnostics))
  const rows = decisionRows(built.artifacts)
  for (const attempt of [1, 2, 3, 4]) {
    const prefix = `awaiting_retry_charge_attempt_${attempt}/`
    const receipts = rows.filter(r => r._id.startsWith(prefix + "failure/") || r._id === prefix + "result/1")
    assert(receipts.length === 3)
    const timer = rows.find(r => r._id === `retrying_charge_attempt_${attempt}/timer/1`)
    if (attempt > 1) {
      assert(timer?.c_when.includes(`event.timerId == slice.run.run_id + ':charge:attempt:${attempt}'`))
      assert(timer?.o_commands.includes(`attempt: ${attempt}`))
    }
    for (const row of timer ? [...receipts, timer] : receipts) {
      assert(row.c_when.includes(`event.attempt == ${attempt}`))
      assert(row.c_when.includes("event.runId == slice.run.run_id"))
      assert(row.c_when.includes("event.step == 'charge'"))
    }
    if (attempt === 4) assert(receipts.filter(row => row._id.includes("/failure/")).every(row => row.o_timers === "[]"))
  }
})
