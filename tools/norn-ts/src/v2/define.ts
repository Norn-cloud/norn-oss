import { Record as Dict } from "effect"
import { type CalendarDate, type ConceptId, type Consumption, type Currency, type IsoDate, type Decimal, type DecimalString, type ObjectTypeName, type QualifiedId, mint } from "./brand.ts"
import type { DerivedSpec, Expr, Native, Operand, TypeSpec, UnknownPolicy } from "./builders.ts"
import type { RefusalCategory } from "./hooks.ts"
import { presentation, type Presentation } from "./presentation.ts"

export type InterfaceName = ObjectTypeName

export type SemVer = `${number}.${number}.${number}`

export type Cardinality = "one" | "optional" | "many" | "oneOrMore"

export type { Consumption }

/** Required fields: `kind`, `marking`, `spec`. */
export interface Marked<S extends TypeSpec<unknown>> {
  readonly kind: "marked"
  readonly marking: string
  readonly spec: S
}

export type ProseSpec<V extends string | null = string> = TypeSpec<V, "norn.prose">

/** Required fields: `kind`, `target`, `cardinality`. */
export interface LinkSpec<Target, C extends Cardinality = Cardinality> {
  readonly kind: "link"
  readonly target: Target
  readonly cardinality: C
}

type ValueOf<S> = S extends TypeSpec<infer V> ? V : never
type RawSpec<S> = S extends Marked<infer Inner> ? RawSpec<Inner> : S
type Unwrapped<S> = S extends Marked<infer Inner>
  ? Unwrapped<Inner>
  : ValueOf<S>
type Unmarked<S> = Unwrapped<S>
type ValueSpec = TypeSpec<unknown> | Marked<TypeSpec<unknown>>
type IsProse<S> = S extends Marked<infer Inner> ? IsProse<Inner> : S extends LinkSpec<unknown> ? false : S extends TypeSpec<unknown, "norn.prose"> ? true : false
type ProseKeys<Props> = { [K in keyof Props]: IsProse<Props[K]> extends true ? K : never }[keyof Props] & string
type KeyableFields<Props> = Exclude<keyof Props & string, ProseKeys<Props>>
type PropertySpecs = Readonly<Record<string, ValueSpec | LinkSpec<unknown>>>
type LinkSpecs = Readonly<Record<string, LinkSpec<unknown>>>
type ValueSpecs = Readonly<Record<string, ValueSpec>>
type NoSpecs = Readonly<Record<never, never>>

/** Required fields: `kind`, `namespace`, `version`, `scope`, `access`. Optional fields: `timezone`. */
export interface DomainDef<NS extends string = string> {
  readonly kind: "domain"
  readonly namespace: NS
  readonly version: SemVer
  readonly scope: readonly [ScopeDimension, ...ScopeDimension[]]
  readonly access: QualifiedId
  readonly timezone?: string
}

export type ScopeDimension = "org" | "tenant" | "workspace" | "environment" | "business_unit"

/** Required fields: `prefix`. Optional fields: `pad`, `reset`, `property`. */
export interface NamingSeries {
  readonly prefix: string
  readonly pad?: number
  readonly reset?: "none" | "yearly" | "monthly"
  readonly property?: string
}

/** Required fields: `of`. Optional fields: `max`, `rowId`, `order`, `cascade`. */
export interface OwnedRows<Child extends ObjectDef = ObjectDef> {
  readonly of: Child
  readonly max?: number
  readonly rowId?: string
  readonly order?: string
  readonly cascade?: boolean
}

interface Collections {
  readonly [name: string]: OwnedRows
}

export type LifecycleOutcome = "completed" | "compensated" | "cancelled" | "breached_visible" | "resting"

export type LifecycleEndings<State extends string = string> = {
  readonly [S in State]?: LifecycleOutcome
}

/** Required fields: `states`, `initial`. Optional fields: `immutable`, `endings`. */
export interface Lifecycle<State extends string> {
  readonly states: readonly [State, ...State[]]
  readonly initial: NoInfer<State>
  readonly immutable?: readonly NoInfer<State>[]
  readonly endings?: LifecycleEndings<NoInfer<State>>
}

type CatalogValue<V> = V extends Decimal ? DecimalString : V extends CalendarDate ? IsoDate : V extends Currency<infer C> ? C : V
type CatalogRow<Props> = {
  readonly key: string
  readonly fields: { readonly [K in keyof Props as RawSpec<Props[K]> extends LinkSpec<unknown> | DerivedSpec<unknown> ? never : K]?: CatalogValue<Unmarked<Props[K]>> }
}

/** Required fields: `tier`, `action`, `rows`. */
export interface Catalog<Props> {
  readonly tier: "config" | "master"
  readonly action: QualifiedId
  readonly rows: readonly [CatalogRow<Props>, ...CatalogRow<Props>[]]
}

