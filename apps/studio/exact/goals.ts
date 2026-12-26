import { readDocument } from "../src/lib/exact.ts"
import { catalogSession, viewLabel } from "./installed-views.ts"
import { formatNumber } from "./record-model.ts"

type Objective = { id: string; view: string; column: string; unit: string; per: string; direction: string
  weight: number; minWeight: number; maxWeight: number }
type Goal = { id: string; laws: string[]; objectives: Objective[] }
type Status = "invalid" | "withheld" | "moved" | "refused" | "scored"

const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const text = (v: unknown): v is string => typeof v === "string" && !!v.trim() && !/[\x00-\x1f\x7f]/.test(v)
const weight = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= 1000
const decimal = (v: unknown): v is string => typeof v === "string" && /^-?(0|[1-9]\d*)(\.\d+)?$/.test(v)
const label = (id: string) => viewLabel(id.slice(id.lastIndexOf(".") + 1))
const pinned = ["view", "column", "unit", "per", "direction", "minWeight", "maxWeight"] as const

function objective(raw: unknown): Objective {
  if (!record(raw)) throw Error("Invalid goal objective")
  const { id, view, column, unit, per, direction, weight: declared, minWeight, maxWeight } = raw
  if (!text(id) || !text(view) || !text(column) || !text(unit) || !decimal(per) ||
      (direction !== "min" && direction !== "max") || !weight(declared) || !weight(minWeight) || !weight(maxWeight) ||
      minWeight > declared || declared > maxWeight) throw Error("Invalid goal objective")
  return { id, view, column, unit, per, direction, weight: declared, minWeight, maxWeight }
}

export function declaredGoals(artifacts: readonly unknown[]) {
  const goals = new Map<string, Goal>()
  for (const raw of artifacts) {
    const artifact = record(raw) && record(raw.artifact) ? raw.artifact : raw
    const payload = record(artifact) ? artifact.payload : undefined
    const extensions = record(payload) ? payload.extensions : undefined
    const ext = record(extensions) ? extensions["norn.v2/1.0.0"] : undefined
    if (!record(ext) || ext.goals === undefined) continue
    if (!Array.isArray(ext.goals)) throw Error("Invalid goals")
    for (const goal of ext.goals) {
      if (!record(goal) || !text(goal.goalId) || goals.has(goal.goalId) ||
          !Array.isArray(goal.objectives) || !goal.objectives.length) throw Error("Invalid goal")
      const constraints: unknown = goal.constraints ?? []
      if (!Array.isArray(constraints)) throw Error("Invalid goal")
      const laws = constraints.map((item: unknown) => {
        if (!record(item) || !text(item.law)) throw Error("Invalid goal law")
        return item.law
      })
      const objectives = goal.objectives.map(objective)
      if (new Set([goal.goalId, ...objectives.map(item => item.id)]).size !== objectives.length + 1) throw Error("Duplicate goal objective")
      goals.set(goal.goalId, { id: goal.goalId, laws, objectives })
    }
  }
  return goals
}

export function goalWeights(goal: Goal, entered: string) {
  const weights: Record<string, number> = Object.create(null)
  for (const part of entered ? entered.split("&") : []) {
    const at = part.lastIndexOf("=")
    const id = part.slice(0, at), value = part.slice(at + 1).trim()
    const target = goal.objectives.find(item => item.id === id)
    if (!target || Object.hasOwn(weights, id) || !/^\d{1,4}$/.test(value) ||
        Number(value) < target.minWeight || Number(value) > target.maxWeight) return undefined
    weights[id] = Number(value)
  }
  return goal.objectives.some(item => (weights[item.id] ?? item.weight) > 0) ? weights : undefined
}

export function goalScore(body: string, goal: Goal, weights: Readonly<Record<string, number>>) {
  const { document: doc } = readDocument<unknown>(body, "live")
  if (!record(doc) || doc.goalId !== goal.id || !decimal(doc.score) || !Number.isSafeInteger(doc.snapshotVersion) ||
      !Array.isArray(doc.markings) || !doc.markings.every(text) ||
      JSON.stringify(doc.constraints) !== JSON.stringify(goal.laws) ||
      !Array.isArray(doc.terms) || doc.terms.length !== goal.objectives.length) throw Error("Invalid goal score")
  const answers: unknown[] = doc.terms
  const measured = goal.objectives.map((item, i) => {
    const answer = answers[i]
    if (!record(answer) || answer.objective !== item.id || pinned.some(key => answer[key] !== item[key]) ||
        answer.weight !== (weights[item.id] ?? item.weight) || !decimal(answer.value) || !decimal(answer.contribution))
      throw Error("Invalid goal term")
    return { value: answer.value, contribution: answer.contribution }
  })
  return { score: doc.score, snapshot: String(doc.snapshotVersion),
    markings: doc.markings.map(label).join(", "), measured }
}

