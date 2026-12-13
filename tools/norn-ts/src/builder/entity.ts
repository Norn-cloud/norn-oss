import { Schema } from "effect"
import type { DeonticRule } from "./deontic.ts"
import type { CoreProgram, RulePayloadV3 } from "../v2/core-wire.ts"
import type { Json } from "../canonical.ts"
import { type BuildDiagnostic, Diagnostics, type SourceLocation, located } from "./diagnostics.ts"
import { type EnvelopeOptions, type DependencyPin, envelope, pinnedDependencies } from "./envelope.ts"
import type { Localized, MemberLabels } from "./labels.ts"

// ------------------------------------------------------------ value kinds

/** Wire spellings of the shared norn_ir::Rounding contract. */
export type Rounding = "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor"

export type TextFormat = "email" | "uri" | "uuid"
export type TimezonePolicy = "utc" | "offset"
export interface UnitRef {
  readonly system: "ucum" | "qudt"
  readonly code: string
}
/** The authoritative currency of a monetary decimal: a property path on the holding object. */
export interface CurrencySource {
  readonly links: ReadonlyArray<string>
  readonly property: string
}
export interface EnumValue {
  readonly value: string
  readonly description?: string
}

/** Numeric aggregation semantics; omission permits point reads only. */
export type PropertyAdditivity =
  | { readonly kind: "undeclared" | "additive" | "semi_additive" | "non_additive" }
  | { readonly kind: "ratio"; readonly numerator: string; readonly denominator: string }

/** One of the ten EntityIR v2 value kinds (`PropertyType`). */
export type PropertyType =
  | { readonly kind: "text"; readonly format?: TextFormat }
  | { readonly kind: "integer"; readonly additivity?: PropertyAdditivity }
  | { readonly kind: "decimal"; readonly additivity?: PropertyAdditivity; readonly scale: number; readonly unit?: UnitRef; readonly currencySource?: CurrencySource; readonly perUnit?: UnitRef; readonly rounding?: Rounding; readonly unitSource?: ReadonlyArray<string> }
  | { readonly kind: "decimal-binding"; readonly group: string }
  | { readonly kind: "boolean" }
  | { readonly kind: "timestamp"; readonly timezone: TimezonePolicy }
  | { readonly kind: "date" }
  | { readonly kind: "duration" }
  | { readonly kind: "enum"; readonly values: ReadonlyArray<EnumValue> }
  | { readonly kind: "ref"; readonly name: string; readonly additivity?: PropertyAdditivity; readonly unitSource?: ReadonlyArray<string> }

export const text = (format?: TextFormat): PropertyType => (format === undefined ? { kind: "text" } : { kind: "text", format })
export const integer: PropertyType = { kind: "integer" }
export const decimal = (scale: number, unit?: UnitRef): PropertyType =>
  unit === undefined ? { kind: "decimal", scale } : { kind: "decimal", scale, unit: { system: unit.system, code: unit.code } }
/** An exact money amount whose currency is the named property (`money(2, "currency")`), or a linked one. */
export const money = (scale: number, currency: string | CurrencySource): PropertyType => ({
  kind: "decimal",
  scale,
  currencySource: typeof currency === "string" ? { links: [], property: currency } : { links: [...currency.links], property: currency.property },
})
export const boundDecimal = (group: string): PropertyType => ({ kind: "decimal-binding", group })
/** VAL-RATE: currency per one declared quantity unit at a single exact scale. */
export const rate = (scale: number, currency: string | CurrencySource, perUnit: UnitRef, rounding?: Rounding): PropertyType => ({
  kind: "decimal", scale,
  currencySource: typeof currency === "string" ? { links: [], property: currency } : { links: [...currency.links], property: currency.property },
  perUnit: { system: perUnit.system, code: perUnit.code },
  ...(rounding === undefined ? {} : { rounding }),
})
export const boolean: PropertyType = { kind: "boolean" }
export const timestamp = (timezone: TimezonePolicy): PropertyType => ({ kind: "timestamp", timezone })
export const date: PropertyType = { kind: "date" }
export const duration: PropertyType = { kind: "duration" }
export const enumeration = (...values: ReadonlyArray<string | EnumValue>): PropertyType => ({
  kind: "enum",
  values: values.map((v) => (typeof v === "string" ? { value: v } : { ...v })),
})
export const ref = (name: string, additivity?: PropertyAdditivity, unitSource: ReadonlyArray<string> = []): PropertyType => ({
  kind: "ref", name,
  ...(additivity === undefined || additivity.kind === "undeclared" ? {} : { additivity }),
  ...(unitSource.length === 0 ? {} : { unitSource: [...unitSource] }),
})

