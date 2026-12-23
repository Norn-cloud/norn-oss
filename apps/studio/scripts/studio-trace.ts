import { createHash } from "node:crypto"
import { existsSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { AppDesign, ScenarioAction } from "../exact/blueprint.ts"
import { modelNamespace, modelRole } from "../exact/blueprint.ts"
import { modelFieldType, modelSource, checkModel } from "./model-source.ts"
import { nativeCli } from "./native-cli.ts"
import { nativeInput, type ScenarioPerson } from "./studio-scenario.ts"
import { compareExact, exactValue, formulaKeys, numeric, parseFormula, type Measure } from "../exact/formula.ts"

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
const shard = 150

const sortable = new Set(["eq", "ne", "gt", "ge", "lt", "le", "present", "empty"])

export type CaseTest = { field: string; operator: string; value: string; other?: boolean | undefined }

export function casesOf(tests: readonly CaseTest[], fields: readonly Measure[]) {
  const known = new Map(fields.map(field => [field.key, field]))
  const base = (key: string): string[] => formulaKeys(parseFormula(known.get(key)?.formula || key)).flatMap(part => part === key ? [part] : base(part))
  const whole = new Set<string>(), bounds = new Map<string, Set<string>>(), spaces = new Set<string>(), pairs: [string, string][] = []
  const plain = (key: string) => known.has(key) && !known.get(key)!.formula
  const sorted = tests.every(({ field, operator, value, other }) => known.has(field) && (!other || known.has(value)) && sortable.has(operator))
  let last = 0
  if (!sorted) return { read: [...known.keys()], same: () => "own " + last++ }
  for (const { field, operator, value, other } of tests) {
    const measure = known.get(field)
    if (other && plain(field) && plain(value)) pairs.push([field, value])
    else if (other || !measure || measure.formula || measure.kind === "bool") for (const key of [field, ...(other ? [value] : [])].flatMap(base)) whole.add(key)
    else if (operator === "present" || operator === "empty") spaces.add(field)
    else bounds.set(field, (bounds.get(field) ?? new Set()).add(value))
  }
  const read = [...new Set([...whole, ...bounds.keys(), ...spaces, ...pairs.flat()])]
  const against = (key: string, value: string, bound: string) => {
    if (known.get(key)!.kind === "date" && (value === "" || bound === "")) return "undated"
    const left = exactValue(value), right = exactValue(bound)
    return !numeric(known.get(key)!.kind) ? value === bound ? 0 : value < bound ? -1 : 1 : left && right ? compareExact(left, right) : value
  }
  const same = (values: Record<string, string>) => JSON.stringify([pairs.map(([left, right]) => against(left, values[left]!, values[right]!)), read.map(key => {
    const value = values[key]!
    return whole.has(key) ? [value] : [[...bounds.get(key) ?? []].map(bound => against(key, value, bound)), known.get(key)!.kind === "text" && Buffer.byteLength(value) > 256,
      spaces.has(key) ? /[^\p{White_Space}\uFEFF]/u.test(value) || [value] : ""]
  })])
  return { read, same }
}

export async function onceEach<Trial>(trials: readonly Trial[], keyOf: (trial: Trial) => string, ask: (trials: Trial[]) => Promise<(string | undefined)[]>) {
  const places = new Map<string, number>(), distinct: Trial[] = []
  const at = trials.map(trial => {
    const key = keyOf(trial), place = places.get(key) ?? distinct.length
    if (place === distinct.length) { places.set(key, place); distinct.push(trial) }
    return place
  })
  const answers = await ask(distinct)
  return at.map(place => answers[place])
}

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

export async function observePast(design: AppDesign, trials: PastTrial[], bench?: string): Promise<(string | undefined)[]> {
  if (!trials.length) return []
  const app = design.id.includes("/") ? { ...design, id: "draft" } : design
  checkModel(app)
  const namespace = modelNamespace(app), roles = app.model.roles.map(role => modelRole(app, role.key))
  const shards = shardsFor(trials.length)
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
  return askEngine(placeSource(app), shards, trials.length, bench)
}

type Shard = { steps: object[]; owners: [number, boolean][] }
const shardsFor = (count: number) => Array.from({ length: Math.min(places, Math.ceil(count / shard)) }, (): Shard => ({ steps: [], owners: [] }))

const kept = 40, atOnce = 2
const asking = new Map<string, Promise<[string, string, number]>>(), queue: (() => void)[] = []
let running = 0

export function openBench(home: string) {
  const bench = join(home, "rule-tests")
  rmSync(bench, { recursive: true, force: true })
  mkdirSync(bench, { mode: 0o700 })
  return bench
}

async function runTests(dir: string, count: number): Promise<[string, string, number]> {
  while (running >= atOnce) await new Promise<void>(next => { queue.push(next) })
  running++
  try {
    const files = Array.from({ length: count }, (_, index) => join(dir, "past-" + index + ".json"))
    const run = Bun.spawn([nativeCli(), "test", "--foundation", "--json", "--cache-dir", join(dir, "answers"), "--jobs", String(count), ...files], { cwd: dir, timeout: 50_000, stdout: "pipe", stderr: "pipe" })
    return await Promise.all([new Response(run.stdout).text(), new Response(run.stderr).text(), run.exited])
  } finally {
    running--
    queue.shift()?.()
  }
}

function stage(parent: string, files: readonly [string, string][]) {
  const staging = mkdtempSync(join(parent, "part-"))
  try { for (const [name, text] of files) writeFileSync(join(staging, name), text, { mode: 0o600, flag: "wx" }) }
  catch (cause) { rmSync(staging, { recursive: true, force: true }); throw cause }
  return staging
}

function keptTests(bench: string, files: readonly [string, string][]) {
  const cli = nativeCli(), { ino, size, mtimeMs } = statSync(cli)
  const dir = join(bench, createHash("sha256").update(JSON.stringify([cli, ino, size, mtimeMs, files])).digest("hex")), known = asking.get(dir)
  if (known) return { dir, answer: known }
  const now = new Date()
  if (existsSync(dir)) utimesSync(dir, now, now)
  else renameSync(stage(bench, files), dir)
  const answer = runTests(dir, files.length - 1).finally(() => { asking.delete(dir) })
  asking.set(dir, answer)
  const old = readdirSync(bench).map(name => join(bench, name)).filter(path => !asking.has(path)).map(path => ({ path, at: statSync(path).mtimeMs })).sort((left, right) => right.at - left.at)
  for (const { path } of old.slice(Math.max(0, kept - asking.size))) rmSync(path, { recursive: true, force: true })
  return { dir, answer }
}

async function askEngine(source: string, shards: readonly Shard[], count: number, bench?: string): Promise<(string | undefined)[]> {
  const codes: (string | undefined)[] = Array.from({ length: count }, () => undefined)
  const written: [string, string][] = [["model.ts", source], ...shards.map(({ steps }, index): [string, string] => ["past-" + index + ".json", JSON.stringify({ name: "past-" + index, org: "org_demo", env: "dev", pack: { source: "./model.ts" }, steps })])]
  const own = bench ? "" : stage(tmpdir(), written), { dir: staging, answer } = bench ? keptTests(bench, written) : { dir: own, answer: runTests(own, shards.length) }
  try {
    const [output, problem] = await answer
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
    if (own) rmSync(own, { recursive: true, force: true })
  }
}

export type RuleProbe = { fields: readonly Measure[]; actions: { id: string; rules: { code: string; condition: string }[] }[] }
export type ProbeTrial = { action: string; values: Record<string, string> }

function probeSource({ fields, actions }: RuleProbe) {
  const codes = [...new Set(actions.flatMap(action => action.rules.map(rule => rule.code)))], refusal = (code: string) => "Refusal" + codes.indexOf(code)
  const typeOf = (field: Measure) => field.kind === "money" || field.kind === "decimal" ? "T.decimal(" + JSON.stringify({ scale: field.scale, lo: field.lo, hi: field.hi }) + ")"
    : field.kind === "int" ? "T.int({ lo: " + field.lo + ", hi: " + field.hi + " })" : field.kind === "bool" ? "T.bool()" : field.kind === "date" ? "T.date()" : "T.text({ maxBytes: 256 })"
  return `import { E, Norn, T } from "@norn/authoring/v2"
export const probe = Norn.domain({ namespace: "probe", version: "1.0.0", scope: ["org", "environment"], access: "probe.reader" })
export const reader = Norn.access(probe, { id: "reader", roles: ["prober"] })
${codes.map(code => `export const ${refusal(code)} = Norn.refusal(probe, { code: ${JSON.stringify(code)}, status: "precondition" })`).join("\n")}
export const Checked = Norn.object(probe, { name: "Checked", implements: ["core.Process"], properties: { id: T.text({ maxBytes: 120 }), code: T.text({ maxBytes: 120 }), label: T.text({ maxBytes: 120 }) } })
${actions.map(({ id, rules }) => `export const ${id} = Norn.action(probe, {
  id: ${JSON.stringify(id)}, access: "probe.permissions", produces: { record: Checked },
  input: { probe_id: T.text({ maxBytes: 120 }), ${fields.map(field => `${field.key}: ${typeOf(field)}`).join(", ")} },
  refusal: [${[...new Set(rules.map(rule => refusal(rule.code)))].join(", ")}],
  decide: ctx => ({ refuse: [${rules.map(rule => `Norn.refuseIf(${rule.condition}, ${refusal(rule.code)})`).join(", ")}], write: { record: { id: ctx.input.probe_id, code: ctx.input.probe_id, label: ctx.input.probe_id } } }),
})`).join("\n")}
export const permissions = Norn.access(probe, { id: "permissions", grants: { prober: [${actions.map(action => action.id).join(", ")}] } })
`
}

export async function observeRules(probe: RuleProbe, trials: readonly ProbeTrial[], bench?: string): Promise<(string | undefined)[]> {
  if (!trials.length) return []
  const shards = shardsFor(trials.length)
  for (const [number, { action, values }] of trials.entries()) {
    const { steps, owners } = shards[number % shards.length]!, record = "past-" + number
    owners.push([number, false])
    steps.push({ op: "action", actionId: "probe." + action, idempotencyKey: record, actor: { userId: "prober", roles: ["prober"] }, expect: { ok: true, assertReceipt: true },
      input: { ids: { record }, input: { probe_id: record, ...Object.fromEntries(probe.fields.map(field => [field.key, field.kind === "int" ? Number(values[field.key]) : field.kind === "bool" ? values[field.key] === "true" : values[field.key]!])) } } })
  }
  return askEngine(probeSource(probe), shards, trials.length, bench)
}
