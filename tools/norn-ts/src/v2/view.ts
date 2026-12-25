import { type CalendarDate, type Decimal, type QualifiedId, mint } from "./brand.ts"
import type { Operand, TypeSpec } from "./builders.ts"
import type { DomainDef, Marked, ObjectDef, ObjectView } from "./define.ts"
import { presentation, type Presentation } from "./presentation.ts"

export type AggFn = "count" | "sum" | "avg" | "min" | "max"

/** Required fields: `kind`, `fun`, `column`. */
export interface Aggregate<F extends AggFn = AggFn, C extends string = string> {
  readonly kind: "aggregate"
  readonly fun: F
  readonly column: C | null
}

export const Agg = {
  count: (): Aggregate<"count", never> => ({ kind: "aggregate", fun: "count", column: null }),
  sum: <const C extends string>(column: C): Aggregate<"sum", C> => ({ kind: "aggregate", fun: "sum", column }),
  avg: <const C extends string>(column: C): Aggregate<"avg", C> => ({ kind: "aggregate", fun: "avg", column }),
  min: <const C extends string>(column: C): Aggregate<"min", C> => ({ kind: "aggregate", fun: "min", column }),
  max: <const C extends string>(column: C): Aggregate<"max", C> => ({ kind: "aggregate", fun: "max", column }),
} as const

type Stored<S> = S extends Marked<infer Inner> ? Stored<Inner> : S extends TypeSpec<infer V> ? V : never
type PropsOf<D> = D extends ObjectDef<string, infer Props, infer _Links, infer State>
  ? Props & ([State] extends [never] ? unknown : { readonly status: TypeSpec<State> })
  : never
type KeysOf<D, V> = {
  [K in keyof PropsOf<D>]: [Stored<PropsOf<D>[K]>] extends [never] ? never : Stored<PropsOf<D>[K]> extends V ? K : never
}[keyof PropsOf<D>] &
  string
type Scalar = boolean | number | Decimal | CalendarDate | string

type UnitOf<S> = S extends Marked<infer Inner> ? UnitOf<Inner> : S extends TypeSpec<unknown, infer Unit> ? Unit : string

export type MeasuredColumn<D, S> = {
  [K in keyof S & string]: S[K] extends Aggregate<"count", never>
    ? { readonly column: K; readonly unit: string }
    : S[K] extends Aggregate<"sum", infer P>
      ? { readonly column: K; readonly unit: P extends keyof PropsOf<D> ? UnitOf<PropsOf<D>[P]> : string }
      : never
}[keyof S & string]

export type ViewColumn<D> =
  | ((row: ObjectView<D>) => unknown)
  | Aggregate<"count", never>
  | Aggregate<"sum" | "avg", KeysOf<D, number | Decimal>>
  | Aggregate<"min" | "max", KeysOf<D, Scalar | null>>

/** Required fields: `column`. Optional fields: `direction`. */
export interface OrderKey<C extends string = string> {
  readonly column: C
  readonly direction?: "asc" | "desc"
}

/** Required fields: `default`, `max`. */
export interface ViewLimit {
  readonly default: number
  readonly max: number
}

/** Required fields: `kind`, `viewId`, `from`, `where`, `groupBy`, `select`, `orderBy`, `limit`, `access`. Optional fields: `presentation`. */
export interface ViewDef<Id extends string = string, D = unknown, S = unknown, G extends ReadonlyArray<string> = ReadonlyArray<string>> {
  readonly kind: "view"
  readonly viewId: Id
  readonly presentation?: Presentation
  readonly from: D
  readonly where: ((row: ObjectView<D>) => Operand<boolean>) | null
  readonly groupBy: G
  readonly select: S
  readonly orderBy: ReadonlyArray<OrderKey>
  readonly limit: ViewLimit | null
  readonly access: QualifiedId | null
}

export const view = <
  const NS extends string,
  const Id extends string,
  const D extends ObjectDef,
  const S extends Readonly<Record<string, ViewColumn<D>>>,
  const G extends ReadonlyArray<KeysOf<D, Scalar | null>> = readonly [],
>(
  domain: DomainDef<NS>,
  spec: Presentation<NoInfer<keyof S & string>> & {
    readonly id: Id
    readonly from: D
    readonly where?: (row: ObjectView<D>) => Operand<boolean>
    readonly groupBy?: G
    readonly select: S
    readonly orderBy?: ReadonlyArray<OrderKey<keyof S & string>>
    readonly limit?: ViewLimit
    readonly access?: QualifiedId
  },
): ViewDef<`${NS}.${Id}`, D, S, G> => ({
  kind: "view",
  ...presentation(spec),
  viewId: `${domain.namespace}.${spec.id}`,
  from: spec.from,
  where: spec.where ?? null,
  groupBy: spec.groupBy ?? mint<G>([]),
  select: spec.select,
  orderBy: spec.orderBy ?? [],
  limit: spec.limit ?? null,
  access: spec.access ?? null,
})