export type ReversalOption =
  | boolean
  | { readonly order: "any" }
  | { readonly order: "latest_first"; readonly parent: string }

/** Required fields: `target`, `produced`. */
export interface ActionReversalSpec<Pi = unknown, Pr = unknown> {
  readonly target: BindingName<Pi>
  readonly produced: BindingName<Pr>
}

declare const revBrand: unique symbol
declare const immBrand: unique symbol

/** Required fields: `kind`, `objectType`, `implements`, `consumption`, `properties`, `links`, `lifecycle`, `markings`, `extends`, `unique`, `namingSeries`, `ownedRows`. Optional fields: `conceptId`, `immutable`, `createOnly`, `catalog`, `presentation`, `reversible`. */
export interface ObjectDef<
  Type extends string = string,
  Props extends PropertySpecs = PropertySpecs,
  Links extends LinkSpecs = LinkSpecs,
  State extends string = string,
  Rows extends Collections = Collections,
  Rev extends boolean = boolean,
  Imm extends boolean = boolean,
> {
  readonly kind: "object"
  readonly objectType: Type
  readonly conceptId?: ConceptId
  readonly implements: readonly [InterfaceName, ...InterfaceName[]]
  readonly consumption: Consumption
  readonly immutable?: boolean
  readonly createOnly?: ReadonlyArray<string>
  readonly properties: Props
  readonly links: Links
  readonly lifecycle: Lifecycle<State> | null
  readonly markings: ReadonlyArray<string>
  readonly extends: ObjectRef | null
  readonly unique: ReadonlyArray<ReadonlyArray<string>>
  readonly catalog?: Catalog<Props>
  readonly presentation?: Presentation
  readonly namingSeries: NamingSeries | null
  readonly ownedRows: Rows
  readonly reversible?: ReversalOption
  readonly [revBrand]?: Rev
  readonly [immBrand]?: Imm
}

type IsReversible<R> = [R] extends [false | undefined] ? false : true
type BaseRev<B> = Bound<B> extends ObjectDef<string, PropertySpecs, LinkSpecs, string, Collections, infer Rev> ? Rev : false
type BaseImm<B> = Bound<B> extends ObjectDef<string, PropertySpecs, LinkSpecs, string, Collections, boolean, infer Imm> ? Imm : false
type EffectiveImm<B, I extends boolean> = [BaseImm<B>] extends [true] ? true : I

type BaseRows<B> = Bound<B> extends ObjectDef ? Bound<B>["ownedRows"] : NoSpecs
type BaseProps<B> = Bound<B> extends ObjectDef<string, infer Props> ? Props : NoSpecs
type BaseLinks<B> = Bound<B> extends ObjectDef<string, PropertySpecs, infer Links> ? Links : NoSpecs
type BaseState<B> = Bound<B> extends ObjectDef<string, PropertySpecs, LinkSpecs, infer State> ? State : never
type Merged<Base, Own> = Omit<Base, keyof Own> & Own
type StoredPropKeys<Props> = {
  [K in keyof Props]: RawSpec<Props[K]> extends LinkSpec<unknown> ? never : K
}[keyof Props] & string
type CreateOnlyKeys<Props> = {
  [K in keyof Props]: RawSpec<Props[K]> extends LinkSpec<unknown> | DerivedSpec<unknown> ? never : K
}[keyof Props] & string
type DisplayKeys<Props, State> = StoredPropKeys<Props> | ([State] extends [never] ? never : "status")

export interface ObjectBindings {
  readonly [name: ObjectTypeName]: ObjectDef
}

type Registered<Name extends ObjectTypeName, Def> =
  Def extends { readonly objectType: infer Id }
    ? string extends Id ? Name : Id extends Name ? Def : never
    : never
type Bound<D> = D extends ObjectTypeName ? Registered<D, ObjectBindings[D]> : D

type OptionalView<D> = OptionalReadFields<Bound<D>>
type OptionalFieldView<S> =
  S extends LinkSpec<infer Target> ? OptionalView<Target> : Native<Unwrapped<S> | null>
type OptionalReadFields<D> =
  D extends ObjectDef<string, infer Props, infer Links, infer State>
    ? { readonly [K in keyof Props]: OptionalFieldView<Props[K]> } & { readonly [K in keyof Links]: OptionalFieldView<Links[K]> } & ([State] extends [never]
          ? unknown
          : { readonly status: Native<State | null> })
    : Readonly<Record<string, Expr<never>>>
type FieldView<S> =
  S extends LinkSpec<infer Target, "optional">
    ? OptionalView<Target>
    : S extends LinkSpec<infer Target>
      ? ObjectView<Target>
      : Native<Unwrapped<S>>

