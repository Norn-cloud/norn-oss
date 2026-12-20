export const caseView = "report_reconciliation.case_status"
export const caseObject = "report_reconciliation.ReconciliationCase"
export const openCase = "report_reconciliation.open_case"
export const decideCase = "report_reconciliation.decide_case"
export const correctCase = "report_reconciliation.submit_correction"
const policy = "report_reconciliation.access"

type Definition = { scope: unknown; ext: unknown }
type JsonRecord = Record<string, unknown>

function record(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function canonical(value: unknown): string {
  if (Array.isArray(value)) return "[" + value.map(canonical).join(",") + "]"
  if (record(value)) return "{" + Object.keys(value).sort().map(key => JSON.stringify(key) + ":" + canonical(value[key])).join(",") + "}"
  return JSON.stringify(value)
}

export function sameValue(left: unknown, right: unknown) {
  return canonical(left) === canonical(right)
}

const text = (maxBytes: number) => ({ kind: "text", maxBytes })
const int = (lo: number, hi: number) => ({ kind: "int", lo, hi })
const option = (inner: JsonRecord) => ({ kind: "option", inner })
const page = int(1, 999999)
const minor = int(0, 1000000000000)
const counted = int(0, 1000000)
const digest = text(71)
const ref = text(120)
const pair = { kind: "record", members: { page, line: page, duplicate_page: page, duplicate_line: page } }
const commonInput = {
  case_ref: ref,
  currency: { kind: "currency" },
  duplicate_line: option(page),
  duplicate_page: option(page),
  line: page,
  line_total_minor: minor,
  observed_rows: int(1, 1000000),
  outstanding_signal_count: counted,
  page,
  page_digests: { kind: "list", elem: digest, maxLen: 100 },
  page_printed_totals_minor: { kind: "list", elem: minor, maxLen: 100 },
  printed_total_minor: minor,
  receipt_digest: digest,
  receipt_schema: ref,
  redacted_source_key: ref,
  repeated_pairs: { kind: "list", elem: pair, maxLen: 100 },
  repeated_printed_total_minor: option(minor),
  repeated_rows: counted,
  report_digest: digest,
  report_schema: ref,
  source_evidence_key: ref,
  source_receipt_ref: ref,
  window_complete: { kind: "bool" },
}

const contracts = new Map<string, { bindings: Array<{ mode: string; name: string; objectType: string }>; input: JsonRecord }>([
  [openCase, {
    bindings: [{ mode: "produce", name: "report_case", objectType: caseObject }],
    input: { ...commonInput, id: ref },
  }],
  [decideCase, {
    bindings: [{ mode: "pin", name: "report_case", objectType: caseObject }],
    input: {
      decision: { kind: "enum", values: ["confirmed", "correction_requested"] },
      expected_id: ref,
      expected_report_digest: digest,
      expected_revision: int(1, 1000000),
      reason: text(500),
    },
  }],
  [correctCase, {
    bindings: [
      { mode: "pin", name: "prior_case", objectType: caseObject },
      { mode: "produce", name: "revised_case", objectType: caseObject },
      { mode: "produce", name: "revision_link", objectType: "report_reconciliation.RevisionLink" },
    ],
    input: {
      ...commonInput,
      expected_report_digest: digest,
      id: ref,
      previous_revision: int(1, 1000000),
      revision_link_id: ref,
    },
  }],
])

const separationOfDuties = [{
  action: decideCase,
  actorFields: ["opened_by"],
  binding: "report_case",
  kind: "independentActor",
  resourceType: caseObject,
}]
const grants = {
  report_reconciliation_opener: [openCase, correctCase],
  report_reconciliation_reviewer: [decideCase],
}
export const reportDuties = Object.keys(grants)
export function reviewPermissions(duties:readonly string[]) {
  const available = new Set(Object.entries(grants).flatMap(([duty,actions]) => duties.includes(duty) ? actions : []))
  return {canSubmit:available.has(openCase) && available.has(correctCase),canDecide:available.has(decideCase)}
}

const isCompatiblePolicy = (value: unknown) => record(value) && value.policyId === policy &&
  sameValue(value.grants, grants) && sameValue(value.separationOfDuties, separationOfDuties)

function compatibleAction(extension: unknown, id: string, expected: NonNullable<ReturnType<typeof contracts.get>>) {
  if (!record(extension) || !record(extension.action)) return false
  const value = extension.action
  if (value.access !== policy || !record(value.contract) || value.contract.actionId !== id ||
      !sameValue(value.contract.bindings, expected.bindings) || !sameValue(value.inputSchema, expected.input)) return false
  if (id !== decideCase) return true
  return sameValue(extension.makerChecker, [{ binding: "report_case", requesterField: "opened_by" }])
}

export function reviewBinding(definitions: Definition[], org: string, env: string) {
  const found = new Set<string>()
  for (const { scope, ext } of definitions) {
    if (!record(scope) || scope.orgId !== org || scope.environmentId !== env || !record(ext)) continue
    if (record(ext.access) && ext.access.policyId === policy) {
      if (found.has(policy) || !isCompatiblePolicy(ext.access)) return false
      found.add(policy)
    }
    if (!Object.hasOwn(ext, "action")) continue
    const actionId = record(ext.action) && record(ext.action.contract) ? ext.action.contract.actionId : undefined
    if (typeof actionId !== "string") continue
    const expected = contracts.get(actionId)
    if (!expected) continue
    if (found.has(actionId) || !compatibleAction(ext, actionId, expected)) return false
    found.add(actionId)
  }
  return found.size === contracts.size + 1
}

export const projectedFields: Record<string, { schema: JsonRecord; nullable?: boolean }> = {
  id: { schema: ref },
  case_ref: { schema: ref },
  revision: { schema: int(1, 1000000) },
  currency: { schema: { kind: "currency" } },
  status: { schema: { kind: "enum", values: ["confirmed", "correction_requested", "pending"] } },
  opened_by: { schema: text(256) },
  decision_by: { schema: text(256) },
  decision_reason: { schema: text(500) },
  source_receipt_ref: { schema: ref },
  source_evidence_key: { schema: ref },
  report_schema: { schema: ref },
  receipt_schema: { schema: ref },
  report_digest: { schema: digest },
  receipt_digest: { schema: digest },
  observed_rows: { schema: int(1, 1000000) },
  page: { schema: page },
  line: { schema: page },
  redacted_source_key: { schema: ref },
  printed_total_minor: { schema: minor },
  repeated_printed_total_minor: { schema: minor, nullable: true },
  line_total_minor: { schema: minor },
  difference_minor: { schema: int(-1000000000000, 1000000000000) },
  window_complete: { schema: { kind: "bool" } },
  repeated_rows: { schema: counted },
  duplicate_signal: { schema: { kind: "bool" } },
  duplicate_page: { schema: page, nullable: true },
  duplicate_line: { schema: page, nullable: true },
  outstanding_signal_count: { schema: counted },
}

export function reviewProjection(view: unknown) {
  if (!record(view) || view.id !== caseView || view.from !== caseObject || !Array.isArray(view.columns)) return false
  if (view.access !== policy || view.limit !== 100 || !sameValue(view.orderBy, [
    { column: "case_ref", direction: "asc" }, { column: "revision", direction: "desc" },
  ])) return false
  const columns = new Map<string, JsonRecord>()
  for (const raw of view.columns) {
    if (!record(raw) || typeof raw.name !== "string" || columns.has(raw.name)) return false
    columns.set(raw.name, raw)
  }
  return Object.entries(projectedFields).every(([name, expected]) => {
    const column = columns.get(name)
    return !!column && sameValue(column.schema, expected.schema) && column.kind === expected.schema.kind &&
      column.nullable === (expected.nullable ?? false) &&
      sameValue(column.source, { kind: "field", field: name })
  })
}
