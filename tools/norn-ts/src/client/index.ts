/**
 * Framework-agnostic headless client helpers behind generated `generated/norn.ts` files: branded
 * object id codecs, schema-checked row decoders and action callers, and the `useNornAction` /
 * `useNornObject` helpers React hooks or Effect UI adapters wrap. Every branded value is minted
 * here after a check, so app code never casts to `ObjectId<T>`, `Decimal` or a run proof. The
 * browser preflight is optimistic; the server cell decides and its receipt is final.
 */
import { type CalendarDate, type Decimal, type ObjectId, mint } from "../v2/brand.ts"
import type { ActionHookState, ActionRef, Refusal, RunProof, Settlement, SubmitResult } from "../v2/hooks.ts"
import type { CapabilityToken, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"

/** A refined core type as the compiler serializes it (`norn_ir::v2::ty::CoreType`). */
export type CoreTypeJson =
  | { readonly kind: "bool" | "currency" | "instant" | "date" | "duration" | "json-ext" }
  | { readonly kind: "int"; readonly lo: number; readonly hi: number }
  | { readonly kind: "decimal"; readonly scale: number; readonly lo: string; readonly hi: string }
  | { readonly kind: "quantity"; readonly amount: { readonly scale: number; readonly lo: string; readonly hi: string } }
  | { readonly kind: "text"; readonly maxBytes: number }
  | { readonly kind: "enum"; readonly values: ReadonlyArray<string> }
  | { readonly kind: "option"; readonly inner: FieldSchema }
  | { readonly kind: "list"; readonly elem: FieldSchema; readonly maxLen: number }
  | { readonly kind: "record"; readonly members: Readonly<Record<string, FieldSchema>> }

/** A decoded value, or the JSON pointer of the first mismatch. */
export type Decoded<V> = { readonly ok: true; readonly value: V } | { readonly ok: false; readonly pointer: string; readonly expected: string }

/** One field of an object row or action input: a core type, or one or many links to an object type. */
export type FieldSchema = CoreTypeJson | { readonly kind: "link" | "links"; readonly target: string }

const MAX_ID_BYTES = 256
const DECIMAL = /^-?(?:0|[1-9]\d*)(?:\.(\d+))?$/u
const DATE = /^\d{4}-\d{2}-\d{2}$/u
const encoder = new TextEncoder()

/** Checks and brands raw ids of one object type. */
export interface ObjectIdCodec<T extends string> {
  readonly objectType: T
  /** The branded id, or `null` when `raw` is empty, too long or holds control characters. */
  readonly parse: (raw: string) => ObjectId<T> | null
}

/** The id codec of `objectType`. */
export const objectIdOf = <const T extends string>(objectType: T): ObjectIdCodec<T> => ({
  objectType,
  parse: (raw) => (isObjectId(raw) ? mint<ObjectId<T>>(raw) : null),
})

const isObjectId = (raw: string): boolean =>
  raw.length > 0 && encoder.encode(raw).length <= MAX_ID_BYTES && [...raw].every((ch) => ch >= " " && ch !== "\u007f")

/** The exact decimal `raw`, or `null` when it is not a plain decimal string. */
export const parseDecimal = (raw: string): Decimal | null => (DECIMAL.test(raw) ? mint<Decimal>(raw) : null)

/** The calendar date `raw` (`YYYY-MM-DD`), or `null` when it is not a real date. */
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

/** Decodes one JSON value against a field schema (bounds are the server's to enforce). */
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

/** Decodes a closed record; missing optional fields decode to `null`. */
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

/** A typed decoder of one object type's rows. */
export interface ObjectDecoder<T extends string, Row> {
  readonly objectType: T
  readonly fields: Readonly<Record<string, FieldSchema>>
  readonly decode: (raw: unknown) => Decoded<Row>
}

/** The row decoder of `objectType`; `Row` is the generated row type the schema checks. */
export const objectDecoder = <Row, const T extends string = string>(objectType: T, fields: Readonly<Record<string, FieldSchema>>): ObjectDecoder<T, Row> => ({
  objectType,
  fields,
  decode: (raw) => mint<Decoded<Row>>(decodeRecord(fields, raw)),
})

/** A typed action caller: the action reference plus its checked input encoder. */
export interface ActionCaller<Id extends string, In, Out> extends ActionRef<Id, In, Out> {
  readonly ids: Readonly<Record<string, string>>
  readonly input: Readonly<Record<string, FieldSchema>>
  /** The wire body of a call, or the first field that does not match the input schema. */
  readonly encode: (call: In) => Decoded<unknown>
}

/** The caller of `actionId`; `ids` maps each consumed or pinned binding to its object type. */
export const actionCaller = <In, Out, const Id extends string = string>(
  actionId: Id,
  ids: Readonly<Record<string, string>>,
  input: Readonly<Record<string, FieldSchema>>,
): ActionCaller<Id, In, Out> => {
  const idFields: Readonly<Record<string, FieldSchema>> = Object.fromEntries(Object.entries(ids).map(([name, target]) => [name, { kind: "link", target }]))
  return {
    actionId,
    ids,
    input,
    encode: (call) => {
      const body = new Map(Object.entries(mint<Readonly<Record<string, unknown>>>(call)))
      const decodedIds = decodeRecord(idFields, body.get("ids"), "/ids")
      if (!decodedIds.ok) return decodedIds
      const decodedInput = decodeRecord(input, body.get("input") ?? {}, "/input")
      if (!decodedInput.ok) return decodedInput
      return pass({ actionId, ids: decodedIds.value, input: decodedInput.value })
    },
  }
}

/** The transport a client calls: preflight, submit, row loads and the server-signed permission tokens the local cell checks. */
export interface NornTransport {
  readonly authorize: (actionId: string, body: unknown) => Promise<CapabilityToken>
  readonly preflight: (actionId: string, body: unknown) => Promise<{ readonly ok: true } | { readonly ok: false; readonly refusal: Refusal }>
  readonly submit: (actionId: string, body: unknown) => Promise<SubmitResult<unknown>>
  readonly load: (objectType: string, id: string) => Promise<unknown>
}

/** A fetch the hosted transport posts through. */
export type Send = (url: string, init?: RequestInit) => Promise<Response>

/** The hosted v2 routes: the server issues permission tokens, re-authorizes at commit and returns the final receipt. */
export function hostedTransport(base: string, send: Send = (url, init) => fetch(url, init)): NornTransport {
  const route = (actionId: string, verb = ""): string => `${base}/v2/actions/${encodeURIComponent(actionId)}${verb}`
  const post = async (url: string, body: unknown): Promise<unknown> => {
    const response = await send(url, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })
    const answer: unknown = await response.json()
    if (!response.ok && !(typeof answer === "object" && answer !== null && "ok" in answer)) throw new Error(`${url}: ${response.status}`)
    return answer
  }
  return {
    authorize: async (actionId, body) => mint<CapabilityToken>(await post(route(actionId, "/capability"), body)),
    preflight: async (actionId, body) => mint<{ readonly ok: true } | { readonly ok: false; readonly refusal: Refusal }>(await post(route(actionId, "/preflight"), body)),
    submit: async (actionId, body) => mint<SubmitResult<unknown>>(await post(route(actionId), body)),
    load: async (objectType, id) => {
      const response = await send(`${base}/v1/objects/${encodeURIComponent(objectType)}/${encodeURIComponent(id)}`)
      if (!response.ok) throw new Error(`${objectType}/${id}: ${response.status}`)
      return response.json()
    },
  }
}

