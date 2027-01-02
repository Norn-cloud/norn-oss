import { Data, Effect, Option, Schema, Result } from "effect"
import type { components, paths } from "./legacy/generated/norn-api.ts"
import { parseExactJson, type ExactJson } from "./exact-json.ts"
import { readDocument, type ExactDocument } from "./documents.ts"
import { resources, type Objects, type Questions, type Decisions } from "./resources.ts"
import { scenarios, type Scenarios } from "./scenarios.ts"
import { refusalOf, routeRefusalOf } from "./refusals.ts"
import { conforms } from "./shapes.ts"

export type { ExactDocument } from "./documents.ts"

type Wire = components["schemas"]

export type Immutable<T> = T extends (...args: never[]) => unknown ? T
  : T extends readonly (infer I)[] ? readonly Immutable<I>[]
  : T extends object ? { readonly [K in keyof T]: Immutable<T[K]> }
  : T

export type Fetch = (input: string, init?: RequestInit) => Promise<Response>

/** Required fields: `input`, `output`. */
export interface ActionContract {
  readonly input: object
  readonly output: object
}

export type ActionMapShape<M> = { readonly [A in keyof M]: ActionContract }

export type ObjectMapShape<O> = { readonly [T in keyof O]: object }

export type UntypedActions = { readonly [actionId: string]: { readonly input: { readonly [field: string]: unknown }; readonly output: object } }
export type UntypedObjects = Readonly<Record<string, Readonly<Record<string, ExactJson>>>>

/** Required fields: `actions`, `objects`, `definitionsDigest`. */
export interface NornDefinitions<M = object, O = object> {
  readonly actions: M
  readonly objects: O
  readonly definitionsDigest: `sha256:${string}`
}

export type ActionId<M> = keyof M & string
export type ActionInput<M, A extends keyof M> = M[A] extends ActionContract ? M[A]["input"] : never
export type ActionOutput<M, A extends keyof M> = M[A] extends ActionContract ? M[A]["output"] : never
export type ObjectFields<O, T extends keyof O> = O[T]

/** Required fields: `orgId`, `environmentId`. */
export interface Scope { readonly orgId: string; readonly environmentId: string }

/** Uses `NornActionSummary` from `Wire`. */
export type ActionSummary = Immutable<Wire["NornActionSummary"]>
/** Uses `NornActionUiEffects` from `Wire`. */
export type UiEffects = Immutable<Wire["NornActionUiEffects"]>
/** Uses `ActionReceipt` from `Wire`. */
export type ActionReceipt = Immutable<Wire["ActionReceipt"]>
/** Uses `PendingDecision` from `Wire`. */
export type PendingDecision = Immutable<Wire["PendingDecision"]>
/** Uses `TraceContext` from `Wire`. */
export type TraceContext = Immutable<Wire["TraceContext"]>
/** Uses `RefusalCategory` from `Wire`. */
export type RefusalCategory = Wire["RefusalCategory"]
/** Uses `NornIrRefusalReason` from `Wire`. */
export type RefusalReason = Immutable<Omit<Wire["NornIrRefusalReason"], "values"> & { readonly values: { readonly [path: string]: ExactJson } }>

/** Required fields: `code`, `message`, `pointer`. */
export interface Diagnostic {
  readonly code: Wire["RefusalDiagnostic"]["code"]
  readonly message: Wire["RefusalDiagnostic"]["message"]
  readonly pointer: Wire["RefusalSpan"]["pointer"] | null
}

/** Required fields: `status`, `code`, `message`, `diagnostics`, `category`, `retryable`, `explanation`. Optional fields: `reason`, `decidedAt`, `incidentId`. */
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

export type CallResult =
  | { readonly kind: "receipt"; readonly receipt: ActionReceipt }
  | { readonly kind: "pending"; readonly decision: PendingDecision }
  | ({ readonly kind: "refused" } & Refusal)

export type ActionCatalog =
  | { readonly kind: "catalog"; readonly items: readonly ActionSummary[]; readonly definitionsVersion: number }
  | { readonly kind: "stale"; readonly pinned: number; readonly served: number }
  | ({ readonly kind: "refused" } & Refusal)

export const NO_HOST_ERROR = "No Norn host is connected to this deployment."

