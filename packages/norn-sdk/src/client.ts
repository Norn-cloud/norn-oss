import { Data, Effect, Option, Schema, Result } from "effect"
/**
 * The generic governed-action client: the catalog a cell offers this caller, and one call.
 * It knows the wire contract and nothing about any domain; `norn codegen --ts` emits the
 * `ActionMap` that types a client for one admitted definition set. Wire shapes come from the
 * generated OpenAPI projection (`Schemas[...]`), so they never drift from `norn_api`.
 *
 *   GET  /v1/actions?orgId&environmentId[&objectKind=T[&objectId=I]]
 *        200 NornActionCatalog { definitionsVersion, items }: only what this caller may call.
 *   POST /v1/actions/{actionId}?orgId&environmentId[&version=N]   (norn_api::actions)
 *        body ActionRequest { input, idempotencyKey, trace? }
 *        200 ActionReceipt; 202 PendingAction (APPROVAL-1); otherwise Refusal@2, among them
 *        409 `defs.stale` when the pinned definitions version is no longer active.
 *   A 404 means the cell does not serve the route; so does the 503 a deployment with no host
 *   bound answers (`NO_HOST_ERROR`). Any other 503 that is not a Refusal@2 (a gateway's page while
 *   the host restarts) is a cell that did not answer, never "not served". A 503 that is a Refusal@2
 *   (`action.receipts_unconfigured`, say) is that refusal.
 *   A visibility or permission refusal is the one opaque 403 `authz.denied`. The guarantee is not
 *   universal: a caller the host lets call any action and that pins a stale `version` gets 409
 *   `defs.stale` for a known action but 403 `authz.denied` for an unknown one, until action-level
 *   host authorization closes that gap.
 *
 * The client never validates input and never retries on its own. A call's idempotency key
 * belongs to one user intent: mint it once (`createIntentKey`) and send the same key on every
 * retry of that intent. It is never derived from the payload, so two deliberate identical
 * submissions stay two calls. There is no mock mode; `norn dev` serves the real routes locally.
 *
 * Any other route of the contract is read and written through `get`, `post`, `put`, `delete` and `download`,
 * typed by the generated `paths`: a route, its path parameters, query, body and success document
 * come from `norn openapi`, so a server field change is a compile error in every caller. A
 * document keeps protocol numbers numeric and runtime numbers exact. A route's
 * Refusal@2 is its `refused` arm, a 404 one included (a record the route does not hold), except
 * `route.not_found`: like a 404 that is no refusal, and the deployment's no-host 503, the route is
 * not served (`NornUnavailable` with `notServed`). A success whose body is not a JSON document
 * (empty, unless the route declares that success without content, or not an object or array) is
 * `NornUnexpectedResponse`.
 */
import type { components, paths } from "./generated/norn-api.ts"
import { parseExactJson, type ExactJson } from "./exact-json.ts"
import { readDocument, type ExactDocument } from "./documents.ts"
import { resources, type Objects, type Questions, type Decisions } from "./resources.ts"
import { scenarios, type Scenarios } from "./scenarios.ts"
import { conforms } from "./shapes.ts"

export type { ExactDocument } from "./documents.ts"

type Wire = components["schemas"]

/** A wire document as a reader holds it: nothing in it is changed after it arrives. */
export type Immutable<T> = T extends (...args: never[]) => unknown ? T
  : T extends readonly (infer I)[] ? readonly Immutable<I>[]
  : T extends object ? { readonly [K in keyof T]: Immutable<T[K]> }
  : T

export type Fetch = (input: string, init?: RequestInit) => Promise<Response>

/** One action's typed contract, as `norn codegen --ts` emits it: exact decimals are strings. */
export interface ActionContract {
  readonly input: object
  readonly output: object
}

/** Action id → contract. Generated maps satisfy it; `UntypedActions` admits any id. */
export type ActionMapShape<M> = { readonly [A in keyof M]: ActionContract }

/** Object type id → its stored fields. */
export type ObjectMapShape<O> = { readonly [T in keyof O]: object }

/** A client with no generated map: any action id, any JSON object input. */
export type UntypedActions = { readonly [actionId: string]: { readonly input: { readonly [field: string]: unknown }; readonly output: object } }
export type UntypedObjects = Readonly<Record<string, Readonly<Record<string, ExactJson>>>>

/** The interface emitted by `norn codegen --ts`. */
export interface NornDefinitions<M = object, O = object> {
  readonly actions: M
  readonly objects: O
  readonly definitionsDigest: `sha256:${string}`
}

