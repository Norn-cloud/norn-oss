import { Data, Effect, Option, Result } from "effect"

import { type CalendarDate, type Consumption, type Decimal, type ObjectId, mint } from "../v2/brand.ts"
import { currencies } from "./currencies.ts"
import {
  type ActionHookState,
  type ActionRef,
  type MaskMode,
  type Masked,
  type MaskedField,
  type Refusal,
  type RefusalCategory,
  type RunProof,
  type Settlement,
  type SubmitOptions,
  type SubmitResult,
  maskedValue,
  revealed,
} from "../v2/hooks.ts"
import { NornRequestError, type CapacitySelection, type NornTransport, type ObjectQueryWire, transportFor } from "./http.ts"
import { planCapacity, watchCapacity, type CapacityGoal, type DecisionCertificate, type DecisionResult } from "./decision.ts"
import { acceptReview, openReview, reviewEvidence, type OpenedReview, type ReviewAnswer, type ReviewCommit } from "./review.ts"
import type { CapabilityToken, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"
import { type ObjectEnvelope, type QueryTotal, clientRefusal, decodeEnvelope, decodePage, exactMember, field, isRecord, maskMode, refusalCategory } from "./wire.ts"

export type CoreTypeJson =
  | { readonly kind: "bool" | "currency" | "instant" | "date" | "duration" | "json-ext" }
  | { readonly kind: "int"; readonly rowType?: string; readonly lo: number | `${bigint}`; readonly hi: number | `${bigint}` }
  | { readonly kind: "decimal"; readonly scale: number; readonly lo: string; readonly hi: string }
  | { readonly kind: "quantity"; readonly amount: { readonly scale: number; readonly lo: string; readonly hi: string } }
  | { readonly kind: "text"; readonly maxBytes: number; readonly prose?: true }
  | { readonly kind: "personal"; readonly maxBytes: number }
  | { readonly kind: "enum"; readonly values: ReadonlyArray<string> }
  | { readonly kind: "option"; readonly inner: FieldSchema }
  | { readonly kind: "list"; readonly elem: FieldSchema; readonly maxLen: number }
  | { readonly kind: "record"; readonly members: Readonly<Record<string, FieldSchema>> }

export type PersonalText = string | null | WithoutText

/** Required fields: `personal`. Optional fields: `recoverableUntil`. */
export interface WithoutText {
  readonly personal: "withheld" | "suspended" | "destroying" | "destroyed" | "erased" | "missing"
  readonly recoverableUntil?: number
}

const WITHOUT_TEXT: ReadonlySet<unknown> = new Set<WithoutText["personal"]>(["withheld", "suspended", "destroying", "destroyed", "erased", "missing"])

const isWithoutText = (value: unknown): value is WithoutText => {
  if (!isRecord(value) || !WITHOUT_TEXT.has(value["personal"])) return false
  const until = value["recoverableUntil"]
  return Object.keys(value).length === (until === undefined ? 1 : 2) && (until === undefined || Number.isSafeInteger(until))
}

export type Decoded<V> = { readonly ok: true; readonly value: V } | { readonly ok: false; readonly pointer: string; readonly expected: string }

export type FieldSchema = CoreTypeJson | { readonly kind: "link" | "links"; readonly target: string }

const MAX_ID_BYTES = 256
const DECIMAL = /^-?(?:0|[1-9]\d*)(?:\.(\d+))?$/u
const INT = /^-?(?:0|[1-9]\d*)$/u
const DATE = /^\d{4}-\d{2}-\d{2}$/u
const encoder = new TextEncoder()

/** Required fields: `objectType`, `parse`. */
export interface ObjectIdCodec<T extends string> {
  readonly objectType: T
  readonly parse: (raw: string) => ObjectId<T> | null
}

export const objectIdOf = <const T extends string>(objectType: T): ObjectIdCodec<T> => ({
  objectType,
  parse: (raw) => (isObjectId(raw) ? mint<ObjectId<T>>(raw) : null),
})

const isObjectId = (raw: string): boolean =>
  raw.length > 0 && encoder.encode(raw).length <= MAX_ID_BYTES && Array.from(raw).every((ch) => ch >= " " && ch !== "\u007f")

export const parseDecimal = (raw: string): Decimal | null => (DECIMAL.test(raw) ? mint<Decimal>(raw) : null)

export const parseDate = (raw: string): CalendarDate | null => {
  const time = DATE.test(raw) ? Date.parse(`${raw}T00:00:00Z`) : Number.NaN
  return Number.isFinite(time) && new Date(time).toISOString().startsWith(raw) ? mint<CalendarDate>(raw) : null
}

const fail = <V>(pointer: string, expected: string): Decoded<V> => ({ ok: false, pointer, expected })
const pass = <V>(value: unknown): Decoded<V> => ({ ok: true, value: mint<V>(value) })

const scaled = (value: unknown, scale: number): bigint | null => {
  if (typeof value !== "string" || !Number.isInteger(scale) || scale < 0 || scale > 28 || value.length > 31) return null
  const match = DECIMAL.exec(value)
  if (!match || match[0] !== value) return null
  const digits = match[1]?.length ?? 0
  if (digits > scale) return null
  const mantissa = BigInt(value.replace(".", "")) * 10n ** BigInt(scale - digits)
  const max = (1n << 96n) - 1n
  return mantissa < -max || mantissa > max ? null : mantissa
}

const decimalFits = (value: unknown, bounds: { readonly scale: number; readonly lo: string; readonly hi: string }): boolean => {
  const amount = scaled(value, bounds.scale)
  const lo = scaled(bounds.lo, bounds.scale)
  const hi = scaled(bounds.hi, bounds.scale)
  return amount !== null && lo !== null && hi !== null && lo <= amount && amount <= hi
}

export function decodeField(schema: FieldSchema, value: unknown, pointer = ""): Decoded<unknown> {
  switch (schema.kind) {
    case "link":
      return typeof value === "string" && isObjectId(value) ? pass(value) : fail(pointer, `an id of ${schema.target}`)
    case "links":
      return Array.isArray(value) ? decodeEach({ kind: "link", target: schema.target }, value, pointer) : fail(pointer, `ids of ${schema.target}`)
    case "bool":
      return typeof value === "boolean" ? pass(value) : fail(pointer, "a boolean")
    case "int":
      return typeof value === "number" && Number.isSafeInteger(value) &&
        BigInt(value) >= BigInt(schema.lo) && BigInt(value) <= BigInt(schema.hi)
        ? pass(value) : fail(pointer, `an integer in [${schema.lo}, ${schema.hi}]`)
    case "decimal":
      return decimalFits(value, schema) ? pass(value) : fail(pointer, `a decimal in [${schema.lo}, ${schema.hi}] with at most ${schema.scale} fraction digits`)
    case "quantity":
      return decimalFits(value, schema.amount) ? pass(value) : fail(pointer, "an exact quantity")
    case "date":
      return typeof value === "string" && parseDate(value) !== null ? pass(value) : fail(pointer, "a YYYY-MM-DD date")
    case "currency":
      return typeof value === "string" && currencies.has(value) ? pass(value) : fail(pointer, "a registered currency code")
    case "instant":
    case "duration":
      return typeof value === "string" ? pass(value) : fail(pointer, `a ${schema.kind}`)
    case "text":
      return typeof value === "string" && encoder.encode(value).length <= schema.maxBytes ? pass(value) : fail(pointer, "text")
    case "personal":
      if (isWithoutText(value)) return pass(value)
      return decodeField({ kind: "option", inner: { kind: "text", maxBytes: schema.maxBytes } }, value, pointer)
    case "enum":
      return typeof value === "string" && schema.values.includes(value) ? pass(value) : fail(pointer, schema.values.join(" | "))
    case "option":
      return value === null || value === undefined ? pass(null) : decodeField(schema.inner, value, pointer)
    case "list":
      return Array.isArray(value) && value.length <= schema.maxLen ? decodeEach(schema.elem, value, pointer) : fail(pointer, "a bounded list")
    case "record":
      return decodeRecord(schema.members, value, pointer)
    case "json-ext":
      return pass(value)
  }
}

function readMember(schema: FieldSchema, parent: object, key: string, value: unknown): unknown {
  const ty = schema.kind === "option" ? schema.inner : schema
  if (ty.kind === "decimal" || ty.kind === "quantity") return exactMember(parent, key, value)
  if (ty.kind === "int" && typeof value === "number") {
    const token = exactMember(parent, key, value)
    if (typeof token === "string" && (!INT.test(token) || !Number.isSafeInteger(value) || BigInt(token) !== BigInt(value))) return token
  }
  return value
}

function decodeEach(schema: FieldSchema, values: ReadonlyArray<unknown>, pointer: string): Decoded<unknown> {
  const out: Array<unknown> = []
  for (const [index, item] of values.entries()) {
    const decoded = decodeField(schema, readMember(schema, values, String(index), item), `${pointer}/${index}`)
    if (!decoded.ok) return decoded
    out.push(decoded.value)
  }
  return pass(out)
}

export function decodeRecord(fields: Readonly<Record<string, FieldSchema>>, value: unknown, pointer = ""): Decoded<unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return fail(pointer, "an object")
  const row = new Map(Object.entries(value))
  const out: Record<string, unknown> = {}
  for (const [name, schema] of Object.entries(fields)) {
    const decoded = decodeField(schema, readMember(schema, value, name, row.get(name)), `${pointer}/${name}`)
    if (!decoded.ok) return decoded
    out[name] = decoded.value
  }
  return pass(out)
}

