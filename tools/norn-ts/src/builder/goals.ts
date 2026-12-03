/**
 * Typed authoring builders for L1 `goals` and lexicographic multi-objective
 * optimization programs (`#48`).
 *
 * Non-compensatory safety/harm floors (`constitutional_hard`, `safety_harm_floor`)
 * are enforced at the TypeScript type level: `nonCompensatory` must be `true`,
 * preventing callers from accidentally monetizing patient/human safety into a
 * lower-tier dollar objective.
 */
import type { Json } from "../canonical.ts"

/** Preemptive lexicographic priority tier (lower rank strictly dominates). */
export type PriorityTier =
  | "constitutional_hard"
  | "safety_harm_floor"
  | "legal_normative"
  | "strategic_mission"
  | "operational_target"

/** Tiers whose constraints are non-compensatory by construction. */
export type HardNonCompensatoryTier = "constitutional_hard" | "safety_harm_floor"

/** Tiers that may declare soft/compensable constraints when appropriate. */
export type SoftPriorityTier = Exclude<PriorityTier, HardNonCompensatoryTier>

export type OptimizationDirection = "maximize" | "minimize" | "satisfy_band" | "achieve_threshold"

export type ContributionEffect = "supports" | "hurts" | "refines" | "conflicts_with" | "trades_off_against"

export interface GoalDecl {
  readonly _tag: "Goal"
  readonly id: string
  readonly title: string
  readonly scopeOwner: string
  readonly priorityTier: PriorityTier
  readonly parentGoalId?: string
}

export interface GoalObjectiveDecl {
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

/**
 * Compile-time safety invariant: constitutional and safety/harm floor
 * constraints MUST set `nonCompensatory: true`.
 */
export type GoalConstraintDecl =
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

export interface GoalContributionDecl {
  readonly _tag: "GoalContribution"
  readonly id: string
  readonly sourceGoalId: string
  readonly targetGoalId: string
  readonly effect: ContributionEffect
}

export interface GoalProgramDef {
  readonly _tag: "GoalProgram"
  readonly goals: ReadonlyArray<GoalDecl>
  readonly objectives: ReadonlyArray<GoalObjectiveDecl>
  readonly constraints: ReadonlyArray<GoalConstraintDecl>
  readonly contributions: ReadonlyArray<GoalContributionDecl>
}

export const goal = (def: Omit<GoalDecl, "_tag">): GoalDecl => ({ _tag: "Goal", ...def })

export const objective = (def: Omit<GoalObjectiveDecl, "_tag">): GoalObjectiveDecl => ({
  _tag: "GoalObjective",
  ...def,
})

export function constraint(
  def:
    | (GoalConstraintBase & { readonly priorityTier: HardNonCompensatoryTier; readonly nonCompensatory: true })
    | (GoalConstraintBase & { readonly priorityTier: SoftPriorityTier; readonly nonCompensatory: boolean }),
): GoalConstraintDecl {
  const raw = def as GoalConstraintBase & { readonly priorityTier: PriorityTier; readonly nonCompensatory: boolean }
  if ((raw.priorityTier === "constitutional_hard" || raw.priorityTier === "safety_harm_floor") && !raw.nonCompensatory) {
    throw new Error(`constraint ${raw.id} at tier ${raw.priorityTier} must be nonCompensatory: true`)
  }
  return { _tag: "GoalConstraint", ...def } as GoalConstraintDecl
}

export const contribution = (def: Omit<GoalContributionDecl, "_tag">): GoalContributionDecl => ({
  _tag: "GoalContribution",
  ...def,
})

export const goalProgram = (def: Omit<GoalProgramDef, "_tag">): GoalProgramDef => ({
  _tag: "GoalProgram",
  ...def,
})

/** Lower a typed `GoalProgramDef` to deterministic canonical JSON IR. */
export function lowerGoalProgram(def: GoalProgramDef): Json {
  const goalTiers: Record<string, PriorityTier> = {}
  for (const g of def.goals) goalTiers[g.id] = g.priorityTier
  return {
    goalTiers,
    objectives: def.objectives.map(({ _tag: _, ...rest }) => ({ ...rest, weight: rest.weight ?? 1 })),
    constraints: def.constraints.map(({ _tag: _, ...rest }) => ({ ...rest })),
    contributions: def.contributions.map(({ _tag: _, ...rest }) => ({ ...rest })),
  } as unknown as Json
}