/** The action ids of a map. */
export type ActionId<M> = keyof M & string
/** What action `A` takes. */
export type ActionInput<M, A extends keyof M> = M[A] extends ActionContract ? M[A]["input"] : never
/** The output contract action `A` declares. */
export type ActionOutput<M, A extends keyof M> = M[A] extends ActionContract ? M[A]["output"] : never
/** The stored fields of object type `T`. */
export type ObjectFields<O, T extends keyof O> = O[T]

export interface Scope { readonly orgId: string; readonly environmentId: string }

/** One catalog item, as the cell serves it. */
export type ActionSummary = Immutable<Wire["NornActionSummary"]>
export type UiEffects = Immutable<Wire["NornActionUiEffects"]>
/** A committed (or replayed) call. */
export type ActionReceipt = Immutable<Wire["ActionReceipt"]>
/** An approval-gated call: nothing is committed until a decider settles it. */
export type PendingDecision = Immutable<Wire["PendingDecision"]>
export type TraceContext = Immutable<Wire["TraceContext"]>
export type RefusalCategory = Wire["RefusalCategory"]
export type RefusalReason = Immutable<Omit<Wire["NornIrRefusalReason"], "values"> & { readonly values: { readonly [path: string]: ExactJson } }>

/** One finding of a refusal, at its pointer into the request body (`/input/lines/0/quantity`), if any. */
export interface Diagnostic {
  readonly code: Wire["RefusalDiagnostic"]["code"]
  readonly message: Wire["RefusalDiagnostic"]["message"]
  readonly pointer: Wire["RefusalSpan"]["pointer"] | null
}

/**
 * A Refusal@2 as read: the whole envelope the contract requires (`conforms("Refusal")`), with each
 * finding's pointer lifted out of its span and a `null` reason omitted.
 */
export interface Refusal {
  readonly status: number
  readonly code: Wire["Refusal"]["code"]
  readonly message: Wire["Refusal"]["message"]
  readonly diagnostics: readonly Diagnostic[]
  readonly category: RefusalCategory
  readonly retryable: boolean
  readonly explanation: string
  readonly reason?: RefusalReason
  readonly decidedAt?: string
  readonly incidentId?: string
}

/**
 * What the cell answered one call with. Exactly three arms; anything else throws `NornUnavailable`
 * (or `NornUnexpectedResponse`), whose `outcome` says whether the request may have been applied.
 */
export type CallResult =
  | { readonly kind: "receipt"; readonly receipt: ActionReceipt }
  | { readonly kind: "pending"; readonly decision: PendingDecision }
  | ({ readonly kind: "refused" } & Refusal)

/**
 * A catalog read. `stale` is this client's own check, not the cell's answer: the catalog was served
 * from another definitions version than the one the client pins, so none of it is trusted.
 */
export type ActionCatalog =
  | { readonly kind: "catalog"; readonly items: readonly ActionSummary[]; readonly definitionsVersion: number }
  | { readonly kind: "stale"; readonly pinned: number; readonly served: number }
  | ({ readonly kind: "refused" } & Refusal)

/**
 * What a Norn deployment with no host bound answers every cell route with: a 503 whose JSON body
 * is `{ "error": NO_HOST_ERROR }` (Studio's Worker). The route is not served there, and no retry
 * changes that. Any other 503 that is not a Refusal@2 is a cell that did not answer.
 */
export const NO_HOST_ERROR = "No Norn host is connected to this deployment."

/**
 * The cell did not answer with a document this client can read: no receipt, decision or refusal.
 * `notServed`: the route is not served (a 404, or the deployment's no-host 503, `NO_HOST_ERROR`);
 * any other status, a gateway's 503 included, is a cell that did not answer, so a read may be
 * repeated. `status` 0: no answer arrived, or it broke off while it was read (see `cause`).
 *
 * `outcome` says what is known of this HTTP request, and of no earlier one. `not-applied` only for
 * a 404: the route does not exist, so this request did nothing. It says nothing of an earlier
 * attempt of the same intent whose answer was lost: that one may still have been applied. Otherwise it is `unknown`: the request may have reached the cell and
 * been applied before its answer was lost or garbled. Retry a write with its original idempotency
 * key, never a fresh one, so the cell replays it instead of applying it twice; a read can simply
 * be repeated.
 */
export class NornUnavailable extends Data.TaggedError("NornUnavailable")<{ message: string; cause?: unknown }> {
  readonly status: number
  readonly notServed: boolean
  readonly outcome: "not-applied" | "unknown"
  /** `options.notServed` defaults to a 404; the client sets it for the no-host 503, which it tells by its body (`answeredUnavailable`). */
  constructor(status: number, message?: string, options?: { readonly cause?: unknown; readonly notServed?: boolean }) {
    const notApplied = status === 404
    super({ message: message ?? (notApplied
      ? "The cell does not serve this route; nothing was read or saved."
      : `The cell's answer (${status === 0 ? "none arrived" : status}) could not be read, so the outcome is unknown: the request may have been applied. Retry a write with its original idempotency key, never a new one.`), ...options })
    this.name = "NornUnavailable"
    this.status = status
    this.notServed = options?.notServed ?? notApplied
    this.outcome = notApplied ? "not-applied" : "unknown"
  }
}