export type Markings = Readonly<Record<string, ReadonlyArray<string>>>

interface Hidden {
  readonly markings: ReadonlyArray<string>
  readonly revealable: boolean
  readonly mode?: MaskMode
}

const MASKED_KEYS = new Set(["masked", "markings", "mode", "revealable", "projected"])

function maskOf(marks: ReadonlyArray<string>, hidden: Hidden | undefined, value: unknown, allowWrapped: boolean): Masked<unknown> | null {
  if (hidden !== undefined) return maskedValue(hidden.markings.length > 0 ? hidden.markings : marks, hidden.revealable, hidden.mode, value ?? undefined)
  if (!allowWrapped || !isRecord(value) || value["masked"] !== true) return null
  if (!Object.keys(value).every((k) => MASKED_KEYS.has(k))) return null
  const revealable = field(value, "revealable")
  const rawMarkings = field(value, "markings")
  const rawMode = field(value, "mode")
  if (typeof revealable !== "boolean" || !Array.isArray(rawMarkings) || !rawMarkings.every((m): m is string => typeof m === "string" && m.length > 0)) return null
  const mode = rawMode === undefined ? undefined : maskMode(rawMode)
  if (rawMode !== undefined && mode === null) return null
  return maskedValue(rawMarkings.length > 0 ? rawMarkings : marks, revealable, mode ?? undefined, field(value, "projected"))
}

function decodeValues(
  fields: Readonly<Record<string, FieldSchema>>,
  markings: Markings,
  raw: unknown,
  hidden: ReadonlyMap<string, Hidden> = new Map(),
  allowWrapped = false,
): Decoded<unknown> {
  if (!isRecord(raw)) return fail("", "an object")
  const values = new Map(Object.entries(raw))
  const marked = new Map(Object.entries(markings))
  const row: Record<string, unknown> = {}
  for (const [name, schema] of Object.entries(fields)) {
    const value = values.get(name)
    const marks = marked.get(name) ?? []
    const shown = hidden.get(name)
    const mask = marks.length > 0 ? maskOf(marks, shown, value, allowWrapped) : null
    if (shown !== undefined && mask === null) return fail(`/${name}`, "a declared masked field")
    if (mask !== null) {
      row[name] = mask
      continue
    }
    const decoded = decodeField(schema, readMember(schema, raw, name, value), `/${name}`)
    if (!decoded.ok) return decoded
    row[name] = marks.length > 0 ? revealed(decoded.value) : decoded.value
  }
  return pass(row)
}

/** Required fields: `objectType`, `fields`, `markings`, `decode`. */
export interface ObjectDecoder<T extends string, Row> {
  readonly objectType: T
  readonly fields: Readonly<Record<string, FieldSchema>>
  readonly markings: Markings
  readonly decode: (raw: unknown) => Decoded<Row>
}

export const objectDecoder = <Row, const T extends string = string>(
  objectType: T,
  fields: Readonly<Record<string, FieldSchema>>,
  markings: Markings = {},
): ObjectDecoder<T, Row> => ({
  objectType,
  fields,
  markings,
  decode: (raw) => mint<Decoded<Row>>(decodeValues(fields, markings, raw, new Map(), true)),
})

/** Required fields: `viewId`, `rowCounts`, `limit`, `decode`. */
export interface ViewRead<Id extends string, Row> {
  readonly viewId: Id
  readonly rowCounts: Readonly<Record<string, string>>
  readonly limit: number
  readonly decode: (raw: unknown) => Decoded<Row>
}

type TextColumn<Row> = { [K in keyof Row]-?: Row[K] extends string ? K : never }[keyof Row] & string

export type ViewKey<Row> = {
  [K in TextColumn<Row>]: Readonly<Pick<Row, K> & Partial<Pick<Row, TextColumn<Row>>>>
}[TextColumn<Row>]

/** Required fields: `read`. Optional fields: `key`. */
export interface ViewToReveal<Row> {
  readonly read: ViewRead<string, Row>
  readonly key?: ViewKey<Row>
}

/** Required fields: `purpose`, `idempotencyKey`. */
export interface RevealReason {
  readonly purpose: string
  readonly idempotencyKey: string
}

export type RevealedViews<Rows extends ReadonlyArray<unknown>> =
  | {
      readonly ok: true
      readonly rows: { readonly [Index in keyof Rows]: ReadonlyArray<Rows[Index]> }
      readonly snapshotVersion: number
      readonly receiptHash: string
    }
  | { readonly ok: false; readonly refusal: Refusal }

const textKey = (key: unknown): key is Readonly<Record<string, string>> =>
  isRecord(key) && Object.keys(key).length > 0 && Object.values(key).every(value => typeof value === "string")

export const viewQuery =
  <Row, const Id extends string = string>(viewId: Id, fields: Readonly<Record<string, FieldSchema>>, defaultLimit: number, maxLimit: number) =>
  (params: { readonly limit?: number } = {}): ViewRead<Id, Row> => Result.getOrThrowWith(Result.gen(function* () {
      const limit = params.limit ?? defaultLimit
      if (!Number.isInteger(limit) || limit < 1 || limit > maxLimit) return yield* Result.fail(new RangeError(`view ${viewId}: limit must be an integer in 1..${maxLimit}`))
      const rowCounts = Object.fromEntries(Object.entries(fields).flatMap(([name, field]) =>
        field.kind === "int" && field.rowType !== undefined ? [[name, field.rowType] as const] : []))
      return { viewId, limit, rowCounts, decode: (raw) => mint<Decoded<Row>>(decodeRecord(fields, raw)) }
    }), error => error)

