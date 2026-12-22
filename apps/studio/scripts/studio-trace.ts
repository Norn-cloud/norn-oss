import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { AppDesign, ScenarioAction } from "../exact/blueprint.ts"
import { modelNamespace, modelRole } from "../exact/blueprint.ts"
import { modelFieldType, modelSource, checkModel } from "./model-source.ts"
import { nativeCli } from "./native-cli.ts"
import { nativeInput, type ScenarioPerson } from "./studio-scenario.ts"

export type PastTrial = { action: string; actor: string; creator: string; updater: string; values: Record<string, string> }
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

const placing = "studio_place"
const places = 4

function placeSource(app: AppDesign) {
  const namespace = modelNamespace(app), prefix = namespace + "__", { fields } = app.model
  const text = (bytes: number) => `T.text({ maxBytes: ${bytes} })`
  return modelSource(app) + `
export const ${prefix}${placing} = Norn.action(${prefix}domain, {
  id: "${placing}",
  access: "${namespace}.${placing}_access",
  produces: { record: ${prefix}Record },
  input: { reference: ${text(120)}, stage: ${text(24)}, creator: ${text(256)}, updater: ${text(256)}, ${fields.map(field => `field_${field.key}: ${modelFieldType(field)}`).join(", ")} },
  refusal: [],
  decide: ctx => ({ refuse: [], write: { record: {
    id: ctx.input.reference, code: ctx.input.reference, label: ctx.input.reference, reference: ctx.input.reference,
    ${fields.map(field => `${field.key}: ctx.input.field_${field.key}`).join(", ")},
    stage: ctx.input.stage, revision: 1, created_by: ctx.input.creator, updated_by: ctx.input.updater, updated_at: ctx.now,
  } } }),
})
export const ${prefix}${placing}_access = Norn.access(${prefix}domain, { id: "${placing}_access", grants: { ${placing}: [${prefix}${placing}] } })
`
}

export async function observePast(design: AppDesign, trials: PastTrial[]): Promise<(string | undefined)[]> {
  if (!trials.length) return []
  const app = design.id.includes("/") ? { ...design, id: "draft" } : design
  checkModel(app)
  const namespace = modelNamespace(app), roles = app.model.roles.map(role => modelRole(app, role.key))
  const codes: (string | undefined)[] = trials.map(() => undefined)
  const shards = Array.from({ length: Math.min(places, trials.length) }, () => ({ steps: [] as object[], owners: [] as [number, boolean][] }))
  for (const [number, trial] of trials.entries()) {
    const { steps, owners } = shards[number % shards.length]!, record = "past-" + number, creating = trial.action === "create"
    const run = (action: string, userId: string, held: string[], input: object) => {
      owners.push([number, action === placing])
      steps.push({ op: "action", actionId: namespace + "." + action, idempotencyKey: record + "-" + action, actor: { userId, roles: held }, input, expect: { ok: true, assertReceipt: true } })
    }
    const own = nativeInput(app, trial.action, creating ? { ...trial.values, reference: record } : trial.action === "edit" ? { ...trial.values, previous: "1" } : { previous: "1" }, record, "decision")
    if (!creating) {
      const { input } = nativeInput(app, "edit", { ...trial.values, previous: "1" }, record, "decision")
      run(placing, placing, [placing], { ids: { record }, input: { reference: record, creator: trial.creator, updater: trial.updater,
        stage: trial.action === "edit" ? app.model.initial : app.model.steps.find(step => step.key === trial.action)!.from,
        ...Object.fromEntries(app.model.fields.map(field => ["field_" + field.key, input[field.key]!])) } })
    }
    run(trial.action, trial.actor, roles, own)
  }
  const staging = mkdtempSync(join(tmpdir(), "norn-past-"))
  try {
    writeFileSync(join(staging, "model.ts"), placeSource(app), { mode: 0o600, flag: "wx" })
    const files = shards.map(({ steps }, index) => {
      const file = join(staging, "past-" + index + ".json")
      writeFileSync(file, JSON.stringify({ name: "past-" + index, org: "org_demo", env: "dev", pack: { source: "./model.ts" }, steps }), { mode: 0o600, flag: "wx" })
      return file
    })
    const run = Bun.spawn([nativeCli(), "test", "--foundation", "--json", "--jobs", String(places), ...files], { cwd: staging, timeout: 50_000, stdout: "pipe", stderr: "pipe" })
    const [output, problem] = await Promise.all([new Response(run.stdout).text(), new Response(run.stderr).text(), run.exited])
    const clean = (text: string) => text.replaceAll(staging, "draft").trim().slice(0, 600)
    let report: { scenarios?: { name?: string; steps?: { passed?: boolean; error?: string }[]; startupError?: string }[] }
    try { report = JSON.parse(output) }
    catch { throw Error("The engine could not check these records. " + clean(problem)) }
    let trouble = ""
    for (const [index, { owners }] of shards.entries()) {
      const scenario = report.scenarios?.find(item => item.name === "past-" + index), rows = scenario?.steps
      if (rows?.length !== owners.length) {
        trouble ||= clean(scenario?.startupError ?? "")
        continue
      }
      const unplaced = new Set<number>()
      for (const [at, row] of rows.entries()) {
        const [number, placed] = owners[at]!
        const code = row.passed ? "" : /^expected ok, got refused \(\d+\) ([\w.]+):/.exec(row.error ?? "")?.[1]
        if (code === undefined) trouble ||= clean(row.error ?? "")
        if (placed) { if (code !== "") unplaced.add(number) }
        else if (!unplaced.has(number)) codes[number] = code
      }
    }
    if (codes.every(code => code === undefined)) throw Error("The engine could not check these records. " + trouble)
    return codes
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
}
