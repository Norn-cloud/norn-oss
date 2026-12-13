/**
 * Declarative `Norn.optimize` authoring builders (`#19`) lowering directly to
 * the canonical JSON wire contract consumed by `norn_projections::optimization`
 * (`solver.rs`, `cvar.rs`, `economics.rs`, `bridge.rs`).
 */
import { Data, Effect } from "effect"
import type { Json } from "../canonical.ts"
import type { HardNonCompensatoryTier, PriorityTier } from "./goals.ts"

export type VariableKind = "continuous" | "integer" | "binary"
export type ConstraintSense = "le" | "ge" | "eq"
export type ObjectiveSense = "minimize" | "maximize"
export type WireBound = number | "inf" | "-inf"

const TIER_RANK: Readonly<Record<PriorityTier, number>> = {
  constitutional_hard: 0,
  safety_harm_floor: 1,
  legal_normative: 2,
  strategic_mission: 3,
  operational_target: 4,
}

const HARD_TIERS = new Set<string>(["constitutional_hard", "safety_harm_floor"])
const PROB_SUM_TOL = 1e-6
const ZERO_SNAP_TOL = 1e-13

export interface DecisionVariableInput {
  readonly name: string
  readonly kind?: VariableKind
  readonly lower?: number
  readonly upper?: number
}

export interface LinearConstraintInput {
  readonly name: string
  readonly terms: Readonly<Record<string, number>>
  readonly sense: ConstraintSense
  readonly rhs: number
}

export interface LinearObjectiveInput {
  readonly sense: ObjectiveSense
  readonly terms: Readonly<Record<string, number>>
  readonly constant?: number
}

export interface LexicographicStageInput {
  readonly tier: PriorityTier
  readonly label: string
  readonly objective: LinearObjectiveInput
  readonly epsilonTolerance?: number
}

export interface ScenarioDrawInput {
  readonly scenarioId: string
  readonly probability: number
  readonly coefficients: Readonly<Record<string, number>>
  readonly rhs: number
}

export interface CvarConstraintInput {
  readonly name: string
  readonly alphaBps: number
  readonly maxTailLoss: number
  readonly scenarios: ReadonlyArray<ScenarioDrawInput>
}

export interface SafetyFloorOverrideInput {
  readonly tier: HardNonCompensatoryTier
  readonly enforcedValue: number
  readonly rationale: string
}

export interface DecisionEconomicsInput {
  readonly decisionId: string
  readonly falsePositiveCost?: number
  readonly falseNegativeCost?: number
  readonly underageCost?: number
  readonly overageCost?: number
  readonly safetyFloor?: SafetyFloorOverrideInput
}

export interface WireVariable {
  readonly name: string
  readonly kind: VariableKind
  readonly lower: WireBound
  readonly upper: WireBound
}

export interface WireConstraint {
  readonly name: string
  readonly sense: ConstraintSense
  readonly rhs: number
  readonly terms: Readonly<Record<string, number>>
}

export interface WireStage {
  readonly tier: PriorityTier
  readonly label: string
  readonly sense: ObjectiveSense
  readonly constant: number
  readonly epsilonTolerance: number
  readonly terms: Readonly<Record<string, number>>
}

export interface WireScenarioDraw {
  readonly scenarioId: string
  readonly probability: number
  readonly coefficients: Readonly<Record<string, number>>
  readonly rhs: number
}

export interface WireCvarConstraint {
  readonly name: string
  readonly alphaBps: number
  readonly maxTailLoss: number
  readonly scenarios: ReadonlyArray<WireScenarioDraw>
}

export type WireDecisionEconomicsPolicy =
  | {
      readonly decisionId: string
      readonly kind: "bayes_optimal_threshold"
      readonly falsePositiveCost: number
      readonly falseNegativeCost: number
      readonly threshold: number
    }
  | {
      readonly decisionId: string
      readonly kind: "newsvendor_quantile"
      readonly underageCost: number
      readonly overageCost: number
      readonly criticalFractile: number
    }
  | {
      readonly decisionId: string
      readonly kind: "lexicographic_safety_floor"
      readonly tier: HardNonCompensatoryTier
      readonly enforcedValue: number
      readonly overridesExpectedCostValue: number | null
      readonly rationale: string
    }

export interface WireOptimizationProblem {
  readonly kind: "lp" | "milp" | "lexicographic_milp"
  readonly variables: ReadonlyArray<WireVariable>
  readonly constraints: ReadonlyArray<WireConstraint>
  readonly stages: ReadonlyArray<WireStage>
  readonly cvarConstraints?: ReadonlyArray<WireCvarConstraint>
  readonly decisionEconomics?: WireDecisionEconomicsPolicy
}

