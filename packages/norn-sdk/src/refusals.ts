import type { Refusal, RefusalReason } from "./client.ts"
import type { ExactJson } from "./exact-json.ts"
import type { components } from "./legacy/generated/norn-api.ts"
import { conforms } from "./shapes.ts"

type Wire = components["schemas"]

export function refusalOf(status: number, body: unknown, exact: () => ExactJson | undefined): Refusal | null {
  if (!conforms("Refusal", body)) return null
  const wire = body as Wire["Refusal"]
  const values = wire.reason === null ? undefined : (exact() as { reason?: { values?: ExactJson } } | undefined)?.reason?.values
  if (wire.reason !== null && (values === undefined || values === null || typeof values !== "object" || Array.isArray(values))) return null
  const refusal = wire.reason === null ? wire : { ...wire, reason: { ...wire.reason, values: values as { readonly [path: string]: ExactJson } } }
  const diagnostics = (refusal.diagnostics ?? []).map((d) => ({ code: d.code, message: d.message, pointer: d.span?.pointer ?? null }))
  return {
    status,
    code: refusal.code,
    message: refusal.message,
    diagnostics,
    category: refusal.category,
    retryable: refusal.retryable,
    explanation: refusal.explanation,
    ...refusal.reason === null ? {} : { reason: refusal.reason as RefusalReason },
    ...typeof refusal.decidedAt === "string" && refusal.decidedAt !== "" ? { decidedAt: refusal.decidedAt } : {},
    ...typeof refusal.incidentId === "string" && refusal.incidentId !== "" ? { incidentId: refusal.incidentId } : {},
  }
}

export function routeRefusalOf(status: number, body: unknown, exact: () => ExactJson | undefined): Refusal | null {
  const refusal = refusalOf(status, body, exact)
  return refusal === null || (status === 404 && refusal.code === "route.not_found") ? null : refusal
}
