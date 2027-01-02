import { Record as Dict, Schema } from "effect"
import {
  type BindingMode,
  type CalendarDate,
  type ClaimHandle,
  type Currency,
  type Decimal,
  type DecimalString,
  type IsoDate,
  type ObjectTypeName,
  type QualifiedId,
  type Rounding,
  mint,
} from "./brand.ts"
import { Define, link, marking } from "./define.ts"
import type { DomainDef, DomainLaw, ObjectDef, ObjectView, ProseSpec } from "./define.ts"
import { goal } from "./goal.ts"
import { lexicon } from "./lexicon.ts"
import { resolve, review } from "./resolve.ts"
import { view } from "./view.ts"

declare const valueType: unique symbol
declare const unitCode: unique symbol
declare const derivedBrand: unique symbol

export type TypeSpec<V, Unit extends string = string> = {
  readonly kind: string
  readonly spec?: unknown
  readonly [valueType]?: V
  readonly [unitCode]?: Unit
}
export type DerivedSpec<V, Unit extends string = string> = TypeSpec<V, Unit> & {
  readonly [derivedBrand]: true
}
export type Expr<V> = { readonly op: string; readonly args: ReadonlyArray<unknown>; readonly [valueType]?: V }
export type Native<V> = Expr<V> &
  (V extends boolean
    ? boolean
    : V extends number | Decimal
      ? number
      : V extends string
        ? V
        : V extends ReadonlyArray<unknown> | CalendarDate
          ? unknown
          : V extends object
            ? { readonly [K in keyof V]: Native<V[K]> }
            : unknown)
type Plain<V> = V & { readonly [valueType]?: never }
type OperatorValue<V, Whole = V> = V extends boolean | string | number
  ? number extends V ? V : [Whole] extends [V] ? never : V
  : never
type Computed<V> = Expr<V> | (V & Plain<OperatorValue<NoInfer<V>>>)
type TextLiteral<V extends string> = string extends V ? Plain<string> : V
type Literal<V> = V extends boolean ? Plain<boolean>
  : V extends number | Decimal ? Plain<number>
  : V extends Currency<infer C> ? TextLiteral<C>
  : V extends string ? TextLiteral<V>
  : never
export type Operand<V> = Expr<V> | Literal<V> | (null extends V ? null : never)

type ValueOf<S> = S extends TypeSpec<infer V> ? V : never
type KeyAtom = string | number | boolean
type KeyField<Row> = { [K in keyof Row]-?: Row[K] extends KeyAtom ? K : never }[keyof Row] & string
type KeyFields<Row> = readonly [KeyField<Row>, ...KeyField<Row>[]]
type KeyRecord<Row, Key> = Expr<Key> &
  ([keyof Key] extends [never] ? never
    : Exclude<keyof Key, KeyField<Row>> extends never
      ? Key extends Pick<Row, keyof Key & keyof Row> ? unknown : never
      : never)
type QueryKey<Row, Key> = [Row] extends [KeyAtom] ? Operand<Row> : KeyRecord<Row, Key>
type AgreementLabel = KeyAtom | Readonly<Record<string, KeyAtom>>
type Numeric = number | Decimal
type OrderedPeer<V> = [V] extends [never] ? Numeric | CalendarDate : V extends Numeric ? Numeric : CalendarDate

const type = <V, Unit extends string = string>(kind: string, spec?: unknown): TypeSpec<V, Unit> => (spec === undefined ? { kind } : { kind, spec })
const expr = <Out extends Expr<unknown>>(op: string, ...args: ReadonlyArray<unknown>): Out => mint<Out>({ op, args })