export interface SingleObjectiveProgramInput {
  readonly variables: ReadonlyArray<DecisionVariableInput>
  readonly constraints: ReadonlyArray<LinearConstraintInput>
  readonly objective: LinearObjectiveInput
  readonly cvarConstraints?: ReadonlyArray<CvarConstraintInput>
  readonly decisionEconomics?: DecisionEconomicsInput
}

export interface LexicographicProgramInput {
  readonly variables: ReadonlyArray<DecisionVariableInput>
  readonly constraints: ReadonlyArray<LinearConstraintInput>
  readonly stages: ReadonlyArray<LexicographicStageInput>
  readonly cvarConstraints?: ReadonlyArray<CvarConstraintInput>
  readonly decisionEconomics?: DecisionEconomicsInput
}

/** Construct a continuous decision variable with explicit `[lower, upper]` bounds. */
export const continuous = (name: string, lower = 0, upper = Number.POSITIVE_INFINITY): DecisionVariableInput => ({
  name,
  kind: "continuous",
  lower,
  upper,
})

/** Construct an unbounded free continuous variable `(-inf, +inf)`. */
export const free = (name: string): DecisionVariableInput => ({
  name,
  kind: "continuous",
  lower: Number.NEGATIVE_INFINITY,
  upper: Number.POSITIVE_INFINITY,
})

/** Construct an integer decision variable with explicit `[lower, upper]` bounds. */
export const integer = (name: string, lower = 0, upper = Number.POSITIVE_INFINITY): DecisionVariableInput => ({
  name,
  kind: "integer",
  lower,
  upper,
})

/** Construct a binary `{0, 1}` decision variable. */
export const binary = (name: string): DecisionVariableInput => ({
  name,
  kind: "binary",
  lower: 0,
  upper: 1,
})

export const le = (name: string, terms: Readonly<Record<string, number>>, rhs: number): LinearConstraintInput => ({
  name,
  terms,
  sense: "le",
  rhs,
})

export const ge = (name: string, terms: Readonly<Record<string, number>>, rhs: number): LinearConstraintInput => ({
  name,
  terms,
  sense: "ge",
  rhs,
})

export const eq = (name: string, terms: Readonly<Record<string, number>>, rhs: number): LinearConstraintInput => ({
  name,
  terms,
  sense: "eq",
  rhs,
})

export const minimize = (terms: Readonly<Record<string, number>>, constant = 0): LinearObjectiveInput => ({
  sense: "minimize",
  terms,
  constant,
})

export const maximize = (terms: Readonly<Record<string, number>>, constant = 0): LinearObjectiveInput => ({
  sense: "maximize",
  terms,
  constant,
})

function normalizeFloat(value: number): number {
  return Math.abs(value) <= ZERO_SNAP_TOL ? 0 : value
}

export class OptimizationSpecError extends Data.TaggedError("OptimizationSpecError")<{ readonly message: string }> {}
type Checked<A> = Effect.Effect<A, OptimizationSpecError>
const refuse = (message: string): Checked<never> => Effect.fail(new OptimizationSpecError({ message }))

const encodeBound = (value: number, label: string): Checked<WireBound> =>
  Number.isNaN(value) ? refuse(`${label} must not be NaN`)
    : Effect.succeed(value === Number.POSITIVE_INFINITY ? "inf" : value === Number.NEGATIVE_INFINITY ? "-inf" : normalizeFloat(value))

const requireFinite = (value: number, label: string): Checked<number> =>
  Number.isFinite(value) ? Effect.succeed(normalizeFloat(value)) : refuse(`${label} must be finite, got ${value}`)

const requireNonEmpty = (value: string, label: string): Checked<string> =>
  value.trim().length === 0 ? refuse(`${label} must not be empty`) : Effect.succeed(value)

const sortedTerms = (
  terms: Readonly<Record<string, number>>,
  declaredVars: ReadonlySet<string> | null,
  context: string,
): Checked<Record<string, number>> => Effect.gen(function* () {
  const out: Record<string, number> = {}
  for (const name of Object.keys(terms).sort()) {
    const coeff = terms[name]
    if (coeff === undefined) continue
    if (declaredVars !== null && !declaredVars.has(name)) {
      return yield* refuse(`${context} references undeclared variable "${name}"`)
    }
    out[name] = yield* requireFinite(coeff, `${context}.terms["${name}"]`)
  }
  return out
})

