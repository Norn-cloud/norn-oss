/**
 * Scenarios: copy-on-write forks of the live cell where governed actions run under the live rules
 * and never reach live (`norn_api::scenarios`). Every call goes through the server's own routes and
 * permission system; this module only names them.
 *
 *   POST /v1/scenarios:fork                                  fork the live head as a named scenario
 *   GET  /v1/scenarios                                       the scenarios the caller may read
 *   GET  /v1/scenarios/{scenarioId}                          one scenario
 *   POST /v1/scenarios/{scenarioId}/actions/{actionId}       a governed action inside the scenario
 *   GET  /v1/scenarios/{scenarioId}/objects/{type}[/{id}]    reads inside the scenario
 *   GET  /v1/scenarios/{scenarioId}/questions/{q}/answer     a question answered inside the scenario
 *   GET  /v1/scenarios/{scenarioId}:diff                     records and metric deltas against live or another scenario
 *   POST /v1/scenarios/{scenarioId}:propose                  the scenario's calls as pending decisions on live
 *   POST /v1/scenarios/{scenarioId}:discard                  discard it
 */
import type { CallOptions, Immutable, NornClient, Operation, RouteResult, Success } from "./client.ts"
import type { components, paths } from "./generated/norn-api.ts"

type Wire = components["schemas"]

export type Scenario = Immutable<Wire["NornScenario"]>
export type ScenarioList = Immutable<Wire["NornScenarioList"]>
export type ScenarioDiff = Immutable<Wire["NornScenarioDiff"]>
export type ScenarioProposal = Immutable<Wire["NornScenarioProposal"]>
export type ScenarioVisibility = Wire["ScenarioVisibility"]
type ActionInput = Wire["ActionRequest"]["input"]

type Answer<P extends keyof paths, M extends "get" | "post"> = Promise<RouteResult<Success<Operation<P, M>>>>

export interface ForkOptions {
  readonly visibility?: ScenarioVisibility
  /** The live commit count the caller observed; the fork refuses `scenario.stale_base` once live moved past it. */
  readonly atCommit?: number
  readonly signal?: AbortSignal
}

export interface DiffOptions {
  /** `live` (the default) or another scenario's id. */
  readonly against?: string
  /** Admitted questions to compare, at most 8. */
  readonly questions?: readonly string[]
  readonly signal?: AbortSignal
}

export interface Scenarios {
  fork(name: string, options?: ForkOptions): Answer<"/v1/scenarios:fork", "post">
  list(signal?: AbortSignal): Answer<"/v1/scenarios", "get">
  get(scenarioId: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}", "get">
  /** Call `actionId` inside the scenario under the intent's key, through the live action path. */
  call(scenarioId: string, actionId: string, input: ActionInput, options: CallOptions): Answer<"/v1/scenarios/{scenarioId}/actions/{actionId}", "post">
  object(scenarioId: string, type: string, id: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}/objects/{type}/{id}", "get">
  answer(scenarioId: string, question: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}/questions/{question}/answer", "get">
  diff(scenarioId: string, options?: DiffOptions): Answer<"/v1/scenarios/{scenarioId}:diff", "get">
  propose(scenarioId: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}:propose", "post">
  discard(scenarioId: string, signal?: AbortSignal): Answer<"/v1/scenarios/{scenarioId}:discard", "post">
}

const abort = (signal: AbortSignal | undefined) => signal === undefined ? {} : { signal }

/** The scenario routes of `client`'s cell, typed by the generated contract. */
export function scenarios(client: NornClient): Scenarios {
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
    call: (scenarioId, actionId, input, options) => client.post("/v1/scenarios/{scenarioId}/actions/{actionId}", {
      path: { scenarioId, actionId },
      ...options.definitionsVersion === undefined ? {} : { query: { version: options.definitionsVersion } },
      body: { input, idempotencyKey: options.idempotencyKey, ...options.trace === undefined ? {} : { trace: options.trace } },
      ...abort(options.signal),
    }),
    object: (scenarioId, type, id, signal) => client.get("/v1/scenarios/{scenarioId}/objects/{type}/{id}", { path: { scenarioId, type, id }, ...abort(signal) }),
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
