import type { AppDesign, AppStep, Comparison } from "./blueprint.ts"
import type { GraphCard, GraphFact, GraphFork, GraphInput, GraphLink } from "./graph.ts"
import { stageLabel } from "./record-model.ts"

const symbols: Record<Comparison["operator"], string> = { eq: "=", ne: "≠", gt: ">", ge: "≥", lt: "<", le: "≤", present: "≠ ∅" }

function clause(app: AppDesign, test: Comparison) {
  const field = app.model.fields.find(item => item.key === test.field)
  const value = field?.kind === "bool" ? (test.value === "true" ? "Yes" : "No") : test.value
  return [field?.label ?? stageLabel(test.field), symbols[test.operator], test.operator === "present" ? "" : value].filter(Boolean).join(" ")
}

function facts(app: AppDesign, step?: AppStep): GraphFact[] {
  const { roles, rules, initial } = app.model
  const fact = (label: string, value: string, next = ""): GraphFact => ({ label, value, next })
  const active = rules.filter(rule => rule.on === "all" || rule.on === (step?.key ?? "create"))
  const checks = active.length === 1 ? [fact("Rule", active[0]!.label)] : active.length ? [fact("Rules", String(active.length))] : []
  if (!step) return [fact("Who", roles.filter(item => item.create).map(item => item.label).join(", ") || "—"), fact("Status", stageLabel(initial)), ...checks]
  const when = step.when ?? []
  return [
    fact("Who", step.role ? roles.find(item => item.key === step.role)?.label ?? stageLabel(step.role) : "—"),
    fact("Status", stageLabel(step.from), step.to ? stageLabel(step.to) : "…"),
    ...(step.independent ? [fact("Requester", "Excluded")] : []),
    ...(when.length === 1 ? [fact("Only if", clause(app, when[0]!))] : when.length ? [fact("Conditions", String(when.length))] : []),
    ...checks,
  ]
}

export function workflowGraph(app: AppDesign, editable: boolean, draft?: { step: AppStep; id: string }): GraphInput {
  const { steps, initial } = app.model
  const idOf = (step: AppStep) => step === draft?.step ? draft.id : step.key
  const cards: GraphCard[] = [], links: GraphLink[] = [], forks: GraphFork[] = []
  const seen = new Set<string>()
  const link = (id: string, from: string, to: string, rest: Partial<GraphLink> = {}): GraphLink => ({ id, from, to, label: "", insert: "", insertLabel: "", tone: "", dashed: false, ...rest })
  const pill = (id: string, rest: Partial<GraphCard>): GraphCard => ({ id, form: "pill", tone: "neutral", icon: "", title: "", lead: "", tag: "", facts: [], press: "", foot: "", footValue: "", footPress: "", ...rest })

  function visit(id: string, stage: string, name: string, trail: string[], step?: AppStep) {
    const fresh = step !== undefined && step === draft?.step
    cards.push({
      id, form: fresh ? "open" : "card", tone: !step ? "sky" : fresh ? "neutral" : step.independent ? "violet" : "indigo", icon: "", title: name, lead: "",
      tag: !step ? "Start" : fresh ? "" : step.independent ? "Approval" : "Step", facts: facts(app, step), press: id,
      foot: step ? "If refused, stays in" : "If refused, nothing is saved", footValue: step ? stageLabel(step.from) : "", footPress: "refused/" + id,
    })
    const leaving = steps.filter(entry => entry.from === stage).sort((a, b) => Number(trail.includes(a.to) || a.to === stage) - Number(trail.includes(b.to) || b.to === stage))
    if (!stage || seen.has(stage) || !leaving.length) {
      const kind = !stage ? "open" : trail.includes(stage) ? "back" : seen.has(stage) ? "joins" : "final"
      cards.push(pill("end/" + id, kind === "open" ? { form: "open", lead: "Choose where it goes" } :
        { tone: kind === "final" ? "emerald" : "amber", icon: kind === "final" ? "checkmark" : kind === "back" ? "history" : "link", lead: kind === "back" ? "Back to" : kind === "joins" ? "Continues in" : "", title: stageLabel(stage), press: "path/" + stage }))
      links.push(link("out/" + id, id, "end/" + id, editable && !fresh && step ? { insert: "insert/" + id, insertLabel: name } : {}))
      if (kind === "final" && editable) {
        cards.push(pill("more/" + id, { form: "open", icon: "plus", tag: "Add step", press: "path/" + stage }))
        links.push(link("more/" + id, "end/" + id, "more/" + id, { tone: "neutral", dashed: true }))
      }
      return
    }
    seen.add(stage)
    const split = leaving.length > 1, only = leaving[0]!
    forks.push({ from: id, label: stageLabel(stage), press: "path/" + stage, insert: editable && !fresh && (split || only !== draft?.step) ? "insert/" + id : "", insertLabel: name })
    for (const next of leaving) {
      links.push(link("in/" + idOf(next), id, idOf(next), editable && split && next !== draft?.step ? { insert: "before/" + next.key, insertLabel: next.label } : {}))
      visit(idOf(next), next.to, next.label || "New step", [...trail, stage], next)
    }
  }
  visit("@", initial, "New record", [])
  for (const step of steps) if (!seen.has(step.from)) {
    seen.add(step.from)
    visit(idOf(step), step.to, step.label, [step.from], step)
  }
  return { cards, links, forks }
}
