import type { Json } from "../canonical.ts"
import { type BuildDiagnostic, Diagnostics, type SourceLocation, located } from "./diagnostics.ts"
import { type DependencyPin, type EnvelopeOptions, envelope, pinnedDependencies } from "./envelope.ts"

export type ScopeDimension = "org" | "tenant" | "workspace" | "environment" | "businessUnit"
export type CompareOp = "eq" | "ne" | "lt" | "le" | "gt" | "ge"

export interface ContextComparison {
  readonly name: string
  readonly op: CompareOp
  readonly value: boolean | number | string
}

export type ResourceCompareOp = CompareOp | "in"
export type ResourceOperand = boolean | number | string | { readonly principalAttribute: string }

export interface ResourceComparison {
  readonly name: string
  readonly op: ResourceCompareOp
  readonly value: ResourceOperand
}

/** One typed conjunct (`AccessCondition`), externally tagged. */
export type AccessCondition =
  | { readonly marking: { readonly anyOf: ReadonlyArray<string> } }
  | { readonly role: { readonly anyOf: ReadonlyArray<string> } }
  | { readonly rel: { readonly from: "resource" | "principal"; readonly role: string } }
  | { readonly context: ContextComparison }
  | { readonly resource: ResourceComparison }

export interface AccessRuleDecl {
  readonly ruleId: string
  /** ActionIR ids this rule permits. */
  readonly actions: ReadonlyArray<string>
  /** The EntityIR v2 object type of the resource. */
  readonly resourceType: string
  readonly scope: { readonly dimensions: ReadonlyArray<ScopeDimension> }
  readonly allOf?: ReadonlyArray<AccessCondition>
}

export interface PrincipalCatalogEntry {
  readonly name: string
  readonly type: "bool" | "long" | "string" | "stringSet"
  readonly source:
    | { readonly kind: "role" }
    | { readonly kind: "roleProfile"; readonly roles: ReadonlyArray<string> }
    | { readonly kind: "attribute" }
}

export interface AcknowledgeWaiverDecl {
  readonly rule: "scope_confinement" | "self_ratifiable_transitions"
  readonly subject: string
  readonly reason: string
}

export interface AccessDef {
  readonly _tag: "Access"
  /** `policyId`; the artifact is `<id>.policy` in the id's first namespace segment. */
  readonly id: string
  readonly title: string
  readonly version: string
  readonly rules: ReadonlyArray<AccessRuleDecl>
  readonly principalCatalog: ReadonlyArray<PrincipalCatalogEntry>
  readonly acknowledge?: ReadonlyArray<AcknowledgeWaiverDecl>
  readonly dependencies?: ReadonlyArray<DependencyPin>
  readonly at?: SourceLocation
}

export function access(
  meta: Omit<AccessDef, "_tag" | "at" | "principalCatalog" | "acknowledge"> & {
    readonly principalCatalog?: ReadonlyArray<PrincipalCatalogEntry>
    readonly acknowledge?: ReadonlyArray<AcknowledgeWaiverDecl>
    readonly at?: SourceLocation | undefined
  },
): AccessDef {
  const { at, rules, principalCatalog = [], acknowledge = [], ...rest } = meta
  return located(
    {
      _tag: "Access" as const,
      ...rest,
      rules: [...rules],
      principalCatalog: [...principalCatalog],
      ...(acknowledge.length > 0 ? { acknowledge: [...acknowledge] } : {}),
    },
    at,
  )
}

export type AccessBuildResult =
  | { readonly ok: true; readonly artifact: Json }
  | { readonly ok: false; readonly diagnostics: ReadonlyArray<BuildDiagnostic> }

const POLICY_ID = /^[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+$/

/** Lower one access policy to its `policy` artifact (`<id>.policy`). */
export function lowerAccess(def: AccessDef, options: EnvelopeOptions): AccessBuildResult {
  const diagnostics = new Diagnostics()
  if (!POLICY_ID.test(def.id)) diagnostics.report("NORN-FLOW-LITERAL", `policy id ${JSON.stringify(def.id)} must be dotted lower-case segments (commerce.sales_order.access)`, def.at)
  if (!diagnostics.empty) return { ok: false, diagnostics: diagnostics.items }
  const payload = {
    accessVersion: "0.1",
    policyId: def.id,
    rules: def.rules.map((r) => ({
      ruleId: r.ruleId,
      actions: r.actions,
      resourceType: r.resourceType,
      scope: { dimensions: r.scope.dimensions },
      allOf: r.allOf === undefined || r.allOf.length === 0 ? undefined : r.allOf,
    })),
    principalCatalog: def.principalCatalog.length === 0 ? undefined : def.principalCatalog,
    extensions:
      def.acknowledge && def.acknowledge.length > 0
        ? { "norn.red_team/1": { acknowledge: def.acknowledge.map((w) => ({ rule: w.rule, subject: w.subject, reason: w.reason })) } }
        : undefined,
  }
  const artifact = envelope(
    { kind: "policy", artifactId: `${def.id}.policy`, namespace: def.id.slice(0, def.id.indexOf(".")), name: def.title, version: def.version, dependencies: pinnedDependencies(def.dependencies, "entity") },
    payload,
    options,
  )
  return { ok: true, artifact }
}
