import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { AppDesign, ScenarioAction } from "../exact/blueprint.ts"
import { modelNamespace, modelRole } from "../exact/blueprint.ts"
import { modelSource, checkModel } from "./model-source.ts"
import { nativeCli } from "./native-cli.ts"
import { nativeInput, type ScenarioPerson } from "./studio-scenario.ts"

export type Observed = { outcome: "allowed" | "refused" | "waiting"; code: string }

export function observeCases(design: AppDesign, cases: ScenarioAction[][], people: ScenarioPerson[]): Observed[][] {
  const app = design.id.includes("/") ? { ...design, id: "draft" } : design
  checkModel(app)
  const namespace = modelNamespace(app)
  const placed: [number, number][] = []
  const steps = cases.flatMap((actions, number) => actions.flatMap((item, index) => {
    const person = people.find(entry => entry.id === item.user)
    if (!person) throw Error("Choose a person for every step.")
    const record = "sample-" + (number + 1)
    const actor = { userId: person.id, roles: person.roles.length ? person.roles.map(role => modelRole(app, role)) : ["studio_no_duty"] }
    placed.push([number, index])
    const values = item.action === "create" ? { ...item.values, reference: record } : item.values
    return [{ op: "action", actionId: namespace + "." + item.action, idempotencyKey: record + "-" + index, actor,
      input: nativeInput(app, item.action, values, record, "decision"), expect: { ok: true, assertReceipt: true } }]
  }))
  const staging = mkdtempSync(join(tmpdir(), "norn-trace-"))
  try {
    writeFileSync(join(staging, "model.ts"), modelSource(app), { mode: 0o600, flag: "wx" })
    writeFileSync(join(staging, "trace.json"), JSON.stringify({ name: "trace", org: "org_demo", env: "dev", pack: { source: "./model.ts" }, steps }), { mode: 0o600, flag: "wx" })
    const run = Bun.spawnSync([nativeCli(), "test", "--foundation", "--json", join(staging, "trace.json")], { cwd: staging, timeout: 30_000 })
    const clean = (text: string) => text.replaceAll(staging, "draft").trim().slice(0, 600)
    let report: { scenarios?: { steps?: { passed?: boolean; error?: string }[]; startupError?: string }[] }
    try { report = JSON.parse(run.stdout.toString()) }
    catch { throw Error("The engine could not run this draft. " + clean(run.stderr.toString())) }
    const rows = report.scenarios?.[0]?.steps
    if (rows?.length !== steps.length) throw Error("The engine could not run this draft. " + clean(report.scenarios?.[0]?.startupError ?? ""))
    const result = cases.map(actions => actions.map((): Observed => ({ outcome: "waiting", code: "" })))
    for (const [index, row] of rows.entries()) {
      const [number, step] = placed[index]!
      if (step && result[number]![step - 1]!.outcome !== "allowed") continue
      const code = row.passed ? "" : /^expected ok, got refused \(\d+\) ([\w.]+):/.exec(row.error ?? "")?.[1]
      if (code === undefined) throw Error("The engine stopped without an answer. " + clean(row.error ?? ""))
      result[number]![step] = { outcome: row.passed ? "allowed" : "refused", code }
    }
    return result
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
}