export type ObjectView<D> = ReadFields<Bound<D>>
type ReadFields<D> =
  D extends ObjectDef<string, infer Props, infer Links, infer State, Collections, infer Rev>
    ? { readonly [K in keyof Props]: FieldView<Props[K]> } & { readonly [K in keyof Links]: FieldView<Links[K]> } & ([State] extends [never]
          ? unknown
          : { readonly status: Native<State> }) & ([Rev] extends [true]
          ? { readonly reversed: Native<boolean>; readonly is_reversal: Native<boolean> }
          : unknown)
    : Readonly<Record<string, Expr<never>>>

declare const directInput: unique symbol
type DirectInput = { readonly [directInput]: true }
declare const producedBinding: unique symbol
type ObjectName<D> = D extends ObjectDef<infer Type>
  ? string extends Type ? never : Type
  : D extends ObjectTypeName
    ? ObjectTypeName extends D ? never : D
    : never
type ProducedHandle<Name extends string> = { readonly [producedBinding]: (target: Name) => Name }
type ProducedBinding<D, Name extends string = ObjectName<Bound<D>>> = [Name] extends [never]
  ? { readonly [producedBinding]: unknown }
  : ProducedHandle<Name>
type ProducedLink<D, Name extends string = ObjectName<Bound<D>>> = [Name] extends [never]
  ? never
  : ProducedHandle<Name>
type Writable<Props> = {
  readonly [K in keyof Props as RawSpec<Props[K]> extends LinkSpec<unknown> | DerivedSpec<unknown> ? never : K]?: Operand<Unmarked<Props[K]>> | DirectInput | undefined
}
type Relinkable<Links> = {
  readonly [K in keyof Links as Links[K] extends LinkSpec<unknown, "one" | "optional"> ? K : never]?: Links[K] extends LinkSpec<infer Target>
    ? (ObjectView<Target> & { readonly [producedBinding]?: never }) | ProducedLink<Target> | Operand<string>
    : never
}

export type WriteShape<D> = WriteFields<Bound<D>>
type WriteFields<D> =
  D extends ObjectDef<string, infer Props, infer Links, infer State>
    ? Writable<Props> & Relinkable<Props> & Relinkable<Links> & ([State] extends [never] ? unknown : { readonly status?: Operand<State> })
    : Readonly<Record<string, Operand<never>>>

/** Required fields: `kind`, `code`, `status`, `payload`. Optional fields: `message`. */
export interface RefusalDef<Code extends string = string, Payload extends ValueSpecs = ValueSpecs> {
  readonly kind: "refusal"
  readonly code: Code
  readonly status: RefusalCategory
  readonly message?: string
  readonly payload: Payload
}

/** Required fields: `kind`, `when`, `refusal`, `payload`. */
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
type InputView<In> = { readonly [K in keyof In]: Native<Unmarked<In[K]>> } & Readonly<Record<string, DirectInput>>

/** Required fields: `id`, `roles`. */
export interface Actor {
  readonly id: Native<string>
  readonly roles: Expr<ReadonlyArray<string>>
}

export type ActionCtx<In, C, Pi, Pr = NoBindings> = {
  readonly input: InputView<In>
  readonly actor: Actor
  readonly now: Native<string>
  readonly today: Native<CalendarDate>
} & { readonly [K in keyof C]: ObjectView<C[K]> } & { readonly [K in keyof Pi]: ObjectView<Pi[K]> } & { readonly [K in keyof Pr]: ProducedBinding<Pr[K]> }

type BindingName<B> = keyof B & string
type CountFields<D, T> = Bound<D> extends { readonly properties: infer Props }
  ? { [K in keyof Props]: [Unmarked<Props[K]>] extends [never] ? never : [Unmarked<Props[K]>] extends [T] ? K : never }[keyof Props] & string
  : never
