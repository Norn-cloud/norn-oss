import type { DomainDef, DomainLaw } from "./define.ts"
import type { NumericAggregate, ViewDef } from "./view.ts"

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

type LawRef = Pick<DomainLaw, "kind" | "id" | "on">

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
type MetricColumn<V extends MetricView> = {
  [K in keyof V["select"]]: V["select"][K] extends NumericAggregate<V["from"]> ? K : never
}[keyof V["select"]] & string

type Target =
  | { readonly direction: "maximize" | "minimize"; readonly lowerBound?: never; readonly upperBound?: never; readonly targetValue?: never }
  | { readonly direction: "achieve_threshold"; readonly targetValue: number; readonly lowerBound?: never; readonly upperBound?: never }
  | { readonly direction: "satisfy_band"; readonly lowerBound: number; readonly upperBound: number; readonly targetValue?: never }

export type ObjectiveDef<Id extends string, G extends GoalDef, V extends MetricView> = Target & {
  readonly kind: "goals.Objective"
  readonly id: Id
  readonly name: string
  readonly goal: G
  readonly view: V
  readonly column: MetricColumn<V>
  readonly priorityTier: PriorityTier
  readonly unitCode: string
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
  spec: Omit<ObjectiveDef<Id, G, V>, "kind" | keyof Target> & Target,
): ObjectiveDef<`${NS}.${Id}`, G, V> => ({ ...spec, kind: "goals.Objective", id: `${domain.namespace}.${spec.id}` })