/**
 * A success status (2xx) whose document is not the one the contract declares: the cell said it
 * succeeded, so for a write the outcome is unknown, never failed. Retry with the original key.
 */
export class NornUnexpectedResponse extends NornUnavailable {
  constructor(status: number, document: string) {
    super(status, `The cell answered ${status} with a document that is not ${document}, so the outcome is unknown: the request may have been applied. Retry a write with its original idempotency key, never a new one.`)
    this.name = "NornUnexpectedResponse"
  }
}

/** A fresh idempotency key for one user intent: a random UUID, well inside the cell's 256-byte bound. */
const decodeJson = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Unknown))

export const createIntentKey = (): string => crypto.randomUUID()

/** The parsed body, or null when the text is not JSON. */
function parsed(text: string): unknown {
  return Option.getOrNull(decodeJson(text))
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

/**
 * A non-2xx answer that is no refusal, as `NornUnavailable`: not served for a 404, or for the 503
 * a deployment with no host bound answers (`NO_HOST_ERROR`); any other (a gateway's 503 page, a
 * 502) is a cell that did not answer.
 */
function answeredUnavailable(status: number, text: string): NornUnavailable {
  const body = status === 503 ? parsed(text) : null
  return new NornUnavailable(status, undefined, { notServed: status === 404 || (isRecord(body) && body["error"] === NO_HOST_ERROR) })
}

/**
 * Read a Refusal@2 body: null unless it is the whole envelope the contract requires
 * (`format: "norn/refusal@2"`, code, category, message, explanation, retryable, reason, and
 * well-formed findings), since anything less (a gateway's `{ code, message }`, a truncated body) is
 * not the cell's answer and the request behind it may have been applied.
 */
export function readRefusal(status: number, text: string): Refusal | null {
  return refusalOf(status, parsed(text), () => parseExactJson(text))
}

/** {@link readRefusal} over a body already read: `body` as `JSON.parse` reads it, `exact` the same body as `parseExactJson` does. */
function refusalOf(status: number, body: unknown, exact: () => ExactJson | undefined): Refusal | null {
  // The envelope is validated on its wire types first; only then are a disclosed reason's values
  // read exactly, every number as its source text (`"9007199254740993"`, `"12.500"`), as the cell's
  // runtime values are exact decimals. Nothing else is stringified.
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

// ---- Any route of the contract -----------------------------------------------------------------

/**
 * A route's non-2xx answer read as its refusal: a Refusal@2, a 404 one included (a record the
 * route does not hold), except the cell's `route.not_found`, which says the route is not served.
 * Null for anything else. Both transports apply this one check: a route's HTTP answer, and an
 * answer the cell pushes over the live socket (`body` and `exact` as `refusalOf` takes them).
 */
export function routeRefusalOf(status: number, body: unknown, exact: () => ExactJson | undefined): Refusal | null {
  const refusal = refusalOf(status, body, exact)
  return refusal === null || (status === 404 && refusal.code === "route.not_found") ? null : refusal
}

type Defined<T> = Exclude<T, undefined>
type Method = "get" | "post" | "put" | "delete"
/** The generated operation behind `route` and `method`. */
export type Operation<P extends keyof paths, M extends Method> = Defined<paths[P][M]>
type RoutesWith<M extends Method> = { [P in keyof paths]: [Operation<P, M>] extends [never] ? never : P }[keyof paths]
type SuccessStatus = 200 | 201 | 202 | 203 | 204
type MediaOf<R> = R extends { readonly content: infer C } ? keyof C & string : never
/** The media types a route answers with when it succeeds. */
export type SuccessMedia<O> = O extends { readonly responses: infer R } ? MediaOf<R[Extract<keyof R, SuccessStatus>]> : never
/** Whether `O` answers a success with something other than a JSON document (a Parquet export, …). */
type ServesFile<O> = [Exclude<SuccessMedia<O>, "application/json">] extends [never] ? false : true
type DocumentRoutesWith<M extends Method> = { [P in RoutesWith<M>]: ServesFile<Operation<P, M>> extends true ? never : P }[RoutesWith<M>]
/** Every route whose GET answers with a JSON document (or nothing): what `get` reads. */
export type GetRoute = DocumentRoutesWith<"get">
/** Every route whose POST answers with a JSON document (or nothing): what `post` calls. */
export type PostRoute = DocumentRoutesWith<"post">
export type PutRoute = DocumentRoutesWith<"put">
export type DeleteRoute = DocumentRoutesWith<"delete">
/** Every route whose GET answers with a file (`application/vnd.apache.parquet`, …): what `download` reads. */
export type FileRoute = { [P in RoutesWith<"get">]: ServesFile<Operation<P, "get">> extends true ? P : never }[RoutesWith<"get">]

/**
 * The media types each file route declares for its success: `download` accepts an answer only in
 * one of these. The compiler holds the table to the contract both ways: every file route is
 * listed, with every media type it declares and no other.
 */
export const FILE_MEDIA = {
  "/v1/objects/{type}:export": ["application/vnd.apache.parquet", "application/x-ndjson"],
} as const satisfies { readonly [P in FileRoute]: readonly SuccessMedia<Operation<P, "get">>[] }
type Unlisted = { [P in FileRoute]: Exclude<SuccessMedia<Operation<P, "get">>, (typeof FILE_MEDIA)[P][number]> }[FileRoute]
type Exhaustive<T extends never> = T
export type EveryMediaListed = Exhaustive<Unlisted>

type Responses<O> = O extends { readonly responses: infer R } ? R : never
type SuccessOf<O> = Extract<keyof Responses<O>, SuccessStatus>
/** The success statuses `O` declares without content (a `202` to a notification). */
type EmptySuccess<O> = { [S in SuccessOf<O>]: Responses<O>[S] extends { readonly content: object } ? never : S }[SuccessOf<O>]
type EmptyRoutes<M extends Method> = { [P in DocumentRoutesWith<M>]: [EmptySuccess<Operation<P, M>>] extends [never] ? never : P }[DocumentRoutesWith<M>]
type EmptyTable<M extends Method> = { readonly [P in EmptyRoutes<M>]: readonly EmptySuccess<Operation<P, M>>[] }

/**
 * The successes each route declares without content: only these may answer with an empty body,
 * which the route methods return as `document: undefined`. Any other empty success is
 * `NornUnexpectedResponse`, never an undefined document typed as the route's. The compiler holds
 * the table to the contract both ways, as it does `FILE_MEDIA`.
 */
export const EMPTY_SUCCESS = {
  GET: {},
  POST: { "/v1/mcp": [202] },
  PUT: {},
  DELETE: {},
} as const satisfies { readonly [M in Method as Uppercase<M>]: EmptyTable<M> }
type UnlistedEmpty<M extends Method, K extends keyof typeof EMPTY_SUCCESS = Uppercase<M>> = {
  [P in EmptyRoutes<M>]: Exclude<EmptySuccess<Operation<P, M>>, P extends keyof (typeof EMPTY_SUCCESS)[K] ? (typeof EMPTY_SUCCESS)[K][P] extends readonly (infer S)[] ? S : never : never>
}[EmptyRoutes<M>]
export type EveryEmptyListed = Exhaustive<{ [M in Method]: UnlistedEmpty<M> }[Method]>

type ParamsOf<O> = O extends { readonly parameters: infer X } ? X : never
type Member<X, K extends string> = X extends { readonly [P in K]?: infer V } ? Defined<V> : never
type Present<T> = [T] extends [never] ? Record<never, never> : T
type RequiredKeys<T> = { [K in keyof T]-?: Record<never, never> extends Pick<T, K> ? never : K }[keyof T]
type Slot<K extends string, T> = [keyof T] extends [never] ? { readonly [P in K]?: undefined }
  : [RequiredKeys<T>] extends [never] ? { readonly [P in K]?: T } : { readonly [P in K]: T }
type Json<C> = C extends { readonly content: { readonly "application/json": infer B } } ? B : never
type BodySlot<O> = O extends { readonly requestBody: infer R } ? [Json<R>] extends [never] ? { readonly body?: undefined } : { readonly body: Json<R> }
  : O extends { readonly requestBody?: infer R } ? [Json<Defined<R>>] extends [never] ? { readonly body?: undefined } : { readonly body?: Json<Defined<R>> }
  : { readonly body?: undefined }

/** What one route call takes: its path parameters, query (never the scope: the client names it), body, and an abort signal. */
export type RouteCall<O> = Slot<"path", Present<Member<ParamsOf<O>, "path">>>
  & Slot<"query", Omit<Present<Member<ParamsOf<O>, "query">>, keyof Scope>>
  & BodySlot<O>
  & { readonly signal?: AbortSignal }
/** `[call]`, optional when the route needs nothing. */
export type RouteArgs<O> = [RequiredKeys<RouteCall<O>>] extends [never] ? [call?: RouteCall<O>] : [call: RouteCall<O>]

type ResponseJson<R> = R extends { readonly content: { readonly "application/json": infer B } } ? B : undefined
/** The document a route answers with when it succeeds (a union when it has several successes). */
export type Success<O> = O extends { readonly responses: infer R } ? ResponseJson<R[Extract<keyof R, SuccessStatus>]> : never

/** What a route answered: its document, read exactly, or its refusal. Anything else throws `NornUnavailable`. */
export type RouteResult<T> =
  | { readonly kind: "document"; readonly status: number; readonly document: ExactDocument<T> }
  | ({ readonly kind: "refused" } & Refusal)

/** What a file route answered: the file in a media type the route declares, never decoded, or its refusal. */
export type FileResult =
  | { readonly kind: "file"; readonly status: number; readonly contentType: string; readonly bytes: ArrayBuffer }
  | ({ readonly kind: "refused" } & Refusal)

/** `route` with its `{name}` segments filled, each percent-encoded. One linear pass, no pattern. */
function fillRoute(route: string, path: Readonly<Record<string, unknown>> | undefined): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    let filled = ""
    let at = 0
    for (let open = route.indexOf("{"); open !== -1; open = route.indexOf("{", at)) {
      const close = route.indexOf("}", open + 1)
      if (close === -1) return yield* Result.fail(new TypeError(`${route} has an unclosed path parameter`))
      const name = route.slice(open + 1, close)
      const value = path?.[name]
      if (value === undefined || value === null) return yield* Result.fail(new TypeError(`${route} needs the path parameter ${name}`))
      if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean") return yield* Result.fail(new TypeError(`${route} path parameter ${name} must be a string, number or boolean`))
      filled += `${route.slice(at, open)}${encodeURIComponent(value)}`
      at = close + 1
    }
    return filled + route.slice(at)
  }), error => error)
}

