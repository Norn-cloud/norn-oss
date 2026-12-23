import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const policyScope = { dimensions: ["org", "environment"] } as const
const access = { artifactId: "xpa.access.policy", version }
const currencyPin = { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" } as const
const workEntity = (name: "TimeEntry" | "Payslip") => ({ artifactId: `work.${name}.entity`, version, kind: "entity" }) as const
export const MarketObservation = Norn.type({
  name: "xpa.MarketObservation", title: "Market observation", version,
  implements: ["core.Observation"],
  dependencies: [currencyPin],
  immutable: true,
  properties: Schema.Struct({
    id: Schema.String,
    source_system: Schema.String,
    source_ref: Schema.String,
    observed_at: Norn.ref("core.time.instant"),
    recorded_at: Norn.ref("core.time.instant"),
    metric_code: Norn.ref("core.code"),
    subject_code: Norn.ref("core.code"),
    numeric_value: Norn.decimal(6, { additivity: { kind: "additive" } }),
    unit: Schema.String,
    currency: Schema.NullOr(Norn.ref("iso4217.currency_code")),
    evidence_digest: Schema.String,
    issuer: Schema.String,
    source_version: Schema.String,
    observation_id: Schema.String,
    source_record: Schema.String,
    phenomenon_time: Schema.NullOr(Norn.json()),
    result_time: Schema.Int,
    knowledge_frontier: Schema.Int,
    digest: Schema.String,
    accepted_at: Schema.Int,
  }),
  origins: { recorded_at: "clock", accepted_at: "clock" },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "source_once", properties: ["source_system", "source_ref"] },
  ],
})

export const ObservationProvenance = Norn.law("matches_source_evidence", {
  on: MarketObservation,
  must: observation => observation.source_system.trim() !== "" && observation.source_ref.trim() !== "" &&
    observation.evidence_digest.trim() !== "" && observation.issuer.trim() !== "" &&
    observation.source_version.trim() !== "" && observation.unit.trim() !== "" &&
    observation.source_ref === observation.source_record && observation.evidence_digest === observation.digest &&
    observation.id === observation.observation_id &&
    Norn.parseTimestamp(observation.observed_at) <= Norn.parseTimestamp(observation.recorded_at),
  because: "The observation retains matching source evidence and cannot be recorded before it was observed.",
})

const ObservationInput = Schema.Struct({
  id: Schema.String,
  source_system: Schema.String,
  source_ref: Schema.String,
  observed_at: Norn.timestamp("utc"),
  metric_code: Schema.String,
  subject_code: Schema.String,
  numeric_value: Norn.decimal(6),
  unit: Schema.String,
  currency: Schema.NullOr(Schema.String),
  evidence_digest: Schema.String,
  issuer: Schema.String,
  source_version: Schema.String,
  observation_id: Schema.String,
  source_record: Schema.String,
  result_time: Schema.Int,
  knowledge_frontier: Schema.Int,
  digest: Schema.String,
  accepted_at: Schema.Int,
  recorded_at: Norn.timestamp("utc"),
})

export const RecordMarketObservation = Norn.action({
  id: "xpa.market_observation.record", title: "Record a market observation", version,
  scopeRequired: scope, access, input: ObservationInput, output: Norn.pick(MarketObservation, ["id"]),
  idempotent: true, ledgered: true,
  derive: [
    { field: "observation_id", inputRequired: false, expression: Norn.expression(ObservationInput, input => input.id) },
    { field: "source_record", inputRequired: false, expression: Norn.expression(ObservationInput, input => input.source_ref) },
    { field: "digest", inputRequired: false, expression: Norn.expression(ObservationInput, input => input.evidence_digest) },
    { field: "result_time", inputRequired: false,
      expression: Norn.expression(ObservationInput, input => Norn.floor(Norn.secondsBetween("1970-01-01T00:00:00Z", input.observed_at) * 1000)) },
    { field: "knowledge_frontier", inputRequired: false, expression: Norn.commitTimeMillis() },
    { field: "accepted_at", inputRequired: false, expression: Norn.commitTimeMillis() },
    { field: "recorded_at", inputRequired: false, expression: Norn.commitTime() },
  ],
  effect: { kind: "upsert_input_object", type: MarketObservation, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: MarketObservation, change: "created" }],
})

const financeReaders = { role: { anyOf: ["owner", "cfo", "finance_controller", "treasury_analyst", "auditor"] } } as const
const payrollReaders = { role: { anyOf: ["cfo", "finance_controller"] } } as const

export const XpaAccess = Norn.access({
  id: "xpa.access", title: "Scoped finance and market observation access", version,
  dependencies: [workEntity("TimeEntry"), workEntity("Payslip")],
  rules: [
    { ruleId: "read_market", resourceType: MarketObservation, actions: ["norn.read"], scope: policyScope,
      allOf: [financeReaders] },
    { ruleId: "record_market", resourceType: MarketObservation, actions: [RecordMarketObservation], scope: policyScope,
      allOf: [{ role: { anyOf: ["finance_controller", "treasury_analyst"] } }] },
    { ruleId: "read_leave_time", resourceType: "work.TimeEntry", actions: ["norn.read"], scope: policyScope,
      allOf: [payrollReaders] },
    { ruleId: "read_payroll_summary", resourceType: "work.Payslip", actions: ["norn.read"], scope: policyScope,
      allOf: [payrollReaders] },
  ],
})

export const MarketValueSum = Norn.question({
  name: "xpa.market_value_sum", of: MarketObservation,
  measure: Norn.metricId({ kind: "sum", of: MarketObservation, property: "numeric_value", time: "observed_at" }),
  by: [],
  where: [
    { property: "metric_code", operator: "eq", value: "MARKET_VALUE" },
    { property: "currency", operator: "eq", value: "USD" },
    { property: "unit", operator: "eq", value: "USD" },
  ],
  population: { kind: "authorized_objects" },
  asOf: { basis: "effective", from: "2026-01-01T00:00:00Z", to: "2027-01-01T00:00:00Z",
    freshness: { kind: "live", maxAgeMs: 86400000 } },
})

export const MarketObservations = Norn.projection({
  id: "xpa.market_observations", title: "Market observations", version,
  inputs: { observation: MarketObservation },
  nodes: { observations: { op: "scan", input: "observation" } },
  output: "observations", questions: [MarketValueSum], drillTo: "observation",
})

export const BusinessXpa = Norn.pack({
  id: "xpa.pack", title: "Business xP&A", version,
  provides: ["xpa.market_observations"],
  artifacts: [MarketObservation, ObservationProvenance, RecordMarketObservation, XpaAccess, MarketObservations],
})
