import { Effect, Option, Result, Schema } from "effect"
import type { RowCount } from "../v2/brand.ts"
import type { Refusal } from "../v2/hooks.ts"
import type { NornTransport } from "./http.ts"
import type { ActionCaller, ViewRead } from "./index.ts"
import { clientRefusal, decodeRefusal, field } from "./wire.ts"

type CountKey<Row> = { [K in keyof Row]: Row[K] extends RowCount<string> ? K : never }[keyof Row] & string
type PeriodKey<Row> = { [K in keyof Row]: Row[K] extends number ? K : never }[keyof Row] & string

export type CapacityGoal<Row, Key extends CountKey<Row> = CountKey<Row>> = {
  readonly target?: { readonly actionId: string; readonly ids: Readonly<Record<string, string>>; readonly input: string }
  readonly count: Key
  readonly population: Row[Key] extends RowCount<infer T> ? T : never
  readonly period: Exclude<PeriodKey<Row>, CountKey<Row>>
  readonly advance?: boolean
  readonly recourse?: ReadonlyArray<{ readonly after: number; readonly atLeast: number; readonly units: ReadonlyArray<number> } | null>
  readonly through: number
  readonly horizon: number
  readonly historyBlocks: number
  readonly maxMae: number
  readonly minCoverageBps: number
  readonly capacityPerUnit: number
  readonly unitCost: number
  readonly changeCost: number
  readonly maxCost: number
  readonly current: ReadonlyArray<number>
  readonly committed: ReadonlyArray<number | null>
  readonly alternatives: ReadonlyArray<ReadonlyArray<number>>
}

export function capacitySchedules<Id extends string, In, Out>(
  action: ActionCaller<Id, In, Out>,
  input: keyof (In extends { readonly input: infer Fields } ? Fields : never) & string,
  current: ReadonlyArray<number>, committed: ReadonlyArray<number | null>, maxChange: number,
): ReadonlyArray<ReadonlyArray<number>> {
  return Result.getOrThrowWith(Result.gen(function* () {
    const field = action.input[input]
    if (action.reviewSubject !== undefined || field?.kind !== "int" || current.length < 1 || current.length > 64 ||
        current.length !== committed.length || !Number.isSafeInteger(maxChange) || maxChange < 0 || maxChange > 65535)
      return yield* Result.fail(new RangeError("Expected a bounded integer action and a matching capacity window"))
    let plans: number[][] = [[]]
    for (const [step, units] of current.entries()) {
      const pin = committed[step]
      if (!Number.isSafeInteger(units) || units < 0 || units > 65535 || pin === undefined || (pin !== null && !Number.isSafeInteger(pin)))
        return yield* Result.fail(new RangeError("Invalid capacity or commitment"))
      const lo = Math.max(0, Number(field.lo), units - maxChange, pin ?? 0)
      const hi = Math.min(65535, Number(field.hi), units + maxChange, pin ?? 65535)
      if (!Number.isSafeInteger(lo) || !Number.isSafeInteger(hi) || lo > hi || plans.length * (hi - lo + 1) > 256)
        return yield* Result.fail(new RangeError("Capacity bounds are infeasible or exceed 256 schedules"))
      plans = plans.flatMap(prefix => Array.from({ length: hi - lo + 1 }, (_, i) => [...prefix, lo + i]))
    }
    return plans
  }), error => error)
}

const Counts = Schema.Array(Schema.Natural)
const Marks = Schema.Record(Schema.String, Schema.Array(Schema.String))
const Validation = Schema.Struct({
  predictions: Schema.Natural, absoluteError: Schema.Natural,
  seasonalNaiveError: Schema.Natural, insideP10P90: Schema.Natural,
})
const Forecast = Schema.Struct({
  evidenceDigest: Schema.String,
  through: Schema.Int,
  paths: Schema.Array(Counts),
  p10: Counts, p50: Counts, p90: Counts,
  validation: Validation,
  byStep: Schema.Array(Validation),
  frontier: Schema.Array(Schema.Struct({
    index: Schema.Natural, cost: Schema.Natural, changes: Schema.Natural,
    uncovered: Schema.Natural, worstShortfall: Schema.Natural, coveredPaths: Schema.Natural,
  })),
  feasible: Schema.Natural,
  blocker: Schema.NullOr(Schema.Literals(["unqualified_forecast", "no_feasible_plan"])),
})
const Certificate = Schema.Struct({
  format: Schema.Literal("norn.capacity/1"),
  certificateId: Schema.String, scope: Schema.String, seriesId: Schema.String, actor: Schema.String,
  model: Schema.Literal("seasonal-block-v1"),
  snapshotVersion: Schema.String, viewId: Schema.String, population: Schema.String,
  fieldMarkings: Marks, revealPurposes: Marks,
  blocker: Schema.NullOr(Schema.Literals(["anticipatory_plan", "invalid_goal", "population_mismatch", "invalid_grain",
    "incomplete_history", "ambiguous_period", "invalid_observation"])),
  forecast: Schema.NullOr(Forecast),
})

