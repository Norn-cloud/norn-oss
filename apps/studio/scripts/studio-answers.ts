import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { nativeCli } from "./native-cli.ts"
import type { Compilation } from "./studio-compile.ts"
import { choice, entry, fieldValue, names, quantity, type Context, type Form } from "./studio-form.ts"

type Fact = { id: string; label: string; numeric: boolean; time: boolean }
export type AnswerType = { id: string; label: string; own: Fact[]; linked: Fact[] }
type Request = { objectTypes: string[]; metrics: string[]; dimensions: string[]; filterDimensions: string[]; requireClosedWorld: false }
type Blocker = Record<string, unknown> & { kind: string }
export type AnswerReport = { answerable: boolean; blockers: Blocker[] }
export type AskEngine = (artifacts: string, metrics: string, request: Request) => Promise<AnswerReport>

const optionLimit = 200
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const list = (value: unknown): Record<string, unknown>[] => Array.isArray(value) ? value.filter(record) : []
const spaced = (name: string) => names(name.replace(/([a-z0-9])([A-Z])/g, "$1 $2").toLowerCase())

export function answerTypes(artifacts: unknown, titles: Readonly<Record<string, string>> = {}): AnswerType[] {
  const types = list(artifacts).flatMap(({ payload }) => record(payload) && record(payload.objectType) && typeof payload.objectType.name === "string"
    ? [{ id: payload.objectType.name, spec: payload.objectType }] : [])
  const facts = (spec: Record<string, unknown>): Fact[] => list(spec.properties).flatMap(({ id, type }) => {
    const kind = record(type) ? type.kind : ""
    return typeof id === "string" ? [{ id, label: spaced(id.replace(/_minor$/, "")), numeric: kind === "integer" || kind === "decimal", time: kind === "timestamp" || kind === "date" }] : []
  })
  return types.map(({ id, spec }) => {
    const [namespace = "", name = id] = id.split(".")
    const linked = list(spec.links).flatMap(link => {
      const target = types.find(type => type.id === link.target)
      return target && typeof link.id === "string" ? facts(target.spec).map(fact =>
        ({ ...fact, id: link.id + "." + fact.id, label: spaced(String(link.id)) + " · " + fact.label })) : []
    })
    const title = titles[namespace]
    return { id, label: title ? name === "Record" ? title : title + " · " + spaced(name) : spaced(name), own: facts(spec), linked }
  })
}

export function metricFor(type: AnswerType, field: string) {
  const time = type.own.find(fact => fact.time)
  if (!time) throw Error(type.label + " has no date or time field, so amounts can’t be added up over time. Choose Count records or add a date field.")
  return JSON.stringify([{
    name: "studio.answer", label: "Studio answer", type: "simple",
    type_params: { expr: field || "*", metric_aggregation_params: { semantic_model: type.id, agg: field ? "sum" : "count", agg_time_dimension: time.id } },
    "x-norn": { irVersion: "0.1", additivity: { kind: "additive" }, owner: "studio", certified: false },
  }])
}

export function currencyGap(type: AnswerType, measure: string, split: readonly string[]): string {
  if (!/_minor$/.test(measure)) return ""
  const currencies = [...type.own, ...type.linked].filter(fact => /(?:^|[._])currency$/.test(fact.id))
  if (!currencies.length || currencies.some(fact => split.includes(fact.id))) return ""
  return "The amounts can be in different currencies. Split the answer by " + currencies[0]!.label + "."
}