export type RequiredConfirmation = "none" | "click" | "typed"

/** Optional fields: `reviewSubject`, `consumption`, `requiredConfirmation`. */
export interface ActionMeta {
  readonly reviewSubject?: string
  readonly consumption?: Consumption
  readonly requiredConfirmation?: RequiredConfirmation
}

export type ProjectedRefusal<Refused extends { readonly code: string }> =
  Refused extends { readonly code: infer Code extends string; readonly payload: infer Payload }
    ? {
        readonly code: Code
        readonly category: RefusalCategory
        readonly message: string
        readonly retryable: boolean
        readonly payload: Payload | null
      }
    : Refused extends { readonly code: infer Code extends string }
      ? {
          readonly code: Code
          readonly category: RefusalCategory
          readonly message: string
          readonly retryable: boolean
          readonly payload: string extends Code ? unknown : null
        }
      : never

/** Required fields: `ids`, `input`, `refusals`, `consumption`, `requiredConfirmation`, `refusalCodes`, `encode`, `refused`, `projectRefusal`. Optional fields: `reviewSubject`. */
export interface ActionCaller<Id extends string, In, Out, Refused extends { readonly code: string } = { readonly code: string }> extends ActionRef<Id, In, Out> {
  readonly ids: Readonly<Record<string, string>>
  readonly input: Readonly<Record<string, FieldSchema>>
  readonly refusals: Readonly<Record<string, Readonly<Record<string, FieldSchema>>>>
  readonly consumption: Consumption
  readonly requiredConfirmation: RequiredConfirmation
  readonly reviewSubject?: string
  readonly refusalCodes: ReadonlyArray<string>
  readonly encode: (call: In) => Decoded<unknown>
  readonly refused: (refusal: Refusal) => Refused | null
  readonly projectRefusal: (refusal: Refusal) => ProjectedRefusal<Refused> | null
}

export const actionCaller = <In, Out, const Id extends string = string, Refused extends { readonly code: string } = never>(
  actionId: Id,
  ids: Readonly<Record<string, string>>,
  input: Readonly<Record<string, FieldSchema>>,
  refusals: Readonly<Record<string, Readonly<Record<string, FieldSchema>>>> = {},
  meta: ActionMeta = {},
): ActionCaller<Id, In, Out, Refused> => {
  const idFields: Readonly<Record<string, FieldSchema>> = Object.fromEntries(Object.entries(ids).map(([name, target]) => [name, { kind: "link", target }]))
  const refusalSchemas = new Map(Object.entries(refusals))
  const decodeDeclared = (refusal: Refusal): { readonly code: string; readonly category: RefusalCategory; readonly message: string; readonly retryable: boolean; readonly payload: unknown; readonly hasPayload: boolean } | null => {
    const schema = refusalSchemas.get(refusal.code)
    const category = refusalCategory(refusal.category)
    if (schema === undefined || refusal.format !== "norn/refusal@2" || category === null || typeof refusal.retryable !== "boolean" || typeof refusal.message !== "string" || refusal.message.trim().length === 0) {
      return null
    }
    const hasPayload = Object.keys(schema).length > 0
    if (refusal.reason === null) {
      return { code: refusal.code, category, message: refusal.message, retryable: refusal.retryable, payload: null, hasPayload }
    }
    if (!isRecord(refusal.reason) || !isRecord(refusal.reason.values)) return null
    if (!hasPayload) {
      return { code: refusal.code, category, message: refusal.message, retryable: refusal.retryable, payload: null, hasPayload: false }
    }
    const decoded = decodeRecord(schema, refusal.reason.values, "/reason/values")
    return decoded.ok ? { code: refusal.code, category, message: refusal.message, retryable: refusal.retryable, payload: decoded.value, hasPayload: true } : null
  }
  return {
    actionId,
    ids,
    input,
    refusals,
    ...(meta.reviewSubject === undefined ? {} : { reviewSubject: meta.reviewSubject }),
    consumption: meta.consumption ?? "unrestricted",
    requiredConfirmation: meta.requiredConfirmation ?? "none",
    refusalCodes: Object.keys(refusals).sort(),
    encode: (call) => {
      const body = new Map(Object.entries(mint<Readonly<Record<string, unknown>>>(call)))
      const decodedIds = decodeRecord(idFields, body.get("ids"), "/ids")
      if (!decodedIds.ok) return decodedIds
      const decodedInput = decodeRecord(input, body.get("input") ?? {}, "/input")
      if (!decodedInput.ok) return decodedInput
      return pass({ actionId, ids: decodedIds.value, input: decodedInput.value })
    },
    refused: (refusal) => {
      const matched = decodeDeclared(refusal)
      if (matched === null) return null
      if (!matched.hasPayload) return mint<Refused>({ code: matched.code })
      return matched.payload === null ? null : mint<Refused>({ code: matched.code, payload: matched.payload })
    },
    projectRefusal: (refusal) => {
      const matched = decodeDeclared(refusal)
      if (matched === null) return null
      return mint<ProjectedRefusal<Refused>>({
        code: matched.code,
        category: matched.category,
        message: matched.message === matched.code ? "This request could not be completed." : matched.message,
        retryable: matched.retryable,
        payload: matched.payload,
      })
    },
  }
}

export type Send = (url: string, init?: RequestInit) => Promise<Response>

class HostResponseError extends Data.TaggedError("HostResponseError")<{ message: string }> {}

export function hostedTransport(base: string, send: Send = (url, init) => fetch(url, init)): NornTransport {
  const route = (actionId: string, verb = ""): string => `${base}/v2/actions/${encodeURIComponent(actionId)}${verb}`
  const post = <A>(url: string, body: unknown) => Effect.runPromise(Effect.gen(function* () {
    const response = yield* Effect.promise(() => send(url, { method: "POST", redirect: "error", headers: { "content-type": "application/json" }, body: JSON.stringify(body) }))
    const answer: unknown = yield* Effect.promise(() => response.json())
    if (!response.ok && !(typeof answer === "object" && answer !== null && "ok" in answer)) {
      return yield* new HostResponseError({ message: `${url}: ${response.status}` })
    }
    return mint<A>(answer)
  }))
  const hosted = transportFor({ baseUrl: base, fetch: (url, init) => send(url, init) }, {})
  return {
    ...hosted,
    submit: async (actionId, body, options) => {
      const result = await hosted.submit(actionId, body, options)
      return result.ok ? { ...result, status: "committed" as const } : result
    },
    authorize: (actionId, body) => post<CapabilityToken>(route(actionId, "/capability"), body),
  }
}

export type ObjectState<Row> =
  | { readonly status: "loading"; readonly row: null; readonly error: null }
  | {
      readonly status: "ready"
      readonly row: Row
      readonly error: null
      readonly version: number | null
      readonly maskedFields: ReadonlyArray<MaskedField>
      readonly withheldProperties: ReadonlyArray<string>
    }
  | { readonly status: "withheld"; readonly row: null; readonly error: null }
  | { readonly status: "error"; readonly row: null; readonly error: string }

export type LoadedState<Row> = Exclude<ObjectState<Row>, { readonly status: "loading" }>

export type Comparable<V> = [V] extends [Masked<infer T>] ? T : V

