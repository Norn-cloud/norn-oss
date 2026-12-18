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
import { Define, collaborative, link, marking } from "./define.ts"
import type { DomainDef, DomainLaw, ObjectDef, ObjectView } from "./define.ts"
import { lexicon } from "./lexicon.ts"
import { view } from "./view.ts"

declare const valueType: unique symbol

export type TypeSpec<V> = { readonly kind: string; readonly spec?: unknown; readonly [valueType]?: V }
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
export type Operand<V> =
  | Expr<V>
  | (V extends boolean ? boolean : never)
  | (V extends number | Decimal ? number : never)
  | (V extends string ? string : never)
  | (null extends V ? null : never)

type ValueOf<S> = S extends TypeSpec<infer V> ? V : never
type Numeric = number | Decimal

const type = <V>(kind: string, spec?: unknown): TypeSpec<V> => (spec === undefined ? { kind } : { kind, spec })
const expr = <V>(op: string, ...args: ReadonlyArray<unknown>): Expr<V> => ({ op, args })

export const T = {
  bool: (): TypeSpec<boolean> => type("bool"),
  int: (range: { readonly lo: number; readonly hi: number }): TypeSpec<number> => type("int", range),
  decimal: (spec: { readonly scale: number; readonly lo: DecimalString; readonly hi: DecimalString; readonly rounding?: Rounding }): TypeSpec<Decimal> =>
    type("decimal", spec),
  currency: <C extends string = string>(): TypeSpec<Currency<C>> => type("currency"),
  text: (spec: { readonly maxBytes: number }): TypeSpec<string> => type("text", spec),
  enum: <const V extends readonly [string, ...string[]]>(values: V): TypeSpec<V[number]> => type("enum", values),
  instant: (): TypeSpec<string> => type("instant"),
  date: (): TypeSpec<CalendarDate> => type("date"),
  duration: (): TypeSpec<string> => type("duration"),
  option: <V>(inner: TypeSpec<V>): TypeSpec<V | null> => type("option", inner),
  list: <V>(elem: TypeSpec<V>, spec: { readonly maxLen: number }): TypeSpec<ReadonlyArray<V>> => type("list", [elem, spec]),
  record: <const M extends Readonly<Record<string, TypeSpec<unknown>>>>(members: M): TypeSpec<{ readonly [K in keyof M]: ValueOf<M[K]> }> =>
    type("record", members),
  link,
  protected: marking,
  collaborative,
} as const

export const E = {
  param: <V = unknown>(name: string): Expr<V> => expr("param", name),
  read: <V = unknown>(alias: string, ...path: readonly [string, ...string[]]): Expr<V> => expr("read", alias, ...path),
  exists: (alias: string, ...path: readonly [string, ...string[]]): Expr<boolean> => expr("exists", alias, ...path),
  record: <V extends Readonly<Record<string, unknown>>>(ty: TypeSpec<V>, fields: { readonly [K in keyof V]: Operand<V[K]> }): Expr<V> =>
    expr("record", ty, fields),
  list: <V>(ty: TypeSpec<ReadonlyArray<V>>, items: ReadonlyArray<Operand<V>>): Expr<ReadonlyArray<V>> =>
    expr("list", ty, items),
  bool: (value: boolean): Expr<boolean> => expr("bool", value),
  int: (value: number): Expr<number> => expr("int", value),
  dec: (value: DecimalString): Expr<Decimal> => expr("dec", value),
  text: (value: string): Expr<string> => expr("text", value),
  date: (value: IsoDate): Expr<CalendarDate> => expr("date", value),
  add: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Expr<V> => expr("add", lhs, rhs),
  sub: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Expr<V> => expr("sub", lhs, rhs),
  mul: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<Numeric>): Expr<V> => expr("mul", lhs, rhs),
  div: (num: Operand<Numeric>, den: Operand<Numeric>, spec: { readonly scale: number; readonly rounding: Rounding }): Expr<Decimal> =>
    expr("div", num, den, spec),
  round: (value: Operand<Numeric>, scale: number, mode: Rounding): Expr<Decimal> => expr("round", value, scale, mode),
  min: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Expr<V> => expr("min", lhs, rhs),
  max: <V extends Numeric>(lhs: Operand<V>, rhs: Operand<V>): Expr<V> => expr("max", lhs, rhs),
  neg: <V extends Numeric>(value: Operand<V>): Expr<V> => expr("neg", value),
  abs: <V extends Numeric>(value: Operand<V>): Expr<V> => expr("abs", value),
  eq: <V>(lhs: Operand<V>, rhs: Operand<V>): Expr<boolean> => expr("eq", lhs, rhs),
  ne: <V>(lhs: Operand<V>, rhs: Operand<V>): Expr<boolean> => expr("ne", lhs, rhs),
  lt: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<V>): Expr<boolean> => expr("lt", lhs, rhs),
  le: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<V>): Expr<boolean> => expr("le", lhs, rhs),
  gt: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<V>): Expr<boolean> => expr("gt", lhs, rhs),
  ge: <V extends Numeric | CalendarDate>(lhs: Operand<V>, rhs: Operand<V>): Expr<boolean> => expr("ge", lhs, rhs),
  and: (lhs: Operand<boolean>, rhs: Operand<boolean>): Expr<boolean> => expr("and", lhs, rhs),
  or: (lhs: Operand<boolean>, rhs: Operand<boolean>): Expr<boolean> => expr("or", lhs, rhs),
  not: (value: Operand<boolean>): Expr<boolean> => expr("not", value),
  isSome: <V>(value: Expr<V | null>): Expr<boolean> => expr("isSome", value),
  orElse: <V>(value: Expr<V | null>, fallback: Operand<V>): Expr<V> => expr("orElse", value, fallback),
  len: (value: Expr<string | ReadonlyArray<unknown>>): Expr<number> => expr("len", value),
  trim: (value: Expr<string>): Expr<string> => expr("trim", value),
  if: <V>(cond: Operand<boolean>, then: Operand<V>, otherwise: Operand<V>): Expr<V> => expr("if", cond, then, otherwise),
  dateAddMonths: (date: Operand<CalendarDate>, months: Operand<number>, mode: "clamp" | "reject"): Expr<CalendarDate> =>
    expr("dateAddMonths", date, months, mode),
  intervalsOverlap: (aStart: Operand<string>, aEnd: Operand<string>, bStart: Operand<string>, bEnd: Operand<string>): Expr<boolean> =>
    expr("intervalsOverlap", aStart, aEnd, bStart, bEnd),
  fold: <A, El>(list: Expr<ReadonlyArray<El>>, init: Operand<A>, step: (acc: Native<A>, elem: Native<El>) => Operand<A>): Expr<A> =>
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
  declassify: <V>(value: Expr<V>, marking: string, purpose: string): Expr<V> => expr("declassify", value, marking, purpose),
  endorse: <V>(value: Expr<V>, boundary: "schema" | "signature" | "approval", justification: string): Expr<V> =>
    expr("endorse", value, boundary, justification),
  domain: Define.domain,
  object: Define.object,
  refusal: Define.refusal,
  action: Define.action,
  setting: Define.setting,
  ledger: Define.ledger,
  access: Define.access,
  noOverlap: Define.noOverlap,
  view,
  lexicon,
  refuseIf: Define.refuseIf,
  match: Define.match,
} as const
