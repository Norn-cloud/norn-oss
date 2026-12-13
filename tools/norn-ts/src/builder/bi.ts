/**
 * Typed Beta-vision BI, Forecasting, Scenario, and KPI-to-Optimization
 * authoring builders (`#48`).
 *
 * Bridges Norn's semantic BI layer (`Q` questions/metrics + dashboards) with
 * forecasting specs, what-if scenario levers, and the Ring-0 lexicographic
 * multi-objective optimization compiler (`G`). Pure declarative IR, zero IO.
 */
import { Data, Effect } from "effect"
import type { Json } from "../canonical.ts"
import {
  type GoalObjectiveDecl,
  type OptimizationDirection,
  type PriorityTier,
  objective,
} from "./goals.ts"

export type TimeGrain = "hour" | "day" | "week" | "month" | "quarter" | "year"

export interface KpiDef {
  readonly _tag: "Kpi"
  readonly id: string
  readonly title: string
  readonly questionId: string
  readonly metricExpr: string
  readonly unitCode: string
  readonly grain: TimeGrain
  readonly dimensions?: ReadonlyArray<string>
  readonly warningThreshold?: number
  readonly criticalThreshold?: number
}

export interface ForecastDef {
  readonly _tag: "Forecast"
  readonly id: string
  readonly targetKpiId: string
  readonly horizonSteps: number
  readonly grain: TimeGrain
  readonly quantiles: ReadonlyArray<number>
  readonly driverMetricExprs?: ReadonlyArray<string>
  readonly backtestWindows?: number
}

export interface ScenarioLeverDef {
  readonly variableExpr: string
  readonly unitCode: string
  readonly minValue: number
  readonly maxValue: number
  readonly baselineValue: number
}

export interface ScenarioDef {
  readonly _tag: "Scenario"
  readonly id: string
  readonly title: string
  readonly goalProgramId: string
  readonly levers: ReadonlyArray<ScenarioLeverDef>
  readonly trackedKpiIds: ReadonlyArray<string>
}

export const kpi = (def: Omit<KpiDef, "_tag">): KpiDef => ({ _tag: "Kpi", ...def })

export class ForecastSpecError extends Data.TaggedError("ForecastSpecError")<{ readonly message: string }> {}

export const checkForecast = (def: Omit<ForecastDef, "_tag">): Effect.Effect<ForecastDef, ForecastSpecError> =>
  def.horizonSteps <= 0
    ? Effect.fail(new ForecastSpecError({ message: `forecast ${def.id} requires horizonSteps > 0` }))
    : Effect.succeed({ _tag: "Forecast", ...def })

export const forecast = (def: Omit<ForecastDef, "_tag">): ForecastDef => Effect.runSync(checkForecast(def))

export const scenario = (def: Omit<ScenarioDef, "_tag">): ScenarioDef => ({ _tag: "Scenario", ...def })

/** Promote a typed BI KPI directly into a lexicographic optimization objective. */
export function kpiToObjective(
  source: KpiDef,
  options: {
    readonly id: string
    readonly goalId: string
    readonly scopeOwner: string
    readonly direction: OptimizationDirection
    readonly priorityTier: PriorityTier
    readonly targetValue?: number
    readonly weight?: number
  },
): GoalObjectiveDecl {
  return objective({
    id: options.id,
    goalId: options.goalId,
    scopeOwner: options.scopeOwner,
    metricExpr: source.metricExpr,
    direction: options.direction,
    priorityTier: options.priorityTier,
    unitCode: source.unitCode,
    ...(options.targetValue === undefined ? {} : { targetValue: options.targetValue }),
    ...(options.weight === undefined ? {} : { weight: options.weight }),
  })
}

export const lowerBiSpec = (spec: {
  readonly kpis: ReadonlyArray<KpiDef>
  readonly forecasts: ReadonlyArray<ForecastDef>
  readonly scenarios: ReadonlyArray<ScenarioDef>
}): Json => ({
  biVersion: "0.1",
  kpis: spec.kpis.map(({ _tag: _, ...rest }) => rest),
  forecasts: spec.forecasts.map(({ _tag: _, ...rest }) => rest),
  scenarios: spec.scenarios.map(({ _tag: _, ...rest }) => rest),
}) as unknown as Json