export type FilterClause<Row> = {
  readonly [K in keyof Row & string]:
    | { readonly property: K; readonly op: "eq" | "ne" | "contains" | "prefix" | "lt" | "lte" | "gt" | "gte"; readonly value: Comparable<Row[K]> }
    | { readonly property: K; readonly op: "in"; readonly value: ReadonlyArray<Comparable<Row[K]>> }
    | { readonly property: K; readonly op: "between"; readonly value: readonly [Comparable<Row[K]>, Comparable<Row[K]>] }
    | { readonly property: K; readonly op: "empty" | "present" }
}[keyof Row & string]

/** Required fields: `property`. Optional fields: `direction`. */
export interface SortKey<Row> {
  readonly property: keyof Row & string
  readonly direction?: "asc" | "desc"
}

/** Optional fields: `filter`, `sort`, `limit`, `after`. */
export interface ListQuery<Row> {
  readonly filter?: ReadonlyArray<FilterClause<Row>>
  readonly sort?: ReadonlyArray<SortKey<Row>>
  readonly limit?: number
  readonly after?: string
}

/** Required fields: `id`, `state`. */
export interface ListedObject<T extends string, Row> {
  readonly id: ObjectId<T>
  readonly state: LoadedState<Row>
}

/** Required fields: `items`, `next`, `total`, `quarantineCount`. */
export interface ObjectPage<T extends string, Row> {
  readonly items: ReadonlyArray<ListedObject<T, Row>>
  readonly next: string | null
  readonly total: QueryTotal | null
  readonly quarantineCount: number
}

/** Optional fields: `actionId`, `objectType`, `id`. */
export interface InvalidateScope {
  readonly actionId?: string
  readonly objectType?: string
  readonly id?: string
}

declare const intentBrand: unique symbol

export type IntentId = string & { readonly [intentBrand]: true }

/** Required fields: `intentId`, `actionId`, `idempotencyKey`, `body`. */
export interface PreparedIntent<Id extends string> {
  readonly intentId: IntentId
  readonly actionId: Id
  readonly idempotencyKey: string
  readonly body: string
}

/** Required fields: `planCapacity`, `watchCapacity`, `checkCapacity`, `review`, `openReview`, `accept`, `watchObject`, `prepare`, `submit`, `useNornAction`, `check`, `retry`, `useNornObject`, `list`, `lookupView`, `view`, `revealViews`, `invalidate`, `subscribe`. */
export interface NornClient {
  readonly planCapacity: <Row>(view: ViewRead<string, Row>, goal: CapacityGoal<NoInfer<Row>>) => Promise<DecisionResult>
  readonly watchCapacity: <Row>(view: ViewRead<string, Row>, goal: CapacityGoal<NoInfer<Row>>, receive: (result: DecisionResult) => void) => () => void
  readonly checkCapacity: <Row, Id extends string, In, Out>(
    view: ViewRead<string, Row>, goal: CapacityGoal<NoInfer<Row>>, certificate: DecisionCertificate, index: number,
    action: ActionCaller<Id, In, Out>, call: In, input: keyof (In extends { readonly input: infer Fields } ? Fields : never) & string,
  ) => Promise<ActionHookState<In, Out, Id>>
  readonly review: (action: Parameters<typeof reviewEvidence>[1], key: string, version: number, definitionsVersion: number) => Promise<ReviewAnswer>
  readonly openReview: (...call: Parameters<NornClient["review"]>) => Promise<OpenedReview>
  readonly accept: (answer: ReviewAnswer) => Promise<ReviewCommit>
  readonly watchObject: <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>) => () => void
  readonly prepare: <Id extends string, In, Out>(
    action: ActionCaller<Id, In, Out>,
    call: In,
  ) => { readonly ok: true; readonly intent: PreparedIntent<Id> } | { readonly ok: false; readonly refusal: Refusal }
  readonly submit: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, intent: IntentId, input: In, options?: Pick<SubmitOptions, "openResult">) => Promise<SubmitResult<Out>>
  readonly useNornAction: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call?: In) => ActionHookState<In, Out, Id>
  readonly check: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => Promise<ActionHookState<In, Out, Id>>
  readonly retry: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => Promise<ActionHookState<In, Out, Id>>
  readonly useNornObject: <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>) => ObjectState<Row>
  readonly list: <T extends string, Row>(
    decoder: ObjectDecoder<T, Row>,
    query?: ListQuery<Row>,
  ) => Promise<{ readonly ok: true; readonly page: ObjectPage<T, Row> } | { readonly ok: false; readonly refusal: Refusal }>
  readonly lookupView: <Id extends string, Row>(
    read: ViewRead<Id, Row>, key: ViewKey<NoInfer<Row>>,
  ) => Promise<{ readonly ok: true; readonly row: Row | null; readonly snapshotVersion: number } | { readonly ok: false; readonly refusal: Refusal }>
  readonly view: <Id extends string, Row>(
    read: ViewRead<Id, Row>,
  ) => Promise<{ readonly ok: true; readonly rows: ReadonlyArray<Row> } | { readonly ok: false; readonly refusal: Refusal }>
  readonly revealViews: <Rows extends ReadonlyArray<unknown>>(
    views: { readonly [Index in keyof Rows]: ViewToReveal<Rows[Index]> }, reason: RevealReason,
  ) => Promise<RevealedViews<Rows>>
  readonly invalidate: (scope?: InvalidateScope) => void
  readonly subscribe: (listener: () => void) => () => void
}

/** Optional fields: `newIdempotencyKey`, `local`, `nextTurn`, `now`. */
export interface NornClientOptions {
  readonly newIdempotencyKey?: () => string
  readonly local?: LocalCell
  readonly nextTurn?: () => string
  readonly now?: () => number
}

export type ClientOptions = NornClientOptions

const UNKNOWN = "Couldn't confirm the outcome. Retry with the same request or check the record."

const blocked = <In, Out, Id extends string>(refusal: Refusal, local: LocalPreflight | null = null): ActionHookState<In, Out, Id> => ({
  canRun: false,
  refusal,
  proof: null,
  submit: null,
  maskedFields: local?.maskedFields ?? [],
  revealPrompt: local?.revealPrompt ?? null,
  optimisticPreview: null,
  settlement: null,
})

const invalidInput = (decoded: { readonly pointer: string; readonly expected: string }): Refusal =>
  clientRefusal("norn.input.invalid", `${decoded.pointer} must be ${decoded.expected}`, "invalid", false)

const TOKEN_MARGIN_MS = 5_000

const canonical = (value: unknown): string =>
  JSON.stringify(value, (_key, item: unknown) => (isRecord(item) ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : item)) ?? "null"

const unopened = (raw: unknown, viewId: string): Refusal | null => {
  const names = field(raw, "withheld")
  if (names === undefined || (Array.isArray(names) && names.length === 0)) return null
  return field(raw, "revealable") === true
    ? clientRefusal("view.reveal_required", `${viewId} has protected values; open it with revealViews and a reason`, "permission", false)
    : clientRefusal("view.withheld", `${viewId} has values you may not see`, "permission", false)
}

const reason = (error: unknown): string => (error instanceof NornRequestError ? `${error.refusal.code}: ${error.message}` : String(error))

