import { Record as Dict } from "effect"
/**
 * Functional "define it once" builders. A domain declares its version, scope and access once;
 * objects (anchored to L1/L2 interfaces), refusals, actions and laws inherit them. Every builder
 * returns plain branded data: there is no class, no `extends` and no `Story` API. Lambdas
 * (`decide`, invariants, laws) are pure; the native compiler lowers their source to structured core
 * programs and derives each action's input schema, slice, writes and claim contract from them.
 */
import { type CalendarDate, type Currency, type IsoDate, type Decimal, type DecimalString, type ObjectTypeName, type QualifiedId, mint } from "./brand.ts"
import type { Expr, Native, Operand, TypeSpec, UnknownPolicy } from "./builders.ts"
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
export interface Marked<S extends TypeSpec<unknown> | Collaborative<TypeSpec<unknown>>> {
  readonly kind: "marked"
  readonly marking: string
  readonly spec: S
}

/** Options configuring a collaborative CRDT property backed by `SessionActor`. */
export interface CollaborativeOptions {
  readonly driver?: "loro" | "yrs"
  readonly checkpointAction?: QualifiedId
  readonly presence?: boolean
}

/** A property type backed by a governed `SessionActor` CRDT room (`session/crdt/...`). */
export interface Collaborative<S extends TypeSpec<unknown> | Marked<TypeSpec<unknown>>> {
  readonly kind: "collaborative"
  readonly spec: S
  readonly driver: "loro" | "yrs"
  readonly checkpointAction: QualifiedId | null
  readonly presence: boolean
}

/** A link to `Target` (an object definition or a qualified type name). */
export interface LinkSpec<Target, C extends Cardinality = Cardinality> {
  readonly kind: "link"
  readonly target: Target
  readonly cardinality: C
}

type ValueOf<S> = S extends TypeSpec<infer V> ? V : never
type Unwrapped<S> = S extends Marked<infer Inner>
  ? Unwrapped<Inner>
  : S extends Collaborative<infer Inner>
    ? Unwrapped<Inner>
    : ValueOf<S>
type Unmarked<S> = Unwrapped<S>
type ValueSpec =
  | TypeSpec<unknown>
  | Marked<TypeSpec<unknown> | Collaborative<TypeSpec<unknown>>>
  | Collaborative<TypeSpec<unknown> | Marked<TypeSpec<unknown>>>
type PropertySpecs = Readonly<Record<string, ValueSpec | LinkSpec<unknown>>>
type LinkSpecs = Readonly<Record<string, LinkSpec<unknown>>>
type ValueSpecs = Readonly<Record<string, ValueSpec>>
type NoSpecs = Readonly<Record<never, never>>

/** `Norn.domain`: the namespace, version, tenant scope and access policy, declared once. */
export interface DomainDef<NS extends string = string> {
  readonly kind: "domain"
  readonly namespace: NS
  readonly version: SemVer
  readonly scope: readonly [ScopeDimension, ...ScopeDimension[]]
  readonly access: QualifiedId
  /** Optional IANA timezone (e.g. `"Africa/Cairo"`) for `ctx.today`, settings and naming series; defaults to `"UTC"`. */
  readonly timezone?: string
}

/** A tenant scope dimension every commit of a domain is bound to. */
export type ScopeDimension = "org" | "tenant" | "workspace" | "environment" | "business_unit"

/** `namingSeries`: a generated business number, `prefix` then a yearly or monthly part then a `pad`-digit counter. */
export interface NamingSeries {
  readonly prefix: string
  readonly pad?: number
  readonly reset?: "none" | "yearly" | "monthly"
  readonly property?: string
}

/** One `ownedRows` collection: ordered child rows that live and die with the parent. */
export interface OwnedRows<Child extends ObjectDef = ObjectDef> {
  readonly of: Child
  readonly max?: number
  readonly rowId?: string
  readonly order?: string
  readonly cascade?: boolean
}

/** How a lifecycle run ends in a declared state (`LIFE-SOUND-1`). */
export type LifecycleOutcome = "completed" | "compensated" | "cancelled" | "breached_visible" | "resting"

/** Declared ending outcomes keyed by lifecycle state. */
export type LifecycleEndings<State extends string = string> = {
  readonly [S in State]?: LifecycleOutcome
}

/** A lifecycle the object's `status` moves through. */
export interface Lifecycle<State extends string> {
  readonly states: readonly [State, ...State[]]
  readonly initial: NoInfer<State>
  readonly endings?: LifecycleEndings<NoInfer<State>>
}

