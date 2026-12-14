/// <reference path="./norn-units.d.ts" />
/// <reference path="./norn-traits.d.ts" />
declare module "@norn/authoring" {
  import type { Effect, Schema } from "effect"

  export namespace Ledger {
    interface Posting<Key extends string> {
      readonly _tag: "NornLedgerPost"
      readonly inputKeys: Key
    }

    function post<const Key extends string>(template: string, bindings: {
      readonly ledgerId: string
      readonly balanceVersionsField?: Key
      readonly postingIdField: Key
      /** Each field holds a canonical unscaled string or a decimal converted exactly at scale. */
      readonly parameters: Readonly<Record<string, { readonly field: Key; readonly scale: number }>>
    }): Posting<Key>
  }

  export namespace Norn {
    interface FnRef<I, O, E> {
      readonly _tag: "NornFnRef"
      readonly id: string
      readonly version: string
      readonly __types?: { readonly input: I; readonly output: O; readonly failure: E }
    }

    interface FnMeta {
      readonly id: string
      readonly version: string
    }

    interface FlowMeta {
      readonly id: string
      readonly version: string
    }

    /** Opaque flow definition value; the syntax compiler replaces the marker. */
    interface FlowDefinition<A, E> {
      readonly _tag: "NornFlowMarker"
      readonly __types?: { readonly result: A; readonly failure: E }
    }

    /** Declare a Function handle. Generic arguments carry its I/O/failure types. */
    function fn<I, O, E = never>(meta: FnMeta): FnRef<I, O, E>

    /** Durable step: command + waiting facts; accepted result selects the next transition. */
    function perform<I, O, E>(stepId: string, fn: FnRef<I, O, E>, input: I): Effect.Effect<O, E>

    /** A flow definition; the body is syntax consumed by the compiler, never executed. */
    function flow<A, E>(meta: FlowMeta, body: Effect.Effect<A, E>): FlowDefinition<A, E>

    /** A unit of measure in a standard vocabulary (UCUM `kg`, QUDT `unit:KiloGM`). */
    interface UnitRef {
      readonly system: "ucum" | "qudt"
      readonly code: string
    }

    interface Marking { readonly _tag: "NornMarking" }
    function marking(id: string): Marking

    interface Field<T> {
      readonly Type: T
      additive(): Field<T>
      semiAdditive(): Field<T>
      ratio(numerator: string, denominator: string): Field<T>
      marked(marking: Marking): Field<T>
      optional(): Field<T | null>
      default(value: T): Field<T>
    }
    function string(): Field<string>
    function integer(): Field<number>
    function boolean(): Field<boolean>
    function literals<const L extends ReadonlyArray<string>>(values: L): Schema.Literals<L> & Field<L[number]>
    function refTo(target: TypeDefinition<unknown>): { readonly _tag: "ObjectLink" }
    type Fields = Readonly<Record<string, { readonly Type: unknown } | { readonly _tag: "ObjectLink" }>>
    type FieldValues<F extends Fields> = { readonly [K in keyof F as F[K] extends { readonly Type: unknown } ? K : never]:
      F[K] extends { readonly Type: infer T } ? T : never }
    interface ObjectLaw<T> {
      readonly because: string
      readonly must?: (self: T) => boolean
      readonly never?: (self: T) => boolean
      readonly when?: (self: T) => boolean
      readonly severity?: "error" | "warning"
    }
    type ObjectImplementsItem = import("@norn/traits").Trait | InterfaceDefinition<unknown> | string
    type ExtractInterfaceItems<I extends ReadonlyArray<ObjectImplementsItem>> =
      I extends readonly []
        ? readonly []
        : I extends readonly [infer H, ...infer R extends ReadonlyArray<ObjectImplementsItem>]
          ? H extends InterfaceDefinition<unknown> | string
            ? readonly [H, ...ExtractInterfaceItems<R>]
            : ExtractInterfaceItems<R>
          : I extends ReadonlyArray<infer U>
            ? ReadonlyArray<Extract<U, InterfaceDefinition<unknown> | string>>
            : readonly []
    interface ObjectAction<
      I extends Schema.Top = Schema.Top,
      O extends Schema.Top = Schema.Top,
      S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
      A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    > extends Omit<ActionMeta<I, O, S, A>, "id" | "title" | "version" | "input" | "output" | "effect"> {
      readonly id?: string
      readonly title?: string
      readonly objectIdField?: string
      readonly input?: I
      readonly output?: O
    }
    function pick<T, const K extends keyof T & string>(target: TypeDefinition<T>, keys: ReadonlyArray<K>): Schema.Top
    function create<
      I extends Schema.Top = Schema.Top,
      O extends Schema.Top = Schema.Top,
      const S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
      const A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    >(spec: ObjectAction<I, O, S, A>): ActionDefinition<I["Type"]>
    function update<
      I extends Schema.Top = Schema.Top,
      O extends Schema.Top = Schema.Top,
      const S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
      const A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    >(spec: ObjectAction<I, O, S, A>): ActionDefinition<I["Type"]>
    function transition<
      I extends Schema.Top = Schema.Top,
      O extends Schema.Top = Schema.Top,
      const S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
      const A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    >(spec: ObjectAction<I, O, S, A> & { readonly lifecycle: string; readonly transition: string; readonly setFields?: Readonly<Record<string, string>> }): ActionDefinition<I["Type"]>
    interface ObjectDefinition<T, A, L extends ReadonlyArray<LinkSpec> = ReadonlyArray<LinkSpec>, Key extends string = never> extends TypeDefinition<T, L, Key> {
      readonly actions: { readonly [K in keyof A]: A[K] & string }
    }
    function object<
      const F extends Fields = Record<never, never>,
      const A extends Readonly<Record<string, ActionDefinition<unknown>>> = Record<never, never>,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<ObjectImplementsItem> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
      const Key extends string = never,
    >(
      name: string,
      spec: Omit<TypeMeta<ActionShape<FieldValues<F>>, E, ExtractInterfaceItems<I>, L>, "name" | "version" | "properties" | "implements"> & WithIdentity<Key> & {
        readonly version?: string
        readonly fields?: F
        readonly implements?: I
        readonly traits?: ReadonlyArray<import("@norn/traits").Trait>
        readonly states?: LifecycleSpec<EffectiveProperties<E, ExtractInterfaceItems<I>, FieldValues<F>>> | ReadonlyArray<LifecycleSpec<EffectiveProperties<E, ExtractInterfaceItems<I>, FieldValues<F>>>>
        readonly laws?: Readonly<Record<string, ObjectLaw<EffectiveProperties<E, ExtractInterfaceItems<I>, FieldValues<F>>>>>
        readonly actions?: A
        readonly security?: { readonly id?: string; readonly title?: string; readonly allow: ReadonlyArray<Omit<AccessRuleSpec, "resourceType">> }
      }
    ): ObjectDefinition<EffectiveProperties<E, ExtractInterfaceItems<I>, FieldValues<F>>, A, L, Key>

    type PropertyAdditivity =
      | { readonly kind: "undeclared" | "additive" | "semi_additive" | "non_additive" }
      | { readonly kind: "ratio"; readonly numerator: string; readonly denominator: string }

    /** Interface-only Decimal; members sharing a group require identical concrete unit and scale. */
    function boundDecimal(group: string): Schema.Finite

    /**
     * Exact decimal value type (EntityIR `decimal`): every value is held at
     * `scale` fraction digits, optionally a quantity in `unit`, or money whose
     * authoritative currency is the named sibling property (`{ currency }`,
     * EntityIR `currencySource`; required by metric SUM). Typed as a
     * number for authoring only; on the wire it is an exact number token and
     * never a binary float. `scale` is a non-negative integer literal.
     */
    function decimal(scale: number, options?: ({ readonly unit?: UnitRef } | { readonly currency: string } | { readonly unitSource: ReadonlyArray<string> }) & { readonly additivity?: PropertyAdditivity; readonly rounding?: "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor" }): Schema.Finite & Field<number>

    /** VAL-RATE: a typed currency-per-unit decimal; general compound units are not admitted. */
    function rate(scale: number, options: { readonly currency: string; readonly perUnit: UnitRef; readonly rounding?: "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor" }): Schema.Finite & Field<number>

    function ref(name: NumericValueType, options?: { readonly additivity?: PropertyAdditivity; readonly unitSource?: ReadonlyArray<string> }): Schema.Finite & Field<number>
    function ref(name: TextValueType, options?: { readonly additivity?: PropertyAdditivity; readonly unitSource?: ReadonlyArray<string> }): Schema.String & Field<string>
    function ref<S extends Schema.Top = Schema.String>(name: string, options?: { readonly additivity?: PropertyAdditivity; readonly unitSource?: ReadonlyArray<string> }): S & Field<S["Type"]>
    /**
     * The registry value types that are numbers (`registry/core`: decimal(6)),
     * so a law, guard or precondition compares and computes with them as numbers.
     */
    type NumericValueType = "core.quantity" | "core.money_amount"
    /**
     * Registry value types that are canonical strings (ISO 8601 / `core.time.*`),
     * so `Schema.Struct` contextual inference does not widen `Norn.ref(...)` to `Schema.Top`.
     */
    type TextValueType =
      | "core.time.instant"
      | "core.time.date"
      | "core.time.duration"
      | "core.time.iana_timezone"
      | "core.time.dst_policy"
      | "iso8601.timestamp"
      | "iso8601.date"

    /** An instant with an explicit timezone policy (EntityIR `timestamp`; RFC 3339 text). */
    function timestamp(timezone: "utc" | "offset"): Schema.String & Field<string>

    /** A calendar date with no time and no zone (EntityIR `date`; `YYYY-MM-DD`). */
    function date(): Schema.String & Field<string>

    /** Exact decimal measure sugar: expands a decimal field and the four `core.Measure` properties. */
    function measure(options: { readonly system: "ucum" | "qudt"; readonly code: string; readonly precision: number }): Schema.Finite & Field<number>

    type EntityRecordType<D> =
      D extends TypeDefinition<infer T> ? T
      : D extends InterfaceDefinition<infer T> ? T
      : never
    /** Closed schema of an entity or interface's stored record properties (preserving Decimal precision). */
    function recordOf<const D extends TypeDefinition<unknown> | InterfaceDefinition<unknown>>(
      target: D,
    ): Schema.Schema<EntityRecordType<D>>

    type SliceOfEntry = TypeDefinition<unknown> | InterfaceDefinition<unknown> | Schema.Top
    type SliceOfRecord<M extends Readonly<Record<string, SliceOfEntry>>> = {
      readonly [K in keyof M]: M[K] extends TypeDefinition<infer T> ? T
        : M[K] extends InterfaceDefinition<infer T> ? T
        : M[K] extends Schema.Top ? M[K]["Type"]
        : never
    }
    /** Closed slice schema from a map of entity/interface handles or schemas. */
    function sliceOf<const M extends Readonly<Record<string, SliceOfEntry>>>(
      entries: M,
    ): Schema.Schema<SliceOfRecord<M>>

    /** An opaque JSON entity property (EntityIR `json-ext`). Use `Schema.NullOr` to allow null. */
    function json(): Schema.Schema<unknown> & Field<unknown>

    /** A parameter-free, self-only typed CoreProgram for invariant and lifecycle wire payloads. */
    type CoreWireType =
      | { readonly kind: "bool" }
      | { readonly kind: "int"; readonly lo: number | `${bigint}`; readonly hi: number | `${bigint}` }
      | { readonly kind: "decimal"; readonly scale: number; readonly lo: string; readonly hi: string; readonly rounding?: "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor" }
      | { readonly kind: "quantity"; readonly amount: { readonly scale: number; readonly lo: string; readonly hi: string; readonly rounding?: "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor" }; readonly unit: UnitRef }
      | { readonly kind: "currency" }
      | { readonly kind: "text"; readonly maxBytes: number }
      | { readonly kind: "enum"; readonly values: ReadonlyArray<string> }
      | { readonly kind: "instant" | "date" | "duration" }
      | { readonly kind: "option"; readonly inner: CoreWireType }
      | { readonly kind: "list"; readonly elem: CoreWireType; readonly maxLen: number }
      | { readonly kind: "record"; readonly members: Readonly<Record<string, CoreWireType>> }
      | { readonly kind: "json-ext" }
    type CoreWireLiteral =
      | { readonly kind: "bool"; readonly value: boolean }
      | { readonly kind: "int"; readonly value: number | `${bigint}` }
      | { readonly kind: "decimal" | "text" | "enum" | "date"; readonly value: string }
      | { readonly kind: "none"; readonly value?: never }
    type CoreWireReadPath = { readonly alias: "self"; readonly hops?: ReadonlyArray<string>; readonly property: string }
    type CoreWireRounding = "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor"
    type CoreWireUnOp = "not" | "neg" | "abs" | "is-some" | "len" | "trim"
    type CoreWireScaledOp = "add" | "subtract" | "multiply" | "divide"
    type CoreWireComparison = "equal" | "not-equal" | "less" | "less-or-equal" | "greater" | "greater-or-equal"
    type CoreWireTallyMeasure = { readonly kind: "count" } | { readonly kind: "sum-compare"; readonly field?: string; readonly cmp: CoreWireComparison; readonly rhs: number }
    type CoreWireOp =
      | { readonly kind: "const"; readonly value: CoreWireLiteral }
      | { readonly kind: "unwrap"; readonly value: number }
      | { readonly kind: "read"; readonly path: CoreWireReadPath }
      | { readonly kind: "exists"; readonly path: CoreWireReadPath }
      | { readonly kind: "un"; readonly fun: CoreWireUnOp; readonly arg: number }
      | { readonly kind: "bin"; readonly fun: "add" | "sub" | "mul" | "try-mul" | "nearest-quotients" | "min" | "max" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "and" | "or"; readonly lhs: number; readonly rhs: number }
      | { readonly kind: "div"; readonly num: number; readonly den: number; readonly rounding: CoreWireRounding; readonly scale: number }
      | { readonly kind: "scaled-binary"; readonly fun: CoreWireScaledOp; readonly lhs: number; readonly rhs: number; readonly scale: number; readonly rounding: CoreWireRounding }
      | { readonly kind: "date-add-months"; readonly date: number; readonly months: number; readonly mode: "clamp" | "reject" }
      | { readonly kind: "intervals-overlap"; readonly aStart: number; readonly aEnd: number; readonly bStart: number; readonly bEnd: number }
      | { readonly kind: "starts-with"; readonly text: number; readonly prefix: number }
      | { readonly kind: "take"; readonly text: number; readonly count: number }
      | { readonly kind: "tokens"; readonly text: number; readonly maxCount: number; readonly maxBytes: number }
      | { readonly kind: "days-between"; readonly from: number; readonly to: number }
      | { readonly kind: "seconds-between"; readonly from: number; readonly to: number }
      | { readonly kind: "add-days"; readonly date: number; readonly days: number }
      | { readonly kind: "add-seconds"; readonly instant: number; readonly seconds: number }
      | { readonly kind: "resolve-local-timestamp"; readonly local: number; readonly zone: number; readonly policy: number }
      | { readonly kind: "if"; readonly cond: number; readonly then: CoreWireBlock; readonly otherwise: CoreWireBlock }
      | { readonly kind: "fold"; readonly list: number; readonly init: number; readonly acc: number; readonly elem: number; readonly step: CoreWireBlock }
      | { readonly kind: "record"; readonly fields: Readonly<Record<string, number>> }
      | { readonly kind: "list"; readonly items: ReadonlyArray<number> }
      | { readonly kind: "list-concat"; readonly lhs: number; readonly rhs: number }
      | { readonly kind: "tally"; readonly list: number; readonly filter?: { readonly field: string; readonly cmp: CoreWireComparison; readonly rhs: number }; readonly measure: CoreWireTallyMeasure }
      | { readonly kind: "field"; readonly record: number; readonly field: string }
      | { readonly kind: "read-setting"; readonly key: string; readonly asOf?: number }
    interface CoreWireLet { readonly id: number; readonly ty: CoreWireType; readonly op: CoreWireOp }
    interface CoreWireBlock { readonly lets: ReadonlyArray<CoreWireLet>; readonly result: number }
    interface CoreProgram {
      readonly params: readonly []
      readonly tables?: readonly []
      readonly body: CoreWireBlock
    }
    interface RulePayloadV3 {
      readonly ruleId: string
      readonly ruleVersion: "3"
      readonly params: Readonly<Record<string, never>>
      readonly output: { readonly kind: "bool" }
      readonly slice: readonly [{ readonly name: "self"; readonly objectType: string; readonly key: "triggerObject" }]
      readonly program: CoreProgram
      readonly bound?: never
      readonly onUnknown?: "refuse" | "require_approval"
    }

