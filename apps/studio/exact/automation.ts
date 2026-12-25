import { workspace } from "./dashboard.ts"
import { humanize } from "./record-model.ts"
import { timestamp } from "./work-items.ts"

type Send = (path: string, init: RequestInit) => Promise<Response>
const object = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0 && !/[\x00-\x1f\x7f]/.test(value)
const safeInteger = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value)
const validFlowId = (value: unknown): value is string => typeof value === "string" &&
  value.length <= 128 && /^[a-z][a-z0-9._-]*$/.test(value) &&
  value.split(".").length >= 2 && value.split(".").every(segment => /^[a-z][a-z0-9_]*$/.test(segment))
const validRunId = (value: unknown): value is string => typeof value === "string" &&
  value.length > 0 && value.length <= 128 && /^[A-Za-z0-9._:-]+$/.test(value)

export type AutomationStep = { id: string; label: string; kind: string; dependency: string }
export type AutomationStartFailure = "refused" | "denied" | "conflict" | "signed_out" | "unavailable"
export class AutomationStartError extends Error {
  readonly reason: AutomationStartFailure
  readonly status: number
  readonly code?: string
  constructor(reason: AutomationStartFailure, status: number, message: string, code?: string) {
    super(message)
    this.reason = reason
    this.status = status
    if (code) this.code = code
  }
}

async function readRefusal(response: Response): Promise<{ message?: string; code?: string }> {
  if (!response.headers.get("content-type")?.includes("application/json")) {
    await response.body?.cancel()
    return {}
  }
  try {
    const raw: unknown = await response.json()
    if (!object(raw)) return {}
    const nested = object(raw.error) ? raw.error : raw
    const message = text(nested.message) && nested.message.length <= 512 ? nested.message.trim() : undefined
    const code = text(nested.code) && nested.code.length <= 128 ? nested.code.trim() : undefined
    return { message, code }
  } catch {
    return {}
  }
}

function startFailure(status: number, refusal?: { message?: string; code?: string }): AutomationStartError {
  if (status === 401) return new AutomationStartError("signed_out", status, "Your session ended before the run started. Sign in and try again.")
  if (status === 403) return new AutomationStartError("denied", status, "Your current duties don’t allow starting this flow.")
  if (status === 409) return new AutomationStartError("conflict", status, "This run ID is already used by a different run. Choose a new run ID.")
  if (status === 404) return new AutomationStartError("refused", status, refusal?.message ?? "This flow is no longer available", refusal?.code)
  if (status === 400 || status === 422) {
    const message = refusal?.message ?? (refusal?.code ? `Run refused by the cell (${refusal.code})` : "Run refused by the cell")
    return new AutomationStartError("refused", status, message, refusal?.code)
  }
  return new AutomationStartError("unavailable", status, "The cell couldn’t start the run. Nothing is confirmed; retry with the same run ID.")
}
export type AutomationFlow = { id: string; title: string; version: string; canStart: boolean; steps: AutomationStep[] }
export type AutomationRunStep = { id: string; label: string; kind: string; status: string; started: string; ended: string; waiting: string }
export type AutomationRun = { id: string; flow: string; generation: number; state: string; version: number; createdCommit: number; updatedCommit: number; terminal: boolean; steps: AutomationRunStep[] }

function displaySteps(value: unknown): AutomationStep[] {
  if (!Array.isArray(value) || value.length > 128) throw Error("Flow definition unavailable")
  return value.map((raw) => {
    if (!object(raw) || !text(raw.id) || !text(raw.label)) throw Error("Flow definition unavailable")
    return { id: raw.id, label: raw.label, kind: text(raw.kind) && raw.kind.length <= 48 ? humanize(raw.kind) : "Step", dependency: "" }
  })
}

function overdueActions(raw:unknown) {
  if (!object(raw) || !Array.isArray(raw.actions) || typeof raw.partial!=="boolean") throw Error("Invalid timer status")
  const actions = raw.actions.map(row=>{
    if (!object(row) || !text(row.action) || !safeInteger(row.overdue) || row.overdue<1 ||
        !safeInteger(row.refused) || row.refused<0 || row.refused>row.overdue ||
        !text(row.oldest) || !["hours","days","weeks"].includes(row.oldest)) throw Error("Invalid overdue action")
    return {id:row.action,overdue:row.overdue,refused:row.refused,oldest:row.oldest,note:text(row.note) ? row.note : ""}
  })
  return {actions,partial:raw.partial}
}

