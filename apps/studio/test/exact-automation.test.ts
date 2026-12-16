import { expect, test } from "bun:test"
import { readAutomationRun } from "../exact/automation.ts"

const me = () => Response.json({ user: { id: "reader" }, organization: { id: "org_demo", role: "member" }, environmentId: "dev" })
const pin = JSON.stringify({ org: "org_demo", env: "dev", user: "reader", role: "member" })
const run = (step: Record<string, unknown>) => ({ id: "run_1", flow: { id: "ops.daily", title: "Daily ops" },
  generation: 1, version: 1, createdCommitSeq: 4, updatedCommitSeq: 5, terminal: false, steps: [{ id: "start", kind: "start", status: "waiting", ...step }] })

test("automation run reads allow omitted or null optional step timestamps", async () => {
  for (const step of [{}, { startedAtMs: null, endedAtMs: null }]) {
    const result = await readAutomationRun(async path => path === "/api/me" ? me() : Response.json(run(step)), "run_1", pin)
    expect(result.run.steps[0]).toMatchObject({ started: "", ended: "" })
  }
})

test("automation run rejects malformed supplied step timestamps", async () => {
  await expect(readAutomationRun(async path => path === "/api/me" ? me() : Response.json(run({ startedAtMs: "unknown" })), "run_1", pin))
    .rejects.toThrow("Run record unavailable")
})