    /** One declared transition of a lifecycle over the states `V`. */
    interface TransitionSpec<V extends string> {
      readonly id: string
      readonly description?: string
      readonly from: ReadonlyArray<V>
      readonly to: V
      /** Typed, self-only CorePrograms whose conjunction admits the transition. A fact takes none. */
      readonly guards?: ReadonlyArray<CoreProgram>
      readonly guardRefusalCode?: string
      readonly after?: Duration
      readonly on?: string
      readonly mode?: "fact" | "request"
      readonly compensatedBy?: string
    }

    /** A whole-unit duration; the parts add up. */
    interface Duration {
      readonly days?: number
      readonly hours?: number
      readonly minutes?: number
    }

    type Outcome = "completed" | "compensated" | "cancelled" | "breached_visible" | "resting"

    interface EventSpec<V extends string> {
      readonly ignoredIn?: ReadonlyArray<{ readonly states: ReadonlyArray<V>; readonly because: string }>
    }

    /** One event's move in a machine state: a target state, or a target with a guard, mode or compensation. */
    type MachineMove<V extends string> = V | {
      readonly to: V
      readonly guards?: ReadonlyArray<CoreProgram>
      readonly guardRefusalCode?: string
      readonly mode?: "fact" | "request"
      readonly compensatedBy?: string
      readonly description?: string
    }
    /** One state of a machine (XState shape). `final` makes it terminal with that outcome; `resting` a perpetual ending. */
    interface MachineState<V extends string> {
      readonly description?: string
      /** Event → move. An event named in the machine's `events` is an external event; any other is an action. */
      readonly on?: { readonly [event: string]: MachineMove<V> }
      /** A deadline: after this long in the state, move to `to` (transition id `id`, default `<state>_timeout`). */
      readonly after?: Duration & { readonly to: V; readonly id?: string }
      readonly final?: Exclude<Outcome, "resting">
      readonly resting?: true
      readonly immutable?: true
    }
    type MachineSpec<T> = {
      readonly [P in keyof T & string]: {
        readonly property: P
        readonly description?: string
        readonly initial: Extract<T[P], string> | ReadonlyArray<Extract<T[P], string>>
        readonly states: { readonly [S in Extract<T[P], string>]: MachineState<Extract<T[P], string>> }
        /** External event kinds; `ignore` names why every state that does not handle it ignores it. */
        readonly events?: { readonly [id: string]: { readonly ignore?: string } }
      }
    }[keyof T & string]

    /** A lifecycle over one enum property of `T`; its states are that property's values. */
    type LifecycleSpec<T> = MachineSpec<T> | {
      readonly [P in keyof T & string]: {
        readonly property: P
        readonly description?: string
        readonly initial: ReadonlyArray<Extract<T[P], string>>
        readonly terminal?: ReadonlyArray<Extract<T[P], string>>
        readonly immutable?: ReadonlyArray<Extract<T[P], string>>
        readonly transitions: ReadonlyArray<TransitionSpec<Extract<T[P], string>>>
        readonly endings?: { readonly [S in Extract<T[P], string>]?: Outcome }
        readonly events?: { readonly [id: string]: EventSpec<Extract<T[P], string>> }
      }
    }[keyof T & string]

    /** One business key: an ordered list of property ids. */
    interface KeySpec<T> {
      readonly name: string
      readonly properties: ReadonlyArray<keyof T & string>
    }

    /** A typed Core rule constraint or quality expectation on implementations. */
    interface InvariantSpec {
      readonly id: string
      readonly description?: string
      readonly classification: "integrity" | "quality"
      readonly rule: RulePayloadV3
      readonly message: string
    }

    /** Opaque interface definition; the syntax compiler lowers the call. */
    interface InterfaceDefinition<T, L extends ReadonlyArray<InterfaceLinkSpec> = ReadonlyArray<InterfaceLinkSpec>> {
      readonly _tag: "NornInterface"
      readonly __types?: { readonly type: T; readonly links?: L }
    }

    /** Opaque object type definition; the syntax compiler lowers the call. */
    interface TypeDefinition<T, L extends ReadonlyArray<LinkSpec> = ReadonlyArray<LinkSpec>, Key extends string = string> {
      readonly _tag: "NornType"
      readonly __types?: { readonly type: T; readonly links?: L; readonly key?: Key }
    }

    /** Candidate QuestionIR; the host must admit it with the selected metric definitions. */
    interface QuestionDefinition { readonly _tag: "NornQuestion" }
    type QuestionPathLinks = { readonly link?: string; readonly links?: never } | { readonly link?: never; readonly links?: ReadonlyArray<string> }
    interface QuestionMeta {
      readonly name: string
      readonly of: string | TypeDefinition<unknown>
      readonly where: ReadonlyArray<QuestionPathLinks & { readonly property: string; readonly operator: "eq" | "ne"; readonly value: string | number | boolean }>
      /** A metric id; `Norn.metricId(...)` names an ontology-derived one. */
      readonly measure: string
      readonly by: ReadonlyArray<QuestionPathLinks & { readonly property: string; readonly grain?: "day" | "week" | "month" | "quarter" | "year" }>
      readonly asOf:
        | { readonly basis: "effective"; readonly from: string; readonly to: string; readonly freshness: { readonly kind: "live" | "delayed"; readonly maxAgeMs: number } }
        | { readonly basis: "knowledge" }
      readonly population: { readonly kind: "authorized_objects" }
    }
    /** Syntax only: authored modules and callbacks never execute. */
    function question(meta: QuestionMeta): QuestionDefinition

    function metricId<T>(spec: {
      readonly kind: "sum" | "as_of" | "ratio"
      readonly of: TypeDefinition<T>
      readonly property: keyof NoInfer<T> & string | ((self: NoInfer<T>) => number)
      readonly time: string | (QuestionPathLinks & { readonly property: string }) | ((self: NoInfer<T>) => string)
    }): string
    function metricId(spec: {
      readonly kind: "sum" | "as_of" | "ratio"
      readonly of: string | TypeDefinition<unknown>
      readonly property: string
      readonly time: string | (QuestionPathLinks & { readonly property: string })
    }): string

    /** Candidate dashboard definition; the cell's checker admits each tile's question and view. */
    interface DashboardDefinition { readonly _tag: "NornDashboard" }
    interface DashboardTile {
      readonly title: string
      /** A Norn.question declared in the same module. */
      readonly question: QuestionDefinition
      /** number: one value (no group-by); pie: parts of one whole (one summable measure by a category). */
      readonly view: "number" | "line" | "area" | "bar" | "pie" | "table"
      /** Half or full width; numbers and pies default to half, the rest to full. */
      readonly width?: "half" | "full"
    }
    interface DashboardMeta {
      readonly title: string
      readonly tiles: ReadonlyArray<DashboardTile>
    }
    /** Syntax only: lowers to the cell's `dashboard` definition, admitted like one built in Studio. */
    function dashboard(meta: DashboardMeta): DashboardDefinition

    /** Opaque approval definition; the syntax compiler lowers the call. */
    interface ApprovalDefinition { readonly _tag: "NornApproval" }
    interface ApprovalCondition<P extends string = string> {
      /** A property of the record the action writes. */
      readonly property: P
      readonly op: "eq" | "ne" | "lt" | "le" | "gt" | "ge"
      /** Numbers compare as exact decimals (write `"1000"` for an exact amount); text and booleans with eq/ne. */
      readonly value: string | number | boolean
    }
    /**
     * APPROVAL-1: a call of `action` waits for a person's decision before it
     * commits; with `when`, only a call whose written record satisfies it.
     * A holder of one of `decider.roles` who is not the caller decides, and an
     * approved call commits under the caller's own authority. Lowers to the
     * cell's `approval` definition; `norn dev` installs it by signing the
     * server's restatement, as a hosted installer signs it.
     */
    function approval<const D extends TypeDefinition<unknown> = TypeDefinition<unknown>>(meta: {
      /** The definition id (`purchasing.large_requests`). */
      readonly id: string
      readonly action: ActionDefinition<unknown>
      readonly decider: { readonly roles: ReadonlyArray<string>; readonly law?: string }
      /** What the decider is asked, 1 to 500 characters. */
      readonly question: string
      readonly risk: "low" | "medium" | "high"
      /** How long the decision waits, 1 ms to seven days. */
      readonly expiresInMs?: number
      /** The type the action writes, so `when.property` is checked against it. */
      readonly on?: D
      readonly when?: ApprovalCondition<[D] extends [TypeDefinition<infer T>] ? keyof T & string : string>
    }): ApprovalDefinition
    /** Typed L2 approval Object constructor: automatically implements `gov.Approval`. */
    function approval<
      S extends Schema.Top,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      meta: TypeMeta<S, E, I, L>,
    ): TypeDefinition<EffectiveProperties<E, readonly ["gov.Approval", ...I], S["Type"]>, L>

    function callerId(): Expression<string>

    function commitTime(): Expression<string>

    function commitTimeMillis(): Expression<number>

    type PropertyOrigin = "caller" | "actor" | "receipt" | "derived" | "clock" | "default"

    /** Package declarations can augment these maps with registry property types. */
    interface RegistryObjectTypes {}
    interface RegistryInterfaceTypes {}

    type RegistryObject<Name extends string> = Name extends keyof RegistryObjectTypes ? RegistryObjectTypes[Name] : {}
    type RegistryInterface<Name extends string> = Name extends keyof RegistryInterfaceTypes ? RegistryInterfaceTypes[Name] : {}
    type ParentObject<P> = [P] extends [undefined]
      ? {}
      : P extends TypeDefinition<infer T> ? T : P extends string ? RegistryObject<P> : {}
    type InterfaceProperties<I> = I extends InterfaceDefinition<infer T> ? T : I extends string ? RegistryInterface<I> : {}
    type UnionToIntersection<U> = [U] extends [never]
      ? {}
      : (U extends unknown ? (value: U) => void : never) extends (value: infer I) => void ? I : {}
    type ImplementedProperties<I extends ReadonlyArray<unknown>> = UnionToIntersection<InterfaceProperties<I[number]>>
    type MergeProperties<Base, Own> = Own extends object ? Omit<Base, keyof Own> & Own : Own
    type EffectiveProperties<E, I extends ReadonlyArray<unknown>, Own> = MergeProperties<ParentObject<E> & ImplementedProperties<I>, Own>

    interface MarkingSpec {
      readonly id: string
      readonly label: string
      readonly severity: "low" | "moderate" | "high" | "critical"
      readonly category: string
      readonly mask: { readonly kind: "redacted" | "null" } | { readonly kind: "last-n"; readonly count: number }
    }
    /** Canonical EntityIR v2 catalog; values are masked by runtime lenses. */
    function markings(meta: { readonly id: string; readonly title: string; readonly version: string; readonly markings: ReadonlyArray<MarkingSpec> }): { readonly _tag: "NornMarkings" }

    type LocaleText = import("../src/builder/labels.ts").LocaleText
    interface Localized {
      /** Short name per locale (`{ en: "Invoice", ar: "فاتورة" }`). */
      readonly label?: LocaleText
      /** Longer description per locale; `description` stays the canonical text. */
      readonly localizedDescription?: LocaleText
      /** Locales whose labels were proposed (for example machine-translated) and still need review. */
      readonly needsReview?: ReadonlyArray<string>
    }

    interface InterfaceMeta<S extends Schema.Top> extends Localized {
      /** Property labels, keyed by a declared property. */
      readonly propertyLabels?: { readonly [P in keyof S["Type"]]?: LocaleText }
      /** Enum value labels: declared enum property → stored value → label. */
      readonly valueLabels?: { readonly [P in keyof S["Type"]]?: { readonly [value: string]: LocaleText } }
      readonly role?: "thing" | "happening"
      /** Substructural consumption discipline (`unrestricted` omitted on wire). */
      readonly consumption?: "unrestricted" | "affine" | "linear"
      readonly dependencies?: ReadonlyArray<import("../src/builder/envelope.ts").DependencyPin>
      /** Classification inherited by all properties. */
      readonly markings?: ReadonlyArray<string>
      /** Canonical property markings, keyed by a declared property. */
      readonly propertyMarkings?: { readonly [P in keyof S["Type"]]?: ReadonlyArray<string> }