export class NornUnavailable extends Data.TaggedError("NornUnavailable")<{ message: string; cause?: unknown }> {
  readonly status: number
  readonly notServed: boolean
  readonly outcome: "not-applied" | "unknown"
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

export class NornUnexpectedResponse extends NornUnavailable {
  constructor(status: number, document: string) {
    super(status, `The cell answered ${status} with a document that is not ${document}, so the outcome is unknown: the request may have been applied. Retry a write with its original idempotency key, never a new one.`)
    this.name = "NornUnexpectedResponse"
  }
}

const decodeJson = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Unknown))

export const createIntentKey = (): string => crypto.randomUUID()

function parsed(text: string): unknown {
  return Option.getOrNull(decodeJson(text))
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

function answeredUnavailable(status: number, text: string): NornUnavailable {
  const body = status === 503 ? parsed(text) : null
  return new NornUnavailable(status, undefined, { notServed: status === 404 || (isRecord(body) && body["error"] === NO_HOST_ERROR) })
}

export function readRefusal(status: number, text: string): Refusal | null {
  return refusalOf(status, parsed(text), () => parseExactJson(text))
}

type Defined<T> = Exclude<T, undefined>
type Method = "get" | "post" | "put" | "delete"
export type Operation<P extends keyof paths, M extends Method> = Defined<paths[P][M]>
type RoutesWith<M extends Method> = { [P in keyof paths]: [Operation<P, M>] extends [never] ? never : P }[keyof paths]
type SuccessStatus = 200 | 201 | 202 | 203 | 204
type MediaOf<R> = R extends { readonly content: infer C } ? keyof C & string : never
export type SuccessMedia<O> = O extends { readonly responses: infer R } ? MediaOf<R[Extract<keyof R, SuccessStatus>]> : never
type ServesFile<O> = [Exclude<SuccessMedia<O>, "application/json">] extends [never] ? false : true
type DocumentRoutesWith<M extends Method> = { [P in RoutesWith<M>]: ServesFile<Operation<P, M>> extends true ? never : P }[RoutesWith<M>]
export type GetRoute = DocumentRoutesWith<"get">
export type PostRoute = DocumentRoutesWith<"post">
export type PutRoute = DocumentRoutesWith<"put">
export type DeleteRoute = DocumentRoutesWith<"delete">
export type FileRoute = { [P in RoutesWith<"get">]: ServesFile<Operation<P, "get">> extends true ? P : never }[RoutesWith<"get">]

export const FILE_MEDIA = {
  "/v1/objects/{type}:export": ["application/vnd.apache.parquet", "application/x-ndjson"],
} as const satisfies { readonly [P in FileRoute]: readonly SuccessMedia<Operation<P, "get">>[] }
type Unlisted = { [P in FileRoute]: Exclude<SuccessMedia<Operation<P, "get">>, (typeof FILE_MEDIA)[P][number]> }[FileRoute]
type Exhaustive<T extends never> = T
export type EveryMediaListed = Exhaustive<Unlisted>

type Responses<O> = O extends { readonly responses: infer R } ? R : never
type SuccessOf<O> = Extract<keyof Responses<O>, SuccessStatus>
type EmptySuccess<O> = { [S in SuccessOf<O>]: Responses<O>[S] extends { readonly content: object } ? never : S }[SuccessOf<O>]
type EmptyRoutes<M extends Method> = { [P in DocumentRoutesWith<M>]: [EmptySuccess<Operation<P, M>>] extends [never] ? never : P }[DocumentRoutesWith<M>]
type EmptyTable<M extends Method> = { readonly [P in EmptyRoutes<M>]: readonly EmptySuccess<Operation<P, M>>[] }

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

export type RouteCall<O> = Slot<"path", Present<Member<ParamsOf<O>, "path">>>
  & Slot<"query", Omit<Present<Member<ParamsOf<O>, "query">>, keyof Scope>>
  & BodySlot<O>
  & { readonly signal?: AbortSignal }
export type RouteArgs<O> = [RequiredKeys<RouteCall<O>>] extends [never] ? [call?: RouteCall<O>] : [call: RouteCall<O>]

type ResponseJson<R> = R extends { readonly content: { readonly "application/json": infer B } } ? B : undefined
export type Success<O> = O extends { readonly responses: infer R } ? ResponseJson<R[Extract<keyof R, SuccessStatus>]> : never

export type RouteResult<T> =
  | { readonly kind: "document"; readonly status: number; readonly document: ExactDocument<T> }
  | ({ readonly kind: "refused" } & Refusal)

export type FileResult =
  | { readonly kind: "file"; readonly status: number; readonly contentType: string; readonly bytes: ArrayBuffer }
  | ({ readonly kind: "refused" } & Refusal)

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
      filled += `${route.slice(at, open)}${encodePathSegment(value, `${route} path parameter ${name}`)}`
      at = close + 1
    }
    return filled + route.slice(at)
  }), error => error)
}