// -------------------------------------------------------------- members

/**
 * A literal default. Numbers are carried as their exact decimal text
 * (`"19.990"`), so a default never passes through a binary float.
 */
export type DefaultValue = string | boolean | { readonly decimal: string }

export type PropertyOrigin = "caller" | "actor" | "receipt" | "derived" | "clock" | "default"

export interface PropertyDecl {
  readonly id: string
  readonly description?: string
  readonly type: PropertyType
  readonly nullable?: boolean
  readonly markings?: ReadonlyArray<string>
  readonly default?: DefaultValue
  readonly protected?: boolean
  readonly origin?: PropertyOrigin
  readonly immutableAfterCreate?: boolean
  readonly at?: SourceLocation
}

export interface KeyDecl {
  readonly name: string
  readonly properties: ReadonlyArray<string>
}

export interface TransitionDecl {
  readonly id: string
  readonly description?: string
  readonly from: ReadonlyArray<string>
  readonly to: string
  /** Typed, self-only CorePrograms whose conjunction admits the transition. */
  readonly guards?: ReadonlyArray<CoreProgram>
  readonly guardRefusalCode?: string
  readonly trigger?: TransitionTrigger
  readonly mode?: "fact" | "request"
  readonly compensatedBy?: string
}

export type TransitionTrigger =
  | { readonly kind: "timer"; readonly millis: string }
  | { readonly kind: "event"; readonly event: string }

export type LifecycleOutcome = "completed" | "compensated" | "cancelled" | "breached_visible" | "resting"

export interface LifecycleEnding {
  readonly state: string
  readonly outcome: LifecycleOutcome
}

export interface LifecycleEvent {
  readonly id: string
  readonly ignoredIn?: ReadonlyArray<{ readonly states: ReadonlyArray<string>; readonly reason: string }>
}

export interface LifecycleDecl {
  readonly property: string
  readonly description?: string
  readonly initial: ReadonlyArray<string>
  readonly terminal?: ReadonlyArray<string>
  readonly immutable?: ReadonlyArray<string>
  readonly transitions: ReadonlyArray<TransitionDecl>
  readonly endings?: ReadonlyArray<LifecycleEnding>
  readonly events?: ReadonlyArray<LifecycleEvent>
}

export type Multiplicity = "one" | "many"

/** A link to another object type (EntityIR v2 relations are links on the source type). */
export interface LinkDecl {
  readonly id: string
  readonly description?: string
  /** The target object type's qualified name. */
  readonly target: string
  readonly cardinality: { readonly to: Multiplicity; readonly from: Multiplicity; readonly required?: boolean }
  /** The inverse role's id on the target. */
  readonly inverse?: string
  /** Reject cycles within this declaring relation, including inherited members. */
  readonly acyclic?: boolean
}

/** A link requirement on an interface: the widest target and cardinality an implementation may have. */
export type InterfaceLinkDecl = Pick<LinkDecl, "id" | "description" | "target" | "cardinality">

/** A typed Boolean rule required of every object type implementing an interface. */
export interface InvariantDecl {
  readonly classification: "integrity" | "quality"
  readonly id: string
  readonly description?: string
  /** Typed RuleIR v3 payload; ruleId must equal id and its sole slice must be self. */
  readonly rule: RulePayloadV3
  readonly message: string
}

/** Substructural consumption discipline (`unrestricted < affine < linear`). */
export type ConsumptionMode = "unrestricted" | "affine" | "linear"