const validateVariables = (
  inputs: ReadonlyArray<DecisionVariableInput>,
  continuousOnly: boolean,
): Checked<{ readonly wire: ReadonlyArray<WireVariable>; readonly names: ReadonlySet<string> }> => Effect.gen(function* () {
  const names = new Set<string>()
  const wire: Array<WireVariable> = []
  for (const v of inputs) {
    const name = yield* requireNonEmpty(v.name, "variable.name")
    if (names.has(name)) return yield* refuse(`duplicate decision variable "${name}"`)
    const kind: VariableKind = v.kind ?? "continuous"
    if (continuousOnly && kind !== "continuous") {
      return yield* refuse(`linearProgram variable "${name}" has kind "${kind}"; use OPT.milp instead`)
    }
    const rawLower = v.lower ?? (kind === "binary" ? 0 : 0)
    const rawUpper = v.upper ?? (kind === "binary" ? 1 : Number.POSITIVE_INFINITY)
    if (Number.isNaN(rawLower) || Number.isNaN(rawUpper)) {
      return yield* refuse(`variable "${name}" bounds must not be NaN`)
    }
    const lower = kind === "binary" ? Math.max(0, rawLower) : rawLower
    const upper = kind === "binary" ? Math.min(1, rawUpper) : rawUpper
    if (lower > upper) {
      return yield* refuse(`variable "${name}" lower bound (${lower}) exceeds upper bound (${upper})`)
    }
    names.add(name)
    wire.push({
      name,
      kind,
      lower: yield* encodeBound(lower, `variable "${name}".lower`),
      upper: yield* encodeBound(upper, `variable "${name}".upper`),
    })
  }
  wire.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
  return { wire, names }
})

const validateConstraints = (
  inputs: ReadonlyArray<LinearConstraintInput>,
  declaredVars: ReadonlySet<string>,
): Checked<ReadonlyArray<WireConstraint>> => Effect.forEach(inputs, (c) => Effect.gen(function* () {
  const name = yield* requireNonEmpty(c.name, "constraint.name")
  return {
    name,
    sense: c.sense,
    rhs: yield* requireFinite(c.rhs, `constraint "${name}".rhs`),
    terms: yield* sortedTerms(c.terms, declaredVars, `constraint "${name}"`),
  }
}))

export const checkCvarConstraint = (
  spec: CvarConstraintInput,
  declaredVars: ReadonlySet<string> | null = null,
): Checked<WireCvarConstraint> => Effect.gen(function* () {
  const name = yield* requireNonEmpty(spec.name, "cvarConstraint.name")
  if (!Number.isInteger(spec.alphaBps) || spec.alphaBps < 1 || spec.alphaBps > 9999) {
    return yield* refuse(`cvarConstraint "${name}" alphaBps (${spec.alphaBps}) must be an integer in 1..=9999`)
  }
  const maxTailLoss = yield* requireFinite(spec.maxTailLoss, `cvarConstraint "${name}".maxTailLoss`)
  if (spec.scenarios.length === 0) {
    return yield* refuse(`cvarConstraint "${name}" requires at least one scenario`)
  }
  const seen = new Set<string>()
  let probSum = 0
  const scenarios: Array<WireScenarioDraw> = []
  for (const s of spec.scenarios) {
    const scenarioId = yield* requireNonEmpty(s.scenarioId, `cvarConstraint "${name}".scenarioId`)
    if (seen.has(scenarioId)) {
      return yield* refuse(`cvarConstraint "${name}" has duplicate scenarioId "${scenarioId}"`)
    }
    seen.add(scenarioId)
    if (!Number.isFinite(s.probability) || s.probability <= 0) {
      return yield* refuse(`scenario "${scenarioId}" probability (${s.probability}) must be finite and > 0`)
    }
    probSum += s.probability
    scenarios.push({
      scenarioId,
      probability: normalizeFloat(s.probability),
      coefficients: yield* sortedTerms(s.coefficients, declaredVars, `scenario "${scenarioId}"`),
      rhs: yield* requireFinite(s.rhs, `scenario "${scenarioId}".rhs`),
    })
  }
  if (Math.abs(probSum - 1) > PROB_SUM_TOL) {
    return yield* refuse(`cvarConstraint "${name}" scenario probabilities sum to ${probSum}, expected 1.0`)
  }
  scenarios.sort((a, b) => (a.scenarioId < b.scenarioId ? -1 : a.scenarioId > b.scenarioId ? 1 : 0))
  return { name, alphaBps: spec.alphaBps, maxTailLoss, scenarios }
})