export async function automationCatalog(send: Send, expected: string, cursor: string) {
  if (!expected) throw Error("A signed-in workspace is required")
  if (cursor !== "" && !text(cursor)) throw Error("Flow catalog cursor invalid")
  const { request, query, pin, confirm } = await workspace(send, expected)
  const pageQuery = "kind=flow&limit=50" + (cursor === "" ? "" : "&cursor=" + encodeURIComponent(cursor)) + "&" + query
  const page: unknown = JSON.parse(await request("/api/host/v1/definitions:list?" + pageQuery))
  if (!object(page) || !Array.isArray(page.items) || page.items.length > 50 ||
      (page.cursor !== null && !text(page.cursor)))
    throw Error("Flow catalog unavailable")
  if (typeof page.cursor === "string" && page.cursor === cursor) throw Error("Flow catalog cursor repeated")
  const ids = new Set<string>()
  const summaries = page.items.map((item) => {
    if (!object(item) || item.kind !== "flow" || !validFlowId(item.id) || ids.has(item.id) ||
        (item.lifecycle !== "active" && item.lifecycle !== "retired") ||
        !safeInteger(item.version) || item.version < 1 || typeof item.canStart !== "boolean")
      throw Error("Flow catalog unavailable")
    ids.add(item.id)
    return { id:item.id, canStart:item.canStart, version:item.version, lifecycle:item.lifecycle, kind:"flow" as const }
  })
  const flows: AutomationFlow[] = await Promise.all(summaries.map(async (item) => {
    const raw: unknown = JSON.parse(await request("/api/host/v1/definitions/" + item.id + "?" + query))
    if (!object(raw) || !object(raw.payload) || !object(raw.payload.flow)) throw Error("Flow definition unavailable")
    const flow = raw.payload.flow
    if (raw.id !== item.id || raw.kind !== "flow" || raw.lifecycle !== item.lifecycle ||
        !safeInteger(raw.version) || raw.version !== item.version || flow.id !== item.id ||
        !text(flow.version) || (flow.title !== undefined && !text(flow.title)))
      throw Error("Flow definition unavailable")
    return { id: item.id, title: text(flow.title) ? flow.title : item.id,
      version: flow.version, canStart: item.canStart, steps: displaySteps(flow.steps) }
  }))
  const timers = await request("/api/host/v1/cell/timers?"+query)
    .then(body=>overdueActions(JSON.parse(body))).catch(()=>undefined)
  await confirm()
  return { pin, flows, timers:timers ? [timers] : [], next: page.cursor === null ? "" : page.cursor }
}

function decodeRun(raw: unknown): AutomationRun {
  if (!object(raw) || !text(raw.id) || !object(raw.flow) || !text(raw.flow.id) ||
      !safeInteger(raw.generation) || !safeInteger(raw.version) ||
      !safeInteger(raw.createdCommitSeq) || !safeInteger(raw.updatedCommitSeq) ||
      typeof raw.terminal !== "boolean" || !Array.isArray(raw.steps) || raw.steps.length > 256)
    throw Error("Run record unavailable")
  const recordedTime = (value: unknown) => {
    if (value === null || value === undefined) return ""
    if (!safeInteger(value) || value < 0) throw Error("Run record unavailable")
    const date = new Date(value)
    if (!Number.isFinite(date.getTime())) throw Error("Run record unavailable")
    return timestamp(date.toISOString())
  }
  const steps: AutomationRunStep[] = raw.steps.map((item) => {
    if (!object(item) || !text(item.id) || !text(item.kind) || !text(item.status)) throw Error("Run record unavailable")
    return { id: item.id, label: text(item.label) ? item.label : humanize(item.id), kind: humanize(item.kind), status: humanize(item.status),
      started: recordedTime(item.startedAtMs), ended: recordedTime(item.endedAtMs),
      waiting: text(item.waitingOn) ? humanize(item.waitingOn) : "" }
  })
  return { id: raw.id, flow: text(raw.flow.title) ? raw.flow.title : raw.flow.id, generation: raw.generation,
    state: raw.state === null ? "Deleted" : text(raw.state) ? humanize(raw.state) : "Unknown", version: raw.version,
    createdCommit: raw.createdCommitSeq, updatedCommit: raw.updatedCommitSeq, terminal: raw.terminal, steps }
}

export async function launchAutomationRun(send: Send, flowId: string, runId: string, expected: string) {
  if (!validFlowId(flowId) || !text(expected) || !validRunId(runId))
    throw Error("Enter a stable run ID before starting")
  const { active, pin, query, confirm } = await workspace(send, expected)
  const response = await send("/api/host/v1/runs?" + query, {
    method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
    headers: { "content-type": "application/json", "x-norn-expected-org": active.org, "x-norn-expected-env": active.env },
    body: JSON.stringify({ flow: flowId, runId }),
  })
  if (response.status !== 200 && response.status !== 201) {
    if (response.status === 400 || response.status === 404 || response.status === 422) {
      const refusal = await readRefusal(response)
      throw startFailure(response.status, refusal)
    }
    await response.body?.cancel()
    throw startFailure(response.status)
  }
  const created = response.status === 201
  const raw: unknown = await response.json()
  if (!object(raw) || !object(raw.flow) || raw.flow.id !== flowId) throw Error("Run record unavailable")
  const run = decodeRun(raw)
  await confirm()
  if (run.id !== runId) throw Error("Run record unavailable")
  return { pin, run, created, replayed: !created }
}

export async function startAutomationRun(send: Send, flowId: string, runId: string, expected: string) {
  const { pin, run, created, replayed } = await launchAutomationRun(send, flowId, runId, expected)
  return { pin, run, created, replayed }
}

export async function readAutomationRun(send: Send, id: string, expected: string) {
  if (!validRunId(id) || !expected) throw Error("Invalid run selection")
  const { request, query, pin, confirm } = await workspace(send, expected)
  const run = decodeRun(JSON.parse(await request("/api/host/v1/runs/" + encodeURIComponent(id) + "?" + query)))
  await confirm()
  return { pin, run }
}