/** The media type `contentType` names, parameters such as `charset` aside. */
const mediaOf = (contentType: string): string => contentType.split(";", 1)[0]?.trim().toLowerCase() ?? ""

/** Whether a success of `contentType` may be read as a JSON document: JSON, text, or no type. A file's media type never is. */
function readsAsJson(contentType: string | null): boolean {
  if (contentType === null) return true
  const media = mediaOf(contentType)
  return media === "" || media === "application/json" || media.endsWith("+json") || media.startsWith("text/")
}

export interface NornClientOptions {
  /** Prefix of every route (`https://cell.example`, `/api/host`); default none. */
  readonly baseUrl?: string
  /** The org and environment every request names; never inferred. */
  readonly scope: Scope
  readonly fetch?: Fetch
  /**
   * The cell definitions version this client was built against. Each call pins it (`version=N`),
   * so a cell that has since installed other definitions refuses with 409 `defs.stale`; a catalog
   * served from another version reads as `stale`. Read it from a catalog with `pinned(version)`.
   */
  readonly definitionsVersion?: number
  /** Extra headers on every request (an `authorization` bearer). */
  readonly headers?: () => Record<string, string> | Promise<Record<string, string>>
}

export interface CallOptions {
  /** The intent's key: the same value on every retry of one intent, a new one for a new intent. */
  readonly idempotencyKey: string
  readonly signal?: AbortSignal
  /** Pin this call to a definitions version (overrides the client's). */
  readonly definitionsVersion?: number
  /** W3C-style trace context the cell records with the call. */
  readonly trace?: TraceContext
}

