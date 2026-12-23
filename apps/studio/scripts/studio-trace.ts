import { createHash } from "node:crypto"
import { mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs"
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

export async function observePast(design: AppDesign, trials: PastTrial[], bench?: Bench): Promise<(string | undefined)[]> {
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

export type Bench = { dir: string; background: boolean }
type Ran = { output: string; problem: string; stopped: boolean }
type Job = { benches: Bench[]; begin: () => void }

const kept = 200, atOnce = 2, patience = 4
const asking = new Map<string, { benches: Bench[]; answer: Promise<Ran> }>(), waiting: Job[] = []
const running = { all: 0, background: 0 }
const urgent = ({ benches }: Pick<Job, "benches">) => !benches.length || benches.some(bench => !bench.background)

export const testsWaiting = () => waiting.length > 0
export const inBackground = <Source extends { bench?: Bench }>(source: Source): Source => source.bench ? { ...source, bench: { ...source.bench, background: true } } : source

export function hurry(bench: Bench) {
  bench.background = false
  startWaiting()
}

export function openBench(home: string) {
  const dir = join(home, "rule-tests")
  rmSync(dir, { recursive: true, force: true })
  mkdirSync(dir, { recursive: true, mode: 0o700 })
  return dir
}

function startWaiting() {
  while (running.all < atOnce) {
    const at = waiting.findIndex(urgent), next = at >= 0 ? at : running.background || !waiting.length ? -1 : 0
    if (next < 0) return
    waiting.splice(next, 1)[0]!.begin()
  }
}

function inTurn(benches: Bench[], work: () => Promise<Ran>): Promise<Ran> {
  return new Promise((done, failed) => {
    waiting.push({ benches, begin: () => {
      const background = Number(!urgent({ benches }))
      running.all++
      running.background += background
      work().then(done, failed).finally(() => {
        running.all--
        running.background -= background
        startWaiting()
      })
    } })
    startWaiting()
  })
}

async function runTests(dir: string, count: number, cache: string): Promise<Ran> {
  const files = Array.from({ length: count }, (_, index) => join(dir, "past-" + index + ".json"))
  const run = Bun.spawn([nativeCli(), "test", "--foundation", "--json", "--cache-dir", cache, "--jobs", String(count), ...files], { cwd: dir, env: { ...process.env, MALLOC_ARENA_MAX: undefined }, timeout: 50_000, stdout: "pipe", stderr: "pipe" })
  const [output, problem] = await Promise.all([new Response(run.stdout).text(), new Response(run.stderr).text(), run.exited])
  return { output, problem, stopped: run.signalCode !== null }
}

function stage(parent: string, files: readonly [string, string][]) {
  const staging = mkdtempSync(join(parent, "part-"))
  try { for (const [name, text] of files) writeFileSync(join(staging, name), text, { mode: 0o600, flag: "wx" }) }
  catch (cause) { rmSync(staging, { recursive: true, force: true }); throw cause }
  return staging
}

function tidy(dir: string, cache: string) {
  try {
    rmSync(dir, { recursive: true, force: true })
    const answers = readdirSync(cache, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile()).map(entry => join(entry.parentPath, entry.name)).map(path => ({ path, at: statSync(path, { throwIfNoEntry: false })?.mtimeMs ?? 0 })).sort((left, right) => right.at - left.at)
    for (const { path } of answers.slice(kept)) rmSync(path, { force: true })
  } catch (cause) { console.error("Could not clear a rule test: " + (cause instanceof Error ? cause.message : String(cause))) }
}

async function askKept(bench: Bench, files: readonly [string, string][], again = true): Promise<Ran & { dir: string }> {
  const cli = nativeCli(), { ino, size, mtimeMs } = statSync(cli), cache = join(bench.dir, "answers")
  const dir = join(bench.dir, createHash("sha256").update(JSON.stringify([cli, ino, size, mtimeMs, files])).digest("hex")), known = asking.get(dir)
  if (known) {
    known.benches.push(bench)
    startWaiting()
    const ran = await known.answer
    return ran.stopped && again ? askKept(bench, files, false) : { ...ran, dir }
  }
  if (bench.background && (waiting.some(urgent) || waiting.length >= patience)) throw Error("The engine is busy with other tests.")
  const benches = [bench], answer = inTurn(benches, async () => {
    await null
    try {
      mkdirSync(cache, { recursive: true, mode: 0o700 })
      rmSync(dir, { recursive: true, force: true })
      renameSync(stage(bench.dir, files), dir)
      return await runTests(dir, files.length - 1, cache)
    } finally {
      asking.delete(dir)
      tidy(dir, cache)
    }
  })
  asking.set(dir, { benches, answer })
  return { ...await answer, dir }
}

async function askOnce(files: readonly [string, string][]): Promise<Ran & { dir: string }> {
  const dir = stage(tmpdir(), files)
  try { return { ...await inTurn([], () => runTests(dir, files.length - 1, join(dir, "answers"))), dir } }
  finally { rmSync(dir, { recursive: true, force: true }) }
}

async function askEngine(source: string, shards: readonly Shard[], count: number, bench?: Bench): Promise<(string | undefined)[]> {
  const codes: (string | undefined)[] = Array.from({ length: count }, () => undefined)
  const written: [string, string][] = [["model.ts", source], ...shards.map(({ steps }, index): [string, string] => ["past-" + index + ".json", JSON.stringify({ name: "past-" + index, org: "org_demo", env: "dev", pack: { source: "./model.ts" }, steps })])]
  const { output, problem, dir } = bench ? await askKept(bench, written) : await askOnce(written)
  const clean = (text: string) => text.replaceAll(dir, "draft").trim().slice(0, 600)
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

export async function observeRules(probe: RuleProbe, trials: readonly ProbeTrial[], bench?: Bench): Promise<(string | undefined)[]> {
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
