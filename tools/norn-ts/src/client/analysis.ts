import { Effect, Option, Result, Schema } from "effect"
import type { Refusal } from "../v2/hooks.ts"
import type { NornTransport } from "./http.ts"
import type { ViewRead } from "./index.ts"
import { clientRefusal, decodeRefusal, field } from "./wire.ts"

type Column<Row> = keyof Row & string

export type AnalysisAmount<Row> = { readonly from: "column"; readonly column: Column<Row> } | { readonly from: "value"; readonly value: string }

export type AnalysisTerm<Row> = { readonly of: "choice"; readonly perUnit: AnalysisAmount<Row> } | { readonly of: "change"; readonly perUnit: string }

export type AnalysisAim<Row> = {
  readonly name: string
  readonly direction: "minimise" | "maximise"
  readonly terms: ReadonlyArray<AnalysisTerm<Row>>
}

export type AnalysisLimit<Row> = {
  readonly name: string
  readonly scope: { readonly over: "all" } | { readonly over: "eachRow" }
    | { readonly over: "matching"; readonly column: Column<Row>; readonly equals: string }
    | { readonly over: "eachGroup"; readonly column: Column<Row> }
  readonly terms: ReadonlyArray<AnalysisTerm<Row>>
  readonly sense: "atMost" | "atLeast" | "exactly"
  readonly amount: AnalysisAmount<Row>
}

export type OptimiseGoal<Row> = {
  readonly kind: "optimise"
  readonly population: string
  readonly key: Column<Row>
  readonly currency?: Column<Row>
  readonly choices: {
    readonly min: AnalysisAmount<Row>
    readonly max: AnalysisAmount<Row>
    readonly current?: Column<Row>
    readonly pinned?: Column<Row>
    readonly maxChange?: number
  }
  readonly aim: AnalysisAim<Row>
  readonly tradeOff?: AnalysisAim<Row>
  readonly limits: ReadonlyArray<AnalysisLimit<Row>>
  readonly maxSteps: number
}

export type ForecastGoal<Row> = {
  readonly kind: "forecast"
  readonly population: string
  readonly period: Column<Row>
  readonly measure: Column<Row>
  readonly currency?: Column<Row>
  readonly knownAt?: Column<Row>
  readonly through: number
  readonly season: number
  readonly horizon: number
  readonly minInsideBps: number
}

export type UnusualGoal<Row> = {
  readonly kind: "unusual"
  readonly population: string
  readonly key: Column<Row>
  readonly measure: Column<Row>
  readonly currency?: Column<Row>
  readonly sensitivityTenths: number
}

export type PriceQuantityColumns<Row> = { readonly price: Column<Row>; readonly quantity: Column<Row> }

export type VarianceGoal<Row> = {
  readonly kind: "variance"
  readonly population: string
  readonly currency?: Column<Row>
  readonly compared: { readonly of: "total"; readonly before: Column<Row>; readonly after: Column<Row> }
    | { readonly of: "priceQuantity"; readonly before: PriceQuantityColumns<Row>; readonly after: PriceQuantityColumns<Row> }
  readonly fields: ReadonlyArray<Column<Row>>
}

export type HowLongGoal<Row> = {
  readonly kind: "howLong"
  readonly population: string
  readonly key: Column<Row>
  readonly started: Column<Row>
  readonly ended: Column<Row>
  readonly through: number
}

export type ProcessGoal<Row> = {
  readonly kind: "process"
  readonly population: string
  readonly lifecycle: Column<Row>
  readonly fromMs?: number
  readonly toMs?: number
}

export type AnalysisGoal<Row> = OptimiseGoal<Row> | ForecastGoal<Row> | UnusualGoal<Row> | VarianceGoal<Row> | HowLongGoal<Row> | ProcessGoal<Row>