/** Labels ride on the definition and lower to a separate `labels` artifact (`./labels.ts`). */
interface TypeMetaBase extends Localized, MemberLabels {
  readonly role?: "thing" | "happening"
  readonly consumption?: ConsumptionMode
  readonly dependencies?: ReadonlyArray<DependencyPin>
  readonly markings?: ReadonlyArray<string>
  /** Qualified name: dotted lower-case domain namespace and a PascalCase type name (`commerce.SalesOrder`). */
  readonly name: string
  /** Human-readable title (the envelope `name`). */
  readonly title: string
  readonly version: string
  readonly description?: string
  readonly properties: ReadonlyArray<PropertyDecl>
}

export interface PathEquation {
  readonly id: string
  readonly left: ReadonlyArray<string>
  readonly right: ReadonlyArray<string>
}

/** The EntityIR extension slot normative rules live in (norn-checker `NORMATIVE_SLOT`). */
export const NORMATIVE_SLOT = "norn.normative/1.0.0"

/** A declared parent-owned ordered collection of child objects (`OwnedChildCollection`). */
export interface OwnedChildCollectionDecl {
  readonly id: string
  readonly childType: string
  readonly rowIdProperty: string
  readonly orderingKey: string
  readonly cascadeOnParentDelete: boolean
  readonly maxRows: number
}

/** Auditable waiver declaring why an object type is intentionally distinct from another (`STRUCT-FP-1`). */
export interface DistinctFromWaiverDecl {
  readonly target: string
  readonly reason: string
}

export interface ObjectTypeDef extends TypeMetaBase {
  readonly immutable?: boolean
  readonly pathEquations?: ReadonlyArray<PathEquation>
  /** Obligations, prohibitions and permissions over this type, in the `norn.normative/1.0.0` slot. */
  readonly norms?: ReadonlyArray<DeonticRule>
  readonly _tag: "ObjectType"
  readonly extends?: string
  readonly implements: ReadonlyArray<string>
  readonly distinctFrom?: ReadonlyArray<DistinctFromWaiverDecl>
  readonly acknowledge?: ReadonlyArray<{ readonly rule: "scope_confinement" | "self_ratifiable_transitions"; readonly subject: string; readonly reason: string }>
  readonly links: ReadonlyArray<LinkDecl>
  readonly ownedCollections?: ReadonlyArray<OwnedChildCollectionDecl>
  readonly identity: ReadonlyArray<KeyDecl>
  readonly lifecycles: ReadonlyArray<LifecycleDecl>
  readonly at?: SourceLocation
}

export interface InterfaceDef extends TypeMetaBase {
  readonly _tag: "Interface"
  readonly extends: ReadonlyArray<string>
  /** Interfaces mutually exclusive with this one (`A ⊓ B = ∅`). */
  readonly disjointWith?: ReadonlyArray<string>
  /** Links every implementing type must declare, at most this wide. */
  readonly links: ReadonlyArray<InterfaceLinkDecl>
  readonly invariants: ReadonlyArray<InvariantDecl>
  readonly lifecycles?: ReadonlyArray<LifecycleDecl>
  readonly at?: SourceLocation
}

export type EntityDef = ObjectTypeDef | InterfaceDef

/** Additive tenant members; the installed type and its identity stay owned by its package. */
export interface ExtensionDef {
  readonly id: string
  readonly namespace: string
  readonly target: string
  readonly targetVersion?: string
  readonly title: string
  readonly version: string
  readonly description?: string
  readonly properties?: ReadonlyArray<PropertyDecl>
  readonly links?: ReadonlyArray<LinkDecl>
}

export function extension(meta: ExtensionDef): ExtensionDef { return meta }

const prefixExtensionMember = (namespace: string, id: string): string =>
  id.startsWith(`${namespace}__`) || id.includes("__") ? id : `${namespace}__${id}`