export type DecisionCertificate = typeof Certificate.Type
export type DecisionResult = { readonly ok: true; readonly certificate: DecisionCertificate }
  | { readonly ok: false; readonly refusal: Refusal }

const refused = (code: string): DecisionResult => ({ ok: false, refusal: clientRefusal(code, "No current decision is available.") })

export function planCapacity<Row>(transport: NornTransport, view: ViewRead<string, Row>, goal: CapacityGoal<NoInfer<Row>>): Promise<DecisionResult> {
  return Effect.runPromise(Effect.gen(function* () {
    const request = transport.decision
    if (!request) return refused("decision.unsupported")
    if (view.rowCounts[goal.count] !== goal.population) return refused("decision.population_mismatch")
    const response = yield* Effect.result(Effect.tryPromise(() => request(view.viewId, goal)))
    if (Result.isFailure(response)) return refused("decision.unavailable")
    const raw = response.success
    if (field(raw, "refusal") !== undefined) return { ok: false as const, refusal: decodeRefusal(field(raw, "refusal")) }
    const decoded = Option.getOrNull(Schema.decodeUnknownOption(Certificate)(raw))
    if (decoded === null || !decoded.actor || !/^[0-9a-f]{64}$/u.test(decoded.seriesId) ||
      !/^[0-9a-f]{64}$/u.test(decoded.certificateId) || !decoded.scope || decoded.viewId !== view.viewId || decoded.population !== goal.population ||
      !/^\d+$/u.test(decoded.snapshotVersion) || (decoded.blocker === null) !== (decoded.forecast !== null))
      return refused("decision.malformed")
    const f = decoded.forecast
    if (f && ((goal.advance ? f.through < goal.through : f.through !== goal.through) || !/^[0-9a-f]{64}$/u.test(f.evidenceDigest) ||
      f.byStep.length !== goal.horizon || f.byStep.some(step =>
        step.predictions !== goal.historyBlocks - 3 || step.insideP10P90 > step.predictions ||
        (f.blocker === null && (step.absoluteError > goal.maxMae * step.predictions || step.absoluteError > step.seasonalNaiveError))) ||
      f.paths.length !== goal.historyBlocks || [f.p10, f.p50, f.p90, ...f.paths].some(row => row.length !== goal.horizon) ||
      (f.blocker === null) !== (f.frontier.length > 0) || f.feasible < f.frontier.length || f.feasible > goal.alternatives.length ||
      f.frontier.some(a => a.index >= goal.alternatives.length || a.cost > goal.maxCost || a.coveredPaths > f.paths.length ||
        a.coveredPaths * 10000 < goal.minCoverageBps * f.paths.length))) return refused("decision.malformed")
    return { ok: true as const, certificate: decoded }
  }))
}

export function watchCapacity<Row>(
  transport: NornTransport, view: ViewRead<string, Row>, goal: CapacityGoal<NoInfer<Row>>,
  receive: (result: DecisionResult) => void, invalidate: () => void,
): () => void {
  let active = true
  let revision = 0
  const clear = (code: string) => {
    if (!active) return
    const expected = ++revision
    invalidate()
    if (active && expected === revision) receive(refused(code))
    return expected
  }
  if (!transport.watchView) {
    clear("decision.unsupported")
    return () => { active = false }
  }
  const stop = transport.watchView(view.viewId, () => {
    if (!active) return
    const expected = clear("decision.refreshing")
    if (!active || expected !== revision) return
    Effect.runFork(Effect.map(Effect.promise(() => planCapacity(transport, view, goal)), result => {
      if (active && expected === revision) receive(result)
    }))
  }, () => clear("decision.stale"))
  return () => {
    if (!active) return
    active = false
    invalidate()
    stop()
  }
}