function decodeRow<Row>(decoder: ObjectDecoder<string, Row>, envelope: ObjectEnvelope): LoadedState<Row> {
  if (envelope.withheld || envelope.values === null) return { status: "withheld", row: null, error: null }
  const hidden = new Map<string, Hidden>()
  for (const masked of envelope.maskedFields) {
    const name = masked.pointer.slice(1)
    const held = hidden.get(name)
    const markings = [...(held?.markings ?? []), ...(masked.marking === "" ? [] : [masked.marking])]
    const revealable = (held?.revealable ?? true) && masked.revealable
    const mode = masked.mode ?? held?.mode
    hidden.set(name, mode === undefined ? { markings, revealable } : { markings, revealable, mode })
  }
  for (const name of envelope.withheldProperties) if (!hidden.has(name)) hidden.set(name, { markings: [], revealable: false, mode: "refuse" })
  const decoded = decodeValues(decoder.fields, decoder.markings, envelope.values, hidden, false)
  if (!decoded.ok) return { status: "error", row: null, error: `${decoded.pointer} must be ${decoded.expected}` }
  return {
    status: "ready",
    row: mint<Row>(decoded.value),
    error: null,
    version: envelope.version,
    maskedFields: envelope.maskedFields,
    withheldProperties: envelope.withheldProperties,
  }
}

