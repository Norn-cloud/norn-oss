import type { AppDesign, DataStep, FieldMap } from "./blueprint.ts"
import { fact, link, pill, type GraphCard, type GraphInput, type GraphLink } from "./graph.ts"
import { pipelineTrace } from "./pipeline.ts"
import { enforcedRules, stageLabel } from "./record-model.ts"
import { clause } from "./workflow-graph.ts"

const transforms: Record<FieldMap["transform"], string> = { copy: "", trim: "Trim spaces", upper: "Uppercase", lower: "Lowercase", constant: "Fixed value" }
const operations: Record<DataStep["operation"], string> = {
  trim: "Trim spaces", upper: "Uppercase", lower: "Lowercase", replace: "Replace", prefix: "Add a prefix", suffix: "Add a suffix",
  require: "Require value", reject: "Reject value", copy: "Copy field",
}
const shown = (value: unknown) => value === "" || value === undefined || value === null ? "—" : typeof value === "boolean" ? (value ? "Yes" : "No") : String(value).slice(0, 24)

export function dataGraph(app: AppDesign, origin?: AppDesign): GraphInput {
  const flow = app.pipeline!, feed = app.feed, steps = flow.steps ?? []
  const rows = app.sampleCsv ? pipelineTrace(app, app.sampleCsv).rows : []
  const named = (key: string) => app.model.fields.find(field => field.key === key)?.label ?? stageLabel(key)
  const card = (id: string, rest: Partial<GraphCard>): GraphCard => ({ ...pill(id, { form: "card", press: id }), ...rest })
  const cards: GraphCard[] = [card("@", {
    tone: "sky", title: flow.name, tag: "File", facts: [fact("Match rows by", flow.keyColumn), ...(rows.length ? [fact("Sample rows", String(rows.length))] : [])],
  })]
  const links: GraphLink[] = []
  if (feed) {
    const view = origin?.views?.find(item => item.key === feed.view)
    cards.push(card("feed", {
      tone: "emerald", title: origin?.title ?? stageLabel(feed.app), tag: "Records",
      facts: [fact("View", view?.label ?? "All records"), fact("Before saving", feed.inbox ? "Review in My work" : "Review here")],
    }))
  }
  if (flow.fields.length) {
    cards.push(card("map", {
      tone: "indigo", title: "Match columns", press: "field/" + flow.fields[0]!.field,
      facts: flow.fields.map(item => {
        const change = transforms[item.transform], column = item.transform === "constant" ? "Fixed value" : item.column
        return fact(column, item.transform === "constant" ? item.column : named(item.field), { press: "field/" + item.field, next: item.transform === "constant" ? named(item.field) : "", note: item.transform === "constant" ? "" : change })
      }),
    }))
    links.push(link("in/map", "@", "map"))
    if (feed) links.push(link("feed/map", "feed", "map"))
  }
  let last = flow.fields.length ? "map" : "@"
  for (const step of steps) {
    const seen = rows.flatMap(row => row.steps.filter(item => item.key === step.key)), ran = seen.find(item => !item.skipped && !item.error)
    const held = seen.filter(item => item.error).length, skipped = seen.filter(item => item.skipped).length, when = step.when ?? []
    const value = step.operation === "replace" ? shown(step.value) : step.operation === "copy" ? named(step.value) : step.value, id = "step/" + step.key
    cards.push(card(id, {
      tone: held ? "rose" : "violet", title: step.label, tag: "Step",
      facts: [
        fact("Field", named(step.field)), fact("Change", operations[step.operation]),
        ...(value ? [fact(step.operation === "copy" ? "From" : "Value", value, step.operation === "replace" ? { next: shown(step.replacement) } : {})] : []),
        ...(when.length === 1 ? [fact("Only if", clause(app, when[0]!))] : when.length ? [fact("Conditions", String(when.length))] : []),
        ...(ran ? [shown(ran.input) === shown(ran.output) ? fact("Sample", "Unchanged") : fact("Sample", shown(ran.input), { next: shown(ran.output) })] : []),
        ...(skipped ? [fact("Skipped rows", String(skipped))] : []), ...(held ? [fact("Held rows", String(held))] : []),
      ],
    }))
    links.push(link("in/" + id, last, id))
    last = id
  }
  const held = rows.filter(row => row.held).length
  cards.push(card("records", {
    tone: held ? "amber" : "emerald", title: app.title, tag: "Records",
    facts: [fact("Checks", enforcedRules(app.model).length ? "Types and rules" : "Types"), ...(rows.length ? [fact("Matched rows", String(rows.length - held)), ...(held ? [fact("Held rows", String(held))] : [])] : [])],
  }))
  links.push(link("records", last, "records", { insert: "+" }))
  if (app.kind === "records") {
    const out = app.outbound
    cards.push(out ? card("outbound", { tone: "gold", title: "Outbound preview", tag: "Preview only", facts: [fact("To", out.destination), fact("Fields", String(out.fields.length))] })
      : pill("outbound", { form: "open", icon: "plus", title: "Outbound preview", press: "outbound" }))
    links.push(link("outbound", "records", "outbound", { tone: "neutral", dashed: true }))
  }
  return { cards, links, forks: [] }
}
