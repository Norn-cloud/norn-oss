import { Option, Schema } from "effect"
import type { MaskMode, MaskedField, PendingDecision, Refusal, RefusalCategory, RefusalDiagnostic, RefusalReason } from "../v2/hooks.ts"

export type JsonRecord = Readonly<Record<string, unknown>>

const numberTokens = new WeakMap<object, Map<string, string>>()

export function parseReadJson(text: string): unknown {
  return JSON.parse(text, function (this: object, key: string, value: unknown, context?: { source?: string }): unknown {
    if (typeof value === "number" && context?.source !== undefined) {
      const row = numberTokens.get(this)
      if (row === undefined) numberTokens.set(this, new Map([[key, context.source]]))
      else row.set(key, context.source)
    }
    return value
  })
}

export function exactMember(parent: object, key: string, value: unknown): unknown {
  if (typeof value !== "number") return value
  const token = numberTokens.get(parent)?.get(key)
  return token !== undefined && Object.is(value, Number(token)) ? token : value
}

export function actionReply(raw: unknown): unknown {
  function restore(parent: object, key: string, value: unknown): unknown {
    if (typeof value === "number") {
      const token = exactMember(parent, key, value)
      if (typeof token === "string") {
        return token === String(value) && (!Number.isInteger(value) || Number.isSafeInteger(value)) ? value : token
      }
      if (!Number.isSafeInteger(value)) throw new TypeError("Action result is missing exact numeric tokens")
    }
    if (Array.isArray(value)) return value.map((item, index) => restore(value, String(index), item))
    if (isRecord(value)) return Object.fromEntries(Object.entries(value).map(([field, item]) => [field, restore(value, field, item)]))
    return value
  }
  return restore({}, "", raw)
}

const Text = Schema.String
const Count = Schema.Natural
const Category = Schema.Literals(["visibility", "permission", "precondition", "conflict", "invalid", "limit", "internal"])
const Severity = Schema.Literals(["error", "warning", "info"])
const Mode = Schema.Literals(["pseudonym", "redacted", "null", "last-n", "refuse"])

const ReceiptBody = Schema.Struct({
  outcome: Schema.Literals(["committed", "replayed"]),
  objectType: Text,
  objectId: Text,
  version: Count,
  receipt: Schema.Struct({ receiptHash: Text, commitSeq: Count, recordedAtMs: Count }),
})
const PendingBody = Schema.Struct({
  outcome: Schema.Literal("pending"),
  decision: Schema.Struct({ id: Text, expiresAtMs: Count }),
})
const DiagnosticBody = Schema.Struct({ severity: Severity, code: Text })

export const isRecord = (value: unknown): value is JsonRecord => typeof value === "object" && value !== null && !Array.isArray(value)

export const field = (value: unknown, name: string): unknown => (isRecord(value) ? new Map(Object.entries(value)).get(name) : undefined)

const decoded = <A, I>(schema: Schema.Codec<A, I>) => {
  const decode = Schema.decodeUnknownOption(schema)
  return (value: unknown): A | null => Option.getOrNull(decode(value))
}
const string = decoded(Text)
const text = (value: unknown, fallback: string): string => string(value) ?? fallback
const count = decoded(Count)
const category = decoded(Category)
const mode = decoded(Mode)
const diagnosticHead = decoded(DiagnosticBody)
const receiptBody = decoded(ReceiptBody)
const pendingBody = decoded(PendingBody)

export const maskMode = (value: unknown): MaskMode | null => mode(value)

export const refusalCategory = (value: unknown): RefusalCategory | null => category(value)

export const clientRefusal = (code: string, message: string, category: RefusalCategory = "precondition", retryable = true): Refusal => ({
  format: "norn/refusal@2",
  retryable,
  reason: null,
  code,
  category,
  message,
  explanation: message,
})

const malformedRefusal = (): Refusal =>
  clientRefusal("transport.malformed_refusal", "the server answered with a body that is not a norn/refusal@2 document", "internal", false)

type DecodedReason = { readonly ok: true; readonly value: RefusalReason | null } | { readonly ok: false }

function decodeReason(raw: unknown, code: string): DecodedReason {
  const reason = field(raw, "reason")
  const payload = field(raw, "payload")
  if (payload !== undefined && payload !== null && (reason !== undefined || field(raw, "format") !== undefined)) return { ok: false }
  if (reason !== undefined && reason !== null) {
    if (!isRecord(reason)) return { ok: false }
    const values = field(reason, "values")
    const law = field(reason, "law")
    const subject = field(reason, "subject")
    if (!isRecord(values) || (law !== undefined && typeof law !== "string") || (subject !== undefined && typeof subject !== "string")) {
      return { ok: false }
    }
    const pin = field(reason, "pin")
    const base: RefusalReason = { law: law ?? code, subject: subject ?? "", values }
    return { ok: true, value: pin === undefined || pin === null ? base : { ...base, pin } }
  }
  if (payload === undefined || payload === null) return { ok: true, value: null }
  return isRecord(payload) ? { ok: true, value: { law: code, subject: "", values: payload } } : { ok: false }
}

function decodeDiagnostics(raw: unknown): ReadonlyArray<RefusalDiagnostic> | null {
  if (!Array.isArray(raw)) return null
  return raw.flatMap((item): ReadonlyArray<RefusalDiagnostic> => {
    const head = diagnosticHead(isRecord(item) ? { severity: field(item, "severity"), code: field(item, "code") } : undefined)
    if (head === null) return []
    const pointer = field(field(item, "span"), "pointer")
    return [{ code: head.code, severity: head.severity, message: text(field(item, "message"), head.code), span: typeof pointer === "string" ? { pointer } : null }]
  })
}

