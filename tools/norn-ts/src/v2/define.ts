/**
 * Functional "define it once" builders. A domain declares its version, scope and access once;
 * objects (anchored to L1/L2 interfaces), refusals, actions and laws inherit them. Every builder
 * returns plain branded data: there is no class, no `extends` and no `Story` API. Lambdas
 * (`decide`, invariants, laws) are pure; the native compiler lowers their source to structured core
 * programs and derives each action's input schema, slice, writes and claim contract from them.
 */
import { type Decimal, type DecimalString, type ObjectTypeName, type QualifiedId, mint } from "./brand.ts"
import type { Expr, Native, Operand, TypeSpec } from "./builders.ts"
import type { RefusalCategory } from "./hooks.ts"

/** An L1/L2 interface an object type implements (`finance.CashContainer`). */
export type InterfaceName = ObjectTypeName

/** `MAJOR.MINOR.PATCH`. */
export type SemVer = `${number}.${number}.${number}`

/** How many targets a link has: `one` (required), `optional`, `many` or `oneOrMore`. */
export type Cardinality = "one" | "optional" | "many" | "oneOrMore"

/** How actions may consume an object's instances. */
export type Consumption = "unrestricted" | "affine" | "linear"

/** A property type carrying an inline data marking. */
export interface Marked<S extends TypeSpec<unknown>> {
  readonly kind: "marked"
  readonly marking: string
  readonly spec: S
}

/** A link to `Target` (an object definition or a qualified type name). */
export interface LinkSpec<Target, C extends Cardinality = Cardinality> {
  readonly kind: "link"
  readonly target: Target
  readonly cardinality: C
}

type ValueOf<S> = S extends TypeSpec<infer V> ? V : never
type Unmarked<S> = S extends Marked<infer Inner> ? ValueOf<Inner> : ValueOf<S>
type ValueSpec = TypeSpec<unknown> | Marked<TypeSpec<unknown>>
type PropertySpecs = Readonly<Record<string, ValueSpec | LinkSpec<unknown>>>
type LinkSpecs = Readonly<Record<string, LinkSpec<unknown>>>
type ValueSpecs = Readonly<Record<string, ValueSpec>>
type NoSpecs = Readonly<Record<never, never>>

/** `Norn.domain`: the namespace, version, tenant scope and access policy, declared once. */
export interface DomainDef<NS extends string = string> {
  readonly kind: "domain"
  readonly namespace: NS
  readonly version: SemVer
  readonly scope: readonly [string, ...string[]]
  readonly access: QualifiedId
}

/** A lifecycle the object's `status` moves through. */
export interface Lifecycle<State extends string> {
  readonly states: readonly [State, ...State[]]
  readonly initial: NoInfer<State>
}

/** `Norn.object`: an anchored object type. */
export interface ObjectDef<
  Type extends string = string,
  Props extends PropertySpecs = PropertySpecs,
  Links extends LinkSpecs = LinkSpecs,
  State extends string = string,
> {
  readonly kind: "object"
  readonly objectType: Type
  readonly implements: readonly [InterfaceName, ...InterfaceName[]]
  readonly consumption: Consumption
  readonly properties: Props
  readonly links: Links
  readonly lifecycle: Lifecycle<State> | null
  readonly markings: ReadonlyArray<string>
}

type FieldView<S> =
  S extends LinkSpec<infer Target> ? ObjectView<Target> : S extends Marked<infer Inner> ? Native<ValueOf<Inner>> : Native<ValueOf<S>>

/** What a lambda sees of one object: every property and lifecycle `status` as an expression, every link as a view. */
export type ObjectView<D> =
  D extends ObjectDef<string, infer Props, infer Links, infer State>
    ? { readonly [K in keyof Props]: FieldView<Props[K]> } & { readonly [K in keyof Links]: FieldView<Links[K]> } & ([State] extends [never]
          ? unknown
          : { readonly status: Native<State> })
    : Readonly<Record<string, Expr<never>>>

type Writable<Props> = { readonly [K in keyof Props as Props[K] extends LinkSpec<unknown> ? never : K]?: Operand<Unmarked<Props[K]>> }