type CatalogValue<V> = V extends Decimal ? DecimalString : V extends CalendarDate ? IsoDate : V extends Currency<infer C> ? C : V
type CatalogRow<Props> = {
  readonly key: string
  readonly fields: { readonly [K in keyof Props as Props[K] extends LinkSpec<unknown> ? never : K]?: CatalogValue<Unmarked<Props[K]>> }
}

/** Literal rows managed by a governed upsert accepting { objectType, key, fields }. */
export interface Catalog<Props> {
  readonly tier: "config" | "master"
  readonly action: QualifiedId
  readonly rows: readonly [CatalogRow<Props>, ...CatalogRow<Props>[]]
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
  readonly extends: ObjectDef | null
  readonly unique: ReadonlyArray<ReadonlyArray<string>>
  readonly catalog?: Catalog<Props>
  readonly namingSeries: NamingSeries | null
  readonly ownedRows: Readonly<Record<string, OwnedRows>>
}

type BaseProps<B> = B extends ObjectDef<string, infer Props> ? Props : NoSpecs
type BaseLinks<B> = B extends ObjectDef<string, PropertySpecs, infer Links> ? Links : NoSpecs
type BaseState<B> = B extends ObjectDef<string, PropertySpecs, LinkSpecs, infer State> ? State : never
type Merged<Base, Own> = Omit<Base, keyof Own> & Own

type FieldView<S> =
  S extends LinkSpec<infer Target> ? ObjectView<Target> : Native<Unwrapped<S>>

/** What a lambda sees of one object: every property and lifecycle `status` as an expression, every link as a view. */
export type ObjectView<D> =
  D extends ObjectDef<string, infer Props, infer Links, infer State>
    ? { readonly [K in keyof Props]: FieldView<Props[K]> } & { readonly [K in keyof Links]: FieldView<Links[K]> } & ([State] extends [never]
          ? unknown
          : { readonly status: Native<State> })
    : Readonly<Record<string, Expr<never>>>

declare const directInput: unique symbol
type DirectInput = { readonly [directInput]: true }
/** Indexed input reads include undefined under noUncheckedIndexedAccess.
 * An actual undefined literal is refused by the native compiler. */
type Writable<Props> = {
  readonly [K in keyof Props as Props[K] extends LinkSpec<unknown> ? never : K]?: Operand<Unmarked<Props[K]>> | DirectInput | undefined
}
type Relinkable<Links> = {
  readonly [K in keyof Links as Links[K] extends LinkSpec<unknown, "one"> ? K : never]?: Links[K] extends LinkSpec<infer Target>
    ? ObjectView<Target> | Operand<string>
    : never
}

/** The properties (and single links, re-pointed to a binding or an id) an action may write on one bound object. */
export type WriteShape<D> =
  D extends ObjectDef<string, infer Props, infer Links, infer State>
    ? Writable<Props> & Relinkable<Links> & ([State] extends [never] ? unknown : { readonly status?: Operand<State> })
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
/** Declared operands retain their types. The compiler resolves every other input
 * from the property it is written to and rejects uses with no destination. */
type InputView<In> = { readonly [K in keyof In]: Native<Unmarked<In[K]>> } & Readonly<Record<string, DirectInput>>

/** The runtime-injected caller: never part of an action's input schema. */
export interface Actor {
  readonly id: Native<string>
  readonly roles: Expr<ReadonlyArray<string>>
}

/** The `decide` context: `ctx.input.<name>`, the actor and clock, and a view of every consumed or pinned binding. */
export type ActionCtx<In, C, Pi> = {
  readonly input: InputView<In>
  readonly actor: Actor
  readonly now: Native<string>
  readonly today: Native<CalendarDate>
} & { readonly [K in keyof C]: ObjectView<C[K]> } & { readonly [K in keyof Pi]: ObjectView<Pi[K]> }

type BindingName<B> = keyof B & string

/** One conserved move of a ledger quantity from one bound object to another. */
export interface Transfer<B> {
  readonly ledger: LedgerDef | QualifiedId
  readonly from: BindingName<B>
  readonly to: BindingName<B>
  readonly amount: Operand<Decimal> | Operand<number>
}

