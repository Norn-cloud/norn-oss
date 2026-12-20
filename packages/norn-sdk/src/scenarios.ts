import { Effect } from "effect"
import type {
  ActionId, ActionInput, ActionMapShape, CallOptions, Immutable, NornClient, ObjectFields, ObjectMapShape,
  Operation, RouteResult, Success, UntypedActions, UntypedObjects,
} from "./client.ts"
import type { components, paths } from "./legacy/generated/norn-api.ts"
import { objectRecord, type ObjectRecord } from "./resources.ts"

type Wire = components["schemas"]

/** Uses `NornScenario` from `Wire`. */
export type Scenario = Immutable<Wire["NornScenario"]>
/** Uses `NornScenarioList` from `Wire`. */
export type ScenarioList = Immutable<Wire["NornScenarioList"]>
/** Uses `NornScenarioDiff` from `Wire`. */
export type ScenarioDiff = Immutable<Wire["NornScenarioDiff"]>
/** Uses `NornScenarioProposal` from `Wire`. */
export type ScenarioProposal = Immutable<Wire["NornScenarioProposal"]>
/** Uses `ScenarioVisibility` from `Wire`. */
export type ScenarioVisibility = Wire["ScenarioVisibility"]

type Answer<P extends keyof paths, M extends "get" | "post"> = Promise<RouteResult<Success<Operation<P, M>>>>

/** Optional fields: `visibility`, `atCommit`, `signal`. */
export interface ForkOptions {
  readonly visibility?: ScenarioVisibility
  readonly atCommit?: number
  readonly signal?: AbortSignal
}

/** Optional fields: `against`, `questions`, `signal`. */
export interface DiffOptions {
  readonly against?: string
  readonly questions?: readonly string[]
  readonly signal?: AbortSignal
}

export interface Scenarios<M = UntypedActions, O = UntypedObjects> {
  fork(name: string, options?: ForkOptions): Answer<"/v1/scenarios:fork", "post">
  list(signal?: AbortSignal): Answer<"/v1/scenarios", "get">
  get(scenarioId: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}", "get">
  call<A extends ActionId<M>>(scenarioId: string, actionId: A, input: ActionInput<M, A>, options: CallOptions): Answer<"/v1/scenarios/{scenarioId}/actions/{actionId}", "post">
  object<T extends keyof O & string>(scenarioId: string, type: T, id: string, signal?: AbortSignal): Promise<RouteResult<ObjectRecord<ObjectFields<O, T>>>>
  answer(scenarioId: string, question: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}/questions/{question}/answer", "get">
  diff(scenarioId: string, options?: DiffOptions): Answer<"/v1/scenarios/{scenarioId}:diff", "get">
  propose(scenarioId: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}:propose", "post">
  discard(scenarioId: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}:discard", "post">
}

const abort = (signal: AbortSignal | undefined) => signal === undefined ? {} : { signal }

export function scenarios<M extends ActionMapShape<M>, O extends ObjectMapShape<O>>(client: NornClient<M, O>): Scenarios<M, O> {
  return {
    fork: (name, options = {}) => client.post("/v1/scenarios:fork", {
      body: {
        name,
        ...options.visibility === undefined ? {} : { visibility: options.visibility },
        ...options.atCommit === undefined ? {} : { atCommit: options.atCommit },
      },
      ...abort(options.signal),
    }),
    list: (signal) => client.get("/v1/scenarios", { ...abort(signal) }),
    get: (scenarioId, signal) => client.get("/v1/scenarios/{scenarioId}", { path: { scenarioId }, ...abort(signal) }),
    call(scenarioId, actionId, input, options) {
      const version = options.definitionsVersion ?? client.definitionsVersion
      return client.post("/v1/scenarios/{scenarioId}/actions/{actionId}", {
        path: { scenarioId, actionId },
        ...version === undefined ? {} : { query: { version } },
        body: { input: input as Wire["NornActionInput"], idempotencyKey: options.idempotencyKey, ...options.trace === undefined ? {} : { trace: options.trace } },
        ...abort(options.signal),
      })
    },
    object: <T extends keyof O & string>(scenarioId: string, type: T, id: string, signal?: AbortSignal) =>
      Effect.runPromise(Effect.map(Effect.promise(() => client.get("/v1/scenarios/{scenarioId}/objects/{type}/{id}", { path: { scenarioId, type, id }, ...abort(signal) })), objectRecord<O, T>)),
    answer: (scenarioId, question, signal) => client.get("/v1/scenarios/{scenarioId}/questions/{question}/answer", { path: { scenarioId, question }, ...abort(signal) }),
    diff: (scenarioId, options = {}) => client.get("/v1/scenarios/{scenarioId}:diff", {
      path: { scenarioId },
      query: {
        ...options.against === undefined ? {} : { against: options.against },
        ...options.questions === undefined ? {} : { question: [...options.questions] },
      },
      ...abort(options.signal),
    }),
    propose: (scenarioId, signal) => client.post("/v1/scenarios/{scenarioId}:propose", { path: { scenarioId }, ...abort(signal) }),
    discard: (scenarioId, signal) => client.post("/v1/scenarios/{scenarioId}:discard", { path: { scenarioId }, ...abort(signal) }),
  }
}