const mediaOf = (contentType: string): string => contentType.split(";", 1)[0]?.trim().toLowerCase() ?? ""

function readsAsJson(contentType: string | null): boolean {
  if (contentType === null) return true
  const media = mediaOf(contentType)
  return media === "" || media === "application/json" || media.endsWith("+json") || media.startsWith("text/")
}

/** Required fields: `scope`. Optional fields: `baseUrl`, `fetch`, `definitionsVersion`, `headers`. */
export interface NornClientOptions {
  readonly baseUrl?: string
  readonly scope: Scope
  readonly fetch?: Fetch
  readonly definitionsVersion?: number
  readonly headers?: () => Record<string, string> | Promise<Record<string, string>>
}

/** Required fields: `idempotencyKey`. Optional fields: `signal`, `definitionsVersion`, `trace`. */
export interface CallOptions {
  readonly idempotencyKey: string
  readonly signal?: AbortSignal
  readonly definitionsVersion?: number
  readonly trace?: TraceContext
}

export type IntentOptions = Omit<CallOptions, "idempotencyKey" | "signal"> & { readonly idempotencyKey?: string }

/** Required fields: `actionId`, `idempotencyKey`, `input`. */
export interface Intent {
  readonly actionId: string
  readonly idempotencyKey: string
  readonly input: string
  send(signal?: AbortSignal): Promise<CallResult>
}

/** Required fields: `scope`, `definitionsVersion`, `objects`, `questions`, `decisions`, `scenarios`. */
export interface NornClient<M extends ActionMapShape<M> = UntypedActions, O extends ObjectMapShape<O> = UntypedObjects> {
  readonly scope: Scope
  readonly definitionsVersion: number | undefined
  readonly objects: Objects<O>
  readonly questions: Questions
  readonly decisions: Decisions
  readonly scenarios: Scenarios<M, O>
  pinned(version: number): NornClient<M, O>
  listActions(query?: { readonly objectKind?: string; readonly objectId?: string }, signal?: AbortSignal): Promise<ActionCatalog>
  call<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options: CallOptions): Promise<CallResult>
  callEncoded(actionId: ActionId<M>, input: string, options: CallOptions): Promise<CallResult>
  intent<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options?: string | IntentOptions): Intent
  get<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): Promise<RouteResult<Success<Operation<P, "get">>>>
  post<P extends PostRoute>(route: P, ...args: RouteArgs<Operation<P, "post">>): Promise<RouteResult<Success<Operation<P, "post">>>>
  put<P extends PutRoute>(route: P, ...args: RouteArgs<Operation<P, "put">>): Promise<RouteResult<Success<Operation<P, "put">>>>
  delete<P extends DeleteRoute>(route: P, ...args: RouteArgs<Operation<P, "delete">>): Promise<RouteResult<Success<Operation<P, "delete">>>>
  download<P extends FileRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): Promise<FileResult>
  path<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): string
}

const json = (value: unknown, what = "action input"): string => Result.getOrThrowWith(Result.gen(function* () {
    const text = JSON.stringify(value)
    if (text === undefined) return yield* Result.fail(new TypeError(`${what} is not JSON`))
    return text
  }), error => error)

type Query = readonly (readonly [string, string])[]