export const T = {
  named: <V, Unit extends string = string>(name: string, value: TypeSpec<V, Unit>): TypeSpec<V, Unit> => type("named", [name, value]),
  bool: (): TypeSpec<boolean> => type("bool"),
  int: (range: { readonly lo: number; readonly hi: number }): TypeSpec<number> => type("int", range),
  decimal: <const Unit extends string = string>(spec: {
    readonly scale: number
    readonly lo: DecimalString
    readonly hi: DecimalString
    readonly rounding?: Rounding
    readonly additivity?: { readonly kind: "additive" | "semi_additive" | "non_additive" }
  } & (
    | { readonly unit?: { readonly system: "ucum" | "qudt"; readonly code: Unit }; readonly currencySource?: never }
    | { readonly currencySource: { readonly links?: readonly string[]; readonly property: string }; readonly unit?: never }
  )): TypeSpec<Decimal, Unit> => type("decimal", spec),
  currency: <C extends string = string>(): TypeSpec<Currency<C>> => type("currency"),
  text: (spec: { readonly maxBytes: number; readonly nonBlank?: true }): TypeSpec<string> => type("text", spec),
  prose: (spec: { readonly maxBytes: number }): ProseSpec => type("prose", spec),
  personal: (spec: { readonly maxBytes: number }): TypeSpec<string, "norn.personal"> => type("personal", spec),
  enum: <const V extends readonly [string, ...string[]]>(values: V): TypeSpec<V[number]> => type("enum", values),
  instant: (): TypeSpec<string> => type("instant"),
  date: (): TypeSpec<CalendarDate> => type("date"),
  duration: (): TypeSpec<string> => type("duration"),
  option: <V, Unit extends string = string>(inner: TypeSpec<V, Unit>): TypeSpec<V | null, Unit> => type("option", inner),
  list: <V>(elem: TypeSpec<V>, spec: { readonly maxLen: number }): TypeSpec<ReadonlyArray<V>> => type("list", [elem, spec]),
  record: <const M extends Readonly<Record<string, TypeSpec<unknown>>>>(members: M): TypeSpec<{ readonly [K in keyof M]: ValueOf<M[K]> }> =>
    type("record", members),
  link,
  protected: marking,
  derivedCount: <From extends ObjectDef | ObjectTypeName>(spec: {
    readonly from: From
    readonly via: string
    readonly where?: (row: ObjectView<From>) => Operand<boolean>
    readonly hi?: number
  }): DerivedSpec<number> => mint<DerivedSpec<number>>(type("derivedCount", spec)),
  derivedSum: <From extends ObjectDef | ObjectTypeName, V extends Numeric = Decimal, Unit extends string = string>(spec: {
    readonly from: From
    readonly via: string
    readonly field: string
    readonly type: TypeSpec<V, Unit>
    readonly where?: (row: ObjectView<From>) => Operand<boolean>
    readonly negateWhen?: (row: ObjectView<From>) => Operand<boolean>
  }): DerivedSpec<V, Unit> => mint<DerivedSpec<V, Unit>>(type("derivedSum", spec)),
  through: <V = unknown>(hops: string | readonly [string, ...string[]], property: string): TypeSpec<V> =>
    type("through", [hops, property]),
  snapshot: <V = unknown>(hops: string | readonly [string, ...string[]], property: string): TypeSpec<V> =>
    type("snapshot", [hops, property]),
} as const