/** First-class builder counterpart of `Norn.extendType(targetType, spec)`. */
export function extendType(
  targetType: string | Pick<ObjectTypeDef, "name" | "version">,
  spec: Omit<ExtensionDef, "id" | "target" | "targetVersion"> & {
    readonly id?: string
    readonly targetVersion?: string
  },
): ExtensionDef {
  const target = typeof targetType === "string" ? targetType : targetType.name
  const targetVersion = spec.targetVersion ?? (typeof targetType === "string" ? undefined : targetType.version)
  const id = spec.id ?? `${spec.namespace}.${target}.extension`
  const properties = spec.properties?.map((p) => ({
    ...p,
    id: prefixExtensionMember(spec.namespace, p.id),
  }))
  const links = spec.links?.map((link) => ({
    ...link,
    id: prefixExtensionMember(spec.namespace, link.id),
    ...(link.inverse === undefined ? {} : { inverse: prefixExtensionMember(spec.namespace, link.inverse) }),
  }))
  return {
    ...spec,
    id,
    target,
    ...(targetVersion === undefined ? {} : { targetVersion }),
    ...(properties === undefined ? {} : { properties }),
    ...(links === undefined ? {} : { links }),
  }
}

/** Lower only declared additions; the Rust checker enforces namespace, shadowing and target rules. */
export function lowerExtension(def: ExtensionDef, options: EnvelopeOptions): EntityBuildResult {
  return { ok: true, artifact: envelope(
    { kind: "entity", artifactId: def.id, namespace: def.namespace, name: def.title, version: def.version },
    { entityVersion: "2.0", objectTypeExtension: {
      namespace: def.namespace, target: def.target, description: def.description,
      properties: omitEmpty((def.properties ?? []).map((p) => propertyJson(p, true))),
      links: omitEmpty(def.links ?? []),
    } }, options,
  ) }
}

type At = { readonly at?: SourceLocation | undefined }


export function property(id: string, type: PropertyType, options: Omit<PropertyDecl, "id" | "type"> = {}): PropertyDecl {
  return { id, type, ...options }
}

export type ObjectTypeMeta = TypeMetaBase & {
  readonly immutable?: boolean
  readonly pathEquations?: ReadonlyArray<PathEquation>
  readonly norms?: ReadonlyArray<DeonticRule>
  readonly extends?: string | ObjectTypeDef
  readonly implements?: ReadonlyArray<string | InterfaceDef>
  readonly distinctFrom?: ReadonlyArray<{ readonly target: string | ObjectTypeDef; readonly reason: string }>
  readonly acknowledge?: ReadonlyArray<{ readonly rule: "scope_confinement" | "self_ratifiable_transitions"; readonly subject: string; readonly reason: string }>
  readonly links?: ReadonlyArray<LinkDecl>
  readonly ownedCollections?: ReadonlyArray<OwnedChildCollectionDecl>
  readonly identity?: ReadonlyArray<KeyDecl>
  readonly lifecycles?: ReadonlyArray<LifecycleDecl>
} & At

export function objectType(meta: ObjectTypeMeta): ObjectTypeDef {
  const { at, extends: supertype, implements: implemented = [], distinctFrom = [], acknowledge = [], links = [], ownedCollections = [], identity = [], lifecycles = [], ...rest } = meta
  const waivers = distinctFrom.map((w) => ({
    target: typeof w.target === "string" ? w.target : w.target.name,
    reason: w.reason,
  }))
  return located(
    {
      _tag: "ObjectType" as const,
      ...rest,
      ...(supertype === undefined ? {} : { extends: typeof supertype === "string" ? supertype : supertype.name }),
      implements: implemented.map((i) => (typeof i === "string" ? i : i.name)),
      ...(waivers.length > 0 ? { distinctFrom: waivers } : {}),
      ...(acknowledge.length > 0 ? { acknowledge: [...acknowledge] } : {}),
      links: [...links],
      ...(ownedCollections.length > 0 ? { ownedCollections: [...ownedCollections] } : {}),
      identity: [...identity],
      lifecycles: [...lifecycles],
    },
    at,
  )
}

