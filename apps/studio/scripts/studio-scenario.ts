import { nativeCli } from "./native-cli.ts"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { AppDesign, AppStep, ScenarioAction } from "../exact/blueprint.ts"
import { isRecordDate, isRecordInteger, recordTextFits } from "../exact/record-model.ts"
import { modelNamespace, modelRole, recordTargets } from "../exact/blueprint.ts"
import { fieldEntry, fieldGap, fieldParts, isTyped, type FieldInput } from "../exact/record-fields.ts"
import { exclusions, namedPeople, pathTo, sampleValues } from "./studio-examples.ts"
import { trialSource, checkModel } from "./model-source.ts"

export type ScenarioPerson = { id: string; name?: string; roles: string[] }
export const actorOf = (id: string) => "user:" + id

export const controls = /[\x00-\x1f\x7f\u2028\u2029\u202a-\u202e\u2066-\u2069]/
function fail(message: string): never { throw Error(message) }

function peopleByRole(app: AppDesign, people: ScenarioPerson[]) {
  if (!Array.isArray(people) || people.length < 1 || people.length > 512) fail("Provide between 1 and 512 sample people.")
  const roleKeys = new Set(app.model.roles.map(role => role.key))
  const found = new Map<string, ScenarioPerson>()
  for (const person of people) {
    if (!person || typeof person.id !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(person.id) || controls.test(person.id))
      fail("Sample people need distinct workspace identifiers.")
    if (found.has(person.id)) fail(`Sample person ${person.id} appears more than once.`)
    if (!Array.isArray(person.roles) || new Set(person.roles).size !== person.roles.length || person.roles.some(role => !roleKeys.has(role)))
      fail(`Sample person ${person.id} has a role that is not defined by this app.`)
    found.set(person.id, { id: person.id, roles: person.roles })
  }
  return found
}

function has(person: ScenarioPerson, role: string) { return person.roles.includes(role) }

function choose(people: Map<string, ScenarioPerson>, role: string, excluded: Set<string> = new Set()) {
  return [...people.values()].find(person => has(person, role) && !excluded.has(person.id)) ?? null
}

export function sampleScenario(app: AppDesign, people: ScenarioPerson[], target?: AppStep): ScenarioAction[] {
  checkModel(app)
  const named = namedPeople(app, ["create", "edit", ...app.model.steps.map(step => step.key)])
  if (!named.length) return scenarioWith(app, people, target)
  let first: unknown
  for (let at = 0; at < Math.min(people.length ** named.length, 256); at++) {
    const chosen = Object.fromEntries(named.map((field, index) => [field, actorOf(people[Math.floor(at / people.length ** index) % people.length]!.id)]))
    try { return scenarioWith(app, people, target, chosen) } catch (error) { first ??= error }
  }
  throw first
}

function scenarioWith(app: AppDesign, people: ScenarioPerson[], target?: AppStep, named: Readonly<Record<string, string>> = {}): ScenarioAction[] {
  const byId = peopleByRole(app, people)
  const creates = app.model.roles.filter(role => role.create)
  const edits = app.model.roles.filter(role => role.edit)
  const path = pathTo(app,target)
  const actions = path.map(step => step.key), everyone = [...byId.keys()]
  const values = sampleValues(app,["create",...actions],undefined,false,{},named)
  const barred = exclusions(app,"create",values,"","",everyone)
  const creatorRole = creates.find(role => edits.some(edit => edit.key === role.key && choose(byId, role.key, barred))) ??
    creates.find(role => choose(byId, role.key, barred))
  if (!creatorRole) fail("Assign a sample person to a role that can create records.")
  const creator = choose(byId,creatorRole.key,barred)!
  const scenario: ScenarioAction[] = [{
    action:"create",user:creator.id,expect:"ok",values:{reference:"studio-sample-1",...values},
  }]
  let revision = 1
  let updater = creator.id
  let current = values
  if (!target && edits.some(role => choose(byId,role.key))) {
    current = sampleValues(app,["edit",...actions],undefined,false,{},named)
    const excluded = exclusions(app,"edit",current,creator.id,creator.id,everyone)
    const editor = edits.map(role => choose(byId,role.key,excluded)).find(Boolean)
    if (!editor) fail("Assign a second editor to exercise independent changes.")
    scenario.push({action:"edit",user:editor.id,expect:"ok",values:{previous:String(revision),...current}})
    revision++
    updater = editor.id
  }
  for (const step of path) {
    const excluded = exclusions(app,step.key,current,creator.id,updater,everyone)
    const actor = choose(byId,step.role,excluded)
    if (!actor) fail("Assign " + step.role + " to " + (excluded.size ? "another person" : "a person") + " to exercise " + step.label + ".")
    scenario.push({action:step.key,user:actor.id,expect:"ok",values:{previous:String(revision)}})
    revision++
    updater = actor.id
  }
  return scenario
}

