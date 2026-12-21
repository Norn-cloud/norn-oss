import type { Construct, Controls } from "./controls.ts"
import type { Scenario } from "./describe.ts"
import type { scenarioFile } from "../studio-draft-scenario.ts"

const show = (v: unknown) => (typeof v === "string" ? v : (JSON.stringify(v) ?? ""))
const fields = (prefix: string, values: Record<string, unknown>) =>
  Object.fromEntries(Object.entries(values).map(([key, value]) => [prefix + key, show(value)]))

export function scenarioControls(rows: Construct[], scenarios: Scenario[]) {
  for (const [index, scenario] of scenarios.entries()) {
    const row = rows.find((c) => c.kind === "scenario" && c.key === scenario.name)
    if (!row) throw Error("No scenario declaration")
    const steps = scenario.steps as ReturnType<typeof scenarioFile>["steps"]
    const first = steps.find((s) => s.op !== "advance_clock")
    const namespace = first
      ? (first.op === "action" ? first.actionId : first.type).split(".")[0]
      : rows.find((c) => c.kind === "object")?.owner.split(".")[0]
    if (!namespace) throw Error("Choose a domain for the scenario.")
    const id = "scenario_" + (index + 1)
    const base = namespace + "/scenario/" + id
    row.edits = [
      {
        item: namespace + "/scenario/+",
        values: { id, label: scenario.name, org: scenario.org ?? "", env: scenario.env ?? "" },
      },
    ]
    for (const s of steps) {
      if (s.op === "advance_clock") {
        row.edits.push({ item: base + "/+/advance_clock", values: { ms: String(s.ms) } })
        continue
      }
      const target = s.op === "action" ? s.actionId : s.type
      if (!target.startsWith(namespace + ".")) throw Error("A scenario must use one domain.")
      const item = base + "/+/" + s.op + "/" + target.slice(namespace.length + 1)
      const values: Record<string, string> = {
        user: s.actor.userId,
        roles: s.actor.roles.join(","),
        org: s.org ?? "",
        env: s.env ?? "",
        refusal: s.expect && "refusalCode" in s.expect ? s.expect.refusalCode : "",
      }
      if (s.op === "action") {
        const replay = "replayed" in s.expect ? (s.expect.replayed ? "replay" : "new") : "either"
        Object.assign(
          values,
          { key: s.idempotencyKey, replay },
          fields("id_", s.input.ids),
          fields("in_", s.input.input),
        )
      } else if (s.op === "get_object") {
        Object.assign(values, { record: s.id }, "fields" in s.expect ? fields("expect_", s.expect.fields) : {})
      } else if (s.op === "reveal") {
        Object.assign(values, {
          record: s.id,
          property: s.property,
          key: s.idempotencyKey,
          purpose: s.purpose,
          status: show(s.expectStatus),
          value: show(s.expectValue),
          markings: s.expectMarkings?.join(",") ?? "",
        })
      } else throw Error("Unsupported scenario step")
      row.edits.push({ item, values })
    }
    for (const seed of rows)
      if (seed.kind === "seed" && seed.owner === scenario.name) seed.via = { kind: "scenario", key: scenario.name }
  }
}

export async function readScenarios(ui: Controls, namespace: string) {
  const outline = await ui.view("", "declarations", namespace)
  const scenarios: Scenario[] = []
  for (const row of outline.rows) {
    if (!/^[^/]+\/scenario\/[^/]+$/.test(row.id)) continue
    const panel = await ui.view("", "declarations", row.id + "/export")
    const file = panel.fields.find((f) => f.key === "exportText")
    if (!file || panel.item !== row.id + "/export") throw Error("Cannot read the saved scenario")
    const scenario = JSON.parse(file.value)
    if (Object.hasOwn(scenario, "pack")) throw Error("Scenario cannot replace rebuilt definitions")
    scenarios.push(scenario)
  }
  return scenarios
}
