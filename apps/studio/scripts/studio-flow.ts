import type { AppDesign, AppField, AppStep, DecisionCase, ScenarioAction } from "../exact/blueprint.ts"
import { workflowGraph } from "../exact/workflow-graph.ts"
import { workflowDiagnostics } from "../exact/flow-graph.ts"
import type { TraceStep } from "../exact/studio-view.ts"
import { isTyped, sampleText, typedText } from "../exact/record-fields.ts"
import { stageLabel } from "../exact/record-model.ts"
import { hash } from "./screen-admission.ts"
import { decisionRows } from "./studio-decisions.ts"
import { namedPeople, pathTo, sampleValues } from "./studio-examples.ts"
import { objectGrants } from "./studio-permissions.ts"
import { actorOf, explainDecision, sampleScenario } from "./studio-scenario.ts"
import { stepConditions } from "./studio-rules.ts"
import { observeCases, type Observed } from "./studio-trace.ts"
import { bool, choice, directions, entry, fieldValue, keyFor, option, yesNo, type Active, type Form, type Result, type Values } from "./studio-form.ts"

export type RecordCase = (key: string, state: "matched" | "changed" | "unavailable") => void
export const reference = "decision-sample"
const stagesOf = ({ model }: AppDesign) => [...new Set([model.initial, ...model.steps.flatMap(step => [step.from, step.to])])]

function free(base: string, taken: readonly string[]) {
  const root = base.slice(0, 24).replace(/_+$/, "")
  let key = root
  for (let next = 2; taken.includes(key); next++) key = root.slice(0, 23 - String(next).length) + "_" + next
  return key
}

export function participants({ app, project, people }: Active) {
  const grants = objectGrants(project)
  return people.map(person => ({ id: person.id, name: person.name, roles: grants.filter(grant => grant.source === app.source && grant.user === person.id).map(grant => grant.role) }))
}

type Slot = { from: string; to: string; fresh: "from" | "to" | ""; settle: (stage: string) => void }
function slotFor(app: AppDesign, item: string): Slot | undefined {
  const { steps, initial } = app.model
  const [place, key = ""] = item.split("/")
  const waiting = () => free("waiting", stagesOf(app))
  if (item === "+") return { from: initial, to: "", fresh: "", settle: () => {} }
  if (place === "path" && stagesOf(app).includes(key)) return { from: key, to: "", fresh: "", settle: () => {} }
  if (item === "insert/@") return { from: initial, to: waiting(), fresh: "to", settle: stage => { for (const step of steps) if (step.from === initial) step.from = stage } }
  const step = steps.find(entry => entry.key === key)
  if (step && place === "insert") return { from: waiting(), to: step.to, fresh: "from", settle: stage => { step.to = stage } }
  if (step && place === "before") return { from: step.from, to: waiting(), fresh: "to", settle: stage => { step.from = stage } }
}

function chooseStage(app: AppDesign, text: string) {
  if (stagesOf(app).includes(text)) return text
  const known = stagesOf(app).find(stage => stageLabel(stage).toLowerCase() === text.toLowerCase())
  const key = known ?? keyFor(text).replace(/^\d/, "stage_$&").slice(0, 24)
  if (!key) throw Error("Choose where the record goes, or name a new stage in Latin letters.")
  return key
}

export function startingPeople(ctx: Active, target: AppStep | undefined) {
  const people = participants(ctx), chosen = new Map<string, string>()
  try { for (const item of sampleScenario(ctx.app, people, target)) chosen.set(item.action, item.user) } catch {}
  const able = (roles: string[]) => people.find(person => person.roles.some(role => roles.includes(role)))?.id ?? people[0]?.id ?? ""
  return (action: string, role?: string) => chosen.get(action) ?? able(role ? [role] : ctx.app.model.roles.filter(item => item.create).map(item => item.key))
}