type ActiveFields<D> = ("active" extends BaseState<D> ? "status" : never) | {
  [K in keyof BaseProps<D>]: string extends Unmarked<BaseProps<D>[K]> ? never : "active" extends Unmarked<BaseProps<D>[K]> ? K : never
}[keyof BaseProps<D>] & string
type CountKeyMap<From extends string, To extends string> = {
  [K in From]: Readonly<Record<K, To> & Partial<Record<Exclude<From, K>, To>>>
}[From]
type CountSource<Pins, Subject, Produced, Auth> = {
  [Source in Exclude<BindingName<Pins>, Auth>]: {
    readonly binding: Source
    readonly key: CountKeyMap<CountFields<Pins[Source], string>, CountFields<Subject, string>>
    readonly measurementField: CountFields<Produced[BindingName<Produced>], number | Decimal>
  }
}[Exclude<BindingName<Pins>, Auth>]
type CountBasis<Subjects, Pins, Produced, Stage extends "beginCount" | "recordCount"> = {
  [Subject in BindingName<Subjects>]: {
    [Authority in Exclude<BindingName<Pins>, Subject>]: {
      readonly kind: Stage
      readonly subject: Subject
      readonly actorField: CountFields<Subjects[Subject], string>
      readonly authority: Authority
      readonly principalField: CountFields<Pins[Authority], string>
      readonly issuerField: CountFields<Pins[Authority], string>
      readonly activeField: ActiveFields<Pins[Authority]>
      readonly scopeField: CountFields<Subjects[Subject], string>
      readonly authorityScopeField: CountFields<Pins[Authority], string>
    } & (Stage extends "beginCount"
      ? { readonly source?: never }
      : { readonly source: CountSource<Pins, Subjects[Subject], Produced, Authority> })
  }[Exclude<BindingName<Pins>, Subject>]
}[BindingName<Subjects>]
type DecisionBasis<C, Pi, Pr> = ExistingDecisionBasis
  | CountBasis<Pi, Pi, Pr, "beginCount">
  | CountBasis<C, Pi, Pr, "recordCount">
type ExistingDecisionBasis = "companyMandate" | "branchMandate" | "recordObservation"

export type ReviewSpec<In, B> = {
  readonly subjectType: ObjectRef
  readonly graphProperty: string
  readonly keys: Readonly<Record<BindingName<B>, string>>
  readonly inputs: Readonly<Record<keyof In & string, string>>
  readonly confirmations?: Readonly<Record<string, { readonly binding: BindingName<B>; readonly digestProperty: string }>>
}

/** Required fields: `ledger`, `from`, `to`, `amount`. */
export interface Transfer<B> {
  readonly ledger: LedgerDef | QualifiedId
  readonly from: BindingName<B>
  readonly to: BindingName<B>
  readonly amount: Operand<Decimal> | Operand<number>
}

/** Optional fields: `refuse`, `write`, `transfers`. */
export interface Decision<B> {
  readonly refuse?: ReadonlyArray<RefuseIf>
  readonly write?: { readonly [K in keyof B as string extends K ? never : K]?: WriteShape<B[K]> }
  readonly transfers?: ReadonlyArray<Transfer<B>>
}

type OnlyFields<Fields, Shape> = Readonly<Record<Exclude<keyof Fields, keyof Shape>, never>>
type KnownDecision<B, R> = OnlyFields<R, Decision<B>> & (R extends { readonly write: infer W }
  ? { readonly write: { readonly [K in keyof W]: K extends keyof B ? OnlyFields<W[K], WriteShape<B[K]>> : never } }
  : unknown)

type ActionRef = Pick<ActionDef, "kind" | "actionId"> | QualifiedId

/** Required fields: `kind`, `objectType`, `field`. */
export interface EditsRef {
  readonly kind: "edits"
  readonly objectType: string
  readonly field: string | null
}
type GrantRef = ActionRef | EditsRef
type Reference<In, B> = `input.${keyof In & string}` | `ids.${BindingName<B>}`

/** Required fields: `connector`, `operation`, `doctype`. Optional fields: `name`, `fields`, `sessionKind`. */
export interface Command<In = unknown, B = unknown> {
  readonly connector: string
  readonly operation: "create" | "submit" | "update" | "cancel"
  readonly doctype: string
  readonly name?: Reference<In, B>
  readonly fields?: Readonly<Record<string, Reference<In, B>>>
  readonly sessionKind?: "connector" | "stream"
}

type DateKeys<D> = Bound<D> extends { readonly kind: "object"; readonly properties: infer Props }
  ? { [K in keyof Props]: [Unmarked<Props[K]>] extends [CalendarDate] ? K : never }[keyof Props] & string
  : string

type NextLocalDayStartTarget<B> = unknown extends B
  ? { readonly binding: string; readonly property: string }
  : {
      [K in BindingName<B>]: [DateKeys<B[K]>] extends [never]
        ? never
        : { readonly binding: K; readonly property: DateKeys<B[K]> }
    }[BindingName<B>]

export type TimerDeadline<B = unknown> = {
  readonly kind: "nextLocalDayStart"
  readonly timezone?: string
} & NextLocalDayStartTarget<B>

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

/** Required fields: `referenceField`, `manifestDigest`, `digestProperty`. Optional fields: `binding`, `resultBindings`. */
export interface ReceiptSpec<B = unknown> {
  readonly binding?: BindingName<B>
  readonly referenceField: string
  readonly manifestDigest: string
  readonly digestProperty: string
  readonly resultBindings?: Readonly<Record<string, string>>
}