/** One object's load state. */
export type ObjectState<Row> =
  | { readonly status: "loading"; readonly row: null; readonly error: null }
  | { readonly status: "ready"; readonly row: Row; readonly error: null }
  | { readonly status: "error"; readonly row: null; readonly error: string }

/** The headless client a UI binding wraps. */
export interface NornClient {
  /** The latest checked state of `action`; unchecked actions cannot run. */
  readonly useNornAction: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>) => ActionHookState<In, Out, Id>
  /** Preflights `call`; a run proof exists only when the preflight admits it. */
  readonly check: <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In) => Promise<ActionHookState<In, Out, Id>>
  /** The latest state of one object, loading it on first use. */
  readonly useNornObject: <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>) => ObjectState<Row>
  /** Called after any action or object state changes; returns the unsubscribe function. */
  readonly subscribe: (listener: () => void) => () => void
}

const unchecked = (code: string, message: string): Refusal => ({
  format: "norn/refusal@2",
  retryable: true,
  reason: null,
  code,
  category: "precondition",
  message,
  explanation: message,
})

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

export interface ClientOptions {
  readonly local?: LocalCell
  readonly nextTurn?: () => string
  readonly now?: () => number
}

const TOKEN_MARGIN_MS = 5_000

const canonical = (value: unknown): string =>
  JSON.stringify(value, (_key, item: unknown) =>
    typeof item === "object" && item !== null && !Array.isArray(item) ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b))) : item,
  )

