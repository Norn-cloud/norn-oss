import { Effect } from "effect"
import type { NornClient, ObjectFields, ObjectMapShape, Operation, RouteCall, RouteResult, Success } from "./client.ts"
import type { ExactValue } from "./documents.ts"
import type { Schemas } from "./schema.ts"

type ObjectType<O> = keyof O & string
type QueriedRecord = Schemas["NornQueriedRecord"]
type Fields<F> = ExactValue<F>
export type ObjectRecord<F> = Omit<QueriedRecord, "values" | "version" | "withheld" | "masked"> & (
  | { readonly withheld: true; readonly values: null; readonly version: null; readonly masked?: never }
  | { readonly withheld: false; readonly values: Fields<F>; readonly version: number; readonly masked?: never }
  | {
    readonly withheld: false
    readonly values: { readonly [K in keyof F]?: Fields<F[K]> | string | null }
    readonly version: number
    readonly masked: QueriedRecord["masked"] & object
  }
)
type ObjectPage<F> = Omit<Schemas["NornObjectQueryPage"], "records" | "query"> & {
  readonly records: readonly ObjectRecord<F>[]
  readonly query: { readonly sort: readonly Schemas["NornSortKey"][]; readonly filter: ObjectFilter<F> | null }
}

type QueryValue<V> = V extends number ? `${bigint}` : Extract<V, boolean | string>
type Comparable<F> = { [K in keyof F]-?: QueryValue<F[K]> extends never ? never : K }[keyof F] & string
type OneValue = "eq" | "ne" | "contains" | "prefix" | "lt" | "lte" | "gt" | "gte"
type Predicate<V> =
  | { readonly op: "empty" | "present"; readonly value?: never }
  | { readonly op: OneValue; readonly value: V }
  | { readonly op: "in"; readonly value: readonly V[] }
  | { readonly op: "between"; readonly value: readonly [V, V] }
/** Scalar values use the wire grammar. The cell checks the operators allowed for each property. */
export type ObjectFilter<F> = {
  readonly all: readonly {
    [K in Comparable<F>]: { readonly property: K } & Predicate<QueryValue<F[K]>>
  }[Comparable<F>][]
}

export interface ReadOptions {
  readonly signal?: AbortSignal
}
export interface ObjectQueryOptions<F> extends ReadOptions {
  readonly after?: string
  readonly limit?: number
  readonly sort?: readonly { readonly property: Comparable<F>; readonly direction: Schemas["NornSortDirection"] }[]
  readonly filter?: ObjectFilter<F>
}

export interface Objects<O> {
  get<T extends ObjectType<O>>(type: T, id: string, options?: ReadOptions): Promise<RouteResult<ObjectRecord<ObjectFields<O, T>>>>
  query<T extends ObjectType<O>>(type: T, options?: ObjectQueryOptions<NoInfer<ObjectFields<O, T>>>): Promise<RouteResult<ObjectPage<ObjectFields<O, T>>>>
}

export type QuestionInput = Omit<Schemas["NornIrQuestion"], "calendar" | "filter"> & {
  readonly calendar?: Schemas["NornIrQuestion"]["calendar"]
  readonly filter?: readonly (Omit<Schemas["NornIrMetricFilter"], "value"> & {
    readonly value: string | number | boolean | null
  })[]
}

export interface Questions {
  answer(question: string, options?: ReadOptions): Promise<RouteResult<Success<Operation<"/v1/questions/{question}/answer", "get">>>>
  evaluate(question: QuestionInput, options?: ReadOptions): Promise<RouteResult<Success<Operation<"/v1/questions:evaluate", "post">>>>
}

export interface DecisionListOptions extends ReadOptions, Omit<NonNullable<RouteCall<Operation<"/v1/decisions", "get">>["query"]>, "state"> {}

export interface Decisions {
  list(options?: DecisionListOptions): Promise<RouteResult<Schemas["DecisionsPage"]>>
  decide(id: string, body: Schemas["DecideRequest"], options?: ReadOptions): Promise<RouteResult<Schemas["Decided"]>>
}

/** Project the generated object type onto the policy-shaped values in a wire record. */
export function objectRecord<O, T extends ObjectType<O>>(
  result: RouteResult<QueriedRecord>,
): RouteResult<ObjectRecord<ObjectFields<O, T>>> {
  return result as RouteResult<ObjectRecord<ObjectFields<O, T>>>
}

export function resources<O extends ObjectMapShape<O>>(client: Pick<NornClient, "get" | "post">): {
  readonly objects: Objects<O>
  readonly questions: Questions
  readonly decisions: Decisions
} {
  return {
    objects: {
      get: <T extends ObjectType<O>>(type: T, id: string, options?: ReadOptions) =>
        Effect.runPromise(Effect.map(Effect.promise(() => client.get("/v1/objects/{type}/{id}", { ...options, path: { type, id } })), objectRecord<O, T>)),
      query: <T extends ObjectType<O>>(type: T, { signal, filter, sort, ...pagination }: ObjectQueryOptions<NoInfer<ObjectFields<O, T>>> = {}) =>
        client.get("/v1/objects/{type}", {
          ...signal === undefined ? {} : { signal },
          path: { type },
          query: {
            ...pagination,
            ...sort === undefined ? {} : { sort: sort.map(({ property, direction }) => `${property}:${direction}`).join(",") },
            ...filter === undefined ? {} : { filter: JSON.stringify(filter) },
          },
        }) as Promise<RouteResult<ObjectPage<ObjectFields<O, T>>>>,
    },
    questions: {
      answer: (question, options) => client.get("/v1/questions/{question}/answer", { ...options, path: { question } }),
      evaluate: (question, options) => client.post("/v1/questions:evaluate", { ...options, body: { question } }),
    },
    decisions: {
      list: ({ signal, ...query }: DecisionListOptions = {}) => client.get("/v1/decisions", {
        ...signal === undefined ? {} : { signal },
        query: { ...query, state: "pending" },
      }),
      decide: (id, body, options) => client.post("/v1/decisions/{id}:decide", { ...options, path: { id }, body }),
    },
  }
}