const sortParam = <Row>(sort: ReadonlyArray<SortKey<Row>>): string => sort.map((key) => `${key.property}:${key.direction ?? "asc"}`).join(",")
export function createNornClient(transport: NornTransport, options: NornClientOptions = {}): NornClient {
  const newKey = options.newIdempotencyKey ?? options.nextTurn ?? (() => globalThis.crypto.randomUUID())
  const now = options.now ?? Date.now
  const calls = new Map<string, { readonly actionId: string; readonly state: unknown }>()
  const latest = new Map<string, string>()
  const checks = new Map<string, symbol>()
  const reviewRequired = () => clientRefusal("review.required", "Use a pinned evidence reference for this action.", "precondition", false)
  const stale = () => clientRefusal("norn.preflight.stale", "Check the current action and input again.", "precondition", true)
  const tokens = new Map<string, CapabilityToken>()
  const fetchToken = (key: string, actionId: string, body: unknown) => {
    const authorize = transport.authorize
    if (!authorize) return Effect.succeed(null)
    return Effect.match(Effect.tryPromise(() => authorize(actionId, body)), {
      onSuccess: token => { tokens.set(key, token); return token },
      onFailure: () => { tokens.delete(key); return null },
    })
  }
  const localPreflight = Effect.fnUntraced(function* (cell: LocalCell, actionId: string, body: unknown, idempotencyKey: string) {
    const msg = { ...mint<Omit<LocalActionMsg, "idempotencyKey">>(body), idempotencyKey }
    const key = canonical({ actionId, ids: msg.ids })
    const held = tokens.get(key)
    const cached = held !== undefined && held.claims.expiresMs - now() > TOKEN_MARGIN_MS ? held : undefined
    if (cached === undefined) tokens.delete(key)
    const first = cell.preflight(msg, cached ?? (yield* fetchToken(key, actionId, body)), now())
    const stale = cached !== undefined && first.refusal !== null && first.refusal.code.startsWith("authz.token_")
    return stale ? cell.preflight(msg, yield* fetchToken(key, actionId, body), now()) : first
  })
  const intents = new Map<string, { readonly actionId: string; readonly body: string; readonly idempotencyKey: string }>()
  let nextIntent = 1
  const bound = new Map<string, string>()
  const routed = new Map<string, unknown>()
  const frozenSubmitters = new WeakMap<object, (body: string, idempotencyKey: string, openResult?: string) => Promise<SubmitResult<unknown>>>()
  const bind = (idempotencyKey: string, actionId: string, body: string): Refusal | null => {
    const payload = `${actionId}\u0000${body}`
    const held = bound.get(idempotencyKey)
    if (held !== undefined && held !== payload) return clientRefusal("norn.intent.key_reused", `idempotency key ${idempotencyKey} is bound to another payload`, "invalid", false)
    bound.set(idempotencyKey, payload)
    return null
  }
  const objects = new Map<string, { readonly objectType: string; readonly state: unknown }>()
  const listeners = new Set<() => void>()
  const notify = (): void => {
    for (const listener of listeners) listener()
  }
  const planning = new Map<string, symbol>()
  const clearChecks = (): void => {
    planning.clear()
    checks.clear()
    calls.clear()
    latest.clear()
    tokens.clear()
  }
  const invalidate = (scope: InvalidateScope = {}): void => {
    if (scope.actionId === undefined || scope.objectType !== undefined) clearChecks()
    else {
      planning.delete(scope.actionId)
      latest.delete(scope.actionId)
      for (const key of checks.keys()) if (key.startsWith(`${scope.actionId}\u0000`)) checks.delete(key)
      for (const [key, entry] of calls) if (entry.actionId === scope.actionId) calls.delete(key)
    }
    const objectScoped = scope.actionId === undefined || scope.objectType !== undefined
    for (const [key, entry] of objects) {
      const typed = scope.objectType === undefined || scope.objectType === entry.objectType
      if (objectScoped && typed && (scope.id === undefined || key === `${entry.objectType}/${scope.id}`)) objects.delete(key)
    }
    notify()
  }
  const callKey = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In): string => {
    const encoded = action.encode(call)
    return encoded.ok ? `${action.actionId}\u0000${canonical(encoded.value)}` : `${action.actionId}\u0000invalid\u0000${canonical(call)}`
  }
  const useNornAction = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call?: In): ActionHookState<In, Out, Id> => {
    if (action.reviewSubject !== undefined) return blocked(reviewRequired())
    const key = call === undefined ? latest.get(action.actionId) : callKey(action, call)
    const known = key === undefined ? undefined : calls.get(key)
    return known === undefined
      ? blocked(clientRefusal("norn.preflight.pending", `${action.actionId} has not been checked yet`))
      : mint<ActionHookState<In, Out, Id>>(known.state)
  }
  const settleAction = <Id extends string, In, Out>(key: string, actionId: Id, state: ActionHookState<In, Out, Id>, settlement: Settlement<Out>): void => {
    const settled = settlement.status === "committed" || settlement.status === "accepted" || settlement.status === "refused"
    const current = settled ? blocked<In, Out, Id>(settlement.status === "refused" ? settlement.refusal : stale()) : state
    calls.set(key, { actionId, state: { ...current, settlement } })
    latest.set(actionId, key)
    notify()
  }
  const runnable = <Id extends string, In, Out>(
    action: ActionCaller<Id, In, Out>,
    key: string,
    ticket: symbol,
    checkedBody: string | null,
    checkedKey: string | null,
    local: LocalPreflight | null,
    selection?: CapacitySelection,
  ): ActionHookState<In, Out, Id> => {
    const keys = new Map<string, string>()
    let recoveryKey: string | null = null
    let recoveryOptions: SubmitOptions = {}
    const preview = mint<ActionHookState<In, Out, Id>["optimisticPreview"]>(local?.optimisticPreview ?? null)
    const submitWire = (body: string, requestedKey?: string, openResult?: string): Promise<SubmitResult<Out>> => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<SubmitResult<Out>> {
        if (body !== checkedBody) return { ok: false, status: "refused", refusal: stale() }
        const idempotencyKey =
          requestedKey ?? (checkedKey !== null && body === checkedBody ? checkedKey : (keys.get(body) ?? newKey()))
        const reused = bind(idempotencyKey, action.actionId, body)
        if (reused !== null) return { ok: false, status: "refused", refusal: reused }
        keys.set(body, idempotencyKey)
        if (local !== null && checks.get(key) === ticket) settleAction(key, action.actionId, state, { status: "pending", idempotencyKey })
        const frozenValue: unknown = JSON.parse(body)
        const wireBody = local !== null ? { ...mint<object>(frozenValue), idempotencyKey } : frozenValue
        const sendOptions = { idempotencyKey, ...(openResult === undefined ? {} : { openResult }) }
        const submitted = yield* Effect.option(Effect.tryPromise(() =>
          selection === undefined ? transport.submit(action.actionId, wireBody, sendOptions) :
            transport.applyCapacity!(action.actionId, wireBody, sendOptions, selection)))
        const result = Option.isSome(submitted) ? mint<SubmitResult<Out>>(submitted.value) : null
        if (result === null || (!result.ok && result.refusal.code === "norn.submit.unknown")) {
          if (selection) {
            recoveryKey = idempotencyKey
            recoveryOptions = sendOptions
          }
          const unknown = result?.refusal ?? clientRefusal("norn.submit.unknown", UNKNOWN, "internal")
          if (local !== null && checks.get(key) === ticket) settleAction(key, action.actionId, state, { status: "unknown", idempotencyKey, message: UNKNOWN })
          return { ok: false, status: "refused", refusal: unknown }
        }
        if (!result.ok && result.refusal.category === "permission") tokens.clear()
        if (local !== null && checks.get(key) === ticket) {
          if (result.ok) {
            objects.clear()
            clearChecks()
          } else checks.delete(key)
          settleAction(
            key,
            action.actionId,
            state,
            result.ok
              ? { status: result.status === "accepted" ? "accepted" : "committed", receiptHash: result.receiptHash, output: result.output, previewMatched: preview && idempotencyKey === checkedKey ? canonical(preview.output) === canonical(result.output) : null }
              : { status: "refused", refusal: result.refusal },
          )
        } else if (result.ok) invalidate()
        else if (checks.get(key) === ticket) {
          checks.delete(key)
          calls.set(key, { actionId: action.actionId, state: blocked(result.refusal) })
          notify()
        }
        return result
    }))
    const state: ActionHookState<In, Out, Id> = {
      canRun: true,
      refusal: null,
      proof: mint<RunProof<Id>>({ run: action.actionId }),
      ...(selection === undefined ? {} : {
        recoverReceipt: async (): Promise<SubmitResult<Out>> => {
          const idempotencyKey = recoveryKey
          if (!idempotencyKey || !checkedBody || !transport.applyCapacity) return { ok: false, status: "refused", refusal: stale() }
          const recovered = await transport.applyCapacity(action.actionId, JSON.parse(checkedBody), recoveryOptions,
            { ...selection, recoverOnly: true })
          if (recovered.ok) {
            recoveryKey = null
            invalidate()
          }
          return mint<SubmitResult<Out>>(recovered)
        },
      }),
      submit: (input, proof, submitOptions) => Effect.runPromise(Effect.suspend(() => {
        if (recoveryKey !== null || checks.get(key) !== ticket || proof !== state.proof) return Effect.succeed<SubmitResult<Out>>({ ok: false, status: "refused", refusal: stale() })
        const encoded = action.encode(input)
        if (!encoded.ok) return Effect.succeed<SubmitResult<Out>>({ ok: false, status: "refused", refusal: invalidInput(encoded) })
        return Effect.promise(() => submitWire(canonical(encoded.value), submitOptions?.idempotencyKey, submitOptions?.openResult))
      })),
      maskedFields: local?.maskedFields ?? [],
      revealPrompt: local?.revealPrompt ?? null,
      optimisticPreview: preview,
      settlement: null,
    }
    if (!selection) frozenSubmitters.set(state, submitWire)
    return state
  }
  const check = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In, selection?: CapacitySelection): Promise<ActionHookState<In, Out, Id>> => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<ActionHookState<In, Out, Id>> {
      if (action.reviewSubject !== undefined) return blocked<In, Out, Id>(reviewRequired())
      const key = selection === undefined ? callKey(action, call) : action.actionId + "\u0000capacity"
      const ticket = Symbol()
      checks.set(key, ticket)
      calls.delete(key)
      const body = action.encode(call)
      const checkedBody = body.ok ? canonical(body.value) : null
      const checkedKey = body.ok && options.local !== undefined ? newKey() : null
      const local = body.ok && options.local !== undefined && checkedKey !== null ? yield* localPreflight(options.local, action.actionId, body.value, checkedKey) : null
      const verdict = !body.ok
        ? { ok: false as const, refusal: invalidInput(body) }
        : local !== null
          ? local.canRun ? { ok: true as const } : { ok: false as const, refusal: local.refusal ?? clientRefusal("norn.preflight.refused", `${action.actionId} was refused`) }
          : yield* Effect.catch(Effect.tryPromise(() => transport.preflight(action.actionId, body.value)), error => Effect.succeed({
              ok: false as const,
              refusal: clientRefusal("transport.unreachable", `the preflight failed: ${reason(error.cause)}`, "internal"),
            }))
      if (checks.get(key) !== ticket) return blocked<In, Out, Id>(stale())
      const state: ActionHookState<In, Out, Id> = verdict.ok ? runnable(action, key, ticket, checkedBody, checkedKey, local, selection) : blocked(verdict.refusal, local)
      if (selection !== undefined) return state
      calls.set(key, { actionId: action.actionId, state })
      latest.set(action.actionId, key)
      notify()
      return state
  }))
  const prepare: NornClient["prepare"] = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => {
    if (action.reviewSubject !== undefined) return { ok: false, refusal: reviewRequired() }
    const encoded = action.encode(call)
    if (!encoded.ok) return { ok: false, refusal: invalidInput(encoded) }
    const body = canonical(encoded.value)
    const idempotencyKey = newKey()
    const reused = bind(idempotencyKey, action.actionId, body)
    if (reused !== null) return { ok: false, refusal: reused }
    const intentId = mint<IntentId>(`intent:${nextIntent++}`)
    intents.set(intentId, { actionId: action.actionId, body, idempotencyKey })
    return { ok: true, intent: Object.freeze({ intentId, actionId: action.actionId, idempotencyKey, body }) }
  }
  const submit: NornClient["submit"] = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, intentId: IntentId, input: In, options?: Pick<SubmitOptions, "openResult">): Promise<SubmitResult<Out>> => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<SubmitResult<Out>> {
      const intent = intents.get(intentId)
      if (intent === undefined || intent.actionId !== action.actionId) {
        return { ok: false, status: "refused", refusal: clientRefusal("norn.intent.unknown", `${intentId} is not a prepared ${action.actionId} intent`, "invalid", false) }
      }
      const encoded = action.encode(input)
      if (!encoded.ok) return { ok: false, status: "refused", refusal: invalidInput(encoded) }
      if (canonical(encoded.value) !== intent.body) {
        return { ok: false, status: "refused", refusal: clientRefusal("norn.intent.mismatch", "the input differs from the bytes the intent froze", "invalid", false) }
      }
      const held = routed.get(intentId)
      const state = held === undefined ? useNornAction(action, input) : mint<ActionHookState<In, Out, Id>>(held)
      if (!state.canRun) return { ok: false, status: "refused", refusal: state.refusal }
      const submitFrozen = frozenSubmitters.get(state)
      const result =
        submitFrozen !== undefined
          ? mint<SubmitResult<Out>>(yield* Effect.promise(() => submitFrozen(intent.body, intent.idempotencyKey, options?.openResult)))
          : yield* Effect.promise(() => state.submit(input, state.proof, { ...options, idempotencyKey: intent.idempotencyKey }))
      if (result.ok || (result.status === "refused" && result.refusal.code === "norn.submit.unknown")) routed.set(intentId, state)
      return result
  }))
  const settle = <Row>(key: string, objectType: string, state: ObjectState<Row>): void => {
    objects.set(key, { objectType, state })
  }
  const watchObject: NornClient["watchObject"] = <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>) => {
    const key = `${decoder.objectType}/${id}`
    let active = true
    const update = (state: ObjectState<Row>) => {
      if (!active) return
      clearChecks()
      settle(key, decoder.objectType, state)
      notify()
    }
    const unavailable = () => update({ status: "withheld", row: null, error: null })
    if (!transport.watch) {
      update({ status: "error", row: null, error: "Live reads are unavailable on this transport." })
      return () => { active = false }
    }
    const loading: ObjectState<Row> = { status: "loading", row: null, error: null }
    update(loading)
    const stop = transport.watch(decoder.objectType, id, raw => {
      const envelope = decodeEnvelope(raw, decoder.objectType, id)
      if (!envelope || envelope.objectType !== decoder.objectType || envelope.id !== id ||
          field(raw, "objectType") !== decoder.objectType || field(raw, "id") !== id || typeof field(raw, "withheld") !== "boolean") {
        unavailable()
        return
      }
      update(decodeRow<Row>(decoder, envelope))
    }, unavailable)
    return () => {
      if (!active) return
      active = false
      stop()
      if (objects.get(key)?.state === loading) {
        objects.delete(key)
        notify()
      }
    }
  }
  const useNornObject = <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>): ObjectState<Row> => {
    const key = `${decoder.objectType}/${id}`
    const known = objects.get(key)
    if (known !== undefined) return mint<ObjectState<Row>>(known.state)
    const loading: ObjectState<Row> = { status: "loading", row: null, error: null }
    settle(key, decoder.objectType, loading)
    Effect.runFork(Effect.match(Effect.tryPromise(() => transport.load(decoder.objectType, id)), {
      onSuccess: raw => {
        const envelope = decodeEnvelope(raw, decoder.objectType, id)
        const state: ObjectState<Row> =
          envelope === null ? { status: "error", row: null, error: "the object envelope did not decode" } : decodeRow<Row>(decoder, envelope)
        if (objects.get(key)?.state === loading) settle(key, decoder.objectType, state)
        notify()
      },
      onFailure: ({ cause: error }) => {
        if (objects.get(key)?.state === loading) settle(key, decoder.objectType, { status: "error", row: null, error: reason(error) })
        notify()
      },
    }))
    return loading
  }
  const list: NornClient["list"] = <T extends string, Row>(decoder: ObjectDecoder<T, Row>, query: ListQuery<Row> = {}) => Effect.runPromise(Effect.gen(function* () {
      if (transport.query === undefined) return { ok: false as const, refusal: clientRefusal("transport.query_unsupported", "this transport cannot list objects", "internal", false) }
      const wire: ObjectQueryWire = {
        ...(query.limit === undefined ? {} : { limit: query.limit }),
        ...(query.sort === undefined || query.sort.length === 0 ? {} : { sort: sortParam(query.sort) }),
        ...(query.filter === undefined || query.filter.length === 0 ? {} : { filter: JSON.stringify({ all: query.filter }) }),
        ...(query.after === undefined ? {} : { after: query.after }),
      }
      const response = yield* Effect.result(Effect.tryPromise(() => transport.query!(decoder.objectType, wire)))
      if (Result.isFailure(response)) {
        const error = response.failure.cause
        return { ok: false as const, refusal: error instanceof NornRequestError ? error.refusal : clientRefusal("transport.unreachable", reason(error), "internal") }
      }
      const raw = response.success
      const page = decodePage(raw, decoder.objectType)
      if (page === null) return { ok: false as const, refusal: clientRefusal("transport.malformed_page", "the query page did not decode", "internal", false) }
      const ids = objectIdOf(decoder.objectType)
      const items: Array<ListedObject<T, Row>> = []
      for (const envelope of page.records) {
        const id = ids.parse(envelope.id)
        if (id === null) return { ok: false as const, refusal: clientRefusal("transport.malformed_page", `the listed id ${JSON.stringify(envelope.id)} is not an object id`, "internal", false) }
        const state = decodeRow<Row>(decoder, envelope)
        settle(`${decoder.objectType}/${id}`, decoder.objectType, state)
        items.push({ id, state })
      }
      notify()
      return { ok: true as const, page: { items, next: page.next, total: page.total, quarantineCount: page.quarantineCount } }
  }))
  const lookupView: NornClient["lookupView"] = <Id extends string, Row>(read: ViewRead<Id, Row>, key: ViewKey<NoInfer<Row>>) => Effect.runPromise(Effect.gen(function* () {
    const lookup = transport.lookupView
    if (lookup === undefined) return { ok: false as const, refusal: clientRefusal("transport.view_unsupported", "this transport cannot look up views", "internal", false) }
    const selected = Object.freeze({ ...key })
    if (!isRecord(key) || !textKey(selected)) return { ok: false as const, refusal: clientRefusal("view.key_invalid", "expected a nonempty text key", "invalid", false) }
    const answer = yield* Effect.result(Effect.tryPromise(() => lookup.call(transport, read.viewId, selected)))
    if (Result.isFailure(answer)) {
      const error = answer.failure.cause
      return { ok: false as const, refusal: error instanceof NornRequestError ? error.refusal : clientRefusal("transport.unreachable", reason(error), "internal") }
    }
    const malformed = () => ({ ok: false as const, refusal: clientRefusal("transport.malformed_view", `invalid keyed response for ${read.viewId}`, "internal", false) })
    const raw = answer.success
    const version = field(raw, "snapshotVersion")
    const rows = field(raw, "rows")
    if (field(raw, "viewId") !== read.viewId || field(raw, "limit") !== 1 || typeof version !== "number" ||
      !Number.isSafeInteger(version) || version < 0 || !Array.isArray(rows) || rows.length > 1) return malformed()
    const closed = unopened(raw, read.viewId)
    if (closed !== null) return { ok: false as const, refusal: closed }
    if (rows.length === 0) return { ok: true as const, row: null, snapshotVersion: version }
    const row: unknown = rows[0]
    if (!Object.entries(selected).every(([name, value]) => field(row, name) === value)) return malformed()
    const result = read.decode(row)
    if (!result.ok) return malformed()
    return { ok: true as const, row: result.value, snapshotVersion: version }
  }))
  const view: NornClient["view"] = <Id extends string, Row>(read: ViewRead<Id, Row>) => Effect.runPromise(Effect.gen(function* () {
      if (transport.queryView === undefined) return { ok: false as const, refusal: clientRefusal("transport.view_unsupported", "this transport cannot read views", "internal", false) }
      const response = yield* Effect.result(Effect.tryPromise(() => transport.queryView!(read.viewId, read.limit)))
      if (Result.isFailure(response)) {
        const error = response.failure.cause
        return { ok: false as const, refusal: error instanceof NornRequestError ? error.refusal : clientRefusal("transport.unreachable", reason(error), "internal") }
      }
      const raw = response.success
      const listed = isRecord(raw) && raw["viewId"] === read.viewId ? raw["rows"] : null
      if (!Array.isArray(listed) || listed.length > read.limit) return { ok: false as const, refusal: clientRefusal("transport.malformed_view", `the rows of ${read.viewId} did not decode`, "internal", false) }
      const closed = unopened(raw, read.viewId)
      if (closed !== null) return { ok: false as const, refusal: closed }
      const rows: Array<Row> = []
      for (const [index, item] of listed.entries()) {
        const decoded = read.decode(item)
        if (!decoded.ok) return { ok: false as const, refusal: clientRefusal("transport.malformed_view", `/rows/${index}${decoded.pointer} must be ${decoded.expected}`, "internal", false) }
        rows.push(decoded.value)
      }
      return { ok: true as const, rows }
  }))
  const revealViews: NornClient["revealViews"] = <Rows extends ReadonlyArray<unknown>>(
    views: { readonly [Index in keyof Rows]: ViewToReveal<Rows[Index]> }, { purpose, idempotencyKey }: RevealReason,
  ) => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<RevealedViews<Rows>> {
    const reveal = transport.revealViews
    if (reveal === undefined) return { ok: false, refusal: clientRefusal("transport.view_unsupported", "this transport cannot open views", "internal", false) }
    const asked: ReadonlyArray<{ readonly read: ViewRead<string, unknown>; readonly key?: unknown }> = views
    const keys = asked.map(({ key }) => key === undefined ? null : Object.freeze(isRecord(key) ? { ...key } : {}))
    if (!keys.every(key => key === null || textKey(key))) return { ok: false, refusal: clientRefusal("view.key_invalid", "expected a nonempty text key", "invalid", false) }
    const request = {
      views: asked.map(({ read }, index) => {
        const key = keys[index]
        return textKey(key) ? { viewId: read.viewId, key } : { viewId: read.viewId, limit: read.limit }
      }),
      purpose, idempotencyKey,
    }
    const answer = yield* Effect.result(Effect.tryPromise(() => reveal.call(transport, request)))
    if (Result.isFailure(answer)) {
      const error = answer.failure.cause
      return { ok: false, refusal: error instanceof NornRequestError ? error.refusal : clientRefusal("transport.unreachable", reason(error), "internal") }
    }
    const malformed: RevealedViews<Rows> = { ok: false, refusal: clientRefusal("transport.malformed_view", "the opened views did not decode", "internal", false) }
    const raw = answer.success
    const version = field(raw, "snapshotVersion")
    const receiptHash = field(field(raw, "receipt"), "receiptHash")
    const opened = field(raw, "views")
    if (typeof version !== "number" || !Number.isSafeInteger(version) || version < 0 || typeof receiptHash !== "string" ||
      receiptHash.length === 0 || !Array.isArray(opened) || opened.length !== asked.length) return malformed
    const all: Array<ReadonlyArray<unknown>> = []
    for (const [index, { read }] of asked.entries()) {
      const key = keys[index] ?? null
      const one: unknown = opened[index]
      const listed = field(one, "rows")
      if (field(one, "viewId") !== read.viewId || field(one, "snapshotVersion") !== version ||
        !Array.isArray(listed) || listed.length > (key === null ? read.limit : 1)) return malformed
      const rows: Array<unknown> = []
      for (const item of listed) {
        const decoded = read.decode(item)
        if (!decoded.ok || !Object.entries(key ?? {}).every(([name, value]) => field(item, name) === value)) return malformed
        rows.push(decoded.value)
      }
      all.push(rows)
    }
    return { ok: true, rows: mint<{ readonly [Index in keyof Rows]: ReadonlyArray<Rows[Index]> }>(all), snapshotVersion: version, receiptHash }
  }))
  return {
    planCapacity: (view, goal) => planCapacity(transport, view, goal),
    watchCapacity: (view, goal, receive) => watchCapacity(transport, view, goal, receive, () => {
      clearChecks()
      notify()
    }),
    checkCapacity: (view, goal, certificate, index, action, call, input) => Effect.runPromise(Effect.gen(function* () {
      checks.delete(action.actionId + "\u0000capacity")
      const ticket = Symbol()
      planning.set(action.actionId, ticket)
      const requested = canonical(goal)
      const current = yield* Effect.promise(() => planCapacity(transport, view, goal))
      if (planning.get(action.actionId) !== ticket || canonical(goal) !== requested) return blocked(stale())
      if (!current.ok) return blocked(current.refusal)
      const { forecast } = current.certificate
      const encoded = action.encode(call)
      if (!transport.applyCapacity || options.local || goal.target?.actionId !== action.actionId || goal.target.input !== input ||
          current.certificate.certificateId !== certificate.certificateId || current.certificate.scope !== certificate.scope ||
          !forecast || forecast.blocker !== null || forecast.evidenceDigest !== certificate.forecast?.evidenceDigest ||
          !forecast.frontier.some(a => a.index === index) ||
          !encoded.ok || canonical(field(encoded.value, "ids")) !== canonical(goal.target.ids) ||
          Object.keys(action.input).length !== 1 || action.input[input]?.kind !== "int" ||
          field(field(encoded.value, "input"), input) !== goal.alternatives[index]?.[0]) return blocked(stale())
      return yield* Effect.promise(() => check(action, call, {
        certificateId: certificate.certificateId, goal: JSON.parse(requested), viewId: view.viewId, index,
      }))
    })),
    review: (action, key, version, definitionsVersion) => reviewEvidence(transport, action, key, version, definitionsVersion),
    openReview: (action, key, version, definitionsVersion) => openReview(transport, action, key, version, definitionsVersion),
    accept: answer => Effect.runPromise(Effect.gen(function* () {
      const result = yield* Effect.promise(() => acceptReview(transport, answer))
      invalidate()
      return result
    })),
    watchObject,
    prepare,
    submit,
    useNornAction,
    check,
    retry: (action, call) => {
      calls.delete(callKey(action, call))
      return check(action, call)
    },
    useNornObject,
    list,
    view,
    lookupView,
    revealViews,
    invalidate,
    subscribe: (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
  }
}