export function cvarConstraint(spec: CvarConstraintInput, declaredVars: ReadonlySet<string> | null = null): WireCvarConstraint {
  return Effect.runSync(checkCvarConstraint(spec, declaredVars))
}

const validatePositiveCost = (field: string, value: number): Checked<number> =>
  !Number.isFinite(value) || value <= 0 ? refuse(`decisionEconomics.${field} must be finite and > 0, got ${value}`) : Effect.succeed(normalizeFloat(value))

const validateSafetyFloor = (floor: SafetyFloorOverrideInput): Checked<SafetyFloorOverrideInput> => {
  if (!HARD_TIERS.has(floor.tier)) {
    return refuse(`safetyFloor.tier "${floor.tier}" is compensable; expected constitutional_hard or safety_harm_floor`)
  }
  if (!Number.isFinite(floor.enforcedValue) || floor.enforcedValue <= 0 || floor.enforcedValue >= 1) {
    return refuse(`safetyFloor.enforcedValue (${floor.enforcedValue}) must lie strictly within (0, 1)`)
  }
  return Effect.as(requireNonEmpty(floor.rationale, "safetyFloor.rationale"), floor)
}

export const checkDecisionEconomics = (spec: DecisionEconomicsInput): Checked<WireDecisionEconomicsPolicy> => Effect.gen(function* () {
  const decisionId = yield* requireNonEmpty(spec.decisionId, "decisionEconomics.decisionId")
  const floor = spec.safetyFloor === undefined ? undefined : yield* validateSafetyFloor(spec.safetyFloor)
  const hasBayes = spec.falsePositiveCost !== undefined || spec.falseNegativeCost !== undefined
  const hasNewsvendor = spec.underageCost !== undefined || spec.overageCost !== undefined

  if (hasBayes && hasNewsvendor) {
    return yield* refuse(`decisionEconomics "${decisionId}" cannot mix binary (C_FP/C_FN) and Newsvendor (C_u/C_o) costs`)
  }
  if (hasBayes) {
    if (spec.falsePositiveCost === undefined || spec.falseNegativeCost === undefined) {
      return yield* refuse(`decisionEconomics "${decisionId}" requires both falsePositiveCost and falseNegativeCost`)
    }
    const cFp = yield* validatePositiveCost("falsePositiveCost", spec.falsePositiveCost)
    const cFn = yield* validatePositiveCost("falseNegativeCost", spec.falseNegativeCost)
    const pStar = normalizeFloat(cFp / (cFp + cFn))
    if (floor !== undefined && floor.enforcedValue < pStar) {
      return {
        decisionId,
        kind: "lexicographic_safety_floor",
        tier: floor.tier,
        enforcedValue: normalizeFloat(floor.enforcedValue),
        overridesExpectedCostValue: pStar,
        rationale: floor.rationale,
      } as const
    }
    return { decisionId, kind: "bayes_optimal_threshold", falsePositiveCost: cFp, falseNegativeCost: cFn, threshold: pStar } as const
  }
  if (hasNewsvendor) {
    if (spec.underageCost === undefined || spec.overageCost === undefined) {
      return yield* refuse(`decisionEconomics "${decisionId}" requires both underageCost and overageCost`)
    }
    const cU = yield* validatePositiveCost("underageCost", spec.underageCost)
    const cO = yield* validatePositiveCost("overageCost", spec.overageCost)
    const qStar = normalizeFloat(cU / (cU + cO))
    if (floor !== undefined && floor.enforcedValue > qStar) {
      return {
        decisionId,
        kind: "lexicographic_safety_floor",
        tier: floor.tier,
        enforcedValue: normalizeFloat(floor.enforcedValue),
        overridesExpectedCostValue: qStar,
        rationale: floor.rationale,
      } as const
    }
    return { decisionId, kind: "newsvendor_quantile", underageCost: cU, overageCost: cO, criticalFractile: qStar } as const
  }
  if (floor !== undefined) {
    return {
      decisionId,
      kind: "lexicographic_safety_floor",
      tier: floor.tier,
      enforcedValue: normalizeFloat(floor.enforcedValue),
      overridesExpectedCostValue: null,
      rationale: floor.rationale,
    } as const
  }
  return yield* refuse(
    `refused to auto-decide "${decisionId}": undeclared asymmetric risk requires explicit costs or a safetyFloor (naive 0.5/q50 defaults are forbidden)`,
  )
})