function objectTypeWithInterface(iface: string, meta: ObjectTypeMeta): ObjectTypeDef {
  const names = (meta.implements ?? []).map((i) => (typeof i === "string" ? i : i.name))
  return objectType({ ...meta, implements: [iface, ...names.filter((n) => n !== iface)] })
}

export const observation = (meta: ObjectTypeMeta): ObjectTypeDef => objectTypeWithInterface("core.Observation", meta)
export const economicEvent = (meta: ObjectTypeMeta): ObjectTypeDef => objectTypeWithInterface("core.EconomicEvent", meta)
export const commitment = (meta: ObjectTypeMeta): ObjectTypeDef => objectTypeWithInterface("core.Commitment", meta)
export const resource = (meta: ObjectTypeMeta): ObjectTypeDef => objectTypeWithInterface("core.Resource", meta)
export const agent = (meta: ObjectTypeMeta): ObjectTypeDef => objectTypeWithInterface("core.Agent", meta)
export const approval = (meta: ObjectTypeMeta): ObjectTypeDef => objectTypeWithInterface("gov.Approval", meta)

export function interfaceType(
  meta: TypeMetaBase & {
    readonly extends?: ReadonlyArray<string | InterfaceDef>
    readonly disjointWith?: ReadonlyArray<string | InterfaceDef>
    readonly links?: ReadonlyArray<InterfaceLinkDecl>
    readonly invariants?: ReadonlyArray<InvariantDecl>
    readonly lifecycles?: ReadonlyArray<LifecycleDecl>
  } & At,
): InterfaceDef {
  const { at, extends: parents = [], disjointWith = [], links = [], invariants = [], lifecycles = [], ...rest } = meta
  const disjoint = disjointWith.map((target) => typeof target === "string" ? target : target.name)
  return located({
    _tag: "Interface" as const,
    ...rest,
    extends: parents.map((parent) => typeof parent === "string" ? parent : parent.name),
    ...(disjoint.length > 0 ? { disjointWith: disjoint } : {}),
    links: [...links],
    invariants: [...invariants],
    ...(lifecycles.length > 0 ? { lifecycles: [...lifecycles] } : {}),
  }, at)
}

// ------------------------------------------------------------- lowering

/** EntityIR v2 object type name grammar (`OBJECT_TYPE_NAME_PATTERN`). */
export const OBJECT_TYPE_NAME = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*\.[A-Z][A-Za-z0-9]*$/
const isObjectName = Schema.is(Schema.String.check(Schema.isPattern(OBJECT_TYPE_NAME)))

export type EntityBuildResult =
  | { readonly ok: true; readonly artifact: Json }
  | { readonly ok: false; readonly diagnostics: ReadonlyArray<BuildDiagnostic> }

const omitEmpty = <T>(list: ReadonlyArray<T>): ReadonlyArray<T> | undefined => (list.length === 0 ? undefined : list)

function defaultJson(value: DefaultValue): Json {
  return typeof value === "object" ? value.decimal : value
}

function propertyJson(p: PropertyDecl, withDefault: boolean): Json {
  return {
    protected: p.protected === true ? true : undefined,
    origin: p.origin,
    immutableAfterCreate: p.immutableAfterCreate === true ? true : undefined,
    id: p.id,
    markings: omitEmpty(p.markings ?? []),
    description: p.description,
    type: p.type as unknown as Json,
    constraints: p.nullable === true ? { nullable: true } : undefined,
    default: withDefault && p.default !== undefined ? defaultJson(p.default) : undefined,
  } as unknown as Json
}

function cardinalityJson(c: LinkDecl["cardinality"]): Json {
  return { to: c.to, from: c.from, required: c.required === true ? true : undefined } as unknown as Json
}

function lifecycleJson(l: LifecycleDecl): Json {
  return {
    ...l,
    terminal: omitEmpty(l.terminal ?? []),
    immutable: omitEmpty(l.immutable ?? []),
    transitions: omitEmpty(l.transitions.map((t) => ({ ...t, guards: omitEmpty(t.guards ?? []) }))),
    endings: omitEmpty(l.endings ?? []),
    events: omitEmpty((l.events ?? []).map((e) => ({ ...e, ignoredIn: omitEmpty(e.ignoredIn ?? []) }))),
  } as unknown as Json
}