const Text = Schema.String
const Count = Schema.Natural
const Exact = Schema.String.check(Schema.isPattern(/^-?\d+(\.\d+)?$/u))
const Digest = Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/u))
const Labels = Schema.Record(Text, Schema.Array(Text))
const Span = Schema.Tuple([Schema.Int, Schema.Int])
const Blocker = Schema.Literals([
  "invalidGoal", "populationMismatch", "missingColumn", "missingCurrency", "mixedUnits", "mixedCurrencies", "invalidValue",
  "duplicateKey", "incompleteRows", "tooLittleHistory", "missingPeriod", "timeLeakage", "worseThanSimple", "unreliableRange",
  "nothingFits", "stepLimit", "tooLarge", "historyUnavailable",
])
const Measured = {
  unit: Schema.optionalKey(Schema.Struct({ system: Text, code: Text })),
  currency: Schema.optionalKey(Text),
}
const Optimise = Schema.Struct({
  kind: Schema.Literal("optimise"),
  options: Schema.Array(Schema.Struct({
    index: Count, status: Schema.Literals(["proved", "found"]), aim: Exact, tradeOff: Schema.optionalKey(Exact),
    choices: Schema.Array(Schema.Struct({ key: Text, row: Count, value: Schema.Int, change: Schema.optionalKey(Schema.Int) })),
    limits: Schema.Array(Schema.Struct({ limit: Text, group: Schema.optionalKey(Text), used: Exact, amount: Exact, tight: Schema.Boolean })),
  })),
  conflicts: Schema.Array(Text),
  conflictStatus: Schema.optionalKey(Schema.Literals(["proved", "unknown"])),
  relax: Schema.Array(Schema.Struct({ limit: Text, by: Exact, from: Schema.optionalKey(Exact), to: Schema.optionalKey(Exact) })),
  steps: Count,
  blocker: Schema.optionalKey(Blocker),
})
const Forecast = Schema.Struct({
  kind: Schema.Literal("forecast"), ...Measured, through: Schema.Int,
  model: Schema.Literals(["simple", "recentAverage", "seasonalMedian", "seasonalDrift", "smoothedSlow", "smoothedFast"]),
  history: Schema.Array(Schema.Struct({ period: Schema.Int, row: Count, actual: Exact })),
  historyBasis: Schema.Literals(["asCorrected", "knownAt"]),
  chosenOn: Span, testedOn: Span,
  points: Schema.Array(Schema.Struct({ period: Schema.Int, low: Exact, mid: Exact, high: Exact })),
  error: Schema.Struct({ model: Exact, simple: Exact, tested: Count, insideRange: Count }),
  blocker: Schema.optionalKey(Blocker),
})
const Unusual = Schema.Struct({
  kind: Schema.Literal("unusual"), ...Measured,
  rows: Schema.Array(Schema.Struct({ key: Text, row: Count, actual: Exact, expectedLow: Exact, expectedHigh: Exact, unusual: Schema.Boolean })),
})
const Variance = Schema.Struct({
  kind: Schema.Literal("variance"), ...Measured, before: Exact, after: Exact, delta: Exact,
  split: Schema.optionalKey(Schema.Struct({ price: Exact, quantity: Exact })),
  contributions: Schema.Array(Schema.Struct({ field: Text, value: Text, delta: Exact, rows: Schema.Array(Count) })),
})
const HowLong = Schema.Struct({
  kind: Schema.Literal("howLong"), cases: Count, unfinished: Count, halfDoneAfter: Schema.NullOr(Count),
  curve: Schema.Array(Schema.Struct({ after: Count, atRisk: Count, ended: Count, openBps: Count, lowBps: Count, highBps: Count })),
})
const Spread = Schema.Struct({ p50: Exact, p90: Exact })
const Process = Schema.Struct({
  kind: Schema.Literal("process"), caseType: Text, minGroup: Count,
  steps: Schema.Array(Schema.Struct({ id: Text, actionId: Schema.NullOr(Text), state: Schema.NullOr(Text), cases: Count, visits: Count })),
  moves: Schema.Array(Schema.Struct({
    from: Text, to: Text, cases: Count, times: Count, waitMs: Spread, back: Schema.Boolean, declared: Schema.NullOr(Schema.Boolean),
  })),
  paths: Schema.Array(Schema.Struct({ id: Text, steps: Schema.Array(Text), cases: Count, durationMs: Spread })),
  truncated: Schema.Boolean,
})
const Results = Schema.Union([Optimise, Forecast, Unusual, Variance, HowLong, Process])
const Lineage = Schema.Struct({
  sources: Schema.Array(Schema.Struct({
    viewId: Text, objectType: Text, snapshotVersion: Text, definitions: Text, fields: Schema.Array(Text),
    rowCount: Count, rowsDigest: Digest, rowsPath: Text,
    records: Schema.optionalKey(Schema.Array(Schema.Struct({ type: Text, id: Text, version: Count }))),
  })),
  method: Schema.Struct({
    name: Schema.Literals(["whole-number-search", "separate-period-forecast", "median-distance", "exact-difference", "kaplan-meier", "committed-paths"]),
    version: Count, estimate: Schema.Boolean,
  }),
  assumptions: Schema.Record(Text, Schema.Unknown),
  access: Schema.Struct({ actor: Text, scope: Text, coverage: Schema.Literal("visibleRows"), fieldMarkings: Labels, revealPurposes: Labels }),
})
const Certificate = Schema.Struct({
  format: Schema.Literal("norn.analysis/1"), certificateId: Digest, computedAt: Count, lineage: Lineage,
  blocker: Schema.NullOr(Blocker), result: Schema.NullOr(Results),
})

