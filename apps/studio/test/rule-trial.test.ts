import { afterAll, beforeAll, expect, test } from "bun:test"
import { buildQualityWorkflow } from "../scripts/check-studio-actions.ts"
import { studioHarness } from "./studio-harness.ts"

const studio = studioHarness()
const review = "quality/action/review"
const attempt = async (item: string, values: Record<string, string>) => {
  const before = JSON.stringify(studio.project())
  const result = await studio.run("declarations", item, "try", values)
  expect(JSON.stringify(studio.project())).toBe(before)
  return [result.outcome, result.stopped ?? ""]
}
beforeAll(async () => {
  await buildQualityWorkflow({ run: (s, i, c, v, a) => studio.run(s, i, c, v, a), get: async (s, i, a) => studio.view(s, i, a) } as Parameters<typeof buildQualityWorkflow>[0])
}, 60000)
afterAll(() => studio.close())

test("a try runs the native checks and names the one that decided", async () => {
  expect(await attempt(review, {})).toEqual(["allowed", ""])
  expect(await attempt(review, { "try.inspection.score": "59" })).toEqual(["blocked", "guard:0"])
  expect(await attempt(review, { "try.inspection.status": "closed" })).toEqual(["blocked", "stage:inspection"])
  expect(await attempt(review, { "try.actor": "studio_visitor" })).toEqual(["blocked", "who"])
  expect(await attempt(review, { "try.inspection.score": "-4" })).toEqual(["earlier", "law:Inspection:within_range"])
}, 60000)

test("an unsaved rule is tried, and a role rule is still identified", async () => {
  const fresh = { refusal: "+", message: "Ask someone else" }
  expect(await attempt(review + "/guards/+", { ...fresh, condition: "inspection.score > 90", "try.inspection.score": "95" })).toEqual(["blocked", "guard:1"])
  expect(await attempt(review + "/guards/0", { condition: "inspection.score < 40", "try.inspection.score": "50" })).toEqual(["allowed", ""])
  const role = studio.view("declarations", review).fields.find((field) => field.key === "try.actor")!.options.find((option) => option.id.startsWith("role:"))!.id
  const holds = 'fold(actor.roles, false, (acc,item) => acc || item == "' + role.slice(5) + '")'
  expect(await attempt(review + "/guards/+", { ...fresh, condition: holds, "try.actor": role })).toEqual(["blocked", "guard:1"])
}, 60000)

test("a rule is built, edited and removed without losing its formula", async () => {
  await studio.run("declarations", review + "/guards/+", "save", { condition: "inspection.score > 90 && inspection.score < 95", refusal: "+", message: "Too good to be true" })
  const saved = () => studio.view("declarations", review).actionOverview!.checks.filter((check) => check.kind === "rule")
  expect(saved().map((check) => check.reason.en)).toEqual(["Score below minimum", "Too good to be true"])
  expect(studio.view("declarations", review + "/guards/1").fields.find((field) => field.key === "condition")!.value).toContain("inspection.score > 90")
  await studio.run("declarations", review + "/guards/1", "remove")
  expect(saved()).toHaveLength(1)
}, 60000)
