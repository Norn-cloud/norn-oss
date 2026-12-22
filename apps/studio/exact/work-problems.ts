import type { WorkAdapter } from "./work-items.ts"
import { timestamp } from "./work-items.ts"
import { currentWork, nativeRequest, type Send } from "./work-session.ts"
import { declaredOptions, type Limits } from "./cardinality.ts"
import { humanize } from "./record-model.ts"

export const problemKinds = [
  { id: "tool_garbage", label: "The result looks wrong" },
  { id: "missing_access", label: "I’m missing access I need" },
  { id: "contradictory_instructions", label: "The instructions contradict each other" },
  { id: "unexpected_refusal", label: "It was refused without a clear reason" },
  { id: "stale_or_missing_data", label: "Something is missing or out of date" },
  { id: "latency_or_timeout", label: "It took too long" },
  { id: "other", label: "Something else" },
] as const

type Sent = "reported" | "known" | "limited" | "unavailable" | "expired" | "stale" | "failed"

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const count = (value: unknown): value is number => Number.isSafeInteger(value) && Number(value) >= 0
const words = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.length <= 512
const known = (value: unknown) => problemKinds.find(kind => kind.id === value)

function stopped(error: unknown): Sent {
  const message = error instanceof Error ? error.message : ""
  return message === "Session expired" ? "expired" : message === "Workspace changed" ? "stale" : "failed"
}

export async function reportProblem(send: Send, adapters: readonly WorkAdapter[], pin: string, receipt: string, kind: string): Promise<{ status: Sent }> {
  try {
    if (!known(kind) || !/^(?:sha256:)?[a-f0-9]{64}$/.test(receipt)) return { status: "failed" }
    const active = await currentWork(send, adapters, pin)
    const response = await nativeRequest(send, active)("/v1/issues/report", {
      method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ category: kind, receiptId: receipt }),
    })
    if (response.status === 401) return { status: "expired" }
    if (response.status === 409) return { status: "stale" }
    if (response.status === 429) return { status: "limited" }
    if (response.status === 403 || response.status === 404) return { status: "unavailable" }
    const value: unknown = response.ok ? await response.json() : null
    if (!record(value) || value.category !== kind || value.tenantId !== active.org + "/" + active.env || value.principal !== active.actor ||
        !words(value.reportId) || !words(value.issueId) || typeof value.deduplicated !== "boolean") return { status: "failed" }
    return { status: value.deduplicated ? "known" : "reported" }
  } catch (error) { return { status: stopped(error) } }
}

export async function reportedProblems(send: Send, adapters: readonly WorkAdapter[], pin: string, limits: Limits) {
  const active = await currentWork(send, adapters, pin)
  const response = await nativeRequest(send, active)("/v1/issues?limit=50", {})
  const value: unknown = response.ok ? await response.json() : null
  if (!record(value) || value.tenantId !== active.org + "/" + active.env || !count(value.totalIssues) ||
      !Array.isArray(value.issues) || value.issues.length > 50 || value.issues.length > value.totalIssues) throw Error("Reports unavailable")
  const rows = value.issues.map((issue: unknown) => {
    const kind = record(issue) ? known(issue.category) : undefined
    if (!record(issue) || !kind || !words(issue.issueId) || !words(issue.tool) || !count(issue.reportCount) || !count(issue.affectedPrincipals) ||
        !count(issue.lastSeenMs)) throw Error("Invalid problem report")
    return { id: issue.issueId, kind: kind.id, label: kind.label, step: humanize(issue.tool.slice(issue.tool.lastIndexOf(".") + 1)), code: words(issue.refusalCode) ? issue.refusalCode : "",
      reports: issue.reportCount, people: issue.affectedPrincipals, last: timestamp(new Date(issue.lastSeenMs).toISOString()) }
  })
  return { rows, total: value.totalIssues, kinds: declaredOptions(limits, problemKinds, kind => ({ ...kind })) }
}