/** A headless client over `transport`. */
export function createNornClient(transport: NornTransport, options: ClientOptions = {}): NornClient {
  const nextTurn = options.nextTurn ?? (() => crypto.randomUUID())
  const now = options.now ?? Date.now
  const actions = new Map<string, unknown>()
  const tokens = new Map<string, CapabilityToken>()
  const fetchToken = (key: string, actionId: string, body: unknown): Promise<CapabilityToken | null> =>
    transport.authorize(actionId, body).then(
      (token) => {
        tokens.set(key, token)
        return token
      },
      () => {
        tokens.delete(key)
        return null
      },
    )
  const localPreflight = async (cell: LocalCell, actionId: string, body: unknown, idempotencyKey: string): Promise<LocalPreflight> => {
    const msg = { ...mint<Omit<LocalActionMsg, "idempotencyKey">>(body), idempotencyKey }
    const key = canonical({ actionId, ids: msg.ids })
    const held = tokens.get(key)
    const cached = held !== undefined && held.claims.expiresMs - now() > TOKEN_MARGIN_MS ? held : undefined
    if (cached === undefined) tokens.delete(key)
    const first = cell.preflight(msg, cached ?? (await fetchToken(key, actionId, body)), now())
    const stale = cached !== undefined && first.refusal !== null && first.refusal.code.startsWith("authz.token_")
    return stale ? cell.preflight(msg, await fetchToken(key, actionId, body), now()) : first
  }
  const objects = new Map<string, unknown>()
  const listeners = new Set<() => void>()
  const notify = (): void => {
    for (const listener of listeners) listener()
  }
  const useNornAction = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>): ActionHookState<In, Out, Id> =>
    actions.has(action.actionId)
      ? mint<ActionHookState<In, Out, Id>>(actions.get(action.actionId))
      : blocked(unchecked("norn.preflight.pending", `${action.actionId} has not been checked yet`))
  const settle = <Id extends string, In, Out>(actionId: Id, state: ActionHookState<In, Out, Id>, settlement: Settlement<Out>): void => {
    actions.set(actionId, { ...state, settlement })
    notify()
  }
  const check = async <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In): Promise<ActionHookState<In, Out, Id>> => {
    const body = action.encode(call)
    const idempotencyKey = nextTurn()
    const checked = body.ok ? JSON.stringify(body.value) : null
    const local = body.ok && options.local ? await localPreflight(options.local, action.actionId, body.value, idempotencyKey) : null
    const verdict = !body.ok
      ? { ok: false as const, refusal: unchecked("norn.input.invalid", `${body.pointer} must be ${body.expected}`) }
      : local
        ? local.canRun ? { ok: true as const } : { ok: false as const, refusal: local.refusal ?? unchecked("norn.preflight.refused", `${action.actionId} was refused`) }
        : await transport.preflight(action.actionId, body.value)
    const preview = mint<ActionHookState<In, Out, Id>["optimisticPreview"]>(local?.optimisticPreview ?? null)
    const state: ActionHookState<In, Out, Id> = verdict.ok
      ? {
          canRun: true,
          refusal: null,
          proof: mint<RunProof<Id>>({ run: action.actionId }),
          submit: async (input) => {
            const encoded = action.encode(input)
            if (!encoded.ok) return { ok: false, refusal: unchecked("norn.input.invalid", `${encoded.pointer} must be ${encoded.expected}`) }
            const sent = JSON.stringify(encoded.value) === checked ? idempotencyKey : nextTurn()
            settle(action.actionId, state, { status: "pending", idempotencyKey: sent })
            const result = await transport.submit(action.actionId, { ...mint<object>(encoded.value), idempotencyKey: sent }).then(
              (answer) => mint<SubmitResult<Out>>(answer),
              () => null,
            )
            if (result === null) {
              settle(action.actionId, state, { status: "unknown", idempotencyKey: sent, message: UNKNOWN })
              return { ok: false, refusal: { ...unchecked("norn.submit.unknown", UNKNOWN), category: "internal" } }
            }
            if (!result.ok && result.refusal.category === "permission") tokens.clear()
            settle(
              action.actionId,
              state,
              result.ok
                ? { status: "committed", receiptHash: result.receiptHash, output: result.output, previewMatched: preview && sent === idempotencyKey ? canonical(preview.output) === canonical(result.output) : null }
                : { status: "refused", refusal: result.refusal },
            )
            return result
          },
          maskedFields: local?.maskedFields ?? [],
          revealPrompt: local?.revealPrompt ?? null,
          optimisticPreview: preview,
          settlement: null,
        }
      : blocked(verdict.refusal, local)
    actions.set(action.actionId, state)
    notify()
    return state
  }
  const useNornObject = <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>): ObjectState<Row> => {
    const key = `${decoder.objectType}/${id}`
    const known = objects.get(key)
    if (known !== undefined) return mint<ObjectState<Row>>(known)
    const loading: ObjectState<Row> = { status: "loading", row: null, error: null }
    objects.set(key, loading)
    void transport.load(decoder.objectType, id).then(
      (raw) => {
        const decoded = decoder.decode(raw)
        objects.set(
          key,
          decoded.ok ? { status: "ready", row: decoded.value, error: null } : { status: "error", row: null, error: `${decoded.pointer} must be ${decoded.expected}` },
        )
        notify()
      },
      (error: unknown) => {
        objects.set(key, { status: "error", row: null, error: String(error) })
        notify()
      },
    )
    return loading
  }
  return {
    useNornAction,
    check,
    useNornObject,
    subscribe: (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
  }
}

export type { CalendarDate, Decimal, ObjectId }
export { wasmLocalCell } from "./local-cell.ts"
export type { CapabilityToken, CellWasm, Explanation, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"
export type { Settlement } from "../v2/hooks.ts"