/** Required fields: `kind`, `actionId`, `consumes`, `pins`, `produces`, `input`, `refusal`, `access`, `decide`, `commands`, `timers`, `acceptReceipt`, `ownedRows`, `confidentialOutcome`. Optional fields: `decisionBasis`, `authority`, `reverses`, `review`, `global`, `preflightOnly`. */
export interface ActionDef<Id extends string = string, In = unknown, C = unknown, Pi = unknown, Pr = unknown, Rows = RowWrites<C & Pi & Pr>> {
  readonly kind: "action"
  readonly actionId: Id
  readonly consumes: C
  readonly pins: Pi
  readonly produces: Pr
  readonly input: In
  readonly refusal: ReadonlyArray<RefusalDef>
  readonly access: QualifiedId | null
  readonly decide: (ctx: ActionCtx<In & RowInputs<C & Pi & Pr, Rows>, C, Pi, Pr>) => Decision<C & Pi & Pr>
  readonly commands: ReadonlyArray<Command<In, C & Pi & Pr>>
  readonly timers: ReadonlyArray<Timer<Pi & Pr>>
  readonly acceptReceipt: ReceiptSpec<C & Pi & Pr> | null
  readonly ownedRows: Rows
  readonly decisionBasis?: DecisionBasis<C, Pi, Pr>
  readonly authority?: string
  readonly reverses?: ActionReversalSpec<Pi, Pr>
  readonly review?: ReviewSpec<In, C & Pi & Pr>
  readonly confidentialOutcome: ReadonlyArray<string>
  readonly global?: true
  readonly preflightOnly?: true
}

export type RowWrites<B> = { readonly [K in BindingName<B>]?: Readonly<Record<string, string>> }

type GeneratedKeys<Row> =
  | (Row extends { readonly rowId: infer Key } ? Key : "row_id")
  | (Row extends { readonly order: infer Key } ? Key : "position")
type RowInput<Row> = Row extends OwnedRows<infer Child>
  ? {
      readonly [K in Exclude<keyof Child["properties"], GeneratedKeys<Row>> as
        RawSpec<Child["properties"][K]> extends LinkSpec<unknown> | DerivedSpec<unknown> ? never : K]: Unmarked<Child["properties"][K]>
    }
  : never
type CollectionFields<R, W> = {
  [P in keyof W & keyof R]: { name: W[P]; row: RowInput<R[P]> }
}[keyof W & keyof R]
type RowFields<B, W> = {
  [K in keyof W & keyof B]: Bound<B[K]> extends ObjectDef ? CollectionFields<Bound<B[K]>["ownedRows"], W[K]> : never
}[keyof W & keyof B]
type RowInputs<B, W> = {
  readonly [F in RowFields<B, W> as F["name"] & string]: TypeSpec<ReadonlyArray<F["row"]>>
}

type Invariant<Row> = ((row: Row) => Operand<boolean>) | { readonly onUnknown: UnknownPolicy; readonly invariant: (row: Row) => Operand<boolean> }

/** Required fields: `kind`, `id`, `on`, `invariant`. Optional fields: `onUnknown`. */
export interface DomainLaw<Id extends string = string, D = unknown> {
  readonly kind: "domainLaw"
  readonly onUnknown?: UnknownPolicy
  readonly id: Id
  readonly on: D
  readonly invariant: (row: ObjectView<D>) => Operand<boolean>
}

/** Required fields: `kind`, `key`, `type`, `value`, `effectiveFrom`, `effectiveTo`. */
export interface SettingDef<Key extends string = string, V = unknown> extends Expr<V> {
  readonly kind: "setting"
  readonly key: Key
  readonly type: TypeSpec<V>
  readonly value: SettingValue<V>
  readonly effectiveFrom: string
  readonly effectiveTo: string | null
}

export type SettingValue<V> = V extends Decimal ? DecimalString : V extends number ? number : V extends boolean ? boolean : V extends string ? V : string

/** Required fields: `kind`, `id`, `on`, `quantity`, `unit`, `negative`. */
export interface LedgerDef<Id extends string = string, D = unknown> {
  readonly kind: "ledger"
  readonly id: Id
  readonly on: D
  readonly quantity: string
  readonly unit: string | null
  readonly negative: boolean
}

/** Required fields: `kind`, `policyId`, `roles`, `grants`, `reveal`, `declassify`, `abac`, `separationOfDuties`. */
export interface AccessDef<Id extends string = string> {
  readonly kind: "access"
  readonly policyId: Id
  readonly roles: ReadonlyArray<string>
  readonly grants: Readonly<Record<string, ReadonlyArray<GrantRef>>>
  readonly reveal: Readonly<Record<string, ReadonlyArray<string>>>
  readonly declassify: Readonly<Record<string, ReadonlyArray<string>>>
  readonly abac: Abac | null
  readonly separationOfDuties: ReadonlyArray<SeparationOfDutiesSpec>
}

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