/** The properties an action may write on one bound object. */
export type WriteShape<D> =
  D extends ObjectDef<string, infer Props, LinkSpecs, infer State>
    ? Writable<Props> & ([State] extends [never] ? unknown : { readonly status?: Operand<State> })
    : Readonly<Record<string, Operand<never>>>

/** `Norn.refusal`: a structured `norn/refusal@2` refusal with typed payload operands. */
export interface RefusalDef<Code extends string = string, Payload extends ValueSpecs = ValueSpecs> {
  readonly kind: "refusal"
  readonly code: Code
  readonly status: RefusalCategory
  readonly payload: Payload
}

/** One refusal precondition of a `decide` result. */
export interface RefuseIf {
  readonly kind: "refuseIf"
  readonly when: Operand<boolean>
  readonly refusal: RefusalDef
  readonly payload: Readonly<Record<string, unknown>>
}

type PayloadArgs<P> = [keyof P] extends [never] ? [] : [payload: { readonly [K in keyof P]: Operand<Unmarked<P[K]>> }]

type ObjectRef = ObjectDef | ObjectTypeName
type Bindings = Readonly<Record<string, ObjectRef>>
type NoBindings = Readonly<Record<never, ObjectRef>>
type InputView<In> = [keyof In] extends [never] ? Readonly<Record<string, Expr<never>>> : { readonly [K in keyof In]: Native<Unmarked<In[K]>> }

/** The `decide` context: `ctx.input.<name>`, and a view of every consumed or pinned binding. */
export type ActionCtx<In, C, Pi> = { readonly input: InputView<In> } & { readonly [K in keyof C]: ObjectView<C[K]> } & {
  readonly [K in keyof Pi]: ObjectView<Pi[K]>
}

/** What `decide` returns: refusal preconditions and the writes of a successful commit. */
export interface Decision<B> {
  readonly refuse?: ReadonlyArray<RefuseIf>
  readonly write?: { readonly [K in keyof B as string extends K ? never : K]?: WriteShape<B[K]> }
}

/** `Norn.action`: a claim contract and a pure `decide` lambda. */
export interface ActionDef<Id extends string = string, In = unknown, C = unknown, Pi = unknown, Pr = unknown> {
  readonly kind: "action"
  readonly actionId: Id
  readonly consumes: C
  readonly pins: Pi
  readonly produces: Pr
  readonly input: In
  readonly refusal: ReadonlyArray<RefusalDef>
  readonly access: QualifiedId | null
  readonly decide: (ctx: ActionCtx<In, C, Pi>) => Decision<C & Pi & Pr>
}

/** `Norn.law(domain, ...)`: a universal law over every row of one object type. */
export interface DomainLaw<Id extends string = string, D = unknown> {
  readonly kind: "domainLaw"
  readonly id: Id
  readonly on: D
  readonly invariant: (row: ObjectView<D>) => Operand<boolean>
}

/**
 * `Norn.setting`: one reviewed, effective-dated parameter (`YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SSZ` bounds).
 * Inside `decide`, invariant and law lambdas it is the exact constant of its declared type.
 */
export interface SettingDef<Key extends string = string, V = unknown> extends Expr<V> {
  readonly kind: "setting"
  readonly key: Key
  readonly type: TypeSpec<V>
  readonly value: SettingValue<V>
  readonly effectiveFrom: string
  readonly effectiveTo: string | null
}

/** A setting literal: an exact decimal string for decimals, a number for ints, else the value itself. */
export type SettingValue<V> = V extends Decimal ? DecimalString : V extends number ? number : V extends boolean ? boolean : V extends string ? V : string

/** `Norn.ledger`: a conserved Ring-0 quantity held in one int or decimal property of an object. */
export interface LedgerDef<Id extends string = string, D = unknown> {
  readonly kind: "ledger"
  readonly id: Id
  readonly on: D
  readonly quantity: string
  readonly unit: string | null
  readonly negative: boolean
}

/** `Norn.access`: the roles that run a policy's actions, extra per-role grants, and per-role marking reveals. */
export interface AccessDef<Id extends string = string> {
  readonly kind: "access"
  readonly policyId: Id
  readonly roles: ReadonlyArray<string>
  readonly grants: Readonly<Record<string, ReadonlyArray<Pick<ActionDef, "kind" | "actionId"> | QualifiedId>>>
  readonly reveal: Readonly<Record<string, ReadonlyArray<string>>>
}