export type IntentOptions = Omit<CallOptions, "idempotencyKey" | "signal"> & { readonly idempotencyKey?: string }

/** One user intent: its body and key are fixed, so `send` may be repeated after a lost answer. */
export interface Intent {
  readonly actionId: string
  readonly idempotencyKey: string
  /** The `input` member's JSON text, exactly as sent. */
  readonly input: string
  send(signal?: AbortSignal): Promise<CallResult>
}

export interface NornClient<M extends ActionMapShape<M> = UntypedActions, O extends ObjectMapShape<O> = UntypedObjects> {
  readonly scope: Scope
  readonly definitionsVersion: number | undefined
  readonly objects: Objects<O>
  readonly questions: Questions
  readonly decisions: Decisions
  readonly scenarios: Scenarios<M, O>
  /** This client pinned to `version` (a catalog's `definitionsVersion`, say). */
  pinned(version: number): NornClient<M, O>
  listActions(query?: { readonly objectKind?: string; readonly objectId?: string }, signal?: AbortSignal): Promise<ActionCatalog>
  /** Call `actionId` with typed `input` under the intent's key. */
  call<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options: CallOptions): Promise<CallResult>
  /** Call with `input` already encoded as JSON text (a form that keeps exact digits as typed). */
  callEncoded(actionId: ActionId<M>, input: string, options: CallOptions): Promise<CallResult>
  /** Fix one intent (body and a fresh key) to send, and resend, as one call. */
  intent<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options?: string | IntentOptions): Intent
  /** Read a route that answers with a JSON document. */
  get<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): Promise<RouteResult<Success<Operation<P, "get">>>>
  /** Call a route that answers with a JSON document (or nothing). */
  post<P extends PostRoute>(route: P, ...args: RouteArgs<Operation<P, "post">>): Promise<RouteResult<Success<Operation<P, "post">>>>
  put<P extends PutRoute>(route: P, ...args: RouteArgs<Operation<P, "put">>): Promise<RouteResult<Success<Operation<P, "put">>>>
  delete<P extends DeleteRoute>(route: P, ...args: RouteArgs<Operation<P, "delete">>): Promise<RouteResult<Success<Operation<P, "delete">>>>
  /** Read a route that answers with a file (an export): its bytes, never decoded as JSON. */
  download<P extends FileRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): Promise<FileResult>
  /** The scoped path a GET of `route` asks, without the base URL: what a live subscription names. */
  path<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): string
}