export function startingValues(ctx: Active, actions: string[]) {
  const { app } = ctx, { fields } = app.model
  const members = participants(ctx).map(person => person.id), chosen: Record<string, string> = {}
  if (namedPeople(app, app.model.steps.map(step => step.key).concat("create", "edit")).length) try { Object.assign(chosen, sampleScenario(app, participants(ctx), app.model.steps.find(step => step.key === actions.at(-1)))[0]!.values) } catch {}
  const values = Object.fromEntries(fields.map(field => [field.key, chosen[field.key] ?? sampleText(field)]))
  try { if (!Object.keys(chosen).length) Object.assign(values, sampleValues(app, actions)) } catch {}
  for (const field of fields) if (field.kind === "person" && !members.includes(values[field.key]!.replace(/^user:/, ""))) values[field.key] = field.required && members.length ? actorOf(members[0]!) : ""
  return values
}

export function sampleField(f: Form, people: readonly { id: string; name: string }[], key: string, field: AppField, value: string) {
  if (field.kind === "bool") f.select(key, field.label, yesNo.map(({ id, label }) => choice(id === "yes" ? "true" : "false", label)), value)
  else if (field.kind === "person") f.select(key, field.label, [choice("", "No one"), ...people.map(person => choice(actorOf(person.id), person.name))], value)
  else f.field(key, field.label, value, [], field.kind === "date" ? "YYYY-MM-DD" : field.kind === "money" ? (field.currency || "500 USD") : field.kind === "link" ? "Record ID" : "")
}

export function traceFields(f: Form, ctx: Active, target: AppStep | undefined) {
  const { app } = ctx, { steps, fields } = app.model
  if (steps.length) f.select("try.through", "Run through", steps.map(option), target?.key ?? steps.at(-1)!.key)
  const path = target ? pathOr(app, target) : []
  const values = startingValues(ctx, ["create", ...path.map(step => step.key)])
  for (const field of fields) sampleField(f, ctx.people, "try.value." + field.key, field, values[field.key]!)
  const who = startingPeople(ctx, target)
  const options = ctx.people.map(person => choice(person.id, person.name))
  if (!options.length) return
  f.select("try.who.create", "New record", options, who("create"))
  for (const step of steps) f.select("try.who." + step.key, step.label, options, who(step.key, step.role))
}

function pathOr(app: AppDesign, target: AppStep) {
  try { return pathTo(app, target) } catch { return [target] }
}

export function casesFor(ctx: Active, values: Values, target: AppStep | undefined): ScenarioAction[] {
  const { app } = ctx, who = startingPeople(ctx, target)
  const path = target ? pathTo(app, target) : []
  const entered = Object.fromEntries(app.model.fields.map(field => [field.key, values["try.value." + field.key] ?? ""]))
  return [
    { action: "create", user: values["try.who.create"] ?? who("create"), expect: "ok", values: { reference, ...entered } },
    ...path.map((step, index) => ({ action: step.key, user: values["try.who." + step.key] ?? who(step.key, step.role), expect: "ok", values: { previous: String(index + 1) } })),
  ]
}

export function traceRows(ctx: Active, actions: ScenarioAction[], observed: Observed[]): TraceStep[] {
  const { app } = ctx, { model } = app
  const values = actions[0]!.values
  return actions.map((item, index) => {
    const step = model.steps.find(entry => entry.key === item.action)
    const { outcome, code } = observed[index]!
    const rule = model.rules.find(entry => code.endsWith("." + entry.key))
    return {
      id: step?.key ?? "@", label: step?.label ?? "New record", person: ctx.people.find(person => person.id === item.user)?.name ?? item.user,
      role: step ? model.roles.find(role => role.key === step.role)?.label ?? "" : "", outcome, code: code.split(".").at(-1) ?? "", rule: rule?.key ?? "", reason: code ? explainDecision(app, code) : "",
      from: step ? stageLabel(step.from) : "", to: stageLabel(step?.to ?? model.initial), before: String(index), version: String(index + 1),
      values: step ? [] : model.fields.map(field => ({ label: field.label, value: field.kind === "bool" ? (values[field.key] === "true" ? "Yes" : "No") : isTyped(field) ? typedText(field, values[field.key], { person: id => ctx.people.find(person => actorOf(person.id) === id)?.name ?? "" }) : values[field.key] ?? "" })),
    }
  })
}