/** What `decide` returns: refusal preconditions, the writes of a successful commit and its ledger transfers. */
export interface Decision<B> {
  readonly refuse?: ReadonlyArray<RefuseIf>
  readonly write?: { readonly [K in keyof B as string extends K ? never : K]?: WriteShape<B[K]> }
  readonly transfers?: ReadonlyArray<Transfer<B>>
}

type ActionRef = Pick<ActionDef, "kind" | "actionId"> | QualifiedId
type Reference<In, B> = `input.${keyof In & string}` | `ids.${BindingName<B>}`

/** One outbox command the commit emits to a connector or long-lived `SessionActor`. */
export interface Command<In = unknown, B = unknown> {
  readonly connector: string
  readonly operation: "create" | "submit" | "update" | "cancel"
  readonly doctype: string
  readonly name?: Reference<In, B>
  readonly fields?: Readonly<Record<string, Reference<In, B>>>
  /** Optional `SessionActor` plane (`connector` or `stream`) for long-lived socket delivery. */
  readonly sessionKind?: "connector" | "stream"
}

type DateKeys<D> = D extends { readonly kind: "object"; readonly properties: infer Props }
  ? { [K in keyof Props]: [Unmarked<Props[K]>] extends [CalendarDate] ? K : never }[keyof Props] & string
  : string

type NextLocalDayStartTarget<B> = unknown extends B
  ? { readonly binding: string; readonly property: string }
  : {
      [K in BindingName<B>]: [DateKeys<B[K]>] extends [never]
        ? never
        : { readonly binding: K; readonly property: DateKeys<B[K]> }
    }[BindingName<B>]

/**
 * Typed deadline derived from one bound object: the first valid instant of the
 * local calendar day strictly following an inclusive `T.date()` property in the
 * declared IANA timezone (or the domain's timezone when omitted).
 */
export type TimerDeadline<B = unknown> = {
  readonly kind: "nextLocalDayStart"
  /** Optional IANA timezone overriding the domain's `timezone` (defaults to domain timezone or `"UTC"`). */
  readonly timezone?: string
} & NextLocalDayStartTarget<B>

/**
 * A follow-up action scheduled either an ISO 8601 duration `after` commit, or at a
 * typed `at` deadline derived from a pinned or produced record.
 */
export type Timer<B = unknown> =
  | {
      readonly id: string
      readonly after: string
      readonly at?: never
      readonly action: ActionRef
    }
  | {
      readonly id: string
      readonly after?: never
      readonly at: TimerDeadline<B>
      readonly action: ActionRef
    }

/** Accepts an external receipt onto one binding, keyed by an input reference field. */
export interface ReceiptSpec<B = unknown> {
  readonly binding?: BindingName<B>
  readonly referenceField: string
  readonly manifestDigest: string
  readonly digestProperty: string
  readonly resultBindings?: Readonly<Record<string, string>>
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
  readonly commands: ReadonlyArray<Command<In, C & Pi & Pr>>
  readonly timers: ReadonlyArray<Timer<Pi & Pr>>
  readonly acceptReceipt: ReceiptSpec<C & Pi & Pr> | null
  readonly ownedRows: RowWrites<C & Pi & Pr>
  /** Markings protecting a confidential atomic commit-versus-refusal outcome; empty means public. */
  readonly confidentialOutcome: ReadonlyArray<string>
}

/** `ownedRows` of an action: per binding, each owned collection replaced by the row list in the named input. */
export type RowWrites<B> = { readonly [K in BindingName<B>]?: Readonly<Record<string, string>> }

/** A row predicate, optionally paired with its policy for incomplete evidence. */
type Invariant<Row> = ((row: Row) => Operand<boolean>) | { readonly onUnknown: UnknownPolicy; readonly invariant: (row: Row) => Operand<boolean> }

