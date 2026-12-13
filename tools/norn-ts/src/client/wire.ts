/**
 * Checked decoders for the host's wire documents: `norn/refusal@2`, the action receipt and
 * pending answers of `POST /v1/actions/{actionId}`, and the object envelopes of
 * `GET /v1/objects/{type}[/{id}]`. Every value is rebuilt field by field after a check, so a
 * malformed or hostile body never reaches a view as a typed value.
 */
import type { MaskMode, MaskedField, PendingDecision, Refusal, RefusalCategory, RefusalDiagnostic, RefusalReason } from "../v2/hooks.ts"

/** A JSON object. */
export type JsonRecord = Readonly<Record<string, unknown>>

/** Whether `value` is a plain JSON object. */
export const isRecord = (value: unknown): value is JsonRecord => typeof value === "object" && value !== null && !Array.isArray(value)

/** The member `name` of a JSON object, or `undefined`. */
export const field = (value: unknown, name: string): unknown => (isRecord(value) ? new Map(Object.entries(value)).get(name) : undefined)
const text = (value: unknown, fallback: string): string => (typeof value === "string" ? value : fallback)
const count = (value: unknown): number | null => (typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null)

const CATEGORIES: ReadonlyArray<RefusalCategory> = ["visibility", "permission", "precondition", "conflict", "invalid", "limit", "internal"]
const SEVERITIES: ReadonlyArray<RefusalDiagnostic["severity"]> = ["error", "warning", "info"]
const MODES: ReadonlyArray<MaskMode> = ["pseudonym", "redacted", "null", "last-n", "refuse"]

const oneOf = <T extends string>(allowed: ReadonlyArray<T>, value: unknown): T | null => allowed.find((item) => item === value) ?? null

/** `value` as a mask mode, or `null` when it names none. */
export const maskMode = (value: unknown): MaskMode | null => oneOf(MODES, value)

/** A refusal the client raises itself (transport failures, malformed bodies, unchecked input). */
export const clientRefusal = (code: string, message: string, category: RefusalCategory = "precondition", retryable = true): Refusal => ({
  format: "norn/refusal@2",
  retryable,
  reason: null,
  code,
  category,
  message,
  explanation: message,
})

function decodeReason(raw: unknown, code: string): RefusalReason | null {
  const reason = field(raw, "reason")
  const values = field(reason, "values")
  if (isRecord(values)) {
    const pin = field(reason, "pin")
    const base = { law: text(field(reason, "law"), code), subject: text(field(reason, "subject"), ""), values }
    return pin === undefined || pin === null ? base : { ...base, pin }
  }
  const payload = field(raw, "payload")
  return isRecord(payload) ? { law: code, subject: "", values: payload } : null
}

function decodeDiagnostics(raw: unknown): ReadonlyArray<RefusalDiagnostic> | null {
  if (!Array.isArray(raw)) return null
  const out: Array<RefusalDiagnostic> = []
  for (const item of raw) {
    const severity = oneOf(SEVERITIES, field(item, "severity"))
    const code = field(item, "code")
    if (severity === null || typeof code !== "string") continue
    const pointer = field(field(item, "span"), "pointer")
    out.push({ code, severity, message: text(field(item, "message"), code), span: typeof pointer === "string" ? { pointer } : null })
  }
  return out
}

/**
 * Decodes a `norn/refusal@2` body. Operands come from `reason.values`; a body without a reason
 * but with a top-level `payload` object (test doubles, older mocks) carries it as the operands.
 * Anything that is not a refusal decodes to an `internal` refusal naming the problem.
 */
export function decodeRefusal(raw: unknown): Refusal {
  const code = field(raw, "code")
  if (typeof code !== "string" || code.length === 0) {
    return clientRefusal("transport.malformed_refusal", "the server answered with a body that is not a norn/refusal@2 document", "internal", false)
  }
  const message = text(field(raw, "message"), code)
  const refusal: Refusal = {
    format: "norn/refusal@2",
    retryable: field(raw, "retryable") === true,
    reason: decodeReason(raw, code),
    code,
    category: oneOf(CATEGORIES, field(raw, "category")) ?? "internal",
    message,
    explanation: text(field(raw, "explanation"), message),
  }
  const diagnostics = decodeDiagnostics(field(raw, "diagnostics"))
  return diagnostics === null ? refusal : { ...refusal, diagnostics }
}

/** A committed or replayed call (`ActionReceipt`). */
export interface ActionReceipt {
  readonly outcome: "committed" | "replayed"
  readonly objectType: string
  readonly objectId: string
  readonly version: number
  readonly receiptHash: string
  readonly commitSeq: number
  readonly recordedAtMs: number
}