export function expectation(app: AppDesign, test: DecisionCase) {
  const code = test.steps.at(-1)!.expect
  return code === "ok" ? "Allowed" : "Refused · " + explainDecision(app, code)
}

export function replayCases(ctx: Active, tests: DecisionCase[], record: RecordCase): Result {
  const { app } = ctx
  const people = participants(ctx)
  const results = observeCases(app, tests.map(test => test.steps), people)
  let passed = 0
  const checks = tests.map((test, index) => {
    const stop = results[index]!.find(step => step.outcome === "refused"), last = results[index]!.at(-1)!
    const expected = test.steps.at(-1)!.expect
    const early = !!stop && last.outcome === "waiting"
    const matched = !early && (stop?.code ?? "ok") === expected
    if (matched) passed++
    record(test.key, matched ? "matched" : "changed")
    return entry("case/" + test.key, test.label, stop ? "Refused · " + explainDecision(app, stop.code) : "Allowed", matched ? "Matched" : "Changed")
  })
  return { readOnly: true, checks, outcome: passed === tests.length ? "matched" : "changed", message: "" }
}

export function keepCase(ctx: Active, actions: ScenarioAction[], observed: Observed[], label: string) {
  const { app } = ctx
  const stop = observed.findIndex(step => step.outcome === "refused")
  const steps = stop < 0 ? actions : actions.slice(0, stop + 1)
  steps.at(-1)!.expect = stop < 0 ? "ok" : observed[stop]!.code
  const key = hash(steps).slice(0, 20)
  app.examples ??= []
  if (!app.examples.some(test => test.key === key)) app.examples.push({ key, label: label.slice(0, 96), steps })
}

