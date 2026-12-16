import { Data, Effect, Option, Result } from "effect"
import { type CalendarDate, type Decimal, type ObjectId, mint } from "../v2/brand.ts"
import type { Consumption } from "../v2/define.ts"
import {
  type ActionHookState,
  type ActionRef,
  type MaskMode,
  type Masked,
  type MaskedField,
  type Refusal,
  type RunProof,
  type Settlement,
  type SubmitResult,
  maskedValue,
  revealed,
} from "../v2/hooks.ts"
import { NornRequestError, type NornTransport, type ObjectQueryWire } from "./http.ts"
import type { CapabilityToken, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"
import { type ObjectEnvelope, type QueryTotal, clientRefusal, decodeEnvelope, decodePage, field, isRecord, maskMode } from "./wire.ts"

export type CoreTypeJson =
  | { readonly kind: "bool" | "currency" | "instant" | "date" | "duration" | "json-ext" }
  | { readonly kind: "int"; readonly lo: number | `${bigint}`; readonly hi: number | `${bigint}` }
  | { readonly kind: "decimal"; readonly scale: number; readonly lo: string; readonly hi: string }
  | { readonly kind: "quantity"; readonly amount: { readonly scale: number; readonly lo: string; readonly hi: string } }
  | { readonly kind: "text"; readonly maxBytes: number }
  | { readonly kind: "enum"; readonly values: ReadonlyArray<string> }
  | { readonly kind: "option"; readonly inner: FieldSchema }
  | { readonly kind: "list"; readonly elem: FieldSchema; readonly maxLen: number }
  | { readonly kind: "record"; readonly members: Readonly<Record<string, FieldSchema>> }

export type Decoded<V> = { readonly ok: true; readonly value: V } | { readonly ok: false; readonly pointer: string; readonly expected: string }

export type FieldSchema = CoreTypeJson | { readonly kind: "link" | "links"; readonly target: string }

const MAX_ID_BYTES = 256
const DECIMAL = /^-?(?:0|[1-9]\d*)(?:\.(\d+))?$/u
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

const decimalFits = (value: unknown, scale: number): boolean => {
  if (typeof value !== "string") return false
  const match = DECIMAL.exec(value)
  return match !== null && (match[1]?.length ?? 0) <= scale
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
      return Number.isSafeInteger(value) ? pass(value) : fail(pointer, "an integer")
    case "decimal":
      return decimalFits(value, schema.scale) ? pass(value) : fail(pointer, `an exact decimal with at most ${schema.scale} fraction digits`)
    case "quantity":
      return decimalFits(value, schema.amount.scale) ? pass(value) : fail(pointer, "an exact quantity")
    case "date":
      return typeof value === "string" && parseDate(value) !== null ? pass(value) : fail(pointer, "a YYYY-MM-DD date")
    case "currency":
    case "instant":
    case "duration":
      return typeof value === "string" ? pass(value) : fail(pointer, `a ${schema.kind}`)
    case "text":
      return typeof value === "string" && encoder.encode(value).length <= schema.maxBytes ? pass(value) : fail(pointer, "text")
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

function decodeEach(schema: FieldSchema, values: ReadonlyArray<unknown>, pointer: string): Decoded<unknown> {
  const out: Array<unknown> = []
  for (const [index, item] of values.entries()) {
    const decoded = decodeField(schema, item, `${pointer}/${index}`)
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
    const decoded = decodeField(schema, row.get(name), `${pointer}/${name}`)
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
    if (mask !== null || shown !== undefined) {
      row[name] = mask ?? value ?? null
      continue
    }
    const decoded = decodeField(schema, value, `/${name}`)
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

/** Required fields: `viewId`, `limit`, `decode`. */
export interface ViewRead<Id extends string, Row> {
  readonly viewId: Id
  readonly limit: number
  readonly decode: (raw: unknown) => Decoded<Row>
}

export const viewQuery =
  <Row, const Id extends string = string>(viewId: Id, fields: Readonly<Record<string, FieldSchema>>, defaultLimit: number, maxLimit: number) =>
  (params: { readonly limit?: number } = {}): ViewRead<Id, Row> => Result.getOrThrowWith(Result.gen(function* () {
      const limit = params.limit ?? defaultLimit
      if (!Number.isInteger(limit) || limit < 1 || limit > maxLimit) return yield* Result.fail(new RangeError(`view ${viewId}: limit must be an integer in 1..${maxLimit}`))
      return { viewId, limit, decode: (raw) => mint<Decoded<Row>>(decodeRecord(fields, raw)) }
    }), error => error)

export type RequiredConfirmation = "none" | "click" | "typed"

/** Optional fields: `consumption`, `requiredConfirmation`. */
export interface ActionMeta {
  readonly consumption?: Consumption
  readonly requiredConfirmation?: RequiredConfirmation
}

/** Required fields: `ids`, `input`, `refusals`, `consumption`, `requiredConfirmation`, `refusalCodes`, `encode`, `refused`. */
export interface ActionCaller<Id extends string, In, Out, Refused extends { readonly code: string } = { readonly code: string }> extends ActionRef<Id, In, Out> {
  readonly ids: Readonly<Record<string, string>>
  readonly input: Readonly<Record<string, FieldSchema>>
  readonly refusals: Readonly<Record<string, Readonly<Record<string, FieldSchema>>>>
  readonly consumption: Consumption
  readonly requiredConfirmation: RequiredConfirmation
  readonly refusalCodes: ReadonlyArray<string>
  readonly encode: (call: In) => Decoded<unknown>
  readonly refused: (refusal: Refusal) => Refused | null
}

export const actionCaller = <In, Out, const Id extends string = string, Refused extends { readonly code: string } = never>(
  actionId: Id,
  ids: Readonly<Record<string, string>>,
  input: Readonly<Record<string, FieldSchema>>,
  refusals: Readonly<Record<string, Readonly<Record<string, FieldSchema>>>> = {},
  meta: ActionMeta = {},
): ActionCaller<Id, In, Out, Refused> => {
  const idFields: Readonly<Record<string, FieldSchema>> = Object.fromEntries(Object.entries(ids).map(([name, target]) => [name, { kind: "link", target }]))
  return {
    actionId,
    ids,
    input,
    refusals,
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
      const payload = new Map(Object.entries(refusals)).get(refusal.code)
      if (payload === undefined) return null
      if (Object.keys(payload).length === 0) return mint<Refused>({ code: refusal.code })
      const decoded = decodeRecord(payload, refusal.reason?.values ?? {}, "/reason/values")
      return decoded.ok ? mint<Refused>({ code: refusal.code, payload: decoded.value }) : null
    },
  }
}

export type Send = (url: string, init?: RequestInit) => Promise<Response>

class HostResponseError extends Data.TaggedError("HostResponseError")<{ message: string }> {}

export function hostedTransport(base: string, send: Send = (url, init) => fetch(url, init)): NornTransport {
  const route = (actionId: string, verb = ""): string => `${base}/v2/actions/${encodeURIComponent(actionId)}${verb}`
  const post = <A>(url: string, body: unknown) => Effect.runPromise(Effect.gen(function* () {
    const response = yield* Effect.promise(() => send(url, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) }))
    const answer: unknown = yield* Effect.promise(() => response.json())
    if (!response.ok && !(typeof answer === "object" && answer !== null && "ok" in answer)) {
      return yield* new HostResponseError({ message: `${url}: ${response.status}` })
    }
    return mint<A>(answer)
  }))
  return {
    authorize: (actionId, body) => post<CapabilityToken>(route(actionId, "/capability"), body),
    preflight: (actionId, body) => post<{ readonly ok: true } | { readonly ok: false; readonly refusal: Refusal }>(route(actionId, "/preflight"), body),
    submit: (actionId, body, options) => post<SubmitResult<unknown>>(
      route(actionId),
      options?.idempotencyKey !== undefined && isRecord(body) && !("idempotencyKey" in body)
        ? { ...body, idempotencyKey: options.idempotencyKey }
        : body,
    ),
    load: (objectType, id) => Effect.runPromise(Effect.gen(function* () {
      const response = yield* Effect.promise(() => send(`${base}/v1/objects/${encodeURIComponent(objectType)}/${encodeURIComponent(id)}`))
      if (!response.ok) return yield* new HostResponseError({ message: `${objectType}/${id}: ${response.status}` })
      return yield* Effect.promise(() => response.json())
    })),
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

/** Required fields: `prepare`, `submit`, `useNornAction`, `check`, `retry`, `useNornObject`, `list`, `view`, `invalidate`, `subscribe`. */
export interface NornClient {
  readonly prepare: <Id extends string, In, Out>(
    action: ActionCaller<Id, In, Out>,
    call: In,
  ) => { readonly ok: true; readonly intent: PreparedIntent<Id> } | { readonly ok: false; readonly refusal: Refusal }
  readonly submit: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, intent: IntentId, input: In) => Promise<SubmitResult<Out>>
  readonly useNornAction: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call?: In) => ActionHookState<In, Out, Id>
  readonly check: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => Promise<ActionHookState<In, Out, Id>>
  readonly retry: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => Promise<ActionHookState<In, Out, Id>>
  readonly useNornObject: <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>) => ObjectState<Row>
  readonly list: <T extends string, Row>(
    decoder: ObjectDecoder<T, Row>,
    query?: ListQuery<Row>,
  ) => Promise<{ readonly ok: true; readonly page: ObjectPage<T, Row> } | { readonly ok: false; readonly refusal: Refusal }>
  readonly view: <Id extends string, Row>(
    read: ViewRead<Id, Row>,
  ) => Promise<{ readonly ok: true; readonly rows: ReadonlyArray<Row> } | { readonly ok: false; readonly refusal: Refusal }>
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
  const frozenSubmitters = new WeakMap<object, (body: string, idempotencyKey: string) => Promise<SubmitResult<unknown>>>()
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
  const invalidate = (scope: InvalidateScope = {}): void => {
    const callScoped = scope.actionId !== undefined || scope.objectType === undefined
    for (const [key, entry] of calls) if (callScoped && (scope.actionId === undefined || scope.actionId === entry.actionId)) calls.delete(key)
    const objectScoped = scope.actionId === undefined || scope.objectType !== undefined
    for (const [key, entry] of objects) {
      const typed = scope.objectType === undefined || scope.objectType === entry.objectType
      if (objectScoped && typed && (scope.id === undefined || key === `${entry.objectType}/${scope.id}`)) objects.delete(key)
    }
    notify()
  }
  const callKey = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In): string => {
    const encoded = action.encode(call)
    return encoded.ok ? canonical(encoded.value) : `${action.actionId}\u0000invalid\u0000${canonical(call)}`
  }
  const useNornAction = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call?: In): ActionHookState<In, Out, Id> => {
    const key = call === undefined ? latest.get(action.actionId) : callKey(action, call)
    const known = key === undefined ? undefined : calls.get(key)
    return known === undefined
      ? blocked(clientRefusal("norn.preflight.pending", `${action.actionId} has not been checked yet`))
      : mint<ActionHookState<In, Out, Id>>(known.state)
  }
  const settleAction = <Id extends string, In, Out>(key: string, actionId: Id, state: ActionHookState<In, Out, Id>, settlement: Settlement<Out>): void => {
    calls.set(key, { actionId, state: { ...state, settlement } })
    latest.set(actionId, key)
    notify()
  }
  const runnable = <Id extends string, In, Out>(
    action: ActionCaller<Id, In, Out>,
    key: string,
    checkedBody: string | null,
    checkedKey: string | null,
    local: LocalPreflight | null,
  ): ActionHookState<In, Out, Id> => {
    const keys = new Map<string, string>()
    const preview = mint<ActionHookState<In, Out, Id>["optimisticPreview"]>(local?.optimisticPreview ?? null)
    const submitWire = (body: string, requestedKey?: string): Promise<SubmitResult<Out>> => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<SubmitResult<Out>> {
        const idempotencyKey =
          requestedKey ?? (checkedKey !== null && body === checkedBody ? checkedKey : (keys.get(body) ?? newKey()))
        const reused = bind(idempotencyKey, action.actionId, body)
        if (reused !== null) return { ok: false, status: "refused", refusal: reused }
        keys.set(body, idempotencyKey)
        if (local !== null) settleAction(key, action.actionId, state, { status: "pending", idempotencyKey })
        const frozenValue: unknown = JSON.parse(body)
        const wireBody = local !== null ? { ...mint<object>(frozenValue), idempotencyKey } : frozenValue
        const submitted = yield* Effect.option(Effect.tryPromise(() =>
          transport.submit(action.actionId, wireBody, { idempotencyKey })))
        const result = Option.isSome(submitted) ? mint<SubmitResult<Out>>(submitted.value) : null
        if (result === null) {
          const unknown = clientRefusal("norn.submit.unknown", UNKNOWN, "internal")
          if (local !== null) settleAction(key, action.actionId, state, { status: "unknown", idempotencyKey, message: UNKNOWN })
          return { ok: false, status: "refused", refusal: unknown }
        }
        if (!result.ok && result.refusal.category === "permission") tokens.clear()
        if (local !== null) {
          if (result.ok) objects.clear()
          settleAction(
            key,
            action.actionId,
            state,
            result.ok
              ? { status: "committed", receiptHash: result.receiptHash, output: result.output, previewMatched: preview && idempotencyKey === checkedKey ? canonical(preview.output) === canonical(result.output) : null }
              : { status: "refused", refusal: result.refusal },
          )
        } else if (result.ok) invalidate()
        else if (result.status === "pending") {
          calls.delete(key)
          notify()
        }
        return result
    }))
    const state: ActionHookState<In, Out, Id> = {
      canRun: true,
      refusal: null,
      proof: mint<RunProof<Id>>({ run: action.actionId }),
      submit: (input, _proof, submitOptions) => Effect.runPromise(Effect.suspend(() => {
        const encoded = action.encode(input)
        if (!encoded.ok) return Effect.succeed<SubmitResult<Out>>({ ok: false, status: "refused", refusal: invalidInput(encoded) })
        return Effect.promise(() => submitWire(canonical(encoded.value), submitOptions?.idempotencyKey))
      })),
      maskedFields: local?.maskedFields ?? [],
      revealPrompt: local?.revealPrompt ?? null,
      optimisticPreview: preview,
      settlement: null,
    }
    frozenSubmitters.set(state, submitWire)
    return state
  }
  const check = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In): Promise<ActionHookState<In, Out, Id>> => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<ActionHookState<In, Out, Id>> {
      const key = callKey(action, call)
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
      const state: ActionHookState<In, Out, Id> = verdict.ok ? runnable(action, key, checkedBody, checkedKey, local) : blocked(verdict.refusal, local)
      calls.set(key, { actionId: action.actionId, state })
      latest.set(action.actionId, key)
      notify()
      return state
  }))
  const prepare: NornClient["prepare"] = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => {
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
  const submit: NornClient["submit"] = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, intentId: IntentId, input: In): Promise<SubmitResult<Out>> => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<SubmitResult<Out>> {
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
          ? mint<SubmitResult<Out>>(yield* Effect.promise(() => submitFrozen(intent.body, intent.idempotencyKey)))
          : yield* Effect.promise(() => state.submit(input, state.proof, { idempotencyKey: intent.idempotencyKey }))
      if (result.ok || (result.status === "refused" && result.refusal.code === "norn.submit.unknown")) routed.set(intentId, state)
      return result
  }))
  const settle = <Row>(key: string, objectType: string, state: ObjectState<Row>): void => {
    objects.set(key, { objectType, state })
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
      const rows: Array<Row> = []
      for (const [index, item] of listed.entries()) {
        const decoded = read.decode(item)
        if (!decoded.ok) return { ok: false as const, refusal: clientRefusal("transport.malformed_view", `/rows/${index}${decoded.pointer} must be ${decoded.expected}`, "internal", false) }
        rows.push(decoded.value)
      }
      return { ok: true as const, rows }
  }))
  return {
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
    invalidate,
    subscribe: (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
  }
}

export { createHttpTransport, NornRequestError } from "./http.ts"
export type { FetchLike, HttpTransportOptions, NornTransport, ObjectQueryWire } from "./http.ts"
export { clientRefusal, decodeEnvelope, decodePage, decodePending, decodeReceipt, decodeRefusal } from "./wire.ts"
export type { ActionReceipt, EnvelopePage, ObjectEnvelope, QueryTotal } from "./wire.ts"
export type { MaskMode, Masked, MaskedField, PendingDecision, Refusal, SubmitOptions, SubmitResult } from "../v2/hooks.ts"
export { isMasked, maskedValue, revealed } from "../v2/hooks.ts"
export type { Consumption }
export type { CalendarDate, Decimal, ObjectId }
export { wasmLocalCell } from "./local-cell.ts"
export type { CapabilityToken, CellWasm, Explanation, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"
export type { Settlement } from "../v2/hooks.ts"
