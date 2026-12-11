/**
 * `Norn.view`: a Tier-2 relational view over the rows of one object type. `where` and computed `select`
 * lambdas are pure; the native compiler lowers them to core programs (`norn_ir::v2::view::ViewIrV2`). A
 * `select` lambda that only reads one stored path is a field column, and `Agg.*` columns are exact
 * aggregates over each group's rows.
 */
import type { CalendarDate, Decimal, QualifiedId } from "./brand.ts"
import type { Operand, TypeSpec } from "./builders.ts"
import type { DomainDef, Marked, ObjectDef, ObjectView } from "./define.ts"

/** An exact aggregate function. */
export type AggFn = "count" | "sum" | "min" | "max"

/** An exact aggregate of `fun` over each group's rows of stored column `C` (none for `count`). */
export interface Aggregate<F extends AggFn = AggFn, C extends string = string> {
  readonly kind: "aggregate"
  readonly fun: F
  readonly column: C | null
}

/** Exact aggregates: `sum` keeps the column's scale, `min` and `max` are absent for an empty group. */
export const Agg = {
  count: (): Aggregate<"count", never> => ({ kind: "aggregate", fun: "count", column: null }),
  sum: <const C extends string>(column: C): Aggregate<"sum", C> => ({ kind: "aggregate", fun: "sum", column }),
  min: <const C extends string>(column: C): Aggregate<"min", C> => ({ kind: "aggregate", fun: "min", column }),
  max: <const C extends string>(column: C): Aggregate<"max", C> => ({ kind: "aggregate", fun: "max", column }),
} as const

type Stored<S> = S extends Marked<infer Inner> ? Stored<Inner> : S extends TypeSpec<infer V> ? V : never
type PropsOf<D> = D extends ObjectDef<string, infer Props, infer _Links, infer State>
  ? Props & ([State] extends [never] ? unknown : { readonly status: TypeSpec<State> })
  : never
/** The stored properties of `D` whose values are `V`. */
type KeysOf<D, V> = {
  [K in keyof PropsOf<D>]: [Stored<PropsOf<D>[K]>] extends [never] ? never : Stored<PropsOf<D>[K]> extends V ? K : never
}[keyof PropsOf<D>] &
  string
type Scalar = boolean | number | Decimal | CalendarDate | string

/** One `select` entry: a pure row lambda, or an aggregate over a stored column of the right type. */
export type ViewColumn<D> =
  | ((row: ObjectView<D>) => unknown)
  | Aggregate<"count", never>
  | Aggregate<"sum", KeysOf<D, number | Decimal>>
  | Aggregate<"min" | "max", KeysOf<D, Scalar>>

/** One ordering key: a selected column and its direction (ascending by default). */
export interface OrderKey<C extends string = string> {
  readonly column: C
  readonly direction?: "asc" | "desc"
}

/** Rows returned without an explicit limit, and the most a caller may ask for. */
export interface ViewLimit {
  readonly default: number
  readonly max: number
}

/** `Norn.view`: a filtered, optionally grouped and aggregated, ordered and bounded read of one object type. */
export interface ViewDef<Id extends string = string, D = unknown, S = unknown> {
  readonly kind: "view"
  readonly viewId: Id
  readonly from: D
  readonly where: ((row: ObjectView<D>) => Operand<boolean>) | null
  readonly groupBy: ReadonlyArray<string>
  readonly select: S
  readonly orderBy: ReadonlyArray<OrderKey>
  readonly limit: ViewLimit | null
  readonly access: QualifiedId | null
}

/** `Norn.view(domain, spec)`; `access` defaults to the domain's policy. */
export const view = <
  const NS extends string,
  const Id extends string,
  const D extends ObjectDef,
  const S extends Readonly<Record<string, ViewColumn<D>>>,
>(
  domain: DomainDef<NS>,
  spec: {
    readonly id: Id
    readonly from: D
    readonly where?: (row: ObjectView<D>) => Operand<boolean>
    readonly groupBy?: ReadonlyArray<KeysOf<D, Scalar>>
    readonly select: S
    readonly orderBy?: ReadonlyArray<OrderKey<keyof S & string>>
    readonly limit?: ViewLimit
    readonly access?: QualifiedId
  },
): ViewDef<`${NS}.${Id}`, D, S> => ({
  kind: "view",
  viewId: `${domain.namespace}.${spec.id}`,
  from: spec.from,
  where: spec.where ?? null,
  groupBy: spec.groupBy ?? [],
  select: spec.select,
  orderBy: spec.orderBy ?? [],
  limit: spec.limit ?? null,
  access: spec.access ?? null,
})