export function modelWorkflow(f: Form, ctx: Active, record: RecordCase) {
  const { app, editor } = ctx
  const { steps, initial, roles } = app.model
  const stages = stagesOf(app)
  const slot = editor.assign ? slotFor(app, f.panel.item) : undefined
  const chosen = f.panel.item
  const key = f.list("Workflow", "", "Path", [
    entry("@", "New record", stageLabel(initial)), ...steps.map(step => entry(step.key, step.label, stageLabel(step.from) + " → " + stageLabel(step.to))),
    ...(slot ? [entry(chosen, "New step")] : []),
  ], steps[0]?.key)
  const step = steps.find(item => item.key === key)
  const draft: AppStep | undefined = slot && { key: "studio_draft", label: "", from: slot.from, to: slot.to, role: "", independent: false }
  const drawn = structuredClone(app)
  if (slot && draft) {
    slotFor(drawn, chosen)?.settle(slot.fresh === "from" ? slot.from : slot.to)
    drawn.model.steps.push(draft)
  }
  f.panel.path = workflowGraph(drawn, editor.assign && !f.panel.stale, draft && { step: draft, id: chosen })
  f.panel.cases = (app.examples ?? []).map(test => entry("case/" + test.key, test.label, expectation(app, test)))
  let prepare = (_: Values): AppStep | undefined => undefined

  if (key === "@") {
    f.heading("New record")
    if (editor.assign) {
      f.field("initial", "Records start in", stageLabel(initial))
      if (!app.history) f.select("history", "Keep a timeline of every step", yesNo, "no", "Records changes from now on. Earlier steps cannot be added later.")
      f.action("save", "Save start", v => {
        const next = chooseStage(app, fieldValue(v, "initial"))
        if (next !== initial && stages.includes(next)) throw Error("Another stage already has this name.")
        for (const item of steps) {
          if (item.from === initial) item.from = next
          if (item.to === initial) item.to = next
        }
        if (v.history === "yes") app.history = true
        app.model.initial = next
        return {}
      })
    }
    f.panel.decisions = decisionRows(app, "create")
  } else {
    f.heading(step?.label ?? "New step")
    if (slot && chosen.startsWith("path/")) f.note(...workflowDiagnostics(app, slot.from).filter(note => !note.startsWith("No outgoing")))
    f.field("label", "Step name", step?.label)
    if (!step) f.field("key", "Step key")
    if (slot?.fresh === "from") f.field("from", "From stage", stageLabel(slot.from))
    else f.select("from", "From stage", (slot ? [slot.from] : stages).map(stage => choice(stage, stageLabel(stage))), step?.from ?? slot?.from)
    if (slot?.fresh === "from") f.select("to", "Next stage", [choice(slot.to, stageLabel(slot.to))])
    else f.field("to", "Next stage", step?.to ?? (slot?.to ? stageLabel(slot.to) : ""))
    f.select("role", "Who can run this step", roles.map(option), step?.role)
    f.select("independent", "Require a different person", yesNo, bool(step?.independent))
    f.select("task", "Show this step as a task", yesNo, bool(step?.task !== false))
    if (!ctx.objectOnly) f.select("after", "After completion", directions, step ? app.destinations[app.source + "." + step.key] ?? "record" : undefined)
    const when = stepConditions(f, app.model.fields, step?.when)
    if (step) f.panel.decisions = decisionRows(app, step.key)
    if (!editor.assign) f.note("Changing duties requires access management permission.")
    else {
      prepare = v => {
        const taken = steps.map(item => item.key), label = fieldValue(v, "label")
        const next = step?.key ?? (v.key || free(keyFor(label).replace(/^\d/, "step_$&") || "step", ["create", "edit", ...taken]))
        const from = chooseStage(app, fieldValue(v, "from")), to = chooseStage(app, fieldValue(v, "to"))
        if (slot?.fresh) {
          const stage = slot.fresh === "from" ? from : to
          if (stages.includes(stage)) throw Error("Give the new stage a name no other stage has.")
          slot.settle(stage)
        }
        const guards = when(v)
        const saved: AppStep = { key: next, ...(fieldValue(v, "task") === "no" ? { task: false } : {}), ...(guards.length ? { when: guards } : {}), label, from, to, role: fieldValue(v, "role"), independent: fieldValue(v, "independent") === "yes" }
        if (!ctx.objectOnly) {
          if (fieldValue(v, "after") === "queue") app.destinations[app.source + "." + next] = "queue"
          else delete app.destinations[app.source + "." + next]
        }
        if (step) steps[steps.indexOf(step)] = saved
        else steps.push(saved)
        return saved
      }
      f.action("save", step ? "Save step" : "Add step", v => ({ item: prepare(v)!.key }))
      if (step) {
        f.action("remove", "Remove step", () => {
          steps.splice(steps.indexOf(step), 1)
          for (const page of ctx.project.apps) if (page.source === app.source) delete page.destinations[app.source + "." + step.key]
          return { item: "", message: "Removed from draft." }
        }, "danger")
      }
    }
  }
  traceFields(f, ctx, step)
  const follow = (v: Values) => {
    const edited = v.label ? prepare(v) : undefined
    const target = steps.find(item => item.key === (slot && edited ? edited.key : v["try.through"]))
    const actions = casesFor(ctx, v, target)
    const [observed] = observeCases(app, [actions], participants(ctx))
    return { actions, observed: observed!, target }
  }
  f.action("trace", "Run", v => {
    const { actions, observed } = follow(v)
    return { readOnly: true, message: "", outcome: observed.some(item => item.outcome === "refused") ? "blocked" : "allowed", trace: traceRows(ctx, actions, observed) }
  }, "quiet")
  if (editor.assign) f.action("keep", "Save as test", v => {
    const target = steps.find(item => item.key === v["try.through"])
    const actions = casesFor(ctx, v, target)
    const [observed] = observeCases(app, [actions], participants(ctx))
    keepCase(ctx, actions, observed!, (target?.label ?? "New record") + " · " + (ctx.people.find(person => person.id === actions.at(-1)!.user)?.name ?? ""))
    return { item: chosen, message: "" }
  }, "quiet")
  if (app.examples?.length) f.action("cases", "Run saved tests", () => replayCases(ctx, app.examples!, record), "quiet")
}