/** `Norn.law(domain, ...)`: a universal law over every row of one object type. */
export interface DomainLaw<Id extends string = string, D = unknown> {
  readonly kind: "domainLaw"
  readonly onUnknown?: UnknownPolicy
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

/** `Norn.access`: the roles that run a policy's actions, extra per-role grants, per-role marking reveals, and separation-of-duties declarations. */
export interface AccessDef<Id extends string = string> {
  readonly kind: "access"
  readonly policyId: Id
  readonly roles: ReadonlyArray<string>
  readonly grants: Readonly<Record<string, ReadonlyArray<Pick<ActionDef, "kind" | "actionId"> | QualifiedId>>>
  readonly reveal: Readonly<Record<string, ReadonlyArray<string>>>
  readonly declassify: Readonly<Record<string, ReadonlyArray<string>>>
  readonly abac: Abac | null
  readonly separationOfDuties: ReadonlyArray<SeparationOfDutiesSpec>
}

/** Typed separation-of-duties policy declarations for `Norn.access`. */
export type SeparationOfDutiesSpec =
  | {
      readonly kind: "independentActor"
      readonly action: ActionRef
      readonly resource?: ObjectRef
      readonly binding?: string
      readonly actorFields: readonly [string, ...string[]]
      readonly cycleField?: string
    }
  | {
      readonly kind: "priorApproval"
      readonly action: ActionRef
      readonly resource?: ObjectRef
      readonly binding?: string
      readonly lifecycle?: string
      readonly approvalActions: readonly [ActionRef, ...ActionRef[]]
      readonly approvalResource?: ObjectRef
      readonly approvalBinding?: string
      readonly subjectBindingField?: string
      readonly subjectIdField?: string
      readonly cycleField?: string
      readonly approvalCycleField?: string
      readonly immutableTerms?: ReadonlyArray<string>
    }
  | {
      readonly kind: "emergencyStop"
      readonly action: ActionRef
      readonly resource?: ObjectRef
      readonly binding?: string
      readonly lifecycle?: string
    }

/** Attribute-based access: maker-checker separation and resource-attribute permits. */
export interface Abac {
  readonly makerChecker?: ReadonlyArray<{ readonly action: ActionRef; readonly requesterField: string; readonly binding?: string }>
  readonly rules?: ReadonlyArray<{
    readonly roles: readonly [string, ...string[]]
    readonly actions: readonly [ActionRef, ...ActionRef[]]
    readonly resource?: Readonly<Record<string, string>>
  }>
}

/** `Norn.noOverlap`: no two rows of one partition hold overlapping `[start, end)` windows. */
export interface NoOverlapDef<Id extends string = string, D = unknown> {
  readonly kind: "noOverlap"
  readonly id: Id
  readonly on: D
  readonly partitionBy: ReadonlyArray<string>
  readonly start: string
  readonly end: string
}

type TemporalKeys<D> = D extends ObjectDef<string, infer Props> ? { [K in keyof Props]: Unmarked<Props[K]> extends CalendarDate | string ? K : never }[keyof Props] & string : string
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
export const marking = <S extends TypeSpec<unknown> | Collaborative<TypeSpec<unknown>>>(id: string, spec: S): Marked<S> => ({
  kind: "marked",
  marking: id,
  spec,
})

/** Declare a property as collaborative (`SessionActor` CRDT room + optional presence & checkpoint action). */
export const collaborative = <S extends TypeSpec<unknown> | Marked<TypeSpec<unknown>>>(
  spec: S,
  options?: CollaborativeOptions,
): Collaborative<S> => ({
  kind: "collaborative",
  spec,
  driver: options?.driver ?? "loro",
  checkpointAction: options?.checkpointAction ?? null,
  presence: options?.presence ?? true,
})

/** `T.link(target, cardinality)`. */
export const link = <const Target extends ObjectRef, const C extends Cardinality>(target: Target, cardinality: C): LinkSpec<Target, C> => ({
  kind: "link",
  target,
  cardinality,
})

/** An empty record of the declared shape (the shape has no required keys when its member is omitted). */
const none = <Shape>(): Shape => mint<Shape>(Dict.empty())

/** The domain-form builders. */
export const Define = {
  domain: <const NS extends string>(spec: Omit<DomainDef<NS>, "kind">): DomainDef<NS> => ({ kind: "domain", ...spec }),
  object: <
    const NS extends string,
    const Name extends string,
    const Props extends PropertySpecs,
    const Links extends LinkSpecs = NoSpecs,
    const Base extends ObjectDef | null = null,
    const State extends string = BaseState<Base>,
  >(
    domain: DomainDef<NS>,
    spec: {
      readonly name: Name
      readonly extends?: Base
      readonly implements?: readonly [InterfaceName, ...InterfaceName[]]
      readonly consumption?: Consumption
      readonly properties: Props
      readonly links?: Links
      readonly lifecycle?: Lifecycle<State>
      readonly markings?: ReadonlyArray<string>
      readonly unique?: ReadonlyArray<readonly [keyof Merged<BaseProps<Base>, Props> & string, ...(keyof Merged<BaseProps<Base>, Props> & string)[]]>
      readonly catalog?: Catalog<NoInfer<Merged<BaseProps<Base>, Props>>>
      readonly namingSeries?: NamingSeries
      readonly ownedRows?: Readonly<Record<string, OwnedRows>>
      readonly distinctFrom?: ReadonlyArray<{ readonly target: string; readonly reason: string }>
      readonly invariants?: Readonly<
        Record<
          string,
          Invariant<ObjectView<ObjectDef<`${NS}.${Name}`, Merged<BaseProps<Base>, Props>, Merged<BaseLinks<Base>, Links>, State>>>
        >
      >
    },
  ): ObjectDef<`${NS}.${Name}`, Merged<BaseProps<Base>, Props>, Merged<BaseLinks<Base>, Links>, State> => ({
    kind: "object",
    objectType: `${domain.namespace}.${spec.name}`,
    implements: spec.implements ?? spec.extends?.implements ?? mint<readonly [InterfaceName]>([]),
    consumption: spec.consumption ?? spec.extends?.consumption ?? "unrestricted",
    properties: mint<Merged<BaseProps<Base>, Props>>({ ...spec.extends?.properties, ...spec.properties }),
    links: mint<Merged<BaseLinks<Base>, Links>>({ ...spec.extends?.links, ...spec.links }),
    lifecycle: spec.lifecycle ?? mint<Lifecycle<State> | null>(spec.extends?.lifecycle ?? null),
    markings: [...(spec.extends?.markings ?? []), ...(spec.markings ?? [])],
    extends: spec.extends ?? null,
    unique: spec.unique ?? [],
    ...(spec.catalog === undefined ? {} : { catalog: spec.catalog }),
    namingSeries: spec.namingSeries ?? spec.extends?.namingSeries ?? null,
    ownedRows: { ...spec.extends?.ownedRows, ...spec.ownedRows },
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
      readonly commands?: ReadonlyArray<Command<In, C & Pi & Pr>>
      readonly timers?: ReadonlyArray<Timer<NoInfer<Pi & Pr>>>
      readonly acceptReceipt?: ReceiptSpec<C & Pi & Pr>
      readonly ownedRows?: RowWrites<C & Pi & Pr>
      readonly distinctFrom?: ReadonlyArray<{ readonly target: string; readonly reason: string }>
      /** Markings protecting a confidential atomic commit-versus-refusal outcome; omitted means public. */
      readonly confidentialOutcome?: ReadonlyArray<string>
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
    commands: spec.commands ?? [],
    timers: spec.timers ?? [],
    acceptReceipt: spec.acceptReceipt ?? null,
    ownedRows: spec.ownedRows ?? {},
    confidentialOutcome: spec.confidentialOutcome ?? [],
  }),
  domainLaw: <const NS extends string, const Id extends string, const D extends ObjectDef>(
    domain: DomainDef<NS>,
    spec: { readonly id: Id; readonly on: D; readonly onUnknown?: UnknownPolicy; readonly invariant: (row: ObjectView<D>) => Operand<boolean> },
  ): DomainLaw<`${NS}.${Id}`, D> => ({ kind: "domainLaw", ...spec, id: `${domain.namespace}.${spec.id}` }),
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
      readonly declassify?: Readonly<Record<string, ReadonlyArray<string>>>
      readonly abac?: Abac
      readonly separationOfDuties?: ReadonlyArray<SeparationOfDutiesSpec>
    },
  ): AccessDef<`${NS}.${Id}`> => ({
    kind: "access",
    policyId: `${domain.namespace}.${spec.id}`,
    roles: spec.roles ?? [],
    grants: spec.grants ?? {},
    reveal: spec.reveal ?? {},
    declassify: spec.declassify ?? {},
    abac: spec.abac ?? null,
    separationOfDuties: spec.separationOfDuties ?? [],
  }),
  noOverlap: <const NS extends string, const Id extends string, const D extends ObjectDef>(
    domain: DomainDef<NS>,
    spec: {
      readonly id: Id
      readonly on: D
      readonly partitionBy?: ReadonlyArray<(D extends ObjectDef<string, infer Props, infer Links> ? keyof Props | keyof Links : never) & string>
      readonly start: TemporalKeys<D>
      readonly end: TemporalKeys<D>
    },
  ): NoOverlapDef<`${NS}.${Id}`, D> => ({
    kind: "noOverlap",
    id: `${domain.namespace}.${spec.id}`,
    on: spec.on,
    partitionBy: spec.partitionBy ?? [],
    start: spec.start,
    end: spec.end,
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
