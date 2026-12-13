/**
 * Typed authoring builders for L1 `goals` and lexicographic multi-objective
 * optimization programs (`#48`).
 *
 * Non-compensatory safety/harm floors (`constitutional_hard`, `safety_harm_floor`)
 * are enforced at the TypeScript type level: `nonCompensatory` must be `true`,
 * preventing callers from accidentally monetizing patient/human safety into a
 * lower-tier dollar objective.
 */
import { Data, Effect } from "effect"
import type { Json } from "../canonical.ts"

export class GoalSpecError extends Data.TaggedError("GoalSpecError")<{ readonly message: string }> {}
const refuse = (message: string): Effect.Effect<never, GoalSpecError> => Effect.fail(new GoalSpecError({ message }))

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

export interface GoalProgramDef<C extends GoalConstraintDecl = GoalConstraintDecl> {
  readonly _tag: "GoalProgram"
  readonly goals: ReadonlyArray<GoalDecl>
  readonly objectives: ReadonlyArray<GoalObjectiveDecl>
  readonly constraints: ReadonlyArray<C>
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
    | (GoalConstraintBase & { readonly priorityTier: "legal_normative"; readonly nonCompensatory: boolean }),
): GoalConstraintRecordDecl
export function constraint(
  def:
    | (GoalConstraintBase & { readonly priorityTier: HardNonCompensatoryTier; readonly nonCompensatory: true })
    | (GoalConstraintBase & { readonly priorityTier: SoftPriorityTier; readonly nonCompensatory: boolean }),
): GoalConstraintDecl
export function constraint(
  def:
    | (GoalConstraintBase & { readonly priorityTier: HardNonCompensatoryTier; readonly nonCompensatory: true })
    | (GoalConstraintBase & { readonly priorityTier: SoftPriorityTier; readonly nonCompensatory: boolean }),
): GoalConstraintDecl {
  return Effect.runSync(checkConstraint(def))
}

export function checkConstraint(
  def:
    | (GoalConstraintBase & { readonly priorityTier: HardNonCompensatoryTier; readonly nonCompensatory: true })
    | (GoalConstraintBase & { readonly priorityTier: SoftPriorityTier; readonly nonCompensatory: boolean }),
): Effect.Effect<GoalConstraintDecl, GoalSpecError> {
  const raw = def as GoalConstraintBase & { readonly priorityTier: PriorityTier; readonly nonCompensatory: boolean }
  return (raw.priorityTier === "constitutional_hard" || raw.priorityTier === "safety_harm_floor") && !raw.nonCompensatory
    ? refuse(`constraint ${raw.id} at tier ${raw.priorityTier} must be nonCompensatory: true`)
    : Effect.succeed({ _tag: "GoalConstraint", ...def } as GoalConstraintDecl)
}

export const contribution = (def: Omit<GoalContributionDecl, "_tag">): GoalContributionDecl => ({
  _tag: "GoalContribution",
  ...def,
})

export const goalProgram = <C extends GoalConstraintDecl = GoalConstraintDecl>(
  def: Omit<GoalProgramDef<C>, "_tag">,
): GoalProgramDef<C> => ({
  _tag: "GoalProgram",
  ...def,
})

export type ConstraintRecordPriorityTier = "constitutional_hard" | "safety_harm_floor" | "legal_normative"

export type GoalConstraintRecordDecl =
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

export type GoalRecordProgramDef = GoalProgramDef<GoalConstraintRecordDecl>

export type GoalRecordTuple = readonly [
  "goals.Goal" | "goals.Objective" | "goals.Constraint" | "goals.Contribution",
  Json,
]

const CONSTRAINT_RECORD_TIERS = new Set<string>(["constitutional_hard", "safety_harm_floor", "legal_normative"])

/**
 * Lower a typed `GoalProgramDef` to deterministic `GoalProgramInput` JSON for
 * `norn_projections::GoalProgramInput::from_lowered_json`.
 *
 * Note: this returns a goal-program projection input object, NOT an array of
 * artifact envelopes for `norn check --artifacts`. Use `lowerGoalProgramToRecords`
 * to project into shipped `goals.*` entity record payloads.
 */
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

/**
 * Lower a typed `GoalProgramDef` to shipped-schema `goals.*` entity record
 * tuples (`[entityKind, payload]`) accepted directly by
 * `norn_projections::GoalProgramInput::from_goal_records` and aligned with
 * `goals.Goal`, `goals.Objective`, `goals.Constraint`, and `goals.Contribution`.
 */
export function lowerGoalProgramToRecords(def: GoalRecordProgramDef): ReadonlyArray<GoalRecordTuple> {
  return Effect.runSync(checkGoalProgramRecords(def))
}

export function checkGoalProgramRecords(def: GoalRecordProgramDef): Effect.Effect<ReadonlyArray<GoalRecordTuple>, GoalSpecError> {
  return Effect.gen(function* () {
  const records: Array<GoalRecordTuple> = []
  for (const g of def.goals) {
    records.push([
      "goals.Goal",
      {
        id: g.id,
        name: g.title,
        priority_tier: g.priorityTier,
        scope_owner: g.scopeOwner,
        status: "active",
        ...(g.parentGoalId !== undefined ? { parent: g.parentGoalId } : {}),
      } as unknown as Json,
    ])
  }
  for (const o of def.objectives) {
    records.push([
      "goals.Objective",
      {
        id: o.id,
        name: o.id,
        goal: o.goalId,
        scope_owner: o.scopeOwner,
        metric_expr: o.metricExpr,
        direction: o.direction,
        priority_tier: o.priorityTier,
        target_value: o.targetValue ?? null,
        lower_bound: o.lowerBound ?? null,
        upper_bound: o.upperBound ?? null,
        unit_code: o.unitCode ?? null,
        weight: o.weight ?? 1,
        epsilon_tolerance: o.epsilonTolerance ?? null,
      } as unknown as Json,
    ])
  }
  for (const c of def.constraints) {
    if (!CONSTRAINT_RECORD_TIERS.has(c.priorityTier)) {
      return yield* refuse(
        `constraint ${c.id} tier "${c.priorityTier}" is not supported by shipped goals.Constraint entity records (allowed: constitutional_hard, safety_harm_floor, legal_normative)`,
      )
    }
    records.push([
      "goals.Constraint",
      {
        id: c.id,
        name: c.id,
        goal: c.goalId,
        scope_owner: c.scopeOwner,
        metric_expr: c.metricExpr ?? null,
        predicate_expr: c.predicateExpr,
        priority_tier: c.priorityTier,
        non_compensatory: c.nonCompensatory,
        lower_bound: c.lowerBound ?? null,
        upper_bound: c.upperBound ?? null,
        unit_code: c.unitCode ?? null,
        source_artifact_id: c.sourceArtifactId,
        rationale: c.sourceArtifactId,
      } as unknown as Json,
    ])
  }
  for (const k of def.contributions) {
    records.push([
      "goals.Contribution",
      {
        id: k.id,
        source_goal: k.sourceGoalId,
        target_goal: k.targetGoalId,
        effect: k.effect,
        rationale: null,
      } as unknown as Json,
    ])
  }
  return records
  })
}