export function nativeInput(app: AppDesign, action: string, values: Record<string, string>, recordId: string, mode: "scenario" | "decision" = "scenario") {
  const fields = new Map(app.model.fields.map(field => [field.key, field]))
  const step = app.model.steps.find(item => item.key === action)
  const allowed = action === "create" ? ["reference", ...fields.keys()]
    : action === "edit" ? ["previous", ...fields.keys()] : step ? ["previous"] : null
  if (!allowed) fail(`Unknown model action ${action}.`)
  if (!values || typeof values !== "object" || Array.isArray(values)) fail(`Values for ${action} must be a field map.`)
  const missing = allowed.filter(key => !Object.hasOwn(values, key))
  const extra = Object.keys(values).filter(key => !allowed.includes(key))
  if (missing.length || extra.length) fail(`Values for ${action} must contain exactly ${allowed.join(", ")}${missing.length ? `; missing ${missing.join(", ")}` : ""}${extra.length ? `; remove ${extra.join(", ")}` : ""}.`)
  const input: Record<string, FieldInput> = {}
  for (const [key, raw] of Object.entries(values)) {
    if (typeof raw !== "string") fail(`Value ${key} for ${action} must be text.`)
    if (key === "reference") {
      if (!raw.trim() || !recordTextFits(raw) || controls.test(raw)) fail("Enter a reference with readable text up to 120 bytes.")
      input[key] = raw
    } else if (key === "previous") {
      if (!/^[1-9]\d*$/.test(raw) || Number(raw) > 2000000000) fail("Previous revision must be a positive whole number.")
      input[key] = Number(raw)
    } else {
      const field = fields.get(key)!
      if (isTyped(field)) {
        const unanswered = mode === "decision" && !raw.trim() && field.required && field.kind !== "money", gap = unanswered ? "" : fieldGap(field, raw)
        if (gap) fail(gap + ".")
        Object.assign(input, unanswered ? { [fieldParts(field)[0]!.name]: field.many ? [] : "" } : fieldEntry(field, raw))
      } else if (field.kind === "text") {
        if (!recordTextFits(raw) || controls.test(raw) || (mode === "scenario" && field.required && !raw.trim())) fail(`Enter a valid value for ${field.label}.`)
        input[key] = raw
      } else if (field.kind === "int") {
        if (!isRecordInteger(raw)) fail(`Enter a whole number for ${field.label}.`)
        input[key] = Number(raw)
      } else if (field.kind === "bool") {
        if (raw !== "true" && raw !== "false") fail(`Enter true or false for ${field.label}.`)
        input[key] = raw === "true"
      } else {
        if (!isRecordDate(raw)) fail(`Enter a real YYYY-MM-DD date for ${field.label}.`)
        input[key] = raw
      }
    }
  }
  return { ids: recordTargets(app,recordId,Number(input.previous ?? 0)), input }
}

export function explainDecision(app:AppDesign, code:string) {
  const builtins = new Map([
    ["action.permission_denied","The selected person does not have the role for this action."],
    ["independent_step","The reviewer must be different from the creator and last editor."],
    ["route_condition","These values do not match the conditions for this route."],
    ["missing_field","A required field has no value."],
    ["edit_locked","Editing is only available in the initial stage."],
    ["wrong_stage","The record has not reached the required stage."],
    ["revision_exhausted","This record has reached its revision limit."],
    ["stale_revision","The record has a different revision."],
  ])
  const prefix = modelNamespace(app)+"."
  const key = code.startsWith(prefix) ? code.slice(prefix.length) : code
  return app.model.rules.find(rule=>rule.key===key)?.label ?? builtins.get(key) ?? "Check the action and its input."
}