export function decodeRefusal(raw: unknown): Refusal {
  if (!isRecord(raw)) return malformedRefusal()
  const format = field(raw, "format")
  if (format !== undefined && format !== "norn/refusal@2") return malformedRefusal()
  const code = field(raw, "code")
  if (typeof code !== "string" || code.trim().length === 0 || code !== code.trim()) return malformedRefusal()
  const rawCategory = field(raw, "category")
  const decodedCategory = rawCategory === undefined ? "internal" : category(rawCategory)
  if (decodedCategory === null) return malformedRefusal()
  const rawRetryable = field(raw, "retryable")
  if (rawRetryable !== undefined && typeof rawRetryable !== "boolean") return malformedRefusal()
  const rawMessage = field(raw, "message")
  if (rawMessage !== undefined && typeof rawMessage !== "string") return malformedRefusal()
  const rawExplanation = field(raw, "explanation")
  if (rawExplanation !== undefined && typeof rawExplanation !== "string") return malformedRefusal()
  const reason = decodeReason(raw, code)
  if (!reason.ok) return malformedRefusal()
  const message = rawMessage !== undefined && rawMessage.trim().length > 0 ? rawMessage : code
  const explanation = rawExplanation !== undefined && rawExplanation.trim().length > 0 ? rawExplanation : message
  const refusal: Refusal = {
    format: "norn/refusal@2",
    retryable: rawRetryable === true,
    reason: reason.value,
    code,
    category: decodedCategory,
    message,
    explanation,
  }
  const rawDiagnostics = field(raw, "diagnostics")
  if (rawDiagnostics !== undefined && rawDiagnostics !== null && !Array.isArray(rawDiagnostics)) return malformedRefusal()
  const diagnostics = decodeDiagnostics(rawDiagnostics)
  return diagnostics === null ? refusal : { ...refusal, diagnostics }
}

/** Required fields: `outcome`, `objectType`, `objectId`, `version`, `receiptHash`, `commitSeq`, `recordedAtMs`. */
export interface ActionReceipt {
  readonly outcome: "committed" | "replayed"
  readonly objectType: string
  readonly objectId: string
  readonly version: number
  readonly receiptHash: string
  readonly commitSeq: number
  readonly recordedAtMs: number
}

const ownView = (raw: unknown, names: ReadonlyArray<string>): JsonRecord | undefined =>
  isRecord(raw) ? Object.fromEntries(names.flatMap((name) => {
    const value = field(raw, name)
    return value === undefined ? [] : [[name, value]]
  })) : undefined

export function decodeReceipt(raw: unknown): ActionReceipt | null {
  const head = ownView(raw, ["outcome", "objectType", "objectId", "version"])
  const body = receiptBody(head && { ...head, receipt: ownView(field(raw, "receipt"), ["receiptHash", "commitSeq", "recordedAtMs"]) })
  if (body === null) return null
  const { outcome, objectType, objectId, version, receipt: { receiptHash, commitSeq, recordedAtMs } } = body
  return { outcome, objectType, objectId, version, receiptHash, commitSeq, recordedAtMs }
}

export function decodePending(raw: unknown): PendingDecision | null {
  const head = ownView(raw, ["outcome"])
  const body = pendingBody(head && { ...head, decision: ownView(field(raw, "decision"), ["id", "expiresAtMs"]) })
  return body === null ? null : { id: body.decision.id, expiresAtMs: body.decision.expiresAtMs }
}

/** Required fields: `objectType`, `id`, `version`, `values`, `withheld`, `withheldProperties`, `maskedFields`. */
export interface ObjectEnvelope {
  readonly objectType: string
  readonly id: string
  readonly version: number | null
  readonly values: JsonRecord | null
  readonly withheld: boolean
  readonly withheldProperties: ReadonlyArray<string>
  readonly maskedFields: ReadonlyArray<MaskedField>
}

const texts = (raw: unknown): ReadonlyArray<string> => (Array.isArray(raw) ? raw.filter((item): item is string => typeof item === "string") : [])

function decodeMasked(raw: unknown): ReadonlyArray<MaskedField> {
  if (!isRecord(raw)) return []
  return Object.entries(raw).flatMap(([property, entry]) => {
    const marked = mode(field(entry, "mode"))
    const revealable = field(entry, "revealable") === true
    const names = texts(field(entry, "markings"))
    return (names.length > 0 ? names : [""]).map((marking): MaskedField =>
      marked === null ? { pointer: `/${property}`, marking, revealable } : { pointer: `/${property}`, marking, revealable, mode: marked })
  })
}

export function decodeEnvelope(raw: unknown, objectType: string, id: string): ObjectEnvelope | null {
  if (!isRecord(raw)) return null
  const withheld = field(raw, "withheld")
  const values = field(raw, "values")
  if (typeof withheld !== "boolean") {
    return { objectType, id, version: null, values: raw, withheld: false, withheldProperties: [], maskedFields: [] }
  }
  if (!withheld && !isRecord(values)) return null
  return {
    objectType: text(field(raw, "objectType"), objectType),
    id: text(field(raw, "id"), id),
    version: count(field(raw, "version")),
    values: !withheld && isRecord(values) ? values : null,
    withheld,
    withheldProperties: texts(field(raw, "withheldProperties")),
    maskedFields: decodeMasked(field(raw, "masked")),
  }
}

/** Required fields: `count`, `approximate`. */
export interface QueryTotal {
  readonly count: number
  readonly approximate: boolean
}

/** Required fields: `records`, `next`, `total`, `quarantineCount`. */
export interface EnvelopePage {
  readonly records: ReadonlyArray<ObjectEnvelope>
  readonly next: string | null
  readonly total: QueryTotal | null
  readonly quarantineCount: number
}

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