type NumericKeys<D> = D extends ObjectDef<string, infer Props> ? { [K in keyof Props]: Unmarked<Props[K]> extends number | Decimal ? K : never }[keyof Props] & string : string

/** A `Norn.match` pattern: a `P.*` pattern or an exact literal. */
export type Pattern = { readonly pat: string; readonly args: ReadonlyArray<unknown> } | boolean | number | string

/** One `Norn.match` arm: a pattern per scrutinee and the value it selects. */
export interface MatchArm<V> {
  readonly when: ReadonlyArray<Pattern>
  readonly value: Expr<V> | V
}

const pat = (name: string, ...args: ReadonlyArray<unknown>): Pattern => ({ pat: name, args })

/** Match patterns, typed by the scrutinee column they test. */
export const P = {
  any: (): Pattern => pat("any"),
  none: (): Pattern => pat("none"),
  some: (inner: Pattern): Pattern => pat("some", inner),
  is: (value: boolean | number | string): Pattern => pat("is", value),
  oneOf: (...values: readonly [string, ...string[]]): Pattern => pat("oneOf", ...values),
  range: <B extends number | `${number}`>(lo: B, hi: B): Pattern => pat("range", lo, hi),
} as const

/** Mark one property type inline (`marking("treasury.blind_count", T.decimal(...))`). */
export const marking = <S extends TypeSpec<unknown>>(id: string, spec: S): Marked<S> => ({ kind: "marked", marking: id, spec })

/** `T.link(target, cardinality)`. */
export const link = <const Target extends ObjectRef, const C extends Cardinality>(target: Target, cardinality: C): LinkSpec<Target, C> => ({
  kind: "link",
  target,
  cardinality,
})

/** An empty record of the declared shape (the shape has no required keys when its member is omitted). */
const none = <Shape>(): Shape => mint<Shape>({})