export function runScenario(app: AppDesign, cases: ScenarioAction[], people: ScenarioPerson[]): string[] {
  checkModel(app)
  const byId = peopleByRole(app, people)
  if (!Array.isArray(cases) || cases.length < 1 || cases.length > 64) fail("Provide between 1 and 64 scenario actions.")
  const namespace = modelNamespace(app)
  const rules = new Set(app.model.rules.map(rule => `${namespace}.${rule.key}`))
  const builtin = new Set(["stale_revision", "wrong_stage", "edit_locked", "revision_exhausted", "independent_step", "missing_field", "route_condition"]
    .map(code => `${namespace}.${code}`))
  const actions = new Set(["create", "edit", ...app.model.steps.map(step => step.key)])
  const nativeSteps: unknown[] = []
  let activeRecord: string | null = null
  for (const [index, item] of cases.entries()) {
    if (!item || !actions.has(item.action)) fail(`Scenario step ${index + 1} names an action that does not exist in this app.`)
    const person = byId.get(item.user)
    if (!person) fail(`Scenario step ${index + 1} refers to an unknown sample person.`)
    if (item.expect !== "ok" && item.expect !== "denied" && !rules.has(item.expect) && !builtin.has(item.expect))
      fail(`Scenario step ${index + 1} must expect ok, denied or a refusal code from this model.`)
    if (item.action !== "create" && !activeRecord) fail(`Scenario step ${index + 1} needs a successful create before ${item.action}.`)
    const recordId: string = item.action === "create" ? item.values?.reference ?? "" : activeRecord!
    const actionId = `${namespace}.${item.action}`
    const expectedRefusal = item.expect === "denied" ? "action.permission_denied" : item.expect === "ok" ? undefined : item.expect
    const idempotencyKey = `studio-step-${index + 1}`
    const roles = person.roles.map(role => modelRole(app, role))
    nativeSteps.push({
      op: "action", actionId, idempotencyKey,
      actor: { userId: actorOf(person.id), roles },
      input: nativeInput(app, item.action, item.values, recordId),
      expect: expectedRefusal ? { refusalCode: expectedRefusal } : { ok: true, assertReceipt: true },
    })
    if (item.action === "create" && item.expect === "ok") {
      if (activeRecord) fail("A scenario can create one active record at a time.")
      activeRecord = recordId
    }
  }

  const staging = mkdtempSync(join(tmpdir(), "norn-scenario-"))
  try {
    writeFileSync(join(staging, "model.ts"), trialSource(app), { mode: 0o600, flag: "wx" })
    writeFileSync(join(staging, "scenario.json"), JSON.stringify({
      name: `studio-${app.id}-scenario`, org: "org_demo", env: "dev",
      pack: { source: "./model.ts" }, steps: nativeSteps,
    }), { mode: 0o600, flag: "wx" })
    const binary = nativeCli()
    const result = Bun.spawnSync([binary, "test", "--foundation", "--json", join(staging, "scenario.json")], {
      cwd: staging, timeout: 30_000,
    })
    const stdout = result.stdout.toString()
    const stderr = result.stderr.toString()
    if (result.exitCode !== 0) fail(`Native scenario failed: ${(stderr || stdout).replaceAll(staging, "scratch").trim().slice(0, 1000)}`)
    let report: { ok?: boolean; scenarios?: { passed?: boolean; steps?: { passed?: boolean; step?: number }[] }[] }
    try { report = JSON.parse(stdout) }
    catch { return fail("Native scenario returned invalid JSON output.") }
    const scenario = report.scenarios?.[0]
    if (report.ok !== true || !scenario?.passed || scenario.steps?.length !== cases.length || scenario.steps.some(step => !step.passed))
      fail("Native scenario did not confirm every expected result.")
    return cases.map((item,index)=>{
      const action=item.action==="create" ? "Create" : item.action==="edit" ? "Edit" : app.model.steps.find(step=>step.key===item.action)!.label
      const actor=people.find(person=>person.id===item.user)?.name ?? item.user
      const outcome=item.expect==="ok" ? "Allowed" : item.expect==="denied" ? "Permission denied" : "Refused · "+explainDecision(app,item.expect)
      return [String(index+1)+". "+action,actor,outcome].join(" · ")
    })
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
}