export { reviewEvidence, openReview, acceptReview, historyFor, confirmedFacts, type ReviewedClaim, type OpenedReview, type ProtectedReview, type ReviewAnswer, type ReviewCommit } from "./review.ts"
export { createHttpTransport, NornRequestError } from "./http.ts"
export type { FetchLike, HttpTransportOptions, LiveSource, NornTransport, ObjectQueryWire, RevealViewsWire } from "./http.ts"
export { clientRefusal, decodeEnvelope, decodePage, decodePending, decodeReceipt, decodeRefusal } from "./wire.ts"
export type { ActionReceipt, EnvelopePage, ObjectEnvelope, QueryTotal } from "./wire.ts"
export type { MaskMode, Masked, MaskedField, PendingDecision, Refusal, RefusalCategory, SubmitOptions, SubmitResult } from "../v2/hooks.ts"
export { isMasked, maskedValue, revealed } from "../v2/hooks.ts"
export type { Consumption }
export type { CalendarDate, Decimal, ObjectId }
export { capacitySchedules } from "./decision.ts"
export { mountCapacityDecisionPanel, type CapacityDecisionPanelOptions } from "./decision-panel.ts"
export { recordCapacity, trackCapacity } from "./live-forecast.ts"
export {
  ForecastHistory, EncryptedIndexedDbForecastHistory, appendForecastHistory, evaluateForecastHistory,
  type ForecastStep, type IssuedForecast, type RealizedOutcome, type ForecastHistoryEvent, type ForecastHistoryScope,
  type ForecastHistoryBackend, type ForecastHistoryIdentity, type EncryptedHistoryRecord,
  type ForecastHistoryReport, type HorizonScore,
} from "./forecast-history.ts"
export type { CapacityGoal, DecisionCertificate, DecisionResult } from "./decision.ts"
export type { RowCount } from "../v2/brand.ts"
export { wasmLocalCell } from "./local-cell.ts"
export type { CapabilityToken, CellWasm, Explanation, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"
export type { Settlement } from "../v2/hooks.ts"
export * from "./impact.ts"