/** Lower one object type or interface to its `entity` artifact (`<name>.entity` / `<name>.interface`). */
export function lowerEntity(def: EntityDef, options: EnvelopeOptions): EntityBuildResult {
  const diagnostics = new Diagnostics()
  if (!isObjectName(def.name)) {
    diagnostics.report("NORN-FLOW-LITERAL", `type name ${JSON.stringify(def.name)} must be a dotted lower-case namespace and a PascalCase name (commerce.SalesOrder)`, def.at)
  }
  if (def._tag === "Interface") {
    for (const p of def.properties) {
      if (p.default !== undefined) diagnostics.report("NORN-FLOW-LITERAL", `interface property ${p.id} cannot declare a default`, p.at ?? def.at)
    }
  }
  if (def.consumption !== undefined && def.consumption !== "unrestricted" && def.consumption !== "affine" && def.consumption !== "linear") {
    diagnostics.report("NORN-FLOW-LITERAL", "consumption must be unrestricted, affine, or linear", def.at)
  }
  if (!diagnostics.empty) return { ok: false, diagnostics: diagnostics.items }
  const consumption = def.consumption === "affine" || def.consumption === "linear" ? def.consumption : undefined
  const namespace = def.name.slice(0, def.name.lastIndexOf("."))
  const payload =
    def._tag === "Interface"
      ? {
          entityVersion: "2.0",
          interface: {
            name: def.name,
            role: def.role,
            consumption,
            extends: omitEmpty(def.extends),
            disjointWith: omitEmpty(def.disjointWith ?? []),
            markings: omitEmpty(def.markings ?? []),
            description: def.description,
            properties: omitEmpty(def.properties.map((p) => propertyJson(p, false))),
            // Project the closed InterfaceLink members: an object-type LinkDecl
            // passed here must not leak `inverse` or `acyclic`.
            links: omitEmpty(def.links.map(({ id, description, target, cardinality }) => ({ id, description, target, cardinality: cardinalityJson(cardinality) }))),
            invariants: omitEmpty(def.invariants),
            lifecycles: omitEmpty((def.lifecycles ?? []).map(lifecycleJson)),
          },
        }
      : {
          entityVersion: "2.0",
          extensions: def.pathEquations?.length || def.norms?.length || def.acknowledge?.length
            ? {
                ...(def.pathEquations?.length ? { "norn.path-equations/1.0.0": def.pathEquations } : {}),
                ...(def.norms?.length ? { [NORMATIVE_SLOT]: def.norms } : {}),
                ...(def.acknowledge?.length
                  ? { "norn.red_team/1": { acknowledge: def.acknowledge.map((w) => ({ rule: w.rule, subject: w.subject, reason: w.reason })) } }
                  : {}),
              }
            : undefined,
          objectType: {
            immutable: def.immutable === true ? true : undefined,
            name: def.name,
            role: def.role,
            consumption,
            markings: omitEmpty(def.markings ?? []),
            description: def.description,
            extends: def.extends,
            implements: omitEmpty(def.implements),
            distinctFrom: omitEmpty(def.distinctFrom ?? []),
            properties: omitEmpty(def.properties.map((p) => propertyJson(p, true))),
            links: omitEmpty(
              def.links.map((l) => ({
                ...l,
                acyclic: l.acyclic === true ? true : undefined,
                cardinality: cardinalityJson(l.cardinality),
              })),
            ),
            ownedCollections: omitEmpty(def.ownedCollections ?? []),
            identity: omitEmpty(def.identity),
            lifecycles: omitEmpty(def.lifecycles.map(lifecycleJson)),
          },
        }
  const artifact = envelope(
    {
      kind: "entity",
      artifactId: `${def.name}.${def._tag === "Interface" ? "interface" : "entity"}`,
      dependencies: pinnedDependencies(def.dependencies,"entity"),
      namespace,
      name: def.title,
      version: def.version,
    },
    payload,
    options,
  )
  return { ok: true, artifact }
}