      /** Qualified name (`commerce.Order`). */
      readonly name: string
      /** Human-readable title. */
      readonly title: string
      readonly version: string
      readonly description?: string
      /** The properties, as an Effect Schema struct (structural subset only). */
      readonly properties: S
    }

    /** A link every implementing type must declare, at most this wide (EntityIR `InterfaceLink`). */
    interface InterfaceLinkSpec {
      readonly id: string
      readonly description?: string
      /** The widest target: an object type or an interface, by reference or qualified name. */
      readonly target: TypeDefinition<unknown> | InterfaceDefinition<unknown> | string
      readonly cardinality: { readonly to: "one" | "many"; readonly from: "one" | "many"; readonly required?: boolean }
    }

    interface InterfaceInvariantMeta {
      /** Invariants over the required interface members, read through `self`. */
      readonly invariants?: ReadonlyArray<InvariantSpec>
    }

    /** A link to another object type (EntityIR v2 relations are links on the source type). */
    interface LinkSpec {
      readonly acyclic?: boolean
      readonly id: string
      readonly description?: string
      /** The target type, by reference or (for installed base types) by qualified name. */
      readonly target: TypeDefinition<unknown> | string
      readonly cardinality: { readonly to: "one" | "many"; readonly from: "one" | "many"; readonly required?: boolean }
      readonly inverse?: string
    }

    type LinkTarget = LinkSpec["target"]
    type LinkOptions<Id extends string, Required extends boolean> =
      Omit<LinkSpec, "id" | "target" | "cardinality"> & { readonly id?: Id; readonly required?: Required }
    type AuthoredLink<T extends LinkTarget, Id extends string, To extends "one" | "many", From extends "one" | "many", Required extends boolean> =
      LinkSpec & { readonly target: T; readonly id: Id; readonly cardinality: { readonly to: To; readonly from: From; readonly required: Required } }

    /** A required many-to-one reference. Use id when the target's name differs from the link name. */
    function belongsTo<const T extends LinkTarget, const Id extends string = string, const Required extends boolean = true>(target: T, options?: LinkOptions<Id, Required>): AuthoredLink<T, Id, "one", "many", Required>
    /** An optional one-to-many collection. */
    function hasMany<const T extends LinkTarget, const Id extends string = string, const Required extends boolean = false>(target: T, options?: LinkOptions<Id, Required>): AuthoredLink<T, Id, "many", "one", Required>
    /** An optional one-to-one reference. */
    function hasOne<const T extends LinkTarget, const Id extends string = string, const Required extends boolean = false>(target: T, options?: LinkOptions<Id, Required>): AuthoredLink<T, Id, "one", "one", Required>

    /** A parent-owned ordered child collection (`OwnedChildCollection`). */
    interface OwnedChildCollectionSpec {
      /** The parent-to-child link id that owns the collection. */
      readonly id: string
      /** Exact child object type accepted by the owning link. */
      readonly childType: TypeDefinition<unknown> | string
      /** Stable child property equal to the child fact key. */
      readonly rowIdProperty: string
      /** Stored integer property holding dense 1-based row order. */
      readonly orderingKey: string
      /** Whether parent deletion cascades through these rows. */
      readonly cascadeOnParentDelete: boolean
      /** Maximum live rows (whole integer, bounded by 100). */
      readonly maxRows: number
    }

    interface DistinctFromWaiverSpec {
      /** Qualified name (or local type definition) of the object type this type is declared distinct from. */
      readonly target: TypeDefinition<unknown> | string
      /** Non-empty, human-reviewable rationale explaining why the two types are intentionally separate. */
      readonly reason: string
    }

    /** Auditable `RED-TEAM-1` admission waiver (`norn.red_team/1`). */
    interface AcknowledgeWaiverSpec {
      /** Waivable `RED-TEAM-1` rule id (`scope_confinement` or `self_ratifiable_transitions`). */
      readonly rule: "scope_confinement" | "self_ratifiable_transitions"
      /** Rule id, action id, or scoped subject explicitly acknowledged. */
      readonly subject: string
      /** Non-empty, human-reviewable rationale explaining why this exception is intentional. */
      readonly reason: string
    }

    interface TypeMeta<
      S extends Schema.Top,
      E extends TypeDefinition<unknown> | string | undefined = undefined,
      I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      L extends ReadonlyArray<LinkSpec> = ReadonlyArray<LinkSpec>,
    > extends InterfaceMeta<S> {
      /** The one supertype, declared locally or named from the installed registry. */
      readonly extends?: E
      readonly implements?: I
      readonly distinctFrom?: ReadonlyArray<DistinctFromWaiverSpec>
      /** Auditable `RED-TEAM-1` admission waivers (`scope_confinement`, `self_ratifiable_transitions`). */
      readonly acknowledge?: ReadonlyArray<AcknowledgeWaiverSpec>
      readonly pathEquations?: ReadonlyArray<import("../src/builder/entity.ts").PathEquation>
      readonly links?: L
      readonly accountingLeg?: { readonly journalIdProperty: string; readonly legProperty: string }
      readonly ownedCollections?: ReadonlyArray<OwnedChildCollectionSpec>
      /** Primary or named identity keys; a flat string array `["id"]` lowers to `[{ name: "primary", properties: ["id"] }]`. */
      readonly identity?: ReadonlyArray<KeySpec<EffectiveProperties<E, I, S["Type"]>>> | ReadonlyArray<keyof EffectiveProperties<E, I, S["Type"]> & string>
      /** Literal defaults; numbers are exact decimal literals. */
      readonly defaults?: { readonly [P in keyof S["Type"]]?: S["Type"][P] }
      readonly lifecycles?: ReadonlyArray<LifecycleSpec<EffectiveProperties<E, I, S["Type"]>>>
      readonly protected?: ReadonlyArray<keyof S["Type"] & string>
      readonly origins?: Partial<Record<keyof S["Type"] & string, PropertyOrigin>>
      readonly immutableAfterCreate?: ReadonlyArray<keyof S["Type"] & string>
      /** FA-IMM-1: existing instances are append-only; subtypes inherit this flag. */
      readonly immutable?: boolean
    }

    type TypeProps<S extends Schema.Top, F extends Fields | undefined> =
      [F] extends [Fields] ? FieldValues<F> : S["Type"]

    type TypeMetaWithFields<
      S extends Schema.Top,
      F extends Fields | undefined,
      E extends TypeDefinition<unknown> | string | undefined = undefined,
      I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      L extends ReadonlyArray<LinkSpec> = ReadonlyArray<LinkSpec>,
    > = Omit<TypeMeta<ActionShape<TypeProps<S, F>>, E, I, L>, "properties"> & {
      readonly properties?: S
      readonly fields?: F
    }

    /** An EntityIR v2 object type. */
    function type<
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
      const Key extends string = never,
    >(
      meta: TypeMetaWithFields<S, F, E, I, L> & WithIdentity<Key>,
    ): TypeDefinition<EffectiveProperties<E, I, TypeProps<S, F>>, L, Key>