const json = (value: unknown, what = "action input"): string => Result.getOrThrowWith(Result.gen(function* () {
    const text = JSON.stringify(value)
    if (text === undefined) return yield* Result.fail(new TypeError(`${what} is not JSON`))
    return text
  }), error => error)

/** A request's own query members, in order (the scope is added before them). */
type Query = readonly (readonly [string, string])[]

/** A route call as the client reads it, past its types. */
interface LooseCall {
  readonly path?: Readonly<Record<string, unknown>>
  readonly query?: Readonly<Record<string, unknown>>
  readonly body?: unknown
  readonly signal?: AbortSignal
}

/** A call's route and query members, in order; absent members are left out and a list repeats its key. The scope is never the call's. */
function routeOf(template: string, call: LooseCall): { readonly path: string; readonly query: Query } {
  const query: [string, string][] = []
  for (const [key, value] of Object.entries(call.query ?? {})) {
    if (key === "orgId" || key === "environmentId") continue
    for (const item of Array.isArray(value) ? value : [value]) {
      if (item !== undefined && item !== null) query.push([key, String(item)])
    }
  }
  return { path: fillRoute(template, call.path), query }
}

export function createNornClient<D extends NornDefinitions<ActionMapShape<D["actions"]>, ObjectMapShape<D["objects"]>> = NornDefinitions<UntypedActions, UntypedObjects>>(
  options: NornClientOptions,
): NornClient<D["actions"], D["objects"]>
export function createNornClient<M extends ActionMapShape<M> = UntypedActions>(options: NornClientOptions): NornClient<M>
export function createNornClient<M extends ActionMapShape<M>, O extends ObjectMapShape<O>>(options: NornClientOptions): NornClient<M, O> {
  return makeClient<M, O>(options)
}

