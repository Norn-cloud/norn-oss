import type { DecimalString, QualifiedId } from "./brand.ts"
import type { DomainDef, DomainLaw } from "./define.ts"
import type { MeasuredColumn, ViewDef } from "./view.ts"

type GoalView = Pick<ViewDef, "kind" | "viewId" | "from" | "select"> & { readonly groupBy: readonly [] }
type GoalLaw = Pick<DomainLaw, "kind" | "id" | "on">

/** Required fields: `view`, `column`, `unit`, `per`, `direction`, `weight`, `minWeight`, `maxWeight`. */
export type GoalObjective<V extends GoalView = GoalView> = MeasuredColumn<V["from"], V["select"]> & {
  readonly view: V
  readonly per: DecimalString
  readonly direction: "min" | "max"
  readonly weight: number
  readonly minWeight: number
  readonly maxWeight: number
}

/** Required fields: `kind`, `goalId`, `constraints`, `objectives`, `access`. */
export interface GoalDef<Id extends string = string, O = unknown> {
  readonly kind: "goal"
  readonly goalId: Id
  readonly constraints: ReadonlyArray<GoalLaw>
  readonly objectives: O
  readonly access: QualifiedId | null
}

export const goal = <
  const NS extends string,
  const Id extends string,
  const V extends Readonly<Record<string, GoalView>>,
>(
  domain: DomainDef<NS>,
  spec: {
    readonly id: Id
    readonly constraints?: ReadonlyArray<GoalLaw>
    readonly objectives: { readonly [K in keyof V]: GoalObjective<V[K]> }
    readonly access?: QualifiedId
  },
): GoalDef<`${NS}.${Id}`, { readonly [K in keyof V]: GoalObjective<V[K]> }> => ({
  kind: "goal",
  goalId: `${domain.namespace}.${spec.id}`,
  constraints: spec.constraints ?? [],
  objectives: spec.objectives,
  access: spec.access ?? null,
})