/** Optional fields: `makerChecker`, `rules`. */
export interface Abac {
  readonly makerChecker?: ReadonlyArray<{ readonly action: ActionRef; readonly requesterField: string; readonly binding?: string }>
  readonly rules?: ReadonlyArray<
    { readonly roles: readonly [string, ...string[]]; readonly resource: Readonly<Record<string, string | PrincipalRef>> } & (
      | { readonly actions: readonly [GrantRef, ...GrantRef[]]; readonly reads?: ObjectRef }
      | { readonly actions?: never; readonly reads: ObjectRef }
    )
  >
}

/** Required fields: `principal`. Optional fields: `match`. */
export interface PrincipalRef {
  readonly principal: string
  readonly match?: "eq" | "in"
}

/** Required fields: `kind`, `id`, `on`, `partitionBy`, `start`, `end`. */
export interface NoOverlapDef<Id extends string = string, D = unknown> {
  readonly kind: "noOverlap"
  readonly id: Id
  readonly on: D
  readonly partitionBy: ReadonlyArray<string>
  readonly start: string
  readonly end: string
}

type KeysHolding<D, V> = D extends ObjectDef<string, infer Props> ? { [K in KeyableFields<Props>]: Unmarked<Props[K]> extends V | null ? K : never }[KeyableFields<Props>] : string

type StatusOf<D> = KeysHolding<D, string> | (D extends ObjectDef<string, PropertySpecs, LinkSpecs, infer State> ? [State] extends [never] ? never : "status" : never)

/** Required fields: `kind`, `id`, `on`, `subject`, `status`, `active`, `from`, `until`, `timezone`, `keepers`, `withoutRecord`. */
export interface MembershipDef<Id extends string = string, D = unknown> {
  readonly kind: "membership"
  readonly id: Id
  readonly on: D
  readonly subject: string
  readonly status: string
  readonly active: ReadonlyArray<string>
  readonly from: string | null
  readonly until: string | null
  readonly timezone: string
  readonly keepers: { readonly property: string; readonly anyOf: ReadonlyArray<string> }
  readonly withoutRecord: ReadonlyArray<string>
}

type TemporalKeys<D> = D extends ObjectDef<string, infer Props> ? { [K in KeyableFields<Props>]: Unmarked<Props[K]> extends CalendarDate | string ? K : never }[KeyableFields<Props>] : string
type NumericKeys<D> = D extends ObjectDef<string, infer Props> ? { [K in keyof Props]: Unmarked<Props[K]> extends number | Decimal ? K : never }[keyof Props] & string : string

export type Pattern = { readonly pat: string; readonly args: ReadonlyArray<unknown> } | boolean | number | string

/** Required fields: `when`, `value`. */
export interface MatchArm<V> {
  readonly when: ReadonlyArray<Pattern>
  readonly value: Expr<V> | V
}

type MatchResult<V, Policy> = Native<Policy extends "collect" ? ReadonlyArray<V> : V>

const pat = (name: string, ...args: ReadonlyArray<unknown>): Pattern => ({ pat: name, args })

export const P = {
  any: (): Pattern => pat("any"),
  none: (): Pattern => pat("none"),
  some: (inner: Pattern): Pattern => pat("some", inner),
  is: (value: boolean | number | string): Pattern => pat("is", value),
  oneOf: (...values: readonly [string, ...string[]]): Pattern => pat("oneOf", ...values),
  range: <B extends number | `${number}`>(lo: B, hi: B): Pattern => pat("range", lo, hi),
} as const

export const marking = <S extends TypeSpec<unknown>>(id: string, spec: S): Marked<S> => ({
  kind: "marked",
  marking: id,
  spec,
})

export const link = <const Target extends ObjectRef, const C extends Cardinality>(target: Target, cardinality: C): LinkSpec<Target, C> => ({
  kind: "link",
  target,
  cardinality,
})

const none = <Shape>(): Shape => mint<Shape>(Dict.empty())

const inheritance = ({ extends: ref = null }: { readonly extends?: ObjectRef | null }) => ({
  ref,
  base: typeof ref === "object" ? ref : null,
})