export async function askEngine(artifacts: string, metrics: string, request: Request): Promise<AnswerReport> {
  const staging = mkdtempSync(join(tmpdir(), "norn-answer-"))
  try {
    writeFileSync(join(staging, "artifacts.json"), artifacts, { flag: "wx", mode: 0o600 })
    writeFileSync(join(staging, "metrics.json"), metrics, { flag: "wx", mode: 0o600 })
    const messages = [
      { id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "studio", version: "1" } } },
      { method: "notifications/initialized", params: {} },
      { id: 2, method: "tools/call", params: { name: "norn_check_answerable", arguments: request } },
    ]
    const child = Bun.spawn([nativeCli(), "mcp"], { cwd: staging, timeout: 20_000, stderr: "ignore", stdout: "pipe",
      stdin: new Blob([messages.map(message => JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n").join("")]) })
    const reply = (await new Response(child.stdout).text()).split("\n").filter(Boolean).map((line): unknown => JSON.parse(line))
      .find(line => record(line) && line.id === 2)
    const result = record(reply) && record(reply.result) ? reply.result : {}
    const report = record(result.structuredContent) ? result.structuredContent : {}
    if (result.isError === true || report.format !== "norn-checker/answerable@1" || typeof report.answerable !== "boolean")
      throw Error("Norn couldn’t check this question. Check the draft definitions, then try again.")
    return { answerable: report.answerable, blockers: list(report.blockers).flatMap(item => typeof item.kind === "string" ? [{ ...item, kind: item.kind }] : []) }
  } finally { rmSync(staging, { recursive: true, force: true }) }
}

export function explainBlocker(type: AnswerType, blocker: Blocker): string {
  const facts = [...type.own, ...type.linked]
  const field = (id: unknown) => facts.find(fact => fact.id === id)?.label ?? (typeof id === "string" ? spaced(id) : "")
  const owner = blocker.objectType === type.id || typeof blocker.objectType !== "string" ? type.label : spaced(blocker.objectType.split(".").at(-1)!)
  switch (blocker.kind) {
    case "missing_object_type": return owner + " isn’t in the current definitions."
    case "missing_dimension": return field(blocker.dimension) + " isn’t a field of " + type.label + " or of a record it links to."
    case "policy_marked_field": return (blocker.property ? field(blocker.property) + " in " + owner : owner) + " is protected. Only people allowed to see it can get this answer."
    case "unit_conflict": {
      const split = Array.isArray(blocker.requiredPartitionPaths) ? blocker.requiredPartitionPaths.map(field).filter(Boolean) : []
      return split.length ? "The amounts can be in different units or currencies. Split the answer by " + split.join(" and ") + "."
        : "These values can’t be added together."
    }
    default: return "Norn can’t answer this yet (" + blocker.kind.replaceAll("_", " ") + ")."
  }
}

export function answers(f: Form, { project }: Context, compile: () => Pick<Compilation, "artifacts">, ask: AskEngine = askEngine) {
  const { artifacts } = compile()
  const types = answerTypes(JSON.parse(artifacts), Object.fromEntries(project.objects.map(object => [object.source, object.name])))
  const selected = f.list("Answer check", "Find out whether your records can answer a question before you build a report on it.", "Records",
    types.map(type => entry(type.id, type.label, quantity(type.own.length, "field"))))
  const type = types.find(item => item.id === selected)
  if (!type) { f.heading("No records yet", "Add an object to the model first."); return }
  const own = type.own.map(fact => choice(fact.id, fact.label)), all = [...own, ...type.linked.map(fact => choice(fact.id, fact.label))].slice(0, optionLimit)
  f.heading("Ask about " + type.label, "Choose what to work out and how to split it. Nothing is saved.")
  f.select("measure", "Work out", [choice("", "Count records"), ...type.own.filter(fact => fact.numeric).map(fact => choice(fact.id, "Total of " + fact.label))], "")
  f.chips("split", "Split by", all, [], "One line in the answer for each value.")
  f.chips("filter", "Filter by", all, [], "Fields people will narrow the answer with.")
  f.action("check", "Check", async values => {
    const pick = (key: string) => fieldValue(values, key).split(",").filter(Boolean)
    const report = await ask(artifacts, metricFor(type, fieldValue(values, "measure")), { objectTypes: [type.id], metrics: ["studio.answer"],
      dimensions: pick("split"), filterDimensions: pick("filter"), requireClosedWorld: false })
    const gap = currencyGap(type, fieldValue(values, "measure"), pick("split")), answerable = report.answerable && !gap
    return { readOnly: true, outcome: answerable ? "allowed" : "blocked",
      message: answerable ? "Your records can answer this." : "Your records can’t answer this yet.",
      lines: answerable ? ["Every field you chose is available and can be combined this way.", "This checks the definitions, not whether every record has been entered."]
        : [...new Set([...report.blockers.map(blocker => explainBlocker(type, blocker)), ...gap ? [gap] : []])] }
  })
}