export const E = {
  param: <V = unknown>(name: string): Native<V> => expr("param", name),
  read: <V = unknown>(alias: string, ...path: readonly [string, ...string[]]): Native<V> => expr("read", alias, ...path),
  exists: (alias: string, ...path: readonly [string, ...string[]]): Native<boolean> => expr("exists", alias, ...path),
  record: <V extends Readonly<Record<string, unknown>>>(ty: TypeSpec<V>, fields: { readonly [K in keyof V]: Operand<V[K]> }): Native<V> =>
    expr("record", ty, fields),
  list: <V>(ty: TypeSpec<ReadonlyArray<V>>, items: ReadonlyArray<Operand<V>>): Native<ReadonlyArray<V>> =>
    expr("list", ty, items),
  bool: (value: boolean): Native<boolean> => expr("bool", value),
  int: (value: number): Native<number> => expr("int", value),
  dec: (value: DecimalString): Native<Decimal> => expr("dec", value),
  text: (value: string): Native<string> => expr("text", value),
  date: (value: IsoDate): Native<CalendarDate> => expr("date", value),
  add: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Native<V> => expr("add", lhs, rhs),
  sub: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Native<V> => expr("sub", lhs, rhs),
  mul: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<Numeric>): Native<V> => expr("mul", lhs, rhs),
  div: (num: Operand<Numeric>, den: Operand<Numeric>, spec: { readonly scale: number; readonly rounding: Rounding }): Native<Decimal> =>
    expr("div", num, den, spec),
  round: (value: Operand<Numeric>, scale: number, mode: Rounding): Native<Decimal> => expr("round", value, scale, mode),
  min: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Native<V> => expr("min", lhs, rhs),
  max: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Native<V> => expr("max", lhs, rhs),
  neg: <V extends Numeric>(value: Operand<V>): Native<V> => expr("neg", value),
  abs: <V extends Numeric>(value: Operand<V>): Native<V> => expr("abs", value),
  eq: <V>(lhs: Operand<V>, rhs: Operand<V>): Native<boolean> => expr("eq", lhs, rhs),
  ne: <V>(lhs: Operand<V>, rhs: Operand<V>): Native<boolean> => expr("ne", lhs, rhs),
  lt: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<OrderedPeer<V>>): Native<boolean> => expr("lt", lhs, rhs),
  le: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<OrderedPeer<V>>): Native<boolean> => expr("le", lhs, rhs),
  gt: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<OrderedPeer<V>>): Native<boolean> => expr("gt", lhs, rhs),
  ge: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<OrderedPeer<V>>): Native<boolean> => expr("ge", lhs, rhs),
  and: (lhs: Operand<boolean>, rhs: Operand<boolean>): Native<boolean> => expr("and", lhs, rhs),
  or: (lhs: Operand<boolean>, rhs: Operand<boolean>): Native<boolean> => expr("or", lhs, rhs),
  not: (value: Operand<boolean>): Native<boolean> => expr("not", value),
  isSome: <V>(value: Expr<V | null>): Native<boolean> => expr("isSome", value),
  orElse: <V>(value: Expr<V | null>, fallback: Operand<V>): Native<V> => expr("orElse", value, fallback),
  len: (value: Expr<string | ReadonlyArray<unknown>>): Native<number> => expr("len", value),
  trim: (value: Expr<string>): Native<string> => expr("trim", value),
  if: <V>(cond: Operand<boolean>, then: Operand<V>, otherwise: Operand<V>): Native<V> => expr("if", cond, then, otherwise),
  dateAddMonths: (date: Operand<CalendarDate>, months: Operand<number>, mode: "clamp" | "reject"): Native<CalendarDate> =>
    expr("dateAddMonths", date, months, mode),
  addDays: (date: Operand<CalendarDate>, days: Operand<number>): Native<CalendarDate> => expr("addDays", date, days),
  daysBetween: (from: Operand<CalendarDate>, to: Operand<CalendarDate>): Native<number> => expr("daysBetween", from, to),
  intervalsOverlap: (aStart: Operand<string>, aEnd: Operand<string>, bStart: Operand<string>, bEnd: Operand<string>): Native<boolean> =>
    expr("intervalsOverlap", aStart, aEnd, bStart, bEnd),
  at: <El>(list: Expr<ReadonlyArray<El>> & (null extends El ? never : unknown), index: Operand<number>): Expr<El | null> =>
    expr("at", list, index),
  hasKey: <El, Key>(list: Expr<ReadonlyArray<El>>, key: QueryKey<NoInfer<El>, Key>): Native<boolean> =>
    expr("hasKey", list, key),
  lookup: <Row extends object, Key, const Fields extends KeyFields<Row>>(
    list: Expr<ReadonlyArray<Row>>, key: KeyRecord<NoInfer<Row>, Key>, select: Fields,
  ): Expr<Pick<Row, Fields[number]> | null> => expr("lookup", list, key, select),
  distinctCount: <Row extends object>(list: Expr<ReadonlyArray<Row>>, fields: KeyFields<NoInfer<Row>>): Native<number> =>
    expr("distinctCount", list, fields),
  agreeBy: <Row extends object>(
    list: Expr<ReadonlyArray<Row>>, fields: KeyFields<NoInfer<Row>>,
    step: (row: Native<Row>) => { readonly when: Operand<boolean>; readonly value: Expr<AgreementLabel> | KeyAtom },
  ): Native<boolean> => expr("agreeBy", list, fields, step),
  fold: <A, El>(list: Expr<ReadonlyArray<El>>, init: Operand<A>, step: (acc: Native<A>, elem: Native<El>) => Operand<A>): Native<A> =>
    expr("fold", list, init, step),
} as const

export type SliceEntry =
  | { readonly objectType: ObjectTypeName; readonly key: "trigger"; readonly optional?: boolean }
  | { readonly objectType: ObjectTypeName; readonly from: string; readonly property: string; readonly optional?: boolean }
  | { readonly objectType: ObjectTypeName; readonly from: string; readonly link: string; readonly optional?: boolean }

type Params = Readonly<Record<string, TypeSpec<unknown>>>
type Bindings = Readonly<Record<string, ObjectTypeName>>
type NoBindings = Readonly<Record<never, ObjectTypeName>>
type Handles<B extends Bindings, M extends BindingMode> = { readonly [K in keyof B]: ClaimHandle<M, B[K]> }

export type DerivationBound = { readonly kind: "bounded"; readonly lo: number; readonly hi: number } | { readonly kind: "non_negative" }

/** Required fields: `kind`, `id`, `params`, `output`, `body`. Optional fields: `slice`, `bound`. */
export interface RuleDefinition<Id extends QualifiedId, P extends Params, O> {
  readonly kind: "rule"
  readonly id: Id
  readonly params: P
  readonly output: TypeSpec<O>
  readonly slice?: Readonly<Record<string, SliceEntry>>
  readonly body: Expr<O>
  readonly bound?: O extends number ? DerivationBound : never
}