export const Define = {
  domain: <const NS extends string>(spec: Omit<DomainDef<NS>, "kind">): DomainDef<NS> => ({ kind: "domain", ...spec }),
  object: <
    const NS extends string,
    const Name extends string,
    const Props extends PropertySpecs,
    const Links extends LinkSpecs = NoSpecs,
    const Base extends ObjectRef | null = null,
    const State extends string = BaseState<Base>,
    const Rows extends Collections = NoSpecs,
    const Rev extends ReversalOption | undefined = undefined,
    const Imm extends boolean = false,
  >(
    domain: DomainDef<NS>,
    spec: Presentation<
      NoInfer<DisplayKeys<Merged<BaseProps<Base>, Props>, State>>,
      NoInfer<Exclude<DisplayKeys<Merged<BaseProps<Base>, Props>, State>, ProseKeys<Merged<BaseProps<Base>, Props>>>>
    > & {
      readonly name: Name
      readonly conceptId?: ConceptId
      readonly extends?: Base
      readonly implements?: readonly [InterfaceName, ...InterfaceName[]]
      readonly consumption?: Consumption
      readonly immutable?: Imm & NoInfer<[BaseImm<Base>] extends [true] ? true : boolean>
      readonly createOnly?: readonly [CreateOnlyKeys<Merged<BaseProps<Base>, Props>>, ...CreateOnlyKeys<Merged<BaseProps<Base>, Props>>[]]
      readonly properties: Props
      readonly links?: Links
      readonly lifecycle?: Lifecycle<State>
      readonly markings?: ReadonlyArray<string>
      readonly unique?: ReadonlyArray<readonly [KeyableFields<Merged<BaseProps<Base>, Props>>, ...KeyableFields<Merged<BaseProps<Base>, Props>>[]]>
      readonly catalog?: Catalog<NoInfer<Merged<BaseProps<Base>, Props>>>
      readonly namingSeries?: NamingSeries
      readonly ownedRows?: Rows
      readonly reversible?: Rev
      readonly distinctFrom?: ReadonlyArray<{ readonly target: string; readonly reason: string }>
      readonly invariants?: Readonly<
        Record<
          string,
          Invariant<ObjectView<ObjectDef<`${NS}.${Name}`, Merged<BaseProps<Base>, Props>, Merged<BaseLinks<Base>, Links>, State, Merged<BaseRows<Base>, Rows>, [Rev] extends [undefined] ? BaseRev<Base> : IsReversible<Rev>, EffectiveImm<Base, Imm>>>>
        >
      >
    },
  ): ObjectDef<`${NS}.${Name}`, Merged<BaseProps<Base>, Props>, Merged<BaseLinks<Base>, Links>, State, Merged<BaseRows<Base>, Rows>, [Rev] extends [undefined] ? BaseRev<Base> : IsReversible<Rev>, EffectiveImm<Base, Imm>> => {
    const { ref, base } = inheritance(spec)
    const immutable = base?.immutable === true ? true : (spec.immutable ?? base?.immutable)
    const mergedCreateOnly = [...new Set([...(base?.createOnly ?? []), ...(spec.createOnly ?? [])])]
    const createOnly = mergedCreateOnly.length === 0 ? undefined : mergedCreateOnly
    return {
      kind: "object",
      ...presentation(spec),
      objectType: `${domain.namespace}.${spec.name}`,
      ...(spec.conceptId === undefined ? {} : { conceptId: spec.conceptId }),
      implements: spec.implements ?? base?.implements ?? mint<readonly [InterfaceName]>([]),
      consumption: spec.consumption ?? base?.consumption ?? "unrestricted",
      ...(immutable === undefined ? {} : { immutable }),
      ...(createOnly === undefined ? {} : { createOnly }),
      properties: mint<Merged<BaseProps<Base>, Props>>({ ...base?.properties, ...spec.properties }),
      links: mint<Merged<BaseLinks<Base>, Links>>({ ...base?.links, ...spec.links }),
      lifecycle: spec.lifecycle ?? mint<Lifecycle<State> | null>(base?.lifecycle ?? null),
      markings: [...(base?.markings ?? []), ...(spec.markings ?? [])],
      extends: ref,
      unique: spec.unique ?? [],
      ...(spec.catalog === undefined ? {} : { catalog: spec.catalog }),
      namingSeries: spec.namingSeries ?? base?.namingSeries ?? null,
      ownedRows: mint<Merged<BaseRows<Base>, Rows>>({ ...base?.ownedRows, ...spec.ownedRows }),
      ...(spec.reversible === undefined ? {} : { reversible: spec.reversible }),
    }
  },
  refusal: <const NS extends string, const Code extends string, const Payload extends ValueSpecs = NoSpecs>(
    domain: DomainDef<NS>,
    spec: { readonly code: Code; readonly status?: RefusalCategory; readonly message?: string; readonly payload?: Payload },
  ): RefusalDef<`${NS}.${Code}`, Payload> => ({
    kind: "refusal",
    code: `${domain.namespace}.${spec.code}`,
    status: spec.status ?? "precondition",
    ...(spec.message === undefined ? {} : { message: spec.message }),
    payload: spec.payload ?? none<Payload>(),
  }),
  action: <
    const NS extends string,
    const Id extends string,
    const C extends Bindings = NoBindings,
    const Pi extends Bindings = NoBindings,
    const Pr extends Bindings = NoBindings,
    const In extends ValueSpecs = NoSpecs,
    const Rows extends RowWrites<C & Pi & Pr> = NoSpecs,
    const Result extends object = Decision<C & Pi & Pr>,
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
      readonly decide: (ctx: ActionCtx<In & RowInputs<C & Pi & Pr, Rows>, C, Pi, Pr>) =>
        Result & Decision<C & Pi & Pr> & KnownDecision<C & Pi & Pr, NoInfer<Result>>
      readonly commands?: ReadonlyArray<Command<In, C & Pi & Pr>>
      readonly timers?: ReadonlyArray<Timer<NoInfer<Pi & Pr>>>
      readonly acceptReceipt?: ReceiptSpec<C & Pi & Pr>
      readonly ownedRows?: Rows
      readonly distinctFrom?: ReadonlyArray<{ readonly target: string; readonly reason: string }>
      readonly decisionBasis?: NoInfer<DecisionBasis<C, Pi, Pr>>
      readonly authority?: NoInfer<BindingName<C & Pi>>
      readonly reverses?: ActionReversalSpec<NoInfer<Pi>, NoInfer<Pr>>
      readonly review?: ReviewSpec<NoInfer<In>, NoInfer<C & Pi & Pr>>
      readonly confidentialOutcome?: ReadonlyArray<string>
      readonly global?: true
      readonly preflightOnly?: true
    },
  ): ActionDef<`${NS}.${Id}`, In, C, Pi, Pr, Rows> => ({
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
    ownedRows: spec.ownedRows ?? none<Rows>(),
    ...(spec.decisionBasis === undefined ? {} : { decisionBasis: spec.decisionBasis }),
    ...(spec.authority === undefined ? {} : { authority: spec.authority }),
    ...(spec.reverses === undefined ? {} : { reverses: spec.reverses }),
    ...(spec.review === undefined ? {} : { review: spec.review }),
    confidentialOutcome: spec.confidentialOutcome ?? [],
    ...(spec.global === undefined ? {} : { global: spec.global }),
    ...(spec.preflightOnly === undefined ? {} : { preflightOnly: spec.preflightOnly }),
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
  edits: <const D extends ObjectRef>(object: D, field?: NoInfer<ProseKeys<BaseProps<D>>>): EditsRef => ({
    kind: "edits",
    objectType: typeof object === "string" ? object : object.objectType,
    field: field ?? null,
  }),
  access: <const NS extends string, const Id extends string>(
    domain: DomainDef<NS>,
    spec: {
      readonly id: Id
      readonly roles?: readonly [string, ...string[]]
      readonly grants?: Readonly<Record<string, ReadonlyArray<GrantRef>>>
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
      readonly partitionBy?: ReadonlyArray<(D extends ObjectDef<string, infer Props, infer Links> ? KeyableFields<Props> | keyof Links : never) & string>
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
  membership: <const NS extends string, const Id extends string, const D extends ObjectDef>(
    domain: DomainDef<NS>,
    spec: {
      readonly id: Id
      readonly on: D
      readonly subject: KeysHolding<D, string>
      readonly status: StatusOf<D>
      readonly active: readonly [string, ...string[]]
      readonly from?: KeysHolding<D, CalendarDate>
      readonly until?: KeysHolding<D, CalendarDate>
      readonly timezone: string
      readonly keepers: { readonly property: KeysHolding<D, string>; readonly anyOf: readonly [string, ...string[]] }
      readonly withoutRecord?: ReadonlyArray<string>
    },
  ): MembershipDef<`${NS}.${Id}`, D> => ({
    kind: "membership",
    id: `${domain.namespace}.${spec.id}`,
    on: spec.on,
    subject: spec.subject,
    status: spec.status,
    active: spec.active,
    from: spec.from ?? null,
    until: spec.until ?? null,
    timezone: spec.timezone,
    keepers: spec.keepers,
    withoutRecord: spec.withoutRecord ?? [],
  }),
  refuseIf: <const R extends RefusalDef>(
    when: Operand<boolean>,
    refusal: R,
    ...payload: R extends RefusalDef<string, infer Payload> ? PayloadArgs<Payload> : never
  ): RefuseIf => ({ kind: "refuseIf", when, refusal, payload: payload[0] ?? {} }),
  match: <const V, Policy extends "unique" | "first" | "collect" = "unique" | "first">(
    scrutinees: ReadonlyArray<Expr<unknown> | boolean | number | string>,
    arms: ReadonlyArray<MatchArm<V>>,
    options?: { readonly hitPolicy?: Policy },
  ): MatchResult<V, Policy> => mint<MatchResult<V, Policy>>({ op: "match", args: [scrutinees, arms, options ?? {}] }),
} as const
