import assert from "node:assert/strict"
import { rm } from "node:fs/promises"
import { confirmWidening, login, studioFixture } from "./check-studio-authoring.ts"
import { buildQualityWorkflow } from "./check-studio-actions.ts"

const app = "domain/quality"
const { start, home } = await studioFixture(false)
let host: Awaited<ReturnType<typeof start>> | undefined
try {
  host = await start()
  const alex = await login(host, "alex")
  await buildQualityWorkflow(alex)
  await alex.run("ontology", "quality/object/Inspection/field/+", "add", { name: "opened_by", kind: "text" }, "")
  const security = (item: string, command: string, values: Record<string, string> = {}) => alex.run("security", item, command, values, app)
  await security("+role", "create-role", { label: "Inspector", key: "inspector" })
  await security("+policy", "create-policy", { label: "Inspection review", key: "inspection_review", reader: "duty_inspector" })
  await security("policy:inspection_review", "save", { "act:duty_inspector:quality.review": "yes", "act:duty_inspector:quality.close": "yes" })
  await alex.run("separation", "+", "save", { action: "quality.review", rule: "makerChecker", field: "opened_by" }, app)
  const matrix = (await alex.get("security", "@", app)).matrices[0]
  assert(matrix?.rows.some(row => row.id === "role:duty_inspector"), "the matrix shows the inspector")
  await alex.run("releases", "@", "review", {}, "")
  const review = await alex.get("releases", "@", "")
  const published = await alex.submit(review, "publish", confirmWidening(review))
  assert(published.message?.includes("is live"), published.message)
  console.log("typed security published · " + published.message)
} finally {
  await host?.close()
  await rm(home, { recursive: true, force: true })
}