    /** Typed L1 observation Object constructor: automatically implements `core.Observation`. */
    function observation<
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      meta: TypeMetaWithFields<S, F, E, I, L>,
    ): TypeDefinition<EffectiveProperties<E, readonly ["core.Observation", ...I], TypeProps<S, F>>, L>

    /** Typed L2 REA economic event Object constructor: automatically implements `core.EconomicEvent`. */
    function economicEvent<
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      meta: TypeMetaWithFields<S, F, E, I, L>,
    ): TypeDefinition<EffectiveProperties<E, readonly ["core.EconomicEvent", ...I], TypeProps<S, F>>, L>

    /** Typed L2 REA commitment Object constructor: automatically implements `core.Commitment`. */
    function commitment<
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      meta: TypeMetaWithFields<S, F, E, I, L>,
    ): TypeDefinition<EffectiveProperties<E, readonly ["core.Commitment", ...I], TypeProps<S, F>>, L>

    /** Typed L2 REA resource Object constructor: automatically implements `core.Resource`. */
    function resource<
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      meta: TypeMetaWithFields<S, F, E, I, L>,
    ): TypeDefinition<EffectiveProperties<E, readonly ["core.Resource", ...I], TypeProps<S, F>>, L>

    /** Typed L2 REA agent Object constructor: automatically implements `core.Agent`. */
    function agent<
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const E extends TypeDefinition<unknown> | string | undefined = undefined,
      const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      meta: TypeMetaWithFields<S, F, E, I, L>,
    ): TypeDefinition<EffectiveProperties<E, readonly ["core.Agent", ...I], TypeProps<S, F>>, L>

    /** Opaque vocabulary definition; lowers to a shared `PropertyTypeCatalogRootV2` enum property type. */
    interface VocabularyDefinition {
      readonly _tag: "NornVocabulary"
    }

    interface VocabularyMeta {
      /** Qualified dotted lower-case property type name (`commerce.tax_category`). */
      readonly name: string
      /** Human-readable title (the envelope `name`). */
      readonly title: string
      readonly version: string
      /** Non-empty list of distinct enum values. */
      readonly values: ReadonlyArray<string>
      readonly description?: string
    }

    /** Static/pack-versioned code list lowered to a shared `PropertyTypeCatalogRootV2` enum property type (never an Object). */
    function vocabulary(meta: VocabularyMeta): VocabularyDefinition

    /** Opaque object type extension; lowers to an EntityIR v2 `objectTypeExtension` entity artifact. */
    interface TypeExtensionDefinition<
      T = Record<string, unknown>,
      L extends ReadonlyArray<LinkSpec> = ReadonlyArray<LinkSpec>,
      Key extends string = string,
    > extends TypeDefinition<T, L, Key> {
      readonly _extensionTag: "NornTypeExtension"
    }

    type PrefixedExtensionKey<NS extends string, K extends string> =
      K extends `${NS}__${string}` ? K : `${NS}__${K}`

    type ExtensionProps<NS extends string, Props> = {
      readonly [K in keyof Props & string as PrefixedExtensionKey<NS, K>]: Props[K]
    }

    interface TypeExtensionMeta<
      NS extends string = string,
      S extends Schema.Top = Schema.Top,
      F extends Fields | undefined = undefined,
      L extends ReadonlyArray<LinkSpec> = readonly [],
    > extends Localized {
      /** Explicit artifact id; defaults to `<namespace>.<target>.extension`. */
      readonly id?: string
      /** Extension namespace (`^[a-z][a-z0-9]*$`); every added member id is prefixed `<namespace>__<name>`. */
      readonly namespace: NS
      readonly title: string
      readonly version: string
      /** Pinned version of the extended target entity artifact when `targetType` is named by string. */
      readonly targetVersion?: string
      readonly description?: string
      readonly properties?: S
      readonly fields?: F
      readonly links?: L
      readonly defaults?: { readonly [P in keyof TypeProps<S, F>]?: TypeProps<S, F>[P] }
      readonly protected?: ReadonlyArray<keyof TypeProps<S, F> & string>
      readonly origins?: Partial<Record<keyof TypeProps<S, F> & string, PropertyOrigin>>
      readonly immutableAfterCreate?: ReadonlyArray<keyof TypeProps<S, F> & string>
      readonly propertyMarkings?: { readonly [P in keyof TypeProps<S, F>]?: ReadonlyArray<string> }
      readonly propertyLabels?: { readonly [P in keyof TypeProps<S, F>]?: LocaleText }
      readonly valueLabels?: { readonly [P in keyof TypeProps<S, F>]?: { readonly [value: string]: LocaleText } }
      readonly dependencies?: ReadonlyArray<import("../src/builder/envelope.ts").DependencyPin>
    }

    /** Extend an object type owned by another layer with namespaced properties and links (`ObjectTypeExtension`). */
    function extendType<
      const Target extends TypeDefinition<unknown> | string,
      const NS extends string = string,
      S extends Schema.Top = Schema.Top,
      const F extends Fields | undefined = undefined,
      const L extends ReadonlyArray<LinkSpec> = readonly [],
    >(
      targetType: Target,
      spec: TypeExtensionMeta<NS, S, F, L>,
    ): TypeExtensionDefinition<MergeProperties<ParentObject<Target>, ExtensionProps<NS, TypeProps<S, F>>>, L>

    /** An EntityIR v2 interface (`interface` is a reserved word). */
    function interfaceType<
      S extends Schema.Top,
      const P extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
      const L extends ReadonlyArray<InterfaceLinkSpec> = readonly [],
    >(
      meta: InterfaceMeta<S> & InterfaceInvariantMeta & {
        readonly extends?: P
        readonly disjointWith?: ReadonlyArray<InterfaceDefinition<unknown> | string>
        readonly links?: L
        readonly lifecycles?: ReadonlyArray<LifecycleSpec<EffectiveProperties<undefined, P, S["Type"]>>>
      },
    ): InterfaceDefinition<EffectiveProperties<undefined, P, S["Type"]>, L>

    /** Opaque action definition; the syntax compiler lowers the call. */
    interface ActionDefinition<I> {
      readonly _tag: "NornAction"
      readonly __types?: { readonly input: I }
    }

    /** Target type accepted by an `ActionEffectProgram`: a local `Norn.type`, a `Norn.extendType`, an installed type name, or a pinned `{ name, version }`. */
    type ActionEffectTarget = TypeDefinition<unknown> | string | { readonly name: string; readonly version: string }

    /** `ActionEffectProgram`: a closed, declarative effect on objects of `type`. */
    type ActionEffectSpec<I> =
      | {
          readonly kind: "fire_transition"
          readonly type: ActionEffectTarget
          readonly entityArtifactVersion?: string
          readonly objectIdField: keyof I & string
          readonly lifecycle: string
          readonly transition: string
          readonly acceptReceipt?: {
            readonly referenceField: keyof I & string
            readonly manifestDigest: string
            readonly digestProperty: string
            readonly resultBindings: Readonly<Record<string, string>>
          }
          readonly setFields?: Readonly<Record<string, keyof I & string>>
        }
      | {
          readonly kind: "upsert_input_object"
          readonly type: ActionEffectTarget
          readonly entityArtifactVersion?: string
          readonly objectIdField: keyof I & string
          readonly writeMode?:
            | { readonly kind: "upsert" }
            | { readonly kind: "create_only" }
            | { readonly kind: "update_only" }
            | { readonly kind: "draft_only"; readonly lifecycle: string; readonly state: string }
        }
      | {
          readonly kind: "mutate_parent_with_rows"
          readonly type: ActionEffectTarget
          readonly entityArtifactVersion?: string
          readonly objectIdField: keyof I & string
          readonly parentValuesField: keyof I & string
          readonly rowOpsField: keyof I & string
          readonly parentVersionField: keyof I & string
          readonly parentDeleteField?: keyof I & string
          readonly collections?: ReadonlyArray<{
            readonly id: string
            readonly preconditions?: ReadonlyArray<Expression<boolean>>
            readonly derive?: { readonly [property: string]: Expression<unknown> }
          }>
        }

    /** Date or timestamp window for predicate slices and action aggregates. */
    interface PredicateWindowSpec {
      readonly property: string
      readonly start: string
      readonly end: string
      readonly startInclusive: boolean
      readonly endInclusive: boolean
    }

    /** Bounded fenced aggregate input evaluated over stored objects (`ActionAggregateInput`). */
    interface ActionAggregateSpec {
      readonly name: string
      readonly type: TypeDefinition<unknown> | string
      readonly filter?: Readonly<Record<string, string>>
      readonly window?: PredicateWindowSpec
      readonly aggregate:
        | { readonly kind: "sum"; readonly property: string }
        | { readonly kind: "count" }
      readonly maxItems: number
    }

    /** Exact parameter binding for a quantity-ledger reserve operation (`ActionQuantityParameter`). Each field holds a canonical unscaled string or a decimal converted exactly at scale. */
    interface ActionQuantityParameterSpec<I> {
      readonly field: keyof I & string
      readonly scale: number
    }

    /** Ordinary quantity-backed action operation (`ActionQuantityOperation`). */
    type ActionQuantityOperationSpec<I> =
      | {
          readonly kind: "reserve"
          readonly reservationIdField: keyof I & string
          readonly templateId: string
          readonly parameters: Readonly<Record<string, ActionQuantityParameterSpec<I>>>
          readonly ttlMs: number
        }
      | {
          readonly kind: "post_reservation"
          readonly reservationIdField: keyof I & string
          readonly postingIdField: keyof I & string
        }

    /** Atomic cell-local quantity-ledger reservation or posting (`ActionQuantityEffect`). */
    interface ActionQuantityEffectSpec<I> {
      readonly ledgerId: string
      readonly balanceVersionsField?: keyof I & string
      readonly operation: ActionQuantityOperationSpec<I>
    }

    /** Value shape extracted from a slice entry's referenced `Norn.type`. */
    type SliceEntryValue<Entry> = Entry extends { readonly type: TypeDefinition<infer T> }
      ? Entry extends { readonly key: { readonly predicate: unknown } }
        ? ReadonlyArray<T>
        : Entry extends { readonly optional: true }
          ? T | null
          : T
      : Readonly<Record<string, unknown>>

    /** Map of declared action slice names to their inferred runtime value shapes. */
    type ActionSliceMap<S extends ReadonlyArray<ActionSliceSpec<never>>> = {
      readonly [E in S[number] as E["name"]]: SliceEntryValue<E>
    }

    /** Map of declared action aggregate names to their inferred numeric/integer shapes. */
    type ActionAggregateMap<A extends ReadonlyArray<ActionAggregateSpec>> = {
      readonly [E in A[number] as E["name"]]: number
    }

    /** Read-only actor context exposed to inline action expressions. */
    interface ActionActorContext {
      readonly subjectId: string
    }

    /** Read-only commit clock context exposed to inline action expressions. */
    interface ActionClockContext {
      readonly nowIso: string
      readonly nowMillis: number
    }

    /** Context available to inline action `preconditions` and `derive[].expression` lambdas. */
    interface ActionExprContext<
      I,
      S extends ReadonlyArray<ActionSliceSpec<never>> = readonly [],
      A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    > {
      readonly input: I
      readonly slice: ActionSliceMap<S>
      readonly aggregates: ActionAggregateMap<A>
      readonly actor: ActionActorContext
      readonly clock: ActionClockContext
    }

    /** Action slice read specification; `key: { input: "field" }` is typed shorthand for `{ property: { from: "input", property: "field" } }`. */
    interface ActionSliceSpec<I = Record<string, unknown>> {
      readonly name: string
      readonly type: TypeDefinition<unknown> | string
      readonly key:
        | "triggerObject"
        | { readonly input: keyof I & string }
        | ((input: I) => string)
        | { readonly property: { readonly from: string; readonly property: string } }
        | { readonly link: { readonly from: string; readonly link: string } }
        | { readonly parameter: { readonly from: string; readonly settingKey: string; readonly effectiveAt: string; readonly precedence: ReadonlyArray<Readonly<Partial<Record<`${ScopeDimension}Id`, string>>>>; readonly defaultFrom?: string } }
        | { readonly predicate: { readonly filter?: Readonly<Record<string, string>>; readonly window?: PredicateWindowSpec; readonly maxItems?: number } }
      readonly optional?: boolean
    }

    interface ActionMeta<
      I extends Schema.Top,
      O extends Schema.Top,
      S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
      A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    > extends Localized {
      readonly dependencies?: ReadonlyArray<import("../src/builder/envelope.ts").DependencyPin>
      /** `actionId` (`commerce.sales_order.approve`). */
      readonly id: string
      readonly title: string
      readonly version: string
      readonly description?: string
      /** Required scope dimensions; defaults to `["orgId", "environmentId"]`. */
      readonly scopeRequired?: ReadonlyArray<string>
      /** Whether calls require idempotency protection; defaults to `true`. */
      readonly idempotent?: boolean
      /** Whether commits append ledger events; defaults to `true`. */
      readonly ledgered?: boolean
      readonly ledgerCategory?: string
      /** Input and output: Effect Schema structs, lowered to closed schemas. */
      readonly input: I
      readonly output: O
      readonly inputLabels?: { readonly [field in keyof I["Type"] & string]?: { readonly title?: string; readonly description?: string } }
      readonly inputGroups?: ReadonlyArray<{ readonly id: string; readonly title: string; readonly fields: ReadonlyArray<string> }>
      /** Ordered bounded reads; `key: { input: "field" }` is typed shorthand for `{ property: { from: "input", property: "field" } }`. */
      readonly slice?: S
      /** Bounded fenced aggregate inputs over stored objects. */
      readonly aggregates?: A
      /** Ordered deterministic transformations before validation and preconditions; accepts `Norn.expression` or inline `(ctx) => ...` lambdas. */
      readonly derive?: ReadonlyArray<{
        readonly field: keyof I["Type"] & string
        readonly expression: Expression<unknown> | ((ctx: ActionExprContext<NoInfer<I["Type"]>, NoInfer<S>, NoInfer<A>>) => unknown)
        /** Caller must supply this field; defaults to true. */
        readonly inputRequired?: boolean
      }>
      /** Boolean guards over `input`, `slice`, and `aggregates`; accepts `Norn.expression` or inline `(ctx) => ...` lambdas. */
      readonly preconditions?: ReadonlyArray<Expression<boolean> | ((ctx: ActionExprContext<NoInfer<I["Type"]>, NoInfer<S>, NoInfer<A>>) => boolean)>
      /** Atomic typed links to captured or proposed objects; explicit sources are written by the closure. */
      readonly createLinks?: ReadonlyArray<
        {
          readonly source?: { readonly objectType: TypeDefinition<unknown> | string; readonly idField: keyof I["Type"] & string }
          readonly link: string
          readonly targetType: TypeDefinition<unknown> | string
        } & (
          | { readonly targetIdField: keyof I["Type"] & string; readonly targetIdsField?: undefined }
          | { readonly targetIdsField: keyof I["Type"] & string; readonly targetIdField?: undefined }
        )
      >
      /** Connector commands the action enqueues (ERPNext write-back through perform); `name` and `fields` values are ZEN Expressions. */
      readonly commands?: ReadonlyArray<{
        readonly connector: string
        readonly operation: "submit" | "create" | "update"
        readonly doctype: string
        readonly name?: Expression<string>
        readonly fields?: { readonly [field: string]: Expression<unknown> }
      }>
      /** Pinned facts-only synchronous RuleIR writer; execution requires the matching host profile. */
      readonly synchronousRule?: DecisionDefinition | { readonly artifactId: string; readonly version: string }
      /** Declared write targets; inferred automatically from `effect` when omitted. */
      readonly writes?: ReadonlyArray<{ readonly type: TypeDefinition<unknown> | string; readonly change: "created" | "modified" | "deleted" }>
      readonly effect?: ActionEffectSpec<I["Type"]>
      /** Atomic cell-local quantity-ledger reservation or posting (`ActionQuantityEffect`). */
      readonly quantityEffect?: ActionQuantityEffectSpec<I["Type"]> | Ledger.Posting<unknown extends I["Type"] ? string : keyof I["Type"] & string>
      readonly compensation?: ActionDefinition<unknown>
      /** The access policy authorizing calls. Use () => Policy for a forward reference. */
      readonly access?: ActionAccess
      /** Authorization policy for internal slice and aggregate reads; defaults to `"action_governed"`. */
      readonly sliceReadPolicy?: "action_governed" | "explicit_grant"
      readonly fromCaller?: ReadonlyArray<keyof I["Type"] & string>
      readonly independentOf?: ReadonlyArray<string>
      /** Auditable waivers declaring why this action is intentionally distinct from another action (`NORN-STRUCTURAL-DUPLICATE`). */
      readonly distinctFrom?: ReadonlyArray<{ readonly target: ActionDefinition<unknown> | string; readonly reason: string }>
      /** Auditable `RED-TEAM-1` admission waivers (`scope_confinement`, `self_ratifiable_transitions`). */
      readonly acknowledge?: ReadonlyArray<AcknowledgeWaiverSpec>
      readonly interval?: {
        readonly start: { readonly input: keyof I["Type"] & string; readonly property: string }
        readonly end: { readonly input: keyof I["Type"] & string; readonly property: string }
      }
    }

    /** An ActionIR action. */
    function action<
      I extends Schema.Top,
      O extends Schema.Top,
      const S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
      const A extends ReadonlyArray<ActionAggregateSpec> = readonly [],
    >(meta: ActionMeta<I, O, S, A>): ActionDefinition<I["Type"]>

    type ActionAccess = AccessDefinition | (() => AccessDefinition) | { readonly artifactId: string; readonly version?: string }
    type DefaultVersion<Meta> = Omit<Meta, "version"> & { readonly version?: string }
    type ActionShape<T> = Schema.Top & { readonly Type: T }
    type ActionInput<T, I extends Schema.Top | undefined, P extends keyof T, X extends keyof T, Fallback> =
      I extends Schema.Top ? I["Type"] : [P] extends [never] ? [X] extends [never] ? Fallback : Omit<T, X> : Pick<T, P>
    type ActionIdentity<T> = { readonly [K in keyof T]-?: T[K] extends string ? K : never }[keyof T] & string
    type BuilderOptions<T, I extends Schema.Top | undefined, O extends Schema.Top, P extends keyof T, X extends keyof T,
      Fallback, S extends ReadonlyArray<ActionSliceSpec<never>>, A extends ReadonlyArray<ActionAggregateSpec>, Excluded extends string = never> =
      Omit<ActionMeta<ActionShape<NoInfer<ActionInput<T, I, P, X, Fallback>>>, O, S, A>, "input" | "output" | "effect" | Excluded> & {
        readonly output?: O
        readonly objectIdField?: ActionIdentity<NoInfer<T>> | (I extends Schema.Top ? keyof I["Type"] & string : never)
      } & (
        | { readonly input?: I; readonly pick?: never; readonly omit?: never }
        | { readonly input?: never; readonly pick: ReadonlyArray<P>; readonly omit?: never }
        | { readonly input?: never; readonly pick?: never; readonly omit: ReadonlyArray<X> }
      )

    interface UpsertBuilder<Scoped extends boolean> {
      <T, I extends Schema.Top | undefined = undefined, O extends Schema.Top = Schema.Top,
        const P extends keyof T = never, const X extends keyof T = never,
        const S extends ReadonlyArray<ActionSliceSpec<never>> = readonly [], const A extends ReadonlyArray<ActionAggregateSpec> = readonly []>(
        target: TypeDefinition<T>,
        options: (Scoped extends true ? DefaultVersion<BuilderOptions<T, I, O, P, X, T, S, A>> : BuilderOptions<T, I, O, P, X, T, S, A>) & {
          readonly writeMode?: Extract<ActionEffectSpec<T>, { readonly kind: "upsert_input_object" }>["writeMode"]
        },
      ): ActionDefinition<ActionInput<T, I, P, X, T>>
    }

    type TransitionInput<T, Key extends string> = Pick<T, Extract<Key, keyof T>>
    type TransitionSlice<T, S extends ReadonlyArray<ActionSliceSpec<never>>, Read extends boolean> =
      S extends readonly [] ? Read extends false ? {} : { readonly target: T } : ActionSliceMap<S>

    interface TransitionBuilder<Scoped extends boolean> {
      <T, const Key extends string, I extends Schema.Top | undefined = undefined, O extends Schema.Top = Schema.Top,
        const P extends keyof T = never, const X extends keyof T = never, const Read extends boolean = true,
        const S extends ReadonlyArray<ActionSliceSpec<never>> = readonly [], const A extends ReadonlyArray<ActionAggregateSpec> = readonly []>(
        target: TypeDefinition<T, ReadonlyArray<LinkSpec>, Key>,
        options: (Scoped extends true ? DefaultVersion<BuilderOptions<T, I, O, P, X, TransitionInput<T, Key>, S, A, "preconditions" | "derive">>
          : BuilderOptions<T, I, O, P, X, TransitionInput<T, Key>, S, A, "preconditions" | "derive">) & {
          readonly lifecycle?: keyof T & string
          readonly read?: Read
          readonly acceptReceipt?: Extract<ActionEffectSpec<T>, { readonly kind: "fire_transition" }>["acceptReceipt"]
          readonly setFields?: Readonly<Record<string, keyof ActionInput<T, I, P, X, TransitionInput<T, Key>> & string>>
          readonly preconditions?: ReadonlyArray<Expression<boolean> | ((ctx: TransitionContext<T, Key, I, P, X, Read, S, A>) => boolean)>
          readonly derive?: ReadonlyArray<{
            readonly field: keyof ActionInput<T, I, P, X, TransitionInput<T, Key>> & string
            readonly expression: Expression<unknown> | ((ctx: TransitionContext<T, Key, I, P, X, Read, S, A>) => unknown)
            readonly inputRequired?: boolean
          }>
        } & ({ readonly from: string; readonly to: string; readonly transition?: string } | { readonly transition: string; readonly from?: never; readonly to?: never }),
      ): ActionDefinition<ActionInput<T, I, P, X, TransitionInput<T, Key>>>
    }

    type TransitionContext<T, Key extends string, I extends Schema.Top | undefined, P extends keyof T, X extends keyof T, Read extends boolean,
      S extends ReadonlyArray<ActionSliceSpec<never>>, A extends ReadonlyArray<ActionAggregateSpec>> =
      Omit<ActionExprContext<NoInfer<ActionInput<T, I, P, X, TransitionInput<T, Key>>>, NoInfer<S>, NoInfer<A>>, "slice"> &
      { readonly slice: TransitionSlice<NoInfer<T>, NoInfer<S>, NoInfer<Read>> }

    /** Reuse the target properties as input, the primary key as output, and infer writes from writeMode. */
    const upsertAction: UpsertBuilder<false>
    /** Select a declared lifecycle transition and read the target by its primary key. */
    const transitionAction: TransitionBuilder<false>

    type WithIdentity<Key extends string> = {
      readonly identity?: ReadonlyArray<Key | { readonly name: string; readonly properties: ReadonlyArray<Key> }>
    }

    interface DomainOptions {
      readonly version: string
      readonly scope?: ReadonlyArray<string>
      readonly access?: ActionAccess
    }
    interface Domain {
      type<S extends Schema.Top, const E extends TypeDefinition<unknown> | string | undefined = undefined,
        const I extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
        const L extends ReadonlyArray<LinkSpec> = readonly [], const Key extends string = "id">(
        meta: DefaultVersion<TypeMeta<S, E, I, L>> & WithIdentity<Key>,
      ): TypeDefinition<EffectiveProperties<E, I, S["Type"]>, L, Key>
      extendType<const Target extends TypeDefinition<unknown> | string, const NS extends string = string,
        S extends Schema.Top = Schema.Top, const F extends Fields | undefined = undefined, const L extends ReadonlyArray<LinkSpec> = readonly []>(
        targetType: Target,
        spec: DefaultVersion<TypeExtensionMeta<NS, S, F, L>>,
      ): TypeExtensionDefinition<MergeProperties<ParentObject<Target>, ExtensionProps<NS, TypeProps<S, F>>>, L>
      interfaceType<S extends Schema.Top, const Parents extends ReadonlyArray<InterfaceDefinition<unknown> | string> = readonly [],
        const Links extends ReadonlyArray<InterfaceLinkSpec> = readonly []>(meta: DefaultVersion<InterfaceMeta<S> & InterfaceInvariantMeta & {
          readonly extends?: Parents; readonly disjointWith?: ReadonlyArray<InterfaceDefinition<unknown> | string>; readonly links?: Links
          readonly lifecycles?: ReadonlyArray<LifecycleSpec<S["Type"]>>
        }>): InterfaceDefinition<EffectiveProperties<undefined, Parents, S["Type"]>, Links>
      action<I extends Schema.Top, O extends Schema.Top, const S extends ReadonlyArray<ActionSliceSpec<NoInfer<I["Type"]>>> = readonly [],
        const A extends ReadonlyArray<ActionAggregateSpec> = readonly []>(meta: DefaultVersion<ActionMeta<I, O, S, A>>): ActionDefinition<I["Type"]>
      readonly upsertAction: UpsertBuilder<true>
      readonly transitionAction: TransitionBuilder<true>
      access(meta: DefaultVersion<Parameters<typeof access>[0]>): AccessDefinition
      ontologyPack(meta: DefaultVersion<OntologyPackSpec>): ReturnType<typeof ontologyPack>
      sourceSchema(meta: DefaultVersion<SourceSchemaSpec> | DefaultVersion<CompactSourceSchemaSpec>): SourceSchemaDefinition
      connector(meta: DefaultVersion<ConnectorSpec> | DefaultVersion<CompactConnectorSpec>): ConnectorDefinition
      mapping(meta: DefaultVersion<Parameters<typeof mapping>[0]>): ReturnType<typeof mapping>
    }

    /** Module-local defaults. A scoped type with a declared id field can omit its primary identity. */
    function domain(defaults: DomainOptions): Domain
    /** Create a scoped domain, with explicit version, scopeRequired, and access taking precedence. */
    const defaults: typeof domain

    type ScopeDimension = "org" | "tenant" | "workspace" | "environment" | "businessUnit"

    interface ContextComparison {
      readonly name: string
      readonly op: "eq" | "ne" | "lt" | "le" | "gt" | "ge"
      readonly value: boolean | number | string
    }

    type ResourceCompareOp = "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "in"
    type ResourceOperand = boolean | number | string | { readonly principalAttribute: string }

    interface ResourceComparison {
      readonly name: string
      readonly op: ResourceCompareOp
      readonly value: ResourceOperand
    }

    /** One typed AccessIR conjunct. */
    type AccessCondition =
      | { readonly marking: { readonly anyOf: ReadonlyArray<string> } }
      | { readonly role: { readonly anyOf: ReadonlyArray<string> } }
      | { readonly rel: { readonly from: "resource" | "principal"; readonly role: string } }
      | { readonly context: ContextComparison }
      | { readonly resource: ResourceComparison }

    interface AccessRuleSpec {
      readonly ruleId: string
      /** Actions by reference, or (for platform actions such as `norn.read`) by id. */
      readonly actions: ReadonlyArray<ActionDefinition<unknown> | string>
      readonly resourceType: TypeDefinition<unknown> | string
      readonly scope: { readonly dimensions: ReadonlyArray<ScopeDimension> }
      readonly allOf?: ReadonlyArray<AccessCondition>
    }

    /** Declare role and resource comparisons using statically lowered predicates. */
    function accessRule<T>(resource: TypeDefinition<T>, options: Omit<AccessRuleSpec, "resourceType"> & {
      readonly roles?: ReadonlyArray<string>
      readonly where?: (resource: NoInfer<T>, principal: { readonly id: string }) => boolean
    }): AccessRuleSpec

    /** Opaque access policy definition; the syntax compiler lowers the call. */
    interface AccessDefinition {
      readonly _tag: "NornAccess"
    }

    /** An AccessIR policy (`policyId`, permit rules; compiled to Cedar by the checker). */
    function access(meta: {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly rules: ReadonlyArray<AccessRuleSpec>
      readonly principalCatalog?: ReadonlyArray<import("../src/builder/access.ts").PrincipalCatalogEntry>
      readonly scopedRoles?: ReadonlyArray<{ readonly role: string; readonly attribute: string; readonly property: string }>
      /** Auditable `RED-TEAM-1` admission waivers (`scope_confinement`, `self_ratifiable_transitions`). */
      readonly acknowledge?: ReadonlyArray<AcknowledgeWaiverSpec>
    }): AccessDefinition

    /** One type's labels in a standalone catalog. */
    interface TypeLabels extends Localized {
      /** Property id → label. */
      readonly properties?: { readonly [property: string]: LocaleText }
      /** Enum property id → stored value → label. */
      readonly values?: { readonly [property: string]: { readonly [value: string]: LocaleText } }
    }
    interface LabelsDefinition { readonly _tag: "NornLabels" }
    function labels(meta: {
      readonly id: string
      readonly title: string
      readonly version: string
      /** Locales this layer serves; definitions with no label in one are listed as a warning. */
      readonly requiredLocales?: ReadonlyArray<string>
      /** Locales whose labels were proposed and still need review. */
      readonly needsReview?: ReadonlyArray<string>
      /** Object type or interface name → labels. */
      readonly types?: { readonly [objectType: string]: TypeLabels }
      /** Action id → labels. */
      readonly actions?: { readonly [actionId: string]: Localized }
      readonly laws?: { readonly [lawId: string]: Localized }
      readonly rules?: { readonly [ruleId: string]: Localized }
    }): LabelsDefinition

    type TrustLevel = "native" | "proven" | "contract_checked" | "opaque"
    /** A closed check on one model output (no free expressions). */
    type ModelContractRule =
      /** Inclusive bounds on a numeric output, as exact decimal text; at least one. */
      | { readonly kind: "range"; readonly min?: string; readonly max?: string }
      | { readonly kind: "notNull" }
      /** A numeric output is never NaN or infinite. */
      | { readonly kind: "finite" }
      /** An enum or text output takes one of these values. */
      | { readonly kind: "oneOf"; readonly values: ReadonlyArray<string> }
    /** A model's input property ids: the type's properties, or any id for an installed type named by string. */
    type ModelProperty<T> = [unknown] extends [T] ? string : keyof T & string
    interface ModelDefinition { readonly _tag: "NornModel" }
    function model<T, O extends Schema.Top>(meta: {
      /** Dotted model id (`sales.churn_model`); the artifact is `<id>.model`. */
      readonly id: string
      readonly title: string
      readonly version: string
      /** The input object type, by reference or (for an installed type) by qualified name. */
      readonly input: TypeDefinition<T> | string
      /** Input properties the model reads: numeric, boolean, enum or text. */
      readonly features: ReadonlyArray<ModelProperty<T>>
      /** The supervised target: a numeric, boolean or enum property; omitted for a scoring-only model. */
      readonly target?: ModelProperty<T>
      /**
       * The prediction columns, as an Effect Schema struct: `Norn.decimal(n)`,
       * `Schema.Int`, `Schema.Boolean`, `Schema.String` or `Schema.Literals`,
       * each optionally `Schema.NullOr(...)`.
       */
      readonly outputs: O
      readonly trust: TrustLevel
      readonly contracts?: ReadonlyArray<{ readonly id: string; readonly output: keyof O["Type"] & string; readonly rule: ModelContractRule }>
      /**
       * The object type predictions are written to, by reference or by qualified name:
       * text properties `subject` (the scored object's id) and `model_version` (the
       * ml.ModelVersion id), and every output as a property of the same type and nullability.
       */
      readonly predictions?: TypeDefinition<unknown> | string
      /** How the model was built; display only. */
      readonly method: { readonly label: string; readonly version?: string }
    }): ModelDefinition

    /** Data-only law over ontology-bound ZEN predicates. The Rust schema is authoritative. */
    interface LawDefinition { readonly _tag: "NornLaw" }
    type LinkTargetProperties<K> =
      K extends { readonly target: TypeDefinition<infer T> } ? T
      : K extends { readonly target: InterfaceDefinition<infer T> } ? T
      : {}
    type LinkValues<L extends ReadonlyArray<{ readonly id: string; readonly target: unknown; readonly cardinality: { readonly to: "one" | "many"; readonly required?: boolean } }>> = {
      readonly [K in L[number] as K["id"]]: K["cardinality"]["to"] extends "many"
        ? ReadonlyArray<LinkTargetProperties<K>>
        : K["cardinality"] extends { readonly required: true } ? LinkTargetProperties<K> : LinkTargetProperties<K> | null
    }
    type InverseValues<Inv extends Readonly<Record<string, TypeDefinition<unknown>>>> = {
      readonly [K in keyof Inv]: Inv[K] extends TypeDefinition<infer T> ? ReadonlyArray<T> : never
    }
    type SelfOf<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}> =
      (
        D extends TypeDefinition<infer T, infer L> ? T & LinkValues<L>
        : D extends InterfaceDefinition<infer T, infer L> ? T & LinkValues<L>
        : never
      ) & InverseValues<Inv>
    type SettingValueTypeName = "text" | "number" | "boolean" | "json"
    type SettingTsValue<T extends SettingValueTypeName> =
      T extends "number" ? number
      : T extends "text" ? string
      : T extends "boolean" ? boolean
      : JsonData
    interface LawSettingBindingSpec<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}> {
      readonly setting: SettingDefinition | string
      readonly valueType?: SettingValueTypeName
      readonly effectiveAt: (self: SelfOf<NoInfer<D>, NoInfer<Inv>>) => string
      readonly precedence?: ReadonlyArray<Readonly<Partial<Record<`${ScopeDimension}Id`, string>>>>
    }
    type LawSettingsMap<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}> =
      Readonly<Record<string, LawSettingBindingSpec<D, Inv>>>
    type LawSettingsValues<S> = {
      readonly [K in keyof S]:
        S[K] extends { readonly valueType: infer VT extends SettingValueTypeName } ? SettingTsValue<VT>
        : S[K] extends { readonly setting: SettingDefinition<infer VT> } ? SettingTsValue<VT>
        : unknown
    }
    type LawPredicate<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}, Set extends Readonly<Record<string, unknown>> = {}> =
      (self: SelfOf<NoInfer<D>, NoInfer<Inv>>, settings: LawSettingsValues<NoInfer<Set>>) => boolean
    interface LawSpecBase<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}, Set extends Readonly<Record<string, unknown>> = {}> {
      /** Original source document, including its exact version for a reused trait law. */
      readonly sourcePath?: string
      /** The subject: an object type or an interface (every implementation inherits the law). */
      readonly on: D
      readonly inverses?: Inv
      /** Optional effective-dated `Norn.setting` bindings exposed as the 2nd lambda parameter `settings`. */
      readonly settings?: Set & LawSettingsMap<D, Inv>
      /** Condition under which the law applies. */
      readonly when?: LawPredicate<D, Inv, Set>
      /** `before` is a bare read of a timestamp property only (`self => self.due_at`). */
      readonly within?: { readonly days?: number; readonly hours?: number } | { readonly before: (self: SelfOf<NoInfer<D>, NoInfer<Inv>>) => string }
      /** Default "error". */
      readonly severity?: "error" | "warning"
      /** Rationale, required. */
      readonly because: string
      /** Codemod only: keep an existing law id instead of `<namespace>.<Type>.<name>`. */
      readonly id?: string
      readonly unless?: Exceptions<D, Inv, Set>
    }
    type Exceptions<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}, Set extends Readonly<Record<string, unknown>> = {}> = { readonly [label: string]: { readonly when: LawPredicate<D, Inv, Set>; readonly because: string; readonly unless?: Exceptions<D, Inv, Set> } }
    /** Exactly one of `must` / `never` / `eventually`. */
    type LawSpec<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}, Set extends Readonly<Record<string, unknown>> = {}> = LawSpecBase<D, Inv, Set> & (
      | { readonly must: LawPredicate<D, Inv, Set>; readonly never?: undefined; readonly eventually?: undefined }
      | { readonly never: LawPredicate<D, Inv, Set>; readonly must?: undefined; readonly eventually?: undefined }
      | { readonly eventually: LawPredicate<D, Inv, Set>; readonly must?: undefined; readonly never?: undefined }
    )
    /** Exactly one of `must` / `never` / `eventually`, with `when` narrowing `self` via a type predicate (matches Rust `guarded_predicate`). */
    type NarrowedLawSpec<D, Inv extends Readonly<Record<string, TypeDefinition<unknown>>>, N extends SelfOf<NoInfer<D>, NoInfer<Inv>>, Set extends Readonly<Record<string, unknown>> = {}> =
      Omit<LawSpecBase<D, Inv, Set>, "when" | "unless"> & {
        readonly when: (self: SelfOf<NoInfer<D>, NoInfer<Inv>>, settings: LawSettingsValues<NoInfer<Set>>) => self is N
        readonly unless?: { readonly [label: string]: { readonly when: (self: N, settings: LawSettingsValues<NoInfer<Set>>) => boolean; readonly because: string; readonly unless?: Exceptions<D, Inv, Set> } }
      } & (
        | { readonly must: (self: N, settings: LawSettingsValues<NoInfer<Set>>) => boolean; readonly never?: undefined; readonly eventually?: undefined }
        | { readonly never: (self: N, settings: LawSettingsValues<NoInfer<Set>>) => boolean; readonly must?: undefined; readonly eventually?: undefined }
        | { readonly eventually: (self: N, settings: LawSettingsValues<NoInfer<Set>>) => boolean; readonly must?: undefined; readonly never?: undefined }
      )
    /**
     * A law over a subject type (dx-spec §4.5). Id, scope, `objectTypes`,
     * `lawVersion`, owner, provenance and the entity dependency are inferred;
     * the lambdas compile statically and never run.
     */
    function law<const D extends TypeDefinition<unknown> | InterfaceDefinition<unknown>, const Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}, const Set extends Readonly<Record<string, LawSettingBindingSpec<D, Inv>>> = {}, N extends SelfOf<NoInfer<D>, NoInfer<Inv>> = SelfOf<NoInfer<D>, NoInfer<Inv>>>(name: string, spec: NarrowedLawSpec<D, Inv, N, Set>): LawDefinition
    function law<const D extends TypeDefinition<unknown> | InterfaceDefinition<unknown>, const Inv extends Readonly<Record<string, TypeDefinition<unknown>>> = {}, const Set extends Readonly<Record<string, LawSettingBindingSpec<D, Inv>>> = {}>(name: string, spec: LawSpec<D, Inv, Set>): LawDefinition

    interface NormDefinition { readonly _tag: "NornNorm" }
    interface NormSpecBase<D> {
      /** The subject: an object type declared in this module; the norm lowers into its artifact. */
      readonly on: D
      readonly when?: LawPredicate<D>
      /** The authority and version the norm comes from (one per document, not signed per rule). */
      readonly cite: { readonly authority: string; readonly version: string }
      /** Declared precedence: this norm is defeated by these (never a numeric priority). */
      readonly yieldsTo?: ReadonlyArray<NormDefinition>
      readonly unless?: Exceptions<D>
      readonly because: string
    }
    /** What must hold. */
    function obligation<const D extends TypeDefinition<unknown>>(name: string, spec: NormSpecBase<D> & { readonly must: LawPredicate<D> }): NormDefinition
    /** What must not hold. */
    function prohibition<const D extends TypeDefinition<unknown>>(name: string, spec: NormSpecBase<D> & { readonly never: LawPredicate<D> }): NormDefinition
    function example(name: string, spec: {
      readonly of: LawDefinition | NormDefinition
      readonly given: { readonly [property: string]: unknown }
      readonly expect: "holds" | "violated" | "not_applicable" | { readonly excepted: ReadonlyArray<string> }
    }): ExampleDefinition
    interface ExampleDefinition { readonly _tag: "NornExample" }
    /** A defeater: where `may` holds, a prohibition that yields to it does not apply. Grants nothing. */
    function permission<const D extends TypeDefinition<unknown>>(name: string, spec: NormSpecBase<D> & { readonly may: LawPredicate<D> }): NormDefinition
    function law(meta: Localized & {
      readonly id: string
      readonly title: string
      readonly version: string
      /** `condition`, exception `condition`s, and predicate `response.expression` are typed CorePrograms or `Norn.expression(Subject, self => ...)` callbacks. */
      readonly law: Omit<import("../src/builder/law.ts").LawIR, "condition" | "response" | "exceptions"> & {
        readonly condition?: CoreProgram | Expression<boolean>
        readonly response: Exclude<import("../src/builder/law.ts").LawResponse, { readonly kind: "predicate" }> | { readonly kind: "predicate"; readonly expression: CoreProgram | Expression<boolean> }
        readonly exceptions?: ReadonlyArray<Omit<import("../src/builder/law.ts").LawException, "condition"> & { readonly condition: CoreProgram | Expression<boolean> }>
      }
      readonly dependencies: import("../src/builder/law.ts").LawDef["dependencies"]
    }): LawDefinition

    interface TransformDefinition { readonly _tag: "NornTransform" }
    type TransformOrder = { readonly column: string; readonly direction: "asc" | "desc" }
    /**
     * One closed operator. Expressions are ZEN over `input.<column>` (the
     * node's input row) and are typed by the checker against the plan.
     */
    /** What readers call a column (Studio's Business view); its `name` stays the id queries use. */
    type ColumnLabel = { readonly label?: string }
    type TransformNode =
      | { readonly op: "scan"; readonly input: string }
      | { readonly op: "filter"; readonly input: string; readonly predicate: string }
      | { readonly op: "project"; readonly input: string; readonly columns: ReadonlyArray<{ readonly name: string; readonly expression: string } & ColumnLabel> }
      | {
          readonly op: "join"; readonly left: string; readonly right: string
          /** Along a declared link of the left column's type, or on a declared key (or `id`) of the right type. */
          readonly on: { readonly link: { readonly column: string; readonly link: string } } | { readonly key: { readonly left: ReadonlyArray<string>; readonly right: string } }
          readonly kind: "inner" | "left"
          readonly prefix: string
        }
      | {
          readonly op: "aggregate"; readonly input: string
          readonly groupBy: ReadonlyArray<{ readonly column: string; readonly grain?: "day" | "week" | "month" | "quarter" | "year" } & ColumnLabel>
          readonly measures: ReadonlyArray<{ readonly name: string; readonly fn: "sum" | "count" | "count_distinct" | "min" | "max"; readonly column?: string } & ColumnLabel>
        }
      | {
          readonly op: "window"; readonly input: string; readonly partitionBy: ReadonlyArray<string>; readonly orderBy: ReadonlyArray<TransformOrder>
          readonly columns: ReadonlyArray<{ readonly name: string; readonly fn: "row_number" | "rank" | "dense_rank" | "lag" | "lead" | "running_sum"; readonly column?: string; readonly offset?: number } & ColumnLabel>
        }
      | { readonly op: "union"; readonly inputs: ReadonlyArray<string>; readonly branch: string }
      | { readonly op: "dedupe"; readonly input: string; readonly key: ReadonlyArray<string>; readonly orderBy: ReadonlyArray<TransformOrder>; readonly keep: "first" | "last" }
    interface TransformSpec<N extends Readonly<Record<string, TransformNode>>> {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly inputs: { readonly [alias: string]: TypeDefinition<unknown> }
      readonly nodes: N
      readonly output: keyof N & string
    }
    function transform<const N extends Readonly<Record<string, TransformNode>>>(meta: TransformSpec<N>): TransformDefinition
    /** A derived view with optional retained questions and contributor navigation. */
    function projection<const N extends Readonly<Record<string, TransformNode>>>(meta: TransformSpec<N> & {
      readonly questions?: ReadonlyArray<QuestionDefinition>
      /** Input alias whose disclosed contributors link to an independently authorized object read. */
      readonly drillTo?: string
    }): TransformDefinition

    /** Opaque decision definition; the syntax compiler lowers the call. */
    interface DecisionDefinition<I = unknown, O = unknown> {
      readonly __types?: { readonly input: I; readonly output: O }
      readonly _tag: "NornDecision"
      /** Metadata stays type-only; the syntax compiler reads these literals without executing the value. */
      readonly id: string
      readonly artifactId?: string
      readonly version: string
    }

    /** A committed ledger event that triggers a `decide` rule. */
    type RuleTriggerSpec =
      | { readonly on: "transitioned"; readonly type: TypeDefinition<unknown> | string; readonly transition: string }
      | { readonly on: "created" | "deleted"; readonly type: TypeDefinition<unknown> | string }
      | { readonly on: "observed"; readonly source: string }

    interface SliceSpec {
      readonly name: string
      readonly type: TypeDefinition<unknown> | InterfaceDefinition<unknown> | string
      readonly key:
        | "triggerObject"
        | { readonly property: { readonly from: string; readonly property: string } }
        | { readonly link: { readonly from: string; readonly link: string } }
        | { readonly parameter: { readonly from: string; readonly settingKey: string; readonly effectiveAt: string; readonly precedence: ReadonlyArray<Readonly<Partial<Record<`${ScopeDimension}Id`, string>>>>; readonly defaultFrom?: string } }
        | { readonly predicate: { readonly filter?: Readonly<Record<string, string>>; readonly window?: PredicateWindowSpec; readonly maxItems?: number } }
      readonly optional?: boolean
    }

    type DecisionSliceValue<E> =
      E extends { readonly type: TypeDefinition<infer T> } ? T
      : E extends { readonly type: InterfaceDefinition<infer T> } ? T
      : Readonly<Record<string, unknown>>
    type DecisionSliceEntry<E> =
      E extends { readonly key: { readonly link: unknown } | { readonly predicate: unknown } }
        ? ReadonlyArray<DecisionSliceValue<E>>
        : DecisionSliceValue<E>
    type AutoDecisionSlice<S extends ReadonlyArray<SliceSpec>> = {
      readonly [E in S[number] as E extends { readonly optional: true } ? never : E["name"]]: DecisionSliceEntry<E>
    } & {
      readonly [E in S[number] as E extends { readonly optional: true } ? E["name"] : never]?: DecisionSliceEntry<E>
    }
    interface DecisionSliceContext<S extends ReadonlyArray<SliceSpec>> {
      readonly slice: AutoDecisionSlice<S>
    }
    type DecisionInput<I extends Schema.Top, S extends ReadonlyArray<SliceSpec> | undefined> =
      S extends ReadonlyArray<SliceSpec>
        ? "slice" extends keyof I["Type"] ? I["Type"] : I["Type"] & DecisionSliceContext<S>
        : I["Type"]

    /** JSON data, as a JDM graph carries it. */
    type JsonData = null | boolean | number | string | ReadonlyArray<JsonData> | { readonly [key: string]: JsonData }

    /** A JDM decision graph, exactly as `jdm-editor` exports it; cells are ZEN Expression text. */
    interface JdmGraph {
      readonly contentType?: string
      readonly nodes: ReadonlyArray<{ readonly id: string; readonly name: string; readonly type: string; readonly [member: string]: JsonData }>
      readonly edges: ReadonlyArray<{ readonly id: string; readonly sourceId: string; readonly targetId: string; readonly [member: string]: JsonData }>
      readonly imports?: ReadonlyArray<string>
      readonly settings?: JsonData
    }

    interface DecisionMeta<I extends Schema.Top, O extends Schema.Top, S extends ReadonlyArray<SliceSpec> | undefined = undefined> extends Localized {
      /** `ruleId` (`commerce.rule.sales_order_credit_hold`). */
      readonly id: string
      /** The artifact id; defaults to `<id>.rule`. */
      readonly artifactId?: string
      readonly title: string
      readonly version: string
      readonly contract: "decide" | "sub_decision"
      /** Required sub-decision references, either local definitions or explicit artifact/version pins. */
      readonly dependencies?: ReadonlyArray<DecisionDefinition | import("../src/builder/envelope.ts").DependencyPin>
      readonly triggers?: ReadonlyArray<RuleTriggerSpec>
      readonly slice?: S
      readonly principalInputs?: ReadonlyArray<import("../src/builder/rule.ts").PrincipalInputDecl>
      /** The decision's input and output contracts: Effect Schema structs, lowered to closed schemas. */
      readonly input: I
      readonly output: O
      readonly scopeRequired: ReadonlyArray<string>
      /** Callback only. Core enforces these bounds on each list and UTF-8 text read, including nested fields and sub-decision results. */
      readonly readLimits?: { readonly maxItems: number; readonly maxBytes: number }
      readonly graph?: UnsafeJdmGraph
      readonly hit?: "first" | "unique"
    }

    function decision<I extends Schema.Top, O extends Schema.Top, const S extends ReadonlyArray<SliceSpec> | undefined = undefined, const Result extends O["Type"] = O["Type"]>(
      meta: DecisionMeta<I, O, S>,
      body?: (input: DecisionInput<I, S>) => Result,
    ): DecisionDefinition<DecisionInput<I, S>, O["Type"]>
    function decision<I extends Schema.Top, O extends Schema.Top, const S extends ReadonlyArray<SliceSpec> | undefined = undefined>(
      meta: DecisionMeta<I, O, S>,
      rows: ReadonlyArray<{ readonly when: (input: DecisionInput<I, S>) => boolean; readonly then: (input: DecisionInput<I, S>) => O["Type"] }>,
    ): DecisionDefinition<DecisionInput<I, S>, O["Type"]>

    interface Expression<T> { readonly _tag: "NornExpression"; readonly __type?: T }
    /** Syntax-only expression; the callback is never executed. */
    function expression<S extends Schema.Top, T>(schema: S, body: (input: S["Type"]) => T, options?: { readonly root: "context" }): Expression<T>
    /** Explicit untyped escape hatch. Reported as a warning; Rust still checks admission. */
    function unsafeZen<T = string>(text: string): T & Expression<T>
    function unsafeZen(graph: JdmGraph): UnsafeJdmGraph
    type UnsafeJdmGraph = JdmGraph & { readonly __unsafeZen: true }

    /** Call a pinned sub-decision in a top-level const inside a decision callback. */
    function evaluate<I, O>(decision: DecisionDefinition<I, O>, input: I): O

    /** A bounded, ordered application of a pinned step; compiled, never executed in JS. */
    function orderedFold<I extends object, S extends object>(
      step: DecisionDefinition<{ readonly accumulator: S; readonly item: I; readonly index: number }, S>,
      input: { readonly items: ReadonlyArray<I>; readonly initial: S },
      options: {
        readonly identity: keyof I & string
        readonly order: ReadonlyArray<{ readonly property: keyof I & string; readonly kind: "string" | "integer" }>
        readonly maxItems: number
        readonly maxAccumulatorBytes: number
        readonly arithmetic: { readonly scale: number; readonly rounding: "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor" }
      },
    ): S

    /** Pure calendar-date comparison; lowers to explicit ZEN date constructors. */
    function dateBefore(left: string, right: string): boolean
    /** Pure UTC timestamp strict ordering (`timestamp(left) < timestamp(right)`). */
    function timestampBefore(left: string, right: string): boolean
    /** Pure UTC timestamp non-strict ordering (`timestamp(left) <= timestamp(right)`). */
    function timestampAtOrBefore(left: string, right: string): boolean
    /** Explicit checked calendar conversion; malformed input fails evaluation. */
    function parseDate(text: string): string
    /** Explicit checked RFC 3339 conversion; requires a known offset, returns canonical UTC. */
    function parseTimestamp(text: string): string
    /** UTF-8 byte count, matching the canonical ZEN profile. */
    function byteLength(text: string): number
    /** First `maxScalars` Unicode scalar values of `text` (`take`, literal integer cap 0..=16384). */
    function take(text: string, maxScalars: number): string
    /** Sum of a list of numbers (`sum`); an empty list sums to 0. */
    function sum(values: ReadonlyArray<number>): number
    /** Exact greatest integer less than or equal to `value` (`floor`). */
    function floor(value: number): number
    /** Exact rounding at a literal scale (0..18). Half-up ties round away from zero. */
    function round(value: number, scale: number, mode: "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor"): number
    /** Exact decimal product at the sum of operand scales (`try_mul`); returns `null` on 96-bit decimal overflow. */
    function tryMul(left: number, right: number): number | null
    /** Nearest exact quotients at the operand scale (`nearest_quotients`, ascending, length <= 2 including both half-step ties); returns `[]` on zero divisor or overflow. */
    function nearestQuotients(numerator: number, denominator: number): ReadonlyArray<number>
    /** Signed calendar days from `start` to `end` (`days_between`); raw date text is parsed. */
    function daysBetween(start: string, end: string): number
    /** The calendar date `days` after `date` (`add_days`); a parsed date, comparable with other parsed dates. */
    function addDays(date: string, days: number): string
    /** Signed exact decimal seconds from `start` to `end` (`seconds_between`); raw timestamp text is parsed. */
    function secondsBetween(start: string, end: string): number
    /** The UTC timestamp `seconds` after `timestamp` (`add_seconds`); a parsed timestamp, comparable with other parsed timestamps. */
    function addSeconds(timestamp: string, seconds: number): string
    /** Whether two proper half-open timestamp intervals `[aStart, aEnd)` and `[bStart, bEnd)` overlap; fails on `start >= end`. */
    function intervalsOverlap(aStart: string, aEnd: string, bStart: string, bEnd: string): boolean
    /** Exact decimal seconds separating two proper half-open timestamp intervals (`0` when touching or overlapping); fails on `start >= end`. */
    function intervalGapSeconds(aStart: string, aEnd: string, bStart: string, bEnd: string): number
    /** Exact decimal seconds of overlap between two proper half-open timestamp intervals (`0` when disjoint or touching); fails on `start >= end`. */
    function intervalIntersectionSeconds(aStart: string, aEnd: string, bStart: string, bEnd: string): number
    /** Resolve an offset-free local wall timestamp `YYYY-MM-DDTHH:MM:SS[.f{1..9}]` in a pinned IANA timezone under `"reject" | "earlier" | "later"`. */
    function resolveLocalTimestamp(localWallTime: string, ianaTz: string, dstPolicy: string): string

    interface SourceSchemaSpec {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly source: { readonly system: string; readonly instance: string; readonly version?: string }
      readonly observedAt: string
      readonly adapter: { readonly name: string; readonly version: string }
      readonly rawMetadata: { readonly uri: string; readonly sha256: string }
      readonly datasets: ReadonlyArray<{ readonly id: string; readonly nativeName: string; readonly namespace?: string; readonly kind: "table" | "view" | "sheet" | "file" | "stream" | "document" | "child_document" }>
      readonly fields: ReadonlyArray<{
        readonly dataset: string; readonly name: string; readonly ordinal: number; readonly nativeType: string
        readonly typeCandidate: { readonly type: "string" | "text" | "integer" | "decimal" | "boolean" | "date" | "datetime" | "time" | "duration" | "json" | "binary" | "reference" | "unknown"; readonly origin: "declared" | "inferred" }
        readonly required?: boolean; readonly markings?: ReadonlyArray<string>
      }>
      /** Only declared sets narrow mapping inputs; candidates remain evidence. */
      readonly codeSets?: ReadonlyArray<{
        readonly id: string; readonly dataset: string; readonly field: string
        readonly origin: "declared" | "observed_candidate"
        readonly values: ReadonlyArray<{ readonly value: string; readonly label?: string }>
      }>
      /** Declared constraints; a `parent_child` one names the parent's collection field a nested map reads. */
      readonly constraints?: ReadonlyArray<{
        readonly id: string; readonly kind: "primary_key" | "unique" | "foreign_key" | "logical_reference" | "parent_child"
        readonly dataset: string; readonly fields: ReadonlyArray<string>
        readonly target?: { readonly dataset: string; readonly fields: ReadonlyArray<string> }
        readonly collection?: string; readonly origin: "declared" | "inferred"
      }>
    }
    type SourceFieldType = SourceSchemaSpec["fields"][number]["typeCandidate"]["type"]
    interface CompactSourceSchemaSpec extends Omit<SourceSchemaSpec, "datasets" | "fields"> {
      readonly datasets: Readonly<Record<string, {
        readonly nativeName?: string
        readonly namespace?: string
        readonly kind?: SourceSchemaSpec["datasets"][number]["kind"]
        readonly fields: Readonly<Record<string, SourceFieldType | `${SourceFieldType}?`>>
      }>>
      readonly fields?: never
    }
    interface SourceSchemaDefinition { readonly _tag: "NornSourceSchema" }
    function sourceSchema(meta: SourceSchemaSpec | CompactSourceSchemaSpec): SourceSchemaDefinition

    /** One source-manifest entry (norn#56): pinned release, licence, redistribution, import mode, importer and checksums. */
    interface OntologySourceSpec {
      readonly sourceId: string
      readonly releaseId: string
      readonly releasedAt: string
      readonly retrievedAt: string
      readonly canonicalUrl: string
      readonly license: string
      readonly redistribution: "reference_only" | "vendored"
      readonly importMode: "import" | "map_only" | "study_only"
      readonly importer?: { readonly name: string; readonly version: string }
      readonly files?: ReadonlyArray<{ readonly path: string; readonly sha256: string }>
    }
    /** A closed-world, semantic-only ontology pack; lowers to a `business_pack` artifact with `packKind: "ontology"`. */
    interface OntologyPackSpec {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly sources: ReadonlyArray<OntologySourceSpec>
      readonly terms: ReadonlyArray<{
        readonly termId: string; readonly label: string; readonly definition: string
        readonly termKind: "class" | "property" | "value_object" | "concept_scheme_root" | "action" | "predicate"
        readonly status: "active" | "deprecated" | "superseded"; readonly semanticAuthority?: "semantic_only"
        readonly parentTermId?: string; readonly supersededBy?: string
        /** The class a property or action belongs to. */
        readonly domainTermId?: string
      }>
      readonly mappings: ReadonlyArray<{
        readonly mappingId: string; readonly termId: string; readonly sourceId: string; readonly externalIri: string
        readonly relation: "exact_match" | "close_match" | "broad_match" | "narrow_match" | "related_match"
        readonly justification: string; readonly evidenceRefs: ReadonlyArray<string>; readonly confidenceBasisPoints: number
        readonly reviewedBy: string; readonly reviewedAt: string
        readonly supersededByMappingId?: string; readonly ratifiedBy?: string; readonly ratifiedAt?: string
      }>
      readonly shapes: ReadonlyArray<{
        readonly shapeId: string; readonly termId: string; readonly closed: true
        readonly fields: ReadonlyArray<{
          readonly fieldId: string
          readonly valueType: "string" | "boolean" | "integer" | "decimal" | "date_time" | "iri" | "term_ref" | "external_identifier" | "category_ref"
          readonly targetTermId?: string; readonly minCount: number; readonly maxCount: number
        }>
      }>
    }
    type LedgerAmount =
      | { readonly op: "literal"; readonly unscaled: string; readonly scale: number }
      | { readonly op: "parameter"; readonly parameterId: string }
      | { readonly op: "add" | "subtract" | "multiply"; readonly left: LedgerAmount; readonly right: LedgerAmount }

    interface LedgerTemplate {
      readonly _tag: "NornLedgerTemplate"
    }
    interface LedgerDefinition {
      readonly _tag: "NornLedger"
    }
    function template(spec: {
      readonly params: ReadonlyArray<{ readonly parameterId: string; readonly scale: number; readonly minUnscaled: string; readonly maxUnscaled: string }>
      readonly legs: ReadonlyArray<{ readonly legId: string; readonly accountId: string; readonly unitId: string; readonly layer: string; readonly amount: LedgerAmount }>
    }): LedgerTemplate
    function ledger(id: string, spec: {
      readonly version: string
      readonly ontologyArtifact?: "quantity-units" | "quantity-units@0.1.0" | { readonly artifactId: string; readonly artifactVersion: string; readonly artifactSha256: string }
      readonly units: ReadonlyArray<{ readonly unitId: string; readonly unitTermId: string; readonly quantityKindTermId: string; readonly precision: number }>
      readonly layers: ReadonlyArray<{ readonly layerId: string }>
      readonly accounts: ReadonlyArray<{ readonly accountId: string; readonly allowedUnitIds: readonly string[]; readonly funding?: "gross" | "net" }>
      readonly accountLimit: number
      readonly unrestrictedAccounts: readonly string[]
      readonly templates: Readonly<Record<string, LedgerTemplate>>
    }): LedgerDefinition
    function ontologyPack(meta: OntologyPackSpec): { readonly _tag: "NornOntologyPack" }

    /** Checked correspondences from one ontology pack's terms into another's; lowers to a `business_pack` with `packKind: "link"`. */
    interface PackLinkSpec {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly fromPack: { readonly packId: string; readonly version: string }
      readonly toPack: { readonly packId: string; readonly version: string }
      readonly correspondences: ReadonlyArray<{
        readonly correspondenceId: string; readonly fromTermId: string
        readonly relation: "equivalent" | "subsumed_by" | "subsumes" | "derived"
        readonly toTermIds: ReadonlyArray<string>; readonly justification: string
        readonly evidenceRefs: ReadonlyArray<string>; readonly confidenceBasisPoints: number
        readonly reviewedBy: string; readonly reviewedAt: string
        readonly transformRef?: string; readonly rulingRef?: string
      }>
      readonly residuals?: ReadonlyArray<{ readonly termId: string; readonly reason: "system_specific" | "canon_gap" | "non_conforming"; readonly note: string }>
    }
    function packLink(meta: PackLinkSpec): { readonly _tag: "NornPackLink" }

    type PackArtifactKind =
      | "entity" | "relation" | "action" | "rule" | "connector" | "widget" | "customization" | "setting"
      | "business_pack" | "policy" | "source_schema" | "mapping" | "law" | "defined_concept" | "labels" | "model" | "derived"
    interface PackPin {
      readonly artifactId: string
      readonly version: string
      readonly kind: PackArtifactKind
    }
    type PackHandleTag =
      | "NornType" | "NornInterface" | "NornVocabulary" | "NornAction" | "NornAccess" | "NornDecision" | "NornLaw" | "NornMapping"
      | "NornTransform" | "NornConnector" | "NornSourceSchema" | "NornSetting" | "NornLabels" | "NornModel" | "NornMarkings"
      | "NornOntologyPack" | "NornPackLink" | "NornPack" | "NornLedger"
    type PackMember = { readonly _tag: PackHandleTag } | LedgerDefinition | PackPin
    interface PackSpec {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly provides?: ReadonlyArray<string>
      readonly artifacts: ReadonlyArray<PackMember>
    }
    interface PackDefinition { readonly _tag: "NornPack" }
    function pack(meta: PackSpec): PackDefinition

    /** Opaque mapping definition; the syntax compiler lowers the call. */
    interface MappingDefinition {
      readonly _tag: "NornMapping"
    }

    /** One object map: a logical source dataset onto a target type through an interface. Transforms are typed `Norn.expression` programs over `input`. */
    interface ObjectMapSpec {
      readonly id: string
      readonly source: { readonly dataset: string; readonly nestedIn?: { readonly dataset: string; readonly field: string } }
      readonly target: { readonly type: TypeDefinition<unknown>; readonly interface: InterfaceDefinition<unknown> }
      readonly when?: Expression<boolean>
      readonly subject: Expression<string>
      readonly sourceRecord: Expression<string>
      readonly properties?: ReadonlyArray<{ readonly property: string; readonly value: Expression<unknown> }>
      /** Link patches: the link, the map that produces its target, and the target key expression. */
      readonly links?: ReadonlyArray<{ readonly link: string; readonly targetMap: string; readonly key: Expression<string | null> }>
      /** Lifecycle maps: a state or transition expression, and the state an observed delete lands in. */
      readonly lifecycles?: ReadonlyArray<{ readonly property: string; readonly state?: Expression<string>; readonly transition?: Expression<string>; readonly onDelete?: string }>
      readonly gaps?: ReadonlyArray<{ readonly member: string; readonly reason: "not_in_source" | "defaulted" | "deferred" | "derived_elsewhere"; readonly note?: string }>
      readonly ignoredFields?: ReadonlyArray<{ readonly field: string; readonly reason: string }>
    }

    /** A MappingIR (`norn.mapping/1`) from a pinned source schema onto declared types. */
    function mapping(meta: {
      /** The artifact id (`erpnext.sales_order`). */
      readonly id: string
      readonly title: string
      readonly version: string
      /**
       * The pinned source schema: a `Norn.sourceSchema` of this project (bound
       * by reference; the checker's hash of it is the pin), or its artifact id,
       * version and envelope hash (verified by the checker).
       */
      readonly source: SourceSchemaDefinition | { readonly schemaId: string; readonly version: string; readonly sha256: string }
      /** Exact vendor releases/revisions and separate API-access terms evidence. */
      readonly sourceContract?: { readonly kind: "generic" } | {
        readonly kind: "vendor"
        readonly system: string
        readonly versions: readonly [string, ...string[]]
        readonly apiTerms: { readonly uri: string; readonly sha256: string }
      }
      readonly interfaces: ReadonlyArray<InterfaceDefinition<unknown>>
      readonly maps: ReadonlyArray<ObjectMapSpec>
    }): MappingDefinition
    /** Authentication declarations contain logical secret references, never resolved credentials. */
    type ConnectorAuth =
      | { readonly kind: "none" }
      | { readonly kind: "api_key"; readonly authId: string; readonly placement: "header" | "query"; readonly name: string; readonly secretRef: string; readonly prefix?: string; readonly format?: { readonly kind: "raw" } | { readonly kind: "pair"; readonly separator: string }; readonly extraHeaders?: ReadonlyArray<{ readonly name: string; readonly secretRef: string; readonly prefix?: string }> }
      | { readonly kind: "oauth2"; readonly authId: string; readonly authorizationUrl: string; readonly tokenUrl: string; readonly scopes: ReadonlyArray<string>; readonly clientSecretRef?: string }

    interface ResourceOptions {
      readonly resourceId: string
      readonly endpoint: string
      readonly itemsPath: string
      readonly missingItemsIsEmpty?: boolean
      readonly queryParams?: Readonly<Record<string, string>>
    }

    /** Read-only HTTP resources in the existing ConnectorIR. */
    type ConnectorResource =
      | (ResourceOptions & { readonly kind: "paginated"; readonly method: "GET" | "POST"; readonly pageParam: string; readonly pageSizeParam?: string; readonly pageMode?: "page" | "offset"; readonly pageStart?: number; readonly pageSize?: number })
      | (ResourceOptions & { readonly kind: "cursor"; readonly cursorParam: string; readonly nextCursorPath: string })
      | (ResourceOptions & { readonly kind: "delta"; readonly sinceParam: string; readonly updatedAtPath: string })
      | { readonly kind: "webhook"; readonly resourceId: string; readonly eventType: string; readonly payloadPath: string }
      | { readonly kind: "csv_import"; readonly resourceId: string; readonly delimiter: "," | ";" | "\t"; readonly columns: ReadonlyArray<string> }

    type ConnectorMappingTarget = { readonly into: TypeDefinition<unknown>; readonly targetObjectKind?: never } | { readonly targetObjectKind: string; readonly into?: never }
    type ConnectorMapping = ConnectorMappingTarget & (
      | { readonly kind: "field"; readonly resourceId: string; readonly sourcePath: string; readonly targetField: string }
      | { readonly kind: "external_id"; readonly resourceId: string; readonly sourcePath: string; readonly externalSource: string })

    interface ConnectorSpec {
      readonly id: string
      readonly title: string
      readonly version: string
      readonly auth: ConnectorAuth
      readonly resources: ReadonlyArray<ConnectorResource>
      readonly mappings: ReadonlyArray<ConnectorMapping>
      readonly commands?: ReadonlyArray<{
        readonly action: ActionDefinition<unknown>
        readonly operation: "submit" | "create" | "update" | "cancel"
        readonly endpoint: string
        readonly method: "GET" | "POST" | "PUT" | "DELETE"
        readonly doctypes?: ReadonlyArray<string>
        readonly bodyFields?: ReadonlyArray<string>
        readonly fixedBody?: Readonly<Record<string, unknown>>
        readonly idempotency?: Readonly<Record<string, unknown>>
        readonly lifecycle?: Readonly<Record<string, unknown>>
        readonly conflicts?: ReadonlyArray<Readonly<Record<string, unknown>>>
        readonly mergeProfiles?: ReadonlyArray<Readonly<Record<string, unknown>>>
      }>
      readonly cursor?: { readonly cursorId: string; readonly resourceId: string; readonly storageKey: string }
      readonly deadLetterPolicy?: { readonly maxFailures: number; readonly route: "ledger" | "queue" }
      /** Ordered feeds lower to the existing provider-neutral norn.poll/1 extension. */
      readonly poll?: { readonly feeds: ReadonlyArray<{ readonly resourceId: string; readonly recordKeyPath?: string; readonly fanout?: { readonly parentResourceId: string; readonly pathBinding: string; readonly keyPath: string } }> }
      /** A generic HTTP pull profile (dataset feeds with request templates, paging and field pointers); lowers to the norn.pull/1 extension. */
      readonly pull?: {
        readonly source: string
        readonly pipeline: string
        readonly feeds: ReadonlyArray<{
          readonly dataset: string
          readonly request: { readonly method: "GET" | "POST"; readonly path: string; readonly query?: Readonly<Record<string, string>>; readonly headers?: Readonly<Record<string, string>>; readonly body?: unknown }
          readonly itemsPath: string
          readonly paging:
            | { readonly kind: "keyset" | "snapshot"; readonly size: number }
            | { readonly kind: "cursor"; readonly size: number; readonly nextCursorPath: string; readonly hasNextPath: string }
            | { readonly kind: "last_item"; readonly size: number; readonly cursorPath: string; readonly hasNextPath: string }
            | { readonly kind: "token"; readonly size: number; readonly nextCursorPath: string }
            | { readonly kind: "link_header"; readonly size: number; readonly cursorParam: string; readonly resultsParam?: string }
            | { readonly kind: "offset"; readonly pageSize: number; readonly limitParam: string; readonly offsetParam: string }
            | { readonly kind: "page"; readonly pageSize: number; readonly pageParam: string; readonly pageSizeParam: string; readonly startPage?: number }
          readonly idPath: string
          readonly versionPath: string
          readonly fields: Readonly<Record<string, string>>
          readonly initial:
            | { readonly version: string; readonly id: string | number | null }
            | { readonly version: string; readonly idDecimal: string }
          readonly mode?: "full_snapshot" | "patch"
          readonly versionKind?: "lexicographical" | "int64" | "uint64" | "rfc3339"
        }>
        /** Where an oauth2 (client credentials) access token is sent. */
        readonly token?: { readonly header: string; readonly prefix?: string }
      }
      /** Binds webhook resources to the dataset a Norn.mapping reads; lowers to the norn.webhook/1 extension. The signature is a declared contract a runtime receiver verifies per delivery. */
      readonly webhook?: {
        readonly bindings: ReadonlyArray<{
          readonly resourceId: string
          readonly mapping: { readonly artifactId: string; readonly version: string }
          readonly dataset: string
          readonly idPath: string
          readonly signature: { readonly algorithm: "hmac_sha256"; readonly header: string; readonly secretRef: string; readonly prefix?: string; readonly encoding: "hex" | "base64" }
        }>
      }
    }
    type PullConfig = NonNullable<ConnectorSpec["pull"]>
    type PullFeed = PullConfig["feeds"][number]
    type PollFeed = NonNullable<ConnectorSpec["poll"]>["feeds"][number]
    interface CompactConnectorSpec extends Omit<ConnectorSpec, "resources" | "poll" | "pull"> {
      readonly pull?: Omit<PullConfig, "feeds">
      readonly feeds: ReadonlyArray<{
        readonly resource: Extract<ConnectorResource, { readonly endpoint: string }>
        readonly recordKeyPath?: string
        readonly fanout?: PollFeed["fanout"]
        readonly pull?: Omit<PullFeed, "request" | "idPath" | "itemsPath"> & {
          readonly request?: Pick<PullFeed["request"], "query" | "headers">
        }
      }>
    }
    interface ConnectorDefinition { readonly _tag: "NornConnector" }
    /** Declarative connector; host configuration supplies endpoints and secret resolution. */
    function connector(meta: ConnectorSpec | CompactConnectorSpec): ConnectorDefinition

    /** Review state of a governed setting artifact (`SettingReviewState`). */
    type SettingReviewState = "draft" | "proposed" | "approved" | "active" | "rejected" | "superseded"

    /** Exact setting artifact version superseded by a newer revision. */
    interface SettingSupersedesSpec {
      readonly artifactId: string
      readonly version: string
    }

    /** Review metadata of a governed setting artifact. */
    interface SettingReviewSpec {
      readonly state: SettingReviewState
      readonly reviewedBy?: string
      readonly reviewedAt?: string
      readonly reason?: string
    }

    interface SettingSpecBase {
      /** Dotted setting artifact id (`retail.setting.reorder_threshold`). */
      readonly id: string
      readonly title: string
      readonly version: string
      /** Stable parameter key (`retail.sku.default_reorder_threshold`). */
      readonly settingKey: string
      /** Inclusive RFC 3339 effective start timestamp. */
      readonly effectiveFrom: string
      /** Optional exclusive RFC 3339 effective end timestamp (must sort after `effectiveFrom`). */
      readonly effectiveTo?: string
      /** The exact setting version this revision replaces. */
      readonly supersedes?: SettingSupersedesSpec
      readonly review: SettingReviewSpec
      /** Scope dimensions required when resolving this setting (`orgId`, `environmentId`, ...). */
      readonly scopeRequired: ReadonlyArray<`${ScopeDimension}Id`>
    }

    type SettingSpec =
      | (SettingSpecBase & { readonly valueType: "text"; readonly value: string })
      | (SettingSpecBase & { readonly valueType: "number"; readonly value: string })
      | (SettingSpecBase & { readonly valueType: "boolean"; readonly value: boolean })
      | (SettingSpecBase & { readonly valueType: "json"; readonly value: JsonData })

    /** Opaque setting definition; the syntax compiler lowers the call to a `setting` artifact. */
    interface SettingDefinition<T extends SettingValueTypeName = SettingValueTypeName> {
      readonly _tag: "NornSetting"
      readonly __valueType?: T
    }

    function setting<const S extends SettingSpec>(meta: S): SettingDefinition<S["valueType"]>
  }

  /**
   * Typed authoring builders for L1 `goals` and lexicographic multi-objective
   * optimization programs (`#48`, `#115`).
   */
  export import W = WidgetBuilders
  import WidgetBuilders = require("../src/builder/widget.ts")

  export namespace G {
    type PriorityTier =
      | "constitutional_hard"
      | "safety_harm_floor"
      | "legal_normative"
      | "strategic_mission"
      | "operational_target"
    type HardNonCompensatoryTier = "constitutional_hard" | "safety_harm_floor"
    type SoftPriorityTier = Exclude<PriorityTier, HardNonCompensatoryTier>
    type OptimizationDirection = "maximize" | "minimize" | "satisfy_band" | "achieve_threshold"
    type ContributionEffect = "supports" | "hurts" | "refines" | "conflicts_with" | "trades_off_against"

    interface GoalDecl {
      readonly _tag: "Goal"
      readonly id: string
      readonly title: string
      readonly scopeOwner: string
      readonly priorityTier: PriorityTier
      readonly parentGoalId?: string
    }

    interface GoalObjectiveDecl {
      readonly _tag: "GoalObjective"
      readonly id: string
      readonly goalId: string
      readonly scopeOwner: string
      readonly metricExpr: string
      readonly direction: OptimizationDirection
      readonly priorityTier: PriorityTier
      readonly targetValue?: number
      readonly lowerBound?: number
      readonly upperBound?: number
      readonly unitCode?: string
      readonly weight?: number
      readonly epsilonTolerance?: number
    }

    interface GoalConstraintBase {
      readonly id: string
      readonly goalId: string
      readonly scopeOwner: string
      readonly metricExpr?: string
      readonly predicateExpr: string
      readonly lowerBound?: number
      readonly upperBound?: number
      readonly unitCode?: string
      readonly sourceArtifactId: string
    }

    type GoalConstraintDecl =
      | (GoalConstraintBase & {
          readonly _tag: "GoalConstraint"
          readonly priorityTier: HardNonCompensatoryTier
          readonly nonCompensatory: true
        })
      | (GoalConstraintBase & {
          readonly _tag: "GoalConstraint"
          readonly priorityTier: SoftPriorityTier
          readonly nonCompensatory: boolean
        })

    interface GoalContributionDecl {
      readonly _tag: "GoalContribution"
      readonly id: string
      readonly sourceGoalId: string
      readonly targetGoalId: string
      readonly effect: ContributionEffect
    }

    interface GoalProgramDef<C extends GoalConstraintDecl = GoalConstraintDecl> {
      readonly _tag: "GoalProgram"
      readonly goals: ReadonlyArray<GoalDecl>
      readonly objectives: ReadonlyArray<GoalObjectiveDecl>
      readonly constraints: ReadonlyArray<C>
      readonly contributions: ReadonlyArray<GoalContributionDecl>
    }

    type ConstraintRecordPriorityTier = "constitutional_hard" | "safety_harm_floor" | "legal_normative"

    type GoalConstraintRecordDecl =
      | (GoalConstraintBase & {
          readonly _tag: "GoalConstraint"
          readonly priorityTier: HardNonCompensatoryTier
          readonly nonCompensatory: true
        })
      | (GoalConstraintBase & {
          readonly _tag: "GoalConstraint"
          readonly priorityTier: "legal_normative"
          readonly nonCompensatory: boolean
        })

    type GoalRecordProgramDef = GoalProgramDef<GoalConstraintRecordDecl>

    type GoalRecordTuple = readonly [
      "goals.Goal" | "goals.Objective" | "goals.Constraint" | "goals.Contribution",
      unknown,
    ]

    function goal(def: Omit<GoalDecl, "_tag">): GoalDecl
    function objective(def: Omit<GoalObjectiveDecl, "_tag">): GoalObjectiveDecl
    function constraint(
      def:
        | (GoalConstraintBase & { readonly priorityTier: HardNonCompensatoryTier; readonly nonCompensatory: true })
        | (GoalConstraintBase & { readonly priorityTier: "legal_normative"; readonly nonCompensatory: boolean }),
    ): GoalConstraintRecordDecl
    function constraint(
      def:
        | (GoalConstraintBase & { readonly priorityTier: HardNonCompensatoryTier; readonly nonCompensatory: true })
        | (GoalConstraintBase & { readonly priorityTier: SoftPriorityTier; readonly nonCompensatory: boolean }),
    ): GoalConstraintDecl
    function contribution(def: Omit<GoalContributionDecl, "_tag">): GoalContributionDecl
    function goalProgram<C extends GoalConstraintDecl = GoalConstraintDecl>(
      def: Omit<GoalProgramDef<C>, "_tag">,
    ): GoalProgramDef<C>
    /** Lower to `GoalProgramInput` JSON (not artifact envelopes for `norn check --artifacts`). */
    function lowerGoalProgram(def: GoalProgramDef): unknown
    /** Lower to shipped-schema `goals.*` entity record tuples for `GoalProgramInput::from_goal_records`. */
    function lowerGoalProgramToRecords(def: GoalRecordProgramDef): ReadonlyArray<GoalRecordTuple>
  }
}