export type UnknownPolicy = "refuse" | "require_approval"

/** Required fields: `kind`, `id`, `params`, `holds`. Optional fields: `slice`, `onUnknown`. */
export interface LawDefinition<Id extends QualifiedId, P extends Params> {
  readonly kind: "law"
  readonly id: Id
  readonly params: P
  readonly slice?: Readonly<Record<string, SliceEntry>>
  readonly holds: Expr<boolean>
  readonly onUnknown?: UnknownPolicy
}

/** Required fields: `kind`, `actionId`, `consumes`, `produces`, `pins`. */
export interface AffineAction<Id extends QualifiedId, C extends Bindings, Pr extends Bindings, Pi extends Bindings> {
  readonly kind: "affine"
  readonly actionId: Id
  readonly consumes: Handles<C, "consume">
  readonly produces: Handles<Pr, "produce">
  readonly pins: Handles<Pi, "pin">
}

const handles = <B extends Bindings, M extends BindingMode>(bindings: B | undefined, mode: M): Handles<B, M> =>
  mint<Handles<B, M>>(Object.fromEntries(Dict.toEntries(bindings ?? {}).map(([name, objectType]) => [name, { name, mode, objectType }])))

function law<const Id extends QualifiedId, const P extends Params>(spec: Omit<LawDefinition<Id, P>, "kind">): LawDefinition<Id, P>
function law<const NS extends string, const Id extends string, const D extends ObjectDef>(
  domain: DomainDef<NS>,
  spec: { readonly id: Id; readonly on: D; readonly onUnknown?: UnknownPolicy; readonly invariant: (row: ObjectView<D>) => Operand<boolean> },
): DomainLaw<`${NS}.${Id}`, D>
function law(first: unknown, second?: unknown): unknown {
  if (second === undefined) {
    return { kind: "law", ...mint<Readonly<Record<string, unknown>>>(first) }
  }
  const domain = mint<DomainDef>(first)
  const spec = mint<Readonly<Record<string, unknown>>>(second)
  return { kind: "domainLaw", ...spec, id: `${domain.namespace}.${String(spec["id"])}` }
}

const pageSchema = Schema.Struct({
  id: Schema.NonEmptyString,
  title: Schema.NonEmptyString,
  accent: Schema.NonEmptyString,
  source: Schema.NonEmptyString,
  view: Schema.NonEmptyArray(Schema.JsonObject),
})

function page<const Source extends ObjectTypeName, const Accent extends string, const Block extends Schema.JsonObject & { readonly kind: string }>(
  spec: {
    readonly id: string
    readonly title: string
    readonly accent: Accent
    readonly source: Pick<ObjectDef<Source>, "kind" | "objectType">
    readonly view: readonly Block[]
  },
) {
  const result = { id: spec.id, title: spec.title, accent: spec.accent, source: spec.source.objectType, view: spec.view }
  Schema.decodeUnknownSync(pageSchema)(result)
  return result
}

export const Norn = {
  page,
  rule: <const Id extends QualifiedId, const P extends Params, O>(spec: Omit<RuleDefinition<Id, P, O>, "kind">): RuleDefinition<Id, P, O> => ({
    kind: "rule",
    ...spec,
  }),
  law,
  bounded: (lo: number, hi: number): DerivationBound => ({ kind: "bounded", lo, hi }),
  nonNegative: (): DerivationBound => ({ kind: "non_negative" }),
  affine: <const Id extends QualifiedId, const C extends Bindings = NoBindings, const Pr extends Bindings = NoBindings, const Pi extends Bindings = NoBindings>(spec: {
    readonly id: Id
    readonly consumes?: C
    readonly produces?: Pr
    readonly pins?: Pi
  }): AffineAction<Id, C, Pr, Pi> => ({
    kind: "affine",
    actionId: spec.id,
    consumes: handles(spec.consumes, "consume"),
    produces: handles(spec.produces, "produce"),
    pins: handles(spec.pins, "pin"),
  }),
  declassify: <const V>(value: Computed<V>, marking: string, purpose: string): Native<V> => expr("declassify", value, marking, purpose),
  endorse: <const V>(value: Computed<V>, boundary: "schema" | "signature" | "approval", justification: string): Native<V> =>
    expr("endorse", value, boundary, justification),
  domain: Define.domain,
  object: Define.object,
  refusal: Define.refusal,
  action: Define.action,
  setting: Define.setting,
  ledger: Define.ledger,
  access: Define.access,
  edits: Define.edits,
  noOverlap: Define.noOverlap,
  membership: Define.membership,
  view,
  goal,
  lexicon,
  refuseIf: Define.refuseIf,
  match: Define.match,
  resolve,
  review,
} as const