/** The domain-form builders. */
export const Define = {
  domain: <const NS extends string>(spec: Omit<DomainDef<NS>, "kind">): DomainDef<NS> => ({ kind: "domain", ...spec }),
  object: <
    const NS extends string,
    const Name extends string,
    const Props extends PropertySpecs,
    const Links extends LinkSpecs = NoSpecs,
    const State extends string = never,
  >(
    domain: DomainDef<NS>,
    spec: {
      readonly name: Name
      readonly implements: readonly [InterfaceName, ...InterfaceName[]]
      readonly consumption?: Consumption
      readonly properties: Props
      readonly links?: Links
      readonly lifecycle?: Lifecycle<State>
      readonly markings?: ReadonlyArray<string>
      readonly invariants?: Readonly<Record<string, (row: ObjectView<ObjectDef<`${NS}.${Name}`, Props, Links, State>>) => Operand<boolean>>>
    },
  ): ObjectDef<`${NS}.${Name}`, Props, Links, State> => ({
    kind: "object",
    objectType: `${domain.namespace}.${spec.name}`,
    implements: spec.implements,
    consumption: spec.consumption ?? "unrestricted",
    properties: spec.properties,
    links: spec.links ?? none<Links>(),
    lifecycle: spec.lifecycle ?? null,
    markings: spec.markings ?? [],
  }),
  refusal: <const NS extends string, const Code extends string, const Payload extends ValueSpecs = NoSpecs>(
    domain: DomainDef<NS>,
    spec: { readonly code: Code; readonly status?: RefusalCategory; readonly payload?: Payload },
  ): RefusalDef<`${NS}.${Code}`, Payload> => ({
    kind: "refusal",
    code: `${domain.namespace}.${spec.code}`,
    status: spec.status ?? "precondition",
    payload: spec.payload ?? none<Payload>(),
  }),
  action: <
    const NS extends string,
    const Id extends string,
    const C extends Bindings = NoBindings,
    const Pi extends Bindings = NoBindings,
    const Pr extends Bindings = NoBindings,
    const In extends ValueSpecs = NoSpecs,
  >(
    domain: DomainDef<NS>,
    spec: {
      readonly id: Id
      readonly consumes?: C
      readonly pins?: Pi
      readonly produces?: Pr
      readonly input?: In
      readonly refusal?: ReadonlyArray<RefusalDef>
      readonly access?: QualifiedId
      readonly decide: (ctx: ActionCtx<In, C, Pi>) => Decision<C & Pi & Pr>
    },
  ): ActionDef<`${NS}.${Id}`, In, C, Pi, Pr> => ({
    kind: "action",
    actionId: `${domain.namespace}.${spec.id}`,
    consumes: spec.consumes ?? none<C>(),
    pins: spec.pins ?? none<Pi>(),
    produces: spec.produces ?? none<Pr>(),
    input: spec.input ?? none<In>(),
    refusal: spec.refusal ?? [],
    access: spec.access ?? null,
    decide: spec.decide,
  }),
  domainLaw: <const NS extends string, const Id extends string, const D extends ObjectDef>(
    domain: DomainDef<NS>,
    spec: { readonly id: Id; readonly on: D; readonly invariant: (row: ObjectView<D>) => Operand<boolean> },
  ): DomainLaw<`${NS}.${Id}`, D> => ({ kind: "domainLaw", id: `${domain.namespace}.${spec.id}`, on: spec.on, invariant: spec.invariant }),
  setting: <const NS extends string, const Key extends string, V>(
    domain: DomainDef<NS>,
    spec: {
      readonly key: Key
      readonly type: TypeSpec<V>
      readonly value: NoInfer<SettingValue<V>>
      readonly effectiveFrom: string
      readonly effectiveTo?: string
    },
  ): SettingDef<`${NS}.${Key}`, V> & Native<V> =>
    mint<SettingDef<`${NS}.${Key}`, V> & Native<V>>({
      kind: "setting",
      op: "setting",
      args: [`${domain.namespace}.${spec.key}`],
      key: `${domain.namespace}.${spec.key}`,
      type: spec.type,
      value: spec.value,
      effectiveFrom: spec.effectiveFrom,
      effectiveTo: spec.effectiveTo ?? null,
    }),
  ledger: <const NS extends string, const Id extends string, const D extends ObjectDef>(
    domain: DomainDef<NS>,
    spec: { readonly id: Id; readonly on: D; readonly quantity: NumericKeys<D>; readonly unit?: string; readonly negative?: boolean },
  ): LedgerDef<`${NS}.${Id}`, D> => ({
    kind: "ledger",
    id: `${domain.namespace}.${spec.id}`,
    on: spec.on,
    quantity: spec.quantity,
    unit: spec.unit ?? null,
    negative: spec.negative ?? false,
  }),
  access: <const NS extends string, const Id extends string>(
    domain: DomainDef<NS>,
    spec: {
      readonly id: Id
      readonly roles?: readonly [string, ...string[]]
      readonly grants?: Readonly<Record<string, ReadonlyArray<Pick<ActionDef, "kind" | "actionId"> | QualifiedId>>>
      readonly reveal?: Readonly<Record<string, ReadonlyArray<string>>>
    },
  ): AccessDef<`${NS}.${Id}`> => ({
    kind: "access",
    policyId: `${domain.namespace}.${spec.id}`,
    roles: spec.roles ?? [],
    grants: spec.grants ?? {},
    reveal: spec.reveal ?? {},
  }),
  /** A refusal precondition: refuse with `refusal` (and its payload operands) when `when` holds. */
  refuseIf: <const R extends RefusalDef>(
    when: Operand<boolean>,
    refusal: R,
    ...payload: R extends RefusalDef<string, infer Payload> ? PayloadArgs<Payload> : never
  ): RefuseIf => ({ kind: "refuseIf", when, refusal, payload: payload[0] ?? {} }),
  /**
   * An exhaustive decision table (`norn_ir::v2::matching::MatchTable`). `unique` (the default)
   * demands disjoint arms, `first` takes the first match and `collect` every match.
   */
  match: <const V>(
    scrutinees: ReadonlyArray<Expr<unknown>>,
    arms: ReadonlyArray<MatchArm<V>>,
    options?: { readonly hitPolicy?: "unique" | "first" | "collect" },
  ): Expr<V> => ({ op: "match", args: [scrutinees, arms, options ?? {}] }),
} as const