function refusal(body: string) {
  let parsed: unknown
  try { parsed = JSON.parse(body) } catch { return { code: "", message: "" } }
  if (!record(parsed)) return { code: "", message: "" }
  const readable = (value: unknown) => text(value) && value.length <= 400 ? value : ""
  return { code: readable(parsed.code), message: readable(parsed.message) }
}

const statuses: Readonly<Record<number, Status>> = { 200: "scored", 403: "withheld", 409: "moved",
  400: "refused", 413: "refused", 422: "refused", 501: "refused" }

const source = { kind: "goal", field: "" }
const field = (id: string, value: string, display = value) => ({ id, type: "text", label: label(id), value, display,
  missing: value === "", technical: false, markings: "", purposes: "", source })
const row = (key: string, heading: string, status: string, fields: ReturnType<typeof field>[]) => ({ key, heading, subtitle: "",
  detail: "", status, tone: "neutral", flagged: false, latest: true, search: heading.toLowerCase(), fields, metrics: [],
  reports: [], evidence: [] })

function term(item: Objective, current: number, measured?: { value: string; contribution: string }) {
  return row(item.id, label(item.id), item.direction, [
    field("weight", String(current)),
    field("range", item.minWeight + "–" + item.maxWeight),
    field("scale", item.per, formatNumber(item.per) + " " + item.unit),
    field("value", measured?.value ?? "", measured ? formatNumber(measured.value) + " " + item.unit : ""),
    field("points", measured?.contribution ?? "", measured ? formatNumber(measured.contribution) : ""),
  ])
}

export async function installedGoals(send: Parameters<typeof catalogSession>[0], request: string, workspacePin: string) {
  if (!workspacePin) throw Error("Missing goal scope")
  const split = request.indexOf("?")
  const id = split < 0 ? request : request.slice(0, split)
  const entered = split < 0 ? "" : request.slice(split + 1)
  const { active, query, pin, confirm, read, recheck } = await catalogSession(send, workspacePin)
  const defs = await read()
  const goals = declaredGoals(defs.artifacts)
  const page = (status: Status | "", facts: ReturnType<typeof field>[] = [], terms: ReturnType<typeof term>[] = [], snapshot = "") => [{
    id, pin: JSON.stringify([pin, defs.version, defs.receipt]), version: String(defs.version), denied: status === "withheld",
    heading: label(id), type: "", from: "", snapshot, writable: false, canSubmit: false, canDecide: false, review: false,
    choices: Array.from(goals.values(), goal => ({ id: goal.id, title: label(goal.id), icon: "chart", tone: "indigo", terms: [goal.id],
      subtitle: goal.objectives.map(item => label(item.id)).join(" · ") })).sort((a, b) => a.id.localeCompare(b.id)),
    rows: status ? [row(id, label(id), status, facts), ...terms] : [], limit: terms.length, atLimit: false, incomplete: false,
  }]
  if (!id) {
    await confirm()
    return page("")
  }
  const goal = goals.get(id)
  if (!goal || id === "." || id === "..") throw Error("Goal unavailable")
  const weights = goalWeights(goal, entered)
  if (!weights) {
    await confirm()
    return page("invalid", [field("entered", entered)], goal.objectives.map(item => term(item, item.weight)))
  }
  const response = await send("/api/host/v1/goals/" + encodeURIComponent(id) + "/evaluate?" + query, {
    method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
    headers: { "content-type": "application/json", "x-norn-expected-org": active.org, "x-norn-expected-env": active.env },
    body: JSON.stringify({ weights }),
  })
  const status = statuses[response.status]
  if (!status) {
    await response.body?.cancel()
    throw Error("Goal evaluation unavailable")
  }
  const body = await response.text()
  await recheck(defs, [])
  if (status === "withheld" || status === "moved") return page(status)
  const shown = (measured?: ReturnType<typeof goalScore>["measured"]) => goal.objectives.map((item, i) =>
    term(item, weights[item.id] ?? item.weight, measured?.[i]))
  if (status === "refused") {
    const { code, message } = refusal(body)
    return page(status, [field("entered", entered), field("code", code), field("message", message)], shown())
  }
  const score = goalScore(body, goal, weights)
  return page(status, [field("entered", entered), field("score", score.score, formatNumber(score.score)), field("markings", score.markings),
    field("laws", goal.laws.map(label).join(", "))], shown(score.measured), score.snapshot)
}
