import { expect, test } from "bun:test"
import { automaticSteps, projectAutomaticSteps, stepStart, stepTitle, waits } from "../exact/automatic-steps.ts"
import { stepPlace } from "./studio-automatic.ts"

const action = (id: string, extension: Record<string, unknown>) => ({ kind: "action", artifactId: id, payload: {
  extensions: { "norn.v2/1.0.0": { action: { contract: { actionId: id }, ...extension } } } } })
const artifacts = [
  action("till.settle", { timers: [{ id: "auto_expire", action: "till.expire", after: "PT1H" },
    { id: "next_day", action: "till.remind", at: { kind: "nextLocalDayStart", binding: "ticket", property: "due_on", timezone: "UTC" } }] }),
  action("till.confirm", { commands: [{ connector: "erp", operation: "create", doctype: "Payment", fields: {} }], acceptReceipt: { binding: "payment" } }),
  action("till.expire", {}),
]

test("automatic steps come only from what the installed actions declare", () => {
  expect(projectAutomaticSteps(artifacts).map(step => [step.id, stepTitle(step), stepStart(step)])).toEqual([
    ["till.confirm/answer", "Confirm", "When a connector reports its result"],
    ["till.confirm/connector/0", "Create Payment in erp", "Right after “Confirm”"],
    ["till.settle/timer/auto_expire", "Expire", "1 hour after “Settle”"],
    ["till.settle/timer/next_day", "Remind", "The day after Due on, set by “Settle”"],
  ])
  expect(projectAutomaticSteps([action("till.expire", {})])).toEqual([])
  expect(waits("P1DT2H")).toEqual([{ unit: "day", count: 1 }, { unit: "hour", count: 2 }])
  expect(waits("soon")).toEqual([])
})

test("the installed list is refused when the workspace changes", async () => {
  await expect(automaticSteps(async () => Response.json({ user: { id: "other" }, organization: { id: "org", role: "member" }, environmentId: "dev" }), "stale"))
    .rejects.toThrow("Workspace changed")
})

test("a step in a declared area opens its action, and an unknown step opens nothing", () => {
  const step = projectAutomaticSteps(artifacts)[2]!
  const project = { apps: [], objects: [], duties: [], domains: [{ namespace: "till", declarations: [{ kind: "action", id: "settle" }] }] } as unknown as Parameters<typeof stepPlace>[0]["project"]
  expect(stepPlace({ dir: "", project }, step)).toEqual({ app: "", section: "declarations", item: "till/action/settle" })
  expect(stepPlace({ dir: "", project: { ...project, domains: [] } }, step)).toBeUndefined()
})
