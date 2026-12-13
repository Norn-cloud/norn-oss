import type { Json } from "../canonical.ts"
import type { CoreWireProgram } from "./core-program.ts"
import type { ScopeDimension } from "./access.ts"
import { type BuildDiagnostic, Diagnostics, type SourceLocation, located } from "./diagnostics.ts"
import { type EnvelopeOptions, type DependencyPin, envelope, pinnedDependencies } from "./envelope.ts"
import type { ObjectSchema } from "./schema.ts"
import type { Localized } from "./labels.ts"

export type RuleContract = "decide" | "sub_decision"
export type DecisionDependencyPin = DependencyPin

/** A committed ledger event that triggers a `decide` rule. */
export type RuleTrigger =
  | { readonly on: "transitioned"; readonly objectType: string; readonly transition: string }
  | { readonly on: "created"; readonly objectType: string }
  | { readonly on: "deleted"; readonly objectType: string }
  | { readonly on: "observed"; readonly source: string }

/** A date or timestamp window shared by predicate slices and action aggregates. */
export interface PredicateWindow {
  readonly property: string
  readonly start: string
  readonly end: string
  readonly startInclusive: boolean
  readonly endInclusive: boolean
}

export interface SliceDecl {
  readonly name: string
  readonly objectType: string
  readonly key:
    | "triggerObject"
    | { readonly property: { readonly from: string; readonly property: string } }
    | { readonly link: { readonly from: string; readonly link: string } }
    | { readonly parameter: { readonly from: string; readonly settingKey: string; readonly effectiveAt: string; readonly precedence: ReadonlyArray<EnvelopeOptions["scope"]>; readonly defaultFrom?: string } }
    | { readonly predicate: { readonly filter?: Readonly<Record<string, string>>; readonly window?: PredicateWindow; readonly maxItems?: number } }
  readonly optional?: boolean
}

/** A decision-table row whose present cells are unboxed typed CorePrograms (wildcard = absent input cell). */
export interface JdmTableRow {
  readonly _id: string
  readonly _description?: string
  readonly [columnId: string]: string | CoreWireProgram | undefined
}

/** One `key = value` assignment of an expression node. */
export interface JdmExpression {
  readonly id: string
  readonly key: string
  readonly value: CoreWireProgram
}

/** One switch branch whose condition is a boolean CoreProgram. */
export interface JdmSwitchStatement {
  readonly id: string
  readonly condition: CoreWireProgram
  readonly isDefault?: boolean
}

/** Ordered fold specification with an unboxed typed CoreProgram `initial`. */
export interface JdmOrderedFold {
  readonly semanticsVersion: "1.0"
  readonly order: ReadonlyArray<{ readonly property: string; readonly kind: "string" | "integer" | "decimal" | "date" | "timestamp" }>
  readonly identity: string
  readonly itemSchema: Json
  readonly accumulatorSchema: Json
  readonly initial: CoreWireProgram
  readonly maxItems: number
  readonly maxAccumulatorBytes: number
  readonly arithmetic: { readonly scale: number; readonly rounding: string }
}

/** A JDM decision graph (`application/vnd.gorules.decision`) with typed CoreProgram expressions. */
export interface JdmGraph {
  readonly contentType?: string
  readonly nodes: ReadonlyArray<Json>
  readonly edges: ReadonlyArray<Json>
  readonly imports?: ReadonlyArray<string>
  readonly settings?: Json
}

export const JDM_CONTENT_TYPE = "application/vnd.gorules.decision"

export interface PrincipalInputDecl {
  readonly name: string
  readonly kind:
    | { readonly holdsRole: { readonly role: string; readonly at: "resource" | ReadonlyArray<ScopeDimension> } }
    | { readonly roleProfile: { readonly profile: string } }
    | { readonly attribute: { readonly name: string } }
}

export interface DecisionDef extends Localized {
  readonly _tag: "Decision"
  /** `ruleId`. */
  readonly id: string
  /** The artifact id; defaults to `<id>.rule`. */
  readonly artifactId?: string
  readonly title: string
  readonly version: string
  readonly contract: RuleContract
  /** Required RuleIR v2 helper decisions, pinned by artifact id and version. */
  readonly dependencies: ReadonlyArray<DecisionDependencyPin>
  readonly triggers: ReadonlyArray<RuleTrigger>
  readonly slice: ReadonlyArray<SliceDecl>
  /** The acting principal's attributes the decision reads; resolved by the host. */
  readonly principalInputs: ReadonlyArray<PrincipalInputDecl>
  readonly input: ObjectSchema
  readonly output: ObjectSchema
  readonly scopeRequired: ReadonlyArray<string>
  readonly graph: JdmGraph
  readonly at?: SourceLocation
}

export function decision(
  meta: Omit<DecisionDef, "_tag" | "at" | "triggers" | "slice" | "principalInputs" | "dependencies"> & {
    readonly triggers?: ReadonlyArray<RuleTrigger>
    readonly slice?: ReadonlyArray<SliceDecl>
    readonly principalInputs?: ReadonlyArray<PrincipalInputDecl>
    readonly dependencies?: ReadonlyArray<DecisionDef | DecisionDependencyPin>
    readonly at?: SourceLocation | undefined
  },
): DecisionDef {
  const { at, triggers = [], slice = [], principalInputs = [], dependencies = [], ...rest } = meta
  const pins = dependencies.map((dependency): DecisionDependencyPin => (
    "_tag" in dependency
      ? { artifactId: dependency.artifactId ?? dependency.id + ".rule", version: dependency.version }
      : { ...dependency }
  ))
  return located({ _tag: "Decision" as const, ...rest, triggers: [...triggers], slice: [...slice], principalInputs: [...principalInputs], dependencies: pins }, at)
}

export type DecisionBuildResult =
  | { readonly ok: true; readonly artifact: Json }
  | { readonly ok: false; readonly diagnostics: ReadonlyArray<BuildDiagnostic> }

const RULE_ID = /^[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+$/
const omitEmpty = <T>(list: ReadonlyArray<T>): ReadonlyArray<T> | undefined => (list.length === 0 ? undefined : list)

/** Lower one decision to its RuleIR v2 `rule` artifact. */
export function lowerDecision(def: DecisionDef, options: EnvelopeOptions): DecisionBuildResult {
  const diagnostics = new Diagnostics()
  if (!RULE_ID.test(def.id)) diagnostics.report("NORN-FLOW-LITERAL", `rule id ${JSON.stringify(def.id)} must be dotted lower-case segments (commerce.rule.credit_hold)`, def.at)
  if (!diagnostics.empty) return { ok: false, diagnostics: diagnostics.items }
  const payload = {
    ruleId: def.id,
    ruleVersion: "2.0",
    contract: def.contract,
    triggers: omitEmpty(def.triggers),
    // The canonical form omits a false `optional` (Rust `SliceDeclaration`).
    slice: omitEmpty(def.slice.map(({ optional, ...entry }) => (optional === true ? { ...entry, optional } : entry))),
    principalInputs: omitEmpty(def.principalInputs),
    inputSchema: def.input,
    outputSchema: def.output,
    scopeRequired: def.scopeRequired,
    graph: def.graph,
  }
  const artifact = envelope(
    {
      kind: "rule",
      artifactId: def.artifactId ?? `${def.id}.rule`,
      namespace: def.id.slice(0, def.id.indexOf(".")),
      name: def.title,
      version: def.version,
      dependencies: pinnedDependencies(def.dependencies,"rule"),
    },
    payload,
    options,
  )
  return { ok: true, artifact }
}