function makeClient<M extends ActionMapShape<M>, O extends ObjectMapShape<O>>(options: NornClientOptions): NornClient<M, O> {
  const fetcher: Fetch = options.fetch ?? ((input, init) => fetch(input, init))
  const base = options.baseUrl ?? ""
  const pin = options.definitionsVersion
  /** `path` with the scope, then its own query members: every request names the client's scope. */
  const scoped = (path: string, query: Query): string =>
    `${path}?${new URLSearchParams([["orgId", options.scope.orgId], ["environmentId", options.scope.environmentId], ...query.map(([key, value]): [string, string] => [key, value])])}`

  /**
   * One request. A signal aborted before the request is sent throws its abort as is: nothing was
   * sent. Once `fetch` is called, a write (`write`, a POST that may change the cell) that gets no
   * readable answer may have been applied, whatever went wrong (the network, the body stream, the
   * caller's abort, the host's own fetch): `NornUnavailable` with outcome `unknown`, the original
   * error as its `cause`. A read's lost answer (`TypeError`) is `NornUnavailable` too; a read's
   * abort or host error passes through as is.
   */
  function exchange(path: string, query: Query, init: RequestInit, write: boolean) {
    return Effect.gen(function* () {
      const extra = options.headers === undefined ? {} : yield* Effect.promise(() => Promise.resolve(options.headers!()))
      init.signal?.throwIfAborted()
      const transport = <T>(run: () => Promise<T>) => Effect.catch(Effect.tryPromise(run), ({ cause }) =>
        write || (cause instanceof TypeError && init.signal?.aborted !== true)
          ? Effect.fail(new NornUnavailable(0, undefined, { cause }))
          : Effect.die(cause))
      const response = yield* transport(() => fetcher(`${base}${scoped(path, query)}`, {
        ...init, headers: { ...extra, ...init.headers as Record<string, string> },
      }))
      return {
        response,
        text: transport(() => response.text()),
        bytes: transport(() => response.arrayBuffer()),
      }
    })
  }

  const request = (path: string, query: Query, init: RequestInit, write: boolean) =>
    Effect.flatMap(exchange(path, query, init, write), ({ response, text }) =>
      Effect.map(text, body => ({ status: response.status, ok: response.ok, contentType: response.headers.get("content-type"), text: body })))

  /** A non-2xx answer: its refusal, else the route is not served (a 404, the no-host 503) or the cell did not answer. */
  function refusalOrThrow(status: number, text: string): Refusal {
    return Result.getOrThrowWith(Result.gen(function* () {
      // A 404 is the route's absence whatever its body (`route.not_found`). Any other status is a
      // refusal only when it is a Refusal@2 document (`readRefusal`).
      const refusal = status === 404 ? null : readRefusal(status, text)
      if (refusal === null) return yield* Result.fail(answeredUnavailable(status, text))
      return refusal
    }), error => error)
  }

  /** A route's non-2xx answer: its refusal (`routeRefusalOf`), else the route is not served (a 404, the no-host 503) or the cell did not answer. */
  function routeRefusal(status: number, text: string): Refusal {
    return Result.getOrThrowWith(Result.gen(function* () {
      const refusal = routeRefusalOf(status, parsed(text), () => parseExactJson(text))
      if (refusal === null) return yield* Result.fail(answeredUnavailable(status, text))
      return refusal
    }), error => error)
  }

  function routeDocument(method: Uppercase<Method>, template: string, call: LooseCall = {}): Promise<RouteResult<unknown>> {
    return Effect.runPromise(Effect.gen(function* () {
      const { path, query } = routeOf(template, call)
      const body = call.body === undefined ? undefined : json(call.body, "the call's body")
      const { status, ok, text, contentType } = yield* request(path, query, {
        method,
        headers: { accept: "application/json", ...body === undefined ? {} : { "content-type": "application/json" } },
        ...body === undefined ? {} : { body },
        ...call.signal === undefined ? {} : { signal: call.signal },
      }, method !== "GET")
      if (!ok) return { kind: "refused" as const, ...routeRefusal(status, text) }
      // A file's bytes are never decoded as a document. Only a success the route declares without
      // content (a `202` to a notification, `EMPTY_SUCCESS`) has no document; any other empty body,
      // and a body that is no JSON object or array (every document the contract declares is one), is
      // not the route's document.
      if (!readsAsJson(contentType)) return yield* new NornUnexpectedResponse(status, "a JSON document")
      if (text.trim() === "") {
        const empty: readonly number[] = Object.hasOwn(EMPTY_SUCCESS[method], template) ? (EMPTY_SUCCESS[method] as { readonly [route: string]: readonly number[] })[template] ?? [] : []
        if (empty.includes(status)) return { kind: "document" as const, status, document: undefined }
        return yield* new NornUnexpectedResponse(status, "a JSON document")
      }
      const document = readDocument(text, template)
      if (document === undefined || document === null || typeof document !== "object") return yield* new NornUnexpectedResponse(status, "a JSON document")
      return { kind: "document" as const, status, document }
    }))
  }

  function download(template: string, call: LooseCall = {}): Promise<FileResult> {
    return Effect.runPromise(Effect.gen(function* () {
      const declared: readonly string[] = Object.hasOwn(FILE_MEDIA, template) ? FILE_MEDIA[template as FileRoute] : []
      const { path, query } = routeOf(template, call)
      const { response, text, bytes } = yield* exchange(path, query, { headers: { accept: "*/*" }, ...call.signal === undefined ? {} : { signal: call.signal } }, false)
      const status = response.status
      if (!response.ok) return { kind: "refused" as const, ...routeRefusal(status, yield* text) }
      const contentType = response.headers.get("content-type") ?? ""
      if (!declared.includes(mediaOf(contentType))) return yield* new NornUnexpectedResponse(status, declared.join(" or "))
      return { kind: "file" as const, status, contentType, bytes: yield* bytes }
    }))
  }

  function send(actionId: string, input: string, call: CallOptions): Promise<CallResult> {
    return Effect.runPromise(Effect.gen(function* () {
      const version = call.definitionsVersion ?? pin
      const trace = call.trace === undefined ? "" : `,"trace":${JSON.stringify(call.trace)}`
      const { status, ok, text } = yield* request(`/v1/actions/${encodeURIComponent(actionId)}`, version === undefined ? [] : [["version", String(version)]], {
        method: "POST",
        headers: { accept: "application/json", "content-type": "application/json" },
        body: `{"input":${input},"idempotencyKey":${JSON.stringify(call.idempotencyKey)}${trace}}`,
        ...call.signal === undefined ? {} : { signal: call.signal },
      }, true)
      if (status === 202) {
        const pending = parsed(text)
        const decision = isRecord(pending) ? pending["decision"] : undefined
        if (isRecord(pending) && pending["outcome"] === "pending" && conforms("PendingDecision", decision)) {
          const { id, expiresAtMs } = decision as PendingDecision
          return { kind: "pending" as const, decision: { id, expiresAtMs } }
        }
        return yield* new NornUnexpectedResponse(status, "a pending decision")
      }
      if (ok) {
        const receipt = parsed(text)
        if (!conforms("ActionReceipt", receipt)) return yield* new NornUnexpectedResponse(status, "an action receipt")
        return { kind: "receipt" as const, receipt: receipt as ActionReceipt }
      }
      return { kind: "refused" as const, ...refusalOrThrow(status, text) }
    }))
  }

  const routes = {
    get: <P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>) =>
      routeDocument("GET", route, args[0] as LooseCall | undefined) as Promise<RouteResult<Success<Operation<P, "get">>>>,
    post: <P extends PostRoute>(route: P, ...args: RouteArgs<Operation<P, "post">>) =>
      routeDocument("POST", route, args[0] as LooseCall | undefined) as Promise<RouteResult<Success<Operation<P, "post">>>>,
    put: <P extends PutRoute>(route: P, ...args: RouteArgs<Operation<P, "put">>) =>
      routeDocument("PUT", route, args[0] as LooseCall | undefined) as Promise<RouteResult<Success<Operation<P, "put">>>>,
    delete: <P extends DeleteRoute>(route: P, ...args: RouteArgs<Operation<P, "delete">>) =>
      routeDocument("DELETE", route, args[0] as LooseCall | undefined) as Promise<RouteResult<Success<Operation<P, "delete">>>>,
  }
  const client: NornClient<M, O> = {
    scope: options.scope,
    definitionsVersion: pin,
    ...routes,
    ...resources<O>(routes),
    get scenarios() { return scenarioClient },
    pinned: (version) => makeClient<M, O>({ ...options, definitionsVersion: version }),
    listActions(query = {}, signal) {
      return Effect.runPromise(Effect.gen(function* () {
        const params: [string, string][] = []
        if (query.objectKind !== undefined) {
          params.push(["objectKind", query.objectKind])
          if (query.objectId !== undefined) params.push(["objectId", query.objectId])
        }
        const { status, ok, text } = yield* request("/v1/actions", params, { headers: { accept: "application/json" }, ...signal === undefined ? {} : { signal } }, false)
        if (ok) {
          const document = parsed(text)
          if (!conforms("NornActionCatalog", document)) return yield* new NornUnexpectedResponse(status, "an action catalog")
          const catalog = document as { readonly definitionsVersion: number; readonly items: readonly ActionSummary[] }
          const served = catalog.definitionsVersion
          if (pin !== undefined && served !== pin) return { kind: "stale" as const, pinned: pin, served }
          return { kind: "catalog" as const, items: catalog.items, definitionsVersion: served }
        }
        return { kind: "refused" as const, ...refusalOrThrow(status, text) }
      }))
    },
    call(actionId, input, call) {
      return send(actionId, json(input), call)
    },
    callEncoded(actionId, input, call) {
      return send(actionId, input, call)
    },
    intent(actionId, input, keyOrOptions) {
      const { idempotencyKey = createIntentKey(), trace, definitionsVersion } =
        typeof keyOrOptions === "string" ? { idempotencyKey: keyOrOptions } : keyOrOptions ?? {}
      const body = json(input)
      const call: CallOptions = {
        idempotencyKey,
        ...definitionsVersion === undefined ? {} : { definitionsVersion },
        ...trace === undefined ? {} : { trace: { ...trace } },
      }
      return {
        actionId,
        idempotencyKey,
        input: body,
        send: (signal) => send(actionId, body, { ...call, ...signal === undefined ? {} : { signal } }),
      }
    },
    download: <P extends FileRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>) => download(route, args[0] as LooseCall | undefined),
    path: <P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>) => {
      const { path, query } = routeOf(route, (args[0] ?? {}) as LooseCall)
      return scoped(path, query)
    },
  }
  const scenarioClient = scenarios(client)
  return client
}