export type AnalysisLineage = typeof Lineage.Type
export type AnalysisBlocker = typeof Blocker.Type
export type AnalysisResults = typeof Results.Type
export type OptimiseResult = typeof Optimise.Type
export type ForecastResult = typeof Forecast.Type
export type UnusualResult = typeof Unusual.Type
export type VarianceResult = typeof Variance.Type
export type HowLongResult = typeof HowLong.Type
export type ProcessResult = typeof Process.Type
export type AnalysisCertificate<Kind extends AnalysisResults["kind"] = AnalysisResults["kind"]> =
  Omit<typeof Certificate.Type, "result"> & { readonly result: Extract<AnalysisResults, { readonly kind: Kind }> | null }
export type AnalysisAnswer<Kind extends AnalysisResults["kind"] = AnalysisResults["kind"]> =
  | { readonly ok: true; readonly certificate: AnalysisCertificate<Kind> }
  | { readonly ok: false; readonly refusal: Refusal }

export type AnalysisPart = { readonly of: "result" }
  | { readonly of: "forecast"; readonly period: number }
  | { readonly of: "observed"; readonly period: number }
  | { readonly of: "choice"; readonly option: number; readonly key: string }
  | { readonly of: "expected"; readonly key: string }
  | { readonly of: "contribution"; readonly field: string; readonly value: string }

export type AnalysisPartRows = { readonly source: number; readonly rows: ReadonlyArray<number> | "all" }

export function analysisPartRows(certificate: AnalysisCertificate, part: AnalysisPart): AnalysisPartRows | null {
  const result = certificate.result
  if (result === null) return null
  const from = (rows: ReadonlyArray<number> | "all" | undefined) => rows === undefined ? null : { source: 0, rows }
  switch (part.of) {
    case "result": return from(result.kind === "forecast" ? result.history.map(item => item.row) : "all")
    case "forecast": return result.kind === "forecast" && result.points.some(point => point.period === part.period)
      ? from(result.history.map(item => item.row)) : null
    case "observed": return result.kind === "forecast"
      ? from(result.history.filter(item => item.period === part.period).map(item => item.row)) : null
    case "choice": return result.kind === "optimise"
      && result.options.some(option => option.index === part.option && option.choices.some(choice => choice.key === part.key)) ? from("all") : null
    case "expected": return result.kind === "unusual"
      ? from(result.rows.some(row => row.key === part.key) ? result.rows.filter(row => row.key !== part.key).map(row => row.row) : undefined) : null
    case "contribution": return result.kind === "variance"
      ? from(result.contributions.find(item => item.field === part.field && item.value === part.value)?.rows) : null
  }
}

const refused = (code: string) => ({ ok: false as const, refusal: clientRefusal(code, "No current analysis is available.") })

function ofKind<Kind extends AnalysisResults["kind"]>(certificate: typeof Certificate.Type, kind: Kind): certificate is AnalysisCertificate<Kind> & typeof Certificate.Type {
  return certificate.result === null || certificate.result.kind === kind
}

export function analyse<Row, Goal extends AnalysisGoal<NoInfer<Row>>>(
  transport: NornTransport, view: ViewRead<string, Row>, goal: Goal,
): Promise<AnalysisAnswer<Goal["kind"]>> {
  return Effect.runPromise(Effect.gen(function* () {
    const request = transport.decision
    if (!request) return refused("analysis.unsupported")
    const response = yield* Effect.result(Effect.tryPromise(() => request(view.viewId, goal)))
    if (Result.isFailure(response)) return refused("analysis.unavailable")
    const raw = response.success
    if (field(raw, "refusal") !== undefined) return { ok: false as const, refusal: decodeRefusal(field(raw, "refusal")) }
    const certificate = Option.getOrNull(Schema.decodeUnknownOption(Certificate)(raw))
    const kind: Goal["kind"] = goal.kind
    if (certificate === null || !ofKind(certificate, kind) || (certificate.blocker === null) !== (certificate.result !== null) ||
        certificate.lineage.assumptions.kind !== kind || certificate.lineage.sources.length === 0 ||
        certificate.lineage.sources.some(source => source.viewId !== view.viewId || !/^\d+$/u.test(source.snapshotVersion)))
      return refused("analysis.malformed")
    return { ok: true as const, certificate }
  }))
}
