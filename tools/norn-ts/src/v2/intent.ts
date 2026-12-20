import type { DomainDef, DomainLaw, ObjectDef } from "./define.ts"
import type { MetricSelection, ViewDef } from "./view.ts"

export type HardTier = "constitutional_hard" | "safety_harm_floor" | "legal_normative"
export type PriorityTier = HardTier | "strategic_mission" | "operational_target"

/** Required fields: `kind`, `id`, `name`, `scopeOwner`, `priorityTier`. Optional fields: `parent`. */
export interface GoalDef<Id extends string = string> {
  readonly kind: "goals.Goal"
  readonly id: Id
  readonly name: string
  readonly scopeOwner: string
  readonly priorityTier: PriorityTier
  readonly parent?: GoalDef
}

type LawRef = (Pick<DomainLaw, "kind" | "id" | "on"> & { readonly inherited?: never })
  | { readonly on: ObjectDef; readonly inherited: `${string}.${string}`; readonly kind?: never; readonly id?: never }

/** Required fields: `kind`, `id`, `name`, `goal`, `law`, `priorityTier`, `rationale`. */
export interface ConstraintDef<Id extends string = string, G extends GoalDef = GoalDef, L extends LawRef = LawRef> {
  readonly kind: "goals.Constraint"
  readonly id: Id
  readonly name: string
  readonly goal: G
  readonly law: L
  readonly priorityTier: HardTier
  readonly rationale: string
}

type MetricView = Pick<ViewDef, "kind" | "viewId" | "from" | "select">

type Target =
  | { readonly direction: "maximize" | "minimize"; readonly lowerBound?: never; readonly upperBound?: never; readonly targetValue?: never }
  | { readonly direction: "achieve_threshold"; readonly targetValue: number; readonly lowerBound?: never; readonly upperBound?: never }
  | { readonly direction: "satisfy_band"; readonly lowerBound: number; readonly upperBound: number; readonly targetValue?: never }

type ObjectiveSpec<Id extends string, G extends GoalDef, V extends MetricView> = Target & MetricSelection<V["from"], V["select"]> & {
  readonly id: Id
  readonly name: string
  readonly goal: G
  readonly view: V
  readonly priorityTier: PriorityTier
}

export type ObjectiveDef<Id extends string, G extends GoalDef, V extends MetricView> = ObjectiveSpec<Id, G, V> & {
  readonly kind: "goals.Objective"
}

export const goal = <const NS extends string, const Id extends string>(
  domain: DomainDef<NS>,
  spec: Omit<GoalDef<Id>, "kind">,
): GoalDef<`${NS}.${Id}`> => ({ ...spec, kind: "goals.Goal", id: `${domain.namespace}.${spec.id}` })

export const constraint = <const NS extends string, const Id extends string, const G extends GoalDef, const L extends LawRef>(
  domain: DomainDef<NS>,
  spec: Omit<ConstraintDef<Id, G, L>, "kind">,
): ConstraintDef<`${NS}.${Id}`, G, L> => ({ ...spec, kind: "goals.Constraint", id: `${domain.namespace}.${spec.id}` })

export const objective = <const NS extends string, const Id extends string, const G extends GoalDef, const V extends MetricView>(
  domain: DomainDef<NS>,
  spec: ObjectiveSpec<Id, G, V>,
): ObjectiveDef<`${NS}.${Id}`, G, V> => ({ ...spec, kind: "goals.Objective", id: `${domain.namespace}.${spec.id}` })