interface LooseCall {
  readonly path?: Readonly<Record<string, unknown>>
  readonly query?: Readonly<Record<string, unknown>>
  readonly body?: unknown
  readonly signal?: AbortSignal
}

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
  const base = normalizeBaseUrl(options.baseUrl)
  const pin = options.definitionsVersion
  const scoped = (path: string, query: Query): string =>
    `${path}?${new URLSearchParams([["orgId", options.scope.orgId], ["environmentId", options.scope.environmentId], ...query.map(([key, value]): [string, string] => [key, value])])}`

  function exchange(path: string, query: Query, init: RequestInit, write: boolean) {
    return Effect.gen(function* () {
      const extra = options.headers === undefined ? {} : yield* Effect.promise(() => Promise.resolve(options.headers!()))
      init.signal?.throwIfAborted()
      const transport = <T>(run: () => Promise<T>) => Effect.catch(Effect.tryPromise(run), ({ cause }) =>
        write || (cause instanceof TypeError && init.signal?.aborted !== true)
          ? Effect.fail(new NornUnavailable(0, undefined, { cause }))
          : Effect.die(cause))
      const response = yield* transport(() => fetcher(`${base}${scoped(path, query)}`, {
        ...init, redirect: "error", headers: { ...extra, ...init.headers as Record<string, string> },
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

  function refusalOrThrow(status: number, text: string): Refusal {
    return Result.getOrThrowWith(Result.gen(function* () {
      const refusal = status === 404 ? null : readRefusal(status, text)
      if (refusal === null) return yield* Result.fail(answeredUnavailable(status, text))
      return refusal
    }), error => error)
  }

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

  function send(actionId: string, input: string, call: CallOptions, validateInput = false): Promise<CallResult> {
    return Effect.runPromise(Effect.gen(function* () {
      const encodedAction = encodePathSegment(actionId, "actionId")
      if (validateInput && (typeof input !== "string" || parseExactJson(input) === undefined)) {
        return yield* Effect.fail(new TypeError("encoded action input must be a single valid JSON value"))
      }
      const version = call.definitionsVersion ?? pin
      const idempotencyKey = json(call.idempotencyKey, "idempotencyKey")
      const trace = call.trace === undefined ? "" : `,"trace":${json(call.trace, "trace")}`
      const { status, ok, text } = yield* request(`/v1/actions/${encodedAction}`, version === undefined ? [] : [["version", String(version)]], {
        method: "POST",
        headers: { accept: "application/json", "content-type": "application/json" },
        body: `{"input":${input},"idempotencyKey":${idempotencyKey}${trace}}`,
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
      return send(actionId, input, call, true)
    },
    intent(actionId, input, keyOrOptions) {
      encodePathSegment(actionId, "actionId")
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

function encodePathSegment(value: unknown, label = "path segment"): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (value === undefined || value === null) return yield* Result.fail(new TypeError(`${label} is required`))
    if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean") {
      return yield* Result.fail(new TypeError(`${label} must be a string, number or boolean`))
    }
    const text = String(value)
    if (text === "" || text === "." || text === "..") {
      return yield* Result.fail(new TypeError(`${label} must not be empty or a dot segment`))
    }
    return encodeURIComponent(text)
  }), error => error)
}

function normalizeBaseUrl(baseUrl: string | undefined): string {
  if (baseUrl === undefined || baseUrl === "") return ""
  return Result.getOrThrowWith(Result.gen(function* () {
    if (typeof baseUrl !== "string") {
      return yield* Result.fail(new TypeError("Use an HTTPS base URL without credentials, query or fragment. HTTP is allowed only on loopback."))
    }
    const endpoint = yield* Result.try({
      try: () => new URL(baseUrl),
      catch: () => new TypeError("Use an HTTPS base URL without credentials, query or fragment. HTTP is allowed only on loopback."),
    })
    const loopback = endpoint.hostname === "localhost" || endpoint.hostname === "127.0.0.1" || endpoint.hostname === "[::1]"
    if (
      endpoint.username !== "" ||
      endpoint.password !== "" ||
      endpoint.search !== "" ||
      endpoint.hash !== "" ||
      endpoint.href.includes("?") ||
      endpoint.href.includes("#") ||
      (endpoint.protocol !== "https:" && !(loopback && endpoint.protocol === "http:"))
    ) {
      return yield* Result.fail(new TypeError("Use an HTTPS base URL without credentials, query or fragment. HTTP is allowed only on loopback."))
    }
    return endpoint.href.replace(/\/+$/u, "")
  }), error => error)
}