export function decisionEconomics(spec: DecisionEconomicsInput): WireDecisionEconomicsPolicy {
  return Effect.runSync(checkDecisionEconomics(spec))
}

const attachGovernance = (
  base: Omit<WireOptimizationProblem, "cvarConstraints" | "decisionEconomics">,
  declaredVars: ReadonlySet<string>,
  cvars?: ReadonlyArray<CvarConstraintInput>,
  econ?: DecisionEconomicsInput,
): Checked<WireOptimizationProblem> => Effect.gen(function* () {
  const cvarConstraints = cvars === undefined ? undefined : yield* Effect.forEach(cvars, (c) => checkCvarConstraint(c, declaredVars))
  const economics = econ === undefined ? undefined : yield* checkDecisionEconomics(econ)
  return {
    ...base,
    ...(cvarConstraints === undefined ? {} : { cvarConstraints }),
    ...(economics === undefined ? {} : { decisionEconomics: economics }),
  }
})

const singleObjective = (kind: "lp" | "milp", spec: SingleObjectiveProgramInput): Checked<WireOptimizationProblem> => Effect.gen(function* () {
  const { wire: variables, names } = yield* validateVariables(spec.variables, kind === "lp")
  const constraints = yield* validateConstraints(spec.constraints, names)
  const stage: WireStage = {
    tier: "operational_target",
    label: "primary",
    sense: spec.objective.sense,
    constant: yield* requireFinite(spec.objective.constant ?? 0, "objective.constant"),
    epsilonTolerance: 0,
    terms: yield* sortedTerms(spec.objective.terms, names, "objective"),
  }
  return yield* attachGovernance(
    { kind, variables, constraints, stages: [stage] },
    names,
    spec.cvarConstraints,
    spec.decisionEconomics,
  )
})

export const checkLinearProgram = (spec: SingleObjectiveProgramInput): Checked<WireOptimizationProblem> => singleObjective("lp", spec)
export function linearProgram(spec: SingleObjectiveProgramInput): WireOptimizationProblem {
  return Effect.runSync(checkLinearProgram(spec))
}

export const checkMilp = (spec: SingleObjectiveProgramInput): Checked<WireOptimizationProblem> => singleObjective("milp", spec)
export function milp(spec: SingleObjectiveProgramInput): WireOptimizationProblem {
  return Effect.runSync(checkMilp(spec))
}

export const checkLexicographic = (spec: LexicographicProgramInput): Checked<WireOptimizationProblem> => Effect.gen(function* () {
  if (spec.stages.length === 0) {
    return yield* refuse("lexicographic problem requires at least one stage")
  }
  const { wire: variables, names } = yield* validateVariables(spec.variables, false)
  const constraints = yield* validateConstraints(spec.constraints, names)
  const indexed = yield* Effect.forEach(spec.stages, (s, idx) => Effect.gen(function* () {
    const rank = TIER_RANK[s.tier]
    if (rank === undefined) {
      return yield* refuse(`unknown priority tier "${String(s.tier)}"`)
    }
    const label = yield* requireNonEmpty(s.label, `stage[${idx}].label`)
    const eps = yield* requireFinite(s.epsilonTolerance ?? 0, `stage "${label}".epsilonTolerance`)
    if (eps < 0) {
      return yield* refuse(`stage "${label}" epsilonTolerance (${eps}) must be >= 0`)
    }
    if (HARD_TIERS.has(s.tier) && eps > 0) {
      return yield* refuse(`non-compensatory tier "${s.tier}" stage "${label}" cannot declare epsilonTolerance > 0`)
    }
    const wireStage: WireStage = {
      tier: s.tier,
      label,
      sense: s.objective.sense,
      constant: yield* requireFinite(s.objective.constant ?? 0, `stage "${label}".objective.constant`),
      epsilonTolerance: eps,
      terms: yield* sortedTerms(s.objective.terms, names, `stage "${label}".objective`),
    }
    return { idx, rank, wireStage }
  }))
  const ordered = [...indexed].sort((a, b) => a.rank - b.rank || a.idx - b.idx)
  return yield* attachGovernance(
    { kind: "lexicographic_milp", variables, constraints, stages: ordered.map((entry) => entry.wireStage) },
    names,
    spec.cvarConstraints,
    spec.decisionEconomics,
  )
})
export function lexicographic(spec: LexicographicProgramInput): WireOptimizationProblem {
  return Effect.runSync(checkLexicographic(spec))
}

/** Cast a lowered wire optimization problem as canonical `Json`. */
export const toWireJson = (problem: WireOptimizationProblem): Json => problem as unknown as Json