/** Existing EntityIR v2 marking catalog, shared by runtime read projections. */
export interface MarkingDecl {
  readonly id: string
  readonly label: string
  readonly severity: "low" | "moderate" | "high" | "critical"
  readonly category: string
  readonly mask:
    | { readonly kind: "redacted" | "null" | "refuse" }
    | { readonly kind: "last-n"; readonly count: number }
    | { readonly kind: "pseudonym"; readonly subject: string }
}
export interface MarkingsDef {
  readonly _tag: "Markings"
  readonly id: string
  readonly title: string
  readonly version: string
  readonly markings: ReadonlyArray<MarkingDecl>
  readonly at?: SourceLocation
}
export function markings(meta: Omit<MarkingsDef, "_tag">): MarkingsDef {
  return { _tag: "Markings", ...meta }
}
export function lowerMarkings(def: MarkingsDef, options: EnvelopeOptions): EntityBuildResult {
  return { ok: true, artifact: envelope({ kind: "entity", artifactId: def.id, namespace: def.id.split(".")[0]!, name: def.title, version: def.version }, { entityVersion: "2.0", markings: def.markings }, options) }
}

/** Dotted lower-case shared property type name (`commerce.tax_category`). */
export const PROPERTY_TYPE_NAME = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$/
const isPropertyName = Schema.is(Schema.String.check(Schema.isPattern(PROPERTY_TYPE_NAME)))

/** Blank-value check matching Rust `c.is_whitespace() || c == '\u{FEFF}'` (Unicode White_Space + BOM). */
const BLANK_VOCABULARY_VALUE = /^[\s\u0085]*$/
const isBlankValue = Schema.is(Schema.String.check(Schema.isPattern(BLANK_VOCABULARY_VALUE)))

/** Static/pack-versioned enum vocabulary lowered to `PropertyTypeCatalogRootV2`. */
export interface VocabularyDef {
  readonly _tag: "Vocabulary"
  readonly name: string
  readonly title: string
  readonly version: string
  readonly values: ReadonlyArray<string>
  readonly description?: string
  readonly at?: SourceLocation
}

export function vocabulary(meta: Omit<VocabularyDef, "_tag">): VocabularyDef {
  return located({ _tag: "Vocabulary" as const, ...meta, values: [...meta.values] }, meta.at)
}

export function lowerVocabulary(def: VocabularyDef, options: EnvelopeOptions): EntityBuildResult {
  const diagnostics = new Diagnostics()
  if (!isPropertyName(def.name)) {
    diagnostics.report("NORN-FLOW-LITERAL", `vocabulary name ${JSON.stringify(def.name)} must be dotted lower-case segments (commerce.tax_category)`, def.at)
  }
  if (def.values.length === 0) {
    diagnostics.report("NORN-FLOW-LITERAL", `vocabulary ${JSON.stringify(def.name)} must declare at least one value`, def.at)
  }
  const seen = new Set<string>()
  for (const value of def.values) {
    if (isBlankValue(value)) {
      diagnostics.report("NORN-FLOW-LITERAL", `vocabulary ${JSON.stringify(def.name)} cannot contain a blank value`, def.at)
    } else if (seen.has(value)) {
      diagnostics.report("NORN-FLOW-LITERAL", `vocabulary ${JSON.stringify(def.name)} declares duplicate value ${JSON.stringify(value)}`, def.at)
    } else {
      seen.add(value)
    }
  }
  if (!diagnostics.empty) return { ok: false, diagnostics: diagnostics.items }
  const namespace = def.name.slice(0, def.name.lastIndexOf("."))
  const propertyType = {
    name: def.name,
    description: def.description,
    type: { kind: "enum", values: def.values.map((value) => ({ value })) },
  }
  return {
    ok: true,
    artifact: envelope(
      { kind: "entity", artifactId: `${def.name}.entity`, namespace, name: def.title, version: def.version },
      { entityVersion: "2.0", propertyTypes: [propertyType] },
      options,
    ),
  }
}