/** The `200` receipt, or `null` when the body is not one. */
export function decodeReceipt(raw: unknown): ActionReceipt | null {
  const outcome = oneOf(["committed", "replayed"], field(raw, "outcome"))
  const objectType = field(raw, "objectType")
  const objectId = field(raw, "objectId")
  const version = count(field(raw, "version"))
  const receipt = field(raw, "receipt")
  const receiptHash = field(receipt, "receiptHash")
  const commitSeq = count(field(receipt, "commitSeq"))
  const recordedAtMs = count(field(receipt, "recordedAtMs"))
  if (outcome === null || typeof objectType !== "string" || typeof objectId !== "string" || typeof receiptHash !== "string") return null
  if (version === null || commitSeq === null || recordedAtMs === null) return null
  return { outcome, objectType, objectId, version, receiptHash, commitSeq, recordedAtMs }
}

/** The `202` pending decision, or `null` when the body is not one. */
export function decodePending(raw: unknown): PendingDecision | null {
  const decision = field(raw, "decision")
  const id = field(decision, "id")
  const expiresAtMs = count(field(decision, "expiresAtMs"))
  return field(raw, "outcome") === "pending" && typeof id === "string" && expiresAtMs !== null ? { id, expiresAtMs } : null
}

/** One object read (`NornQueriedRecord`), before its values are checked against a row schema. */
export interface ObjectEnvelope {
  readonly objectType: string
  readonly id: string
  readonly version: number | null
  /** The stored values; `null` when the caller may count but not read the row. */
  readonly values: JsonRecord | null
  readonly withheld: boolean
  /** Properties a policy keeps out of `values` on a readable row. */
  readonly withheldProperties: ReadonlyArray<string>
  /** One entry per marking of every masked property, pointing at `/<property>`. */
  readonly maskedFields: ReadonlyArray<MaskedField>
}

function decodeMasked(raw: unknown): ReadonlyArray<MaskedField> {
  if (!isRecord(raw)) return []
  const out: Array<MaskedField> = []
  for (const [property, entry] of Object.entries(raw)) {
    const markings = field(entry, "markings")
    const mode = oneOf(MODES, field(entry, "mode"))
    const revealable = field(entry, "revealable") === true
    const names = Array.isArray(markings) ? markings.filter((marking): marking is string => typeof marking === "string") : []
    for (const marking of names.length > 0 ? names : [""]) {
      out.push(mode === null ? { pointer: `/${property}`, marking, revealable } : { pointer: `/${property}`, marking, revealable, mode })
    }
  }
  return out
}

/**
 * Decodes a `GET /v1/objects/{type}/{id}` envelope, or `null` when `raw` is not one. A bare
 * row (no `values` / `withheld` keys) is read as a fully visible envelope of `objectType`.
 */
export function decodeEnvelope(raw: unknown, objectType: string, id: string): ObjectEnvelope | null {
  if (!isRecord(raw)) return null
  const withheld = field(raw, "withheld")
  const values = field(raw, "values")
  if (typeof withheld !== "boolean") {
    return { objectType, id, version: null, values: raw, withheld: false, withheldProperties: [], maskedFields: [] }
  }
  if (!withheld && !isRecord(values)) return null
  const properties = field(raw, "withheldProperties")
  return {
    objectType: text(field(raw, "objectType"), objectType),
    id: text(field(raw, "id"), id),
    version: count(field(raw, "version")),
    values: !withheld && isRecord(values) ? values : null,
    withheld,
    withheldProperties: Array.isArray(properties) ? properties.filter((name): name is string => typeof name === "string") : [],
    maskedFields: decodeMasked(field(raw, "masked")),
  }
}

/** How many rows match a query (`NornQueryTotal`). */
export interface QueryTotal {
  readonly count: number
  readonly approximate: boolean
}

/** One `GET /v1/objects/{type}` page before its rows are checked (`NornObjectQueryPage`). */
export interface EnvelopePage {
  readonly records: ReadonlyArray<ObjectEnvelope>
  readonly next: string | null
  readonly total: QueryTotal | null
  readonly quarantineCount: number
}

/** Decodes a query page, or `null` when `raw` is not one. */
export function decodePage(raw: unknown, objectType: string): EnvelopePage | null {
  const records = field(raw, "records")
  if (!Array.isArray(records)) return null
  const out: Array<ObjectEnvelope> = []
  for (const record of records) {
    const envelope = decodeEnvelope(record, objectType, text(field(record, "id"), ""))
    if (envelope === null || envelope.id === "") return null
    out.push(envelope)
  }
  const next = field(raw, "next")
  const total = field(raw, "total")
  const matched = count(field(total, "count"))
  return {
    records: out,
    next: typeof next === "string" ? next : null,
    total: matched === null ? null : { count: matched, approximate: field(total, "approximate") === true },
    quarantineCount: count(field(raw, "quarantineCount")) ?? 0,
  }
}
