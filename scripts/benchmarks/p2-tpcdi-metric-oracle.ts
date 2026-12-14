#!/usr/bin/env bun
/** Pillar 2: TPC-DI Chaos Backfill & Metric Decimal Differential Oracle. */
import { join } from "node:path"
import {
  type AppError,
  Effect,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "../ci/lib/runtime.ts"
import {
  type ExactDecimal,
  type JsonRecord,
  REPO_ROOT,
  SEED,
  type ToolPaths,
  decimalAbsDiff,
  decimalEquals,
  decimalFromCents,
  decimalGreaterThan,
  discoverTools,
  formatDecimal,
  isRecord,
  parseDecimal,
  parseJsonRecord,
  runCmd,
  runJsonOracle,
  seededRng,
  sha256Hex,
  stringifySorted,
} from "./common.ts"

const TPCDI_PACK_TS = `import { Schema } from "effect";
import { Norn } from "@norn/authoring";

export const IdentifiedPosition = Norn.interfaceType({
  name: "tpcdi.IdentifiedPosition",
  title: "Identified customer position interval",
  version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String }),
});

export const CustomerPosition = Norn.type({
  name: "tpcdi.CustomerPosition",
  title: "Customer SCD2 position implementing core.TimeInterval",
  version: "1.0.0",
  implements: [IdentifiedPosition],
  dependencies: [
    { artifactId: "core.time", version: "1.0.0", kind: "entity" },
    { artifactId: "core.TimeInterval.interface", version: "0.1.0", kind: "entity" },
  ],
  properties: Schema.Struct({
    id: Schema.String,
    account_id: Schema.String,
    batch_tag: Schema.String,
    starts_at: Norn.timestamp("utc"),
    ends_at: Norn.timestamp("utc"),
    balance_cents: Schema.Int,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
});

export const ProperInterval = Norn.law("proper_time_interval", {
  on: CustomerPosition,
  must: row => Norn.timestampBefore(row.starts_at, row.ends_at),
  because: "core.TimeInterval half-open validity [starts_at, ends_at) requires starts_at < ends_at",
});

export const NonNegativeBalance = Norn.law("non_negative_balance", {
  on: CustomerPosition,
  must: row => row.balance_cents >= 0,
  because: "Settled cash position balance cannot be negative",
});

export const Source = Norn.sourceSchema({
  id: "tpcdi.source",
  title: "TPC-DI chaos batch feed",
  version: "1.0.0",
  source: { system: "tpcdi-feed", instance: "batch-01" },
  observedAt: "2026-11-01T00:00:00Z",
  adapter: { name: "csv-ingestor", version: "1.0.0" },
  rawMetadata: {
    uri: "evidence://tpcdi/positions",
    sha256: "0000000000000000000000000000000000000000000000000000000000000000",
  },
  datasets: [{ id: "Positions", nativeName: "Positions", kind: "table" }],
  fields: [
    { dataset: "Positions", name: "id", ordinal: 0, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Positions", name: "account_id", ordinal: 1, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Positions", name: "batch_tag", ordinal: 2, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Positions", name: "starts_at", ordinal: 3, nativeType: "timestamp", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Positions", name: "ends_at", ordinal: 4, nativeType: "timestamp", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Positions", name: "balance_cents", ordinal: 5, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
  ],
});

const RowInput = Schema.Struct({
  id: Schema.String,
  account_id: Schema.String,
  batch_tag: Schema.String,
  starts_at: Schema.String,
  ends_at: Schema.String,
  balance_cents: Schema.Int,
});

export const PositionMapping = Norn.mapping({
  id: "tpcdi.position.mapping",
  title: "TPC-DI position mapping",
  version: "1.0.0",
  source: Source,
  interfaces: [IdentifiedPosition],
  maps: [
    {
      id: "position",
      source: { dataset: "Positions" },
      target: { type: CustomerPosition, interface: IdentifiedPosition },
      subject: Norn.expression(RowInput, input => input.id),
      sourceRecord: Norn.expression(RowInput, input => input.id),
      properties: [
        { property: "id", value: Norn.expression(RowInput, input => input.id) },
        { property: "account_id", value: Norn.expression(RowInput, input => input.account_id) },
        { property: "batch_tag", value: Norn.expression(RowInput, input => input.batch_tag) },
        { property: "starts_at", value: "timestamp(input.starts_at)" },
        { property: "ends_at", value: "timestamp(input.ends_at)" },
        { property: "balance_cents", value: Norn.expression(RowInput, input => input.balance_cents) },
      ],
    },
  ],
});
`

type PositionRow = readonly [string, string, string, string, string, number]

function formatCsv(rows: readonly PositionRow[]): string {
  return [
    "id,account_id,batch_tag,starts_at,ends_at,balance_cents",
    ...rows.map(row => row.join(",")),
  ].join("\n") + "\n"
}

function runChaosBackfill(tools: ToolPaths): Effect.Effect<readonly [JsonRecord, readonly JsonRecord[]], AppError> {
  return withTempDir("norn-p2-chaos-", work =>
    Effect.gen(function* () {
      const bugs: JsonRecord[] = []
      yield* writeFileText(join(work, "tpcdi.ts"), TPCDI_PACK_TS)

      const batch1Initial: readonly PositionRow[] = [
        ["POS-001", "ACC-1", "initial", "2026-10-01T00:00:00Z", "2026-10-05T00:00:00Z", 150000],
        ["POS-002", "ACC-2", "initial", "2026-10-01T00:00:00Z", "2026-10-10T00:00:00Z", 275050],
        ["POS-003", "ACC-3", "initial", "2026-10-02T00:00:00Z", "2026-10-08T00:00:00Z", 99000],
        ["POS-BAD-INV", "ACC-4", "initial", "2026-10-10T00:00:00Z", "2026-10-05T00:00:00Z", 50000],
        ["POS-BAD-NEG", "ACC-5", "initial", "2026-10-01T00:00:00Z", "2026-10-06T00:00:00Z", -1200],
      ]
      const batch2Incremental: readonly PositionRow[] = [
        ["POS-004", "ACC-1", "inc-d07", "2026-10-05T00:00:00Z", "2026-10-12T00:00:00Z", 182500],
        ["POS-005", "ACC-6", "inc-d07", "2026-10-07T00:00:00Z", "2026-10-14T00:00:00Z", 410000],
      ]
      const batch3OutOfOrder: readonly PositionRow[] = [
        ["POS-OOO-1", "ACC-7", "ooo-late", "2026-09-25T00:00:00Z", "2026-10-01T00:00:00Z", 64000],
        ["POS-OOO-EQ", "ACC-8", "ooo-late", "2026-09-28T12:00:00Z", "2026-09-28T12:00:00Z", 32000],
      ]
      const batch4Day14Backfill: readonly PositionRow[] = [
        ["POS-BF-14A", "ACC-2", "backfill-d14", "2026-10-01T00:00:00Z", "2026-10-02T00:00:00Z", 120000],
        ["POS-BF-14B", "ACC-9", "backfill-d14", "2026-10-03T00:00:00Z", "2026-10-04T00:00:00Z", 88500],
      ]

      const csv1 = formatCsv(batch1Initial)
      const csv2 = formatCsv(batch2Incremental)
      const csv3 = formatCsv(batch3OutOfOrder)
      const csv4 = formatCsv(batch4Day14Backfill)
      const sha1 = sha256Hex(csv1)
      const sha2 = sha256Hex(csv2)
      const sha3 = sha256Hex(csv3)
      const sha4 = sha256Hex(csv4)
      const tamperedCsv = csv4.replace("88500", "99999")

      const totalUniqueInput =
        batch1Initial.length + batch2Incremental.length + batch3OutOfOrder.length + batch4Day14Backfill.length
      const expectedAdmitted = 8
      const expectedQuarantined = 3

      const owner = { userId: "owner", roles: ["owner"] }
      const reader = { userId: "reader", roles: ["member"] }
      const reviewer = { userId: "reviewer", roles: ["admin"] }

      const baseTime = join(REPO_ROOT, "registry/core/artifacts/core.time.json")
      const baseInterval = join(REPO_ROOT, "registry/core/artifacts/core.TimeInterval.interface.json")

      const scenario = {
        name: "p2-tpcdi-chaos-backfill",
        org: "org_bench",
        env: "bench",
        clockMs: 1_796_000_000_000,
        basePacks: [baseTime, baseInterval],
        pack: { source: "tpcdi.ts" },
        steps: [
          {
            op: "upload",
            actor: owner,
            fileName: "batch1_initial.csv",
            contentType: "text/csv",
            text: csv1,
            sha256: sha1,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: true, outputContains: { rows: batch1Initial.length } },
          },
          { op: "advance_clock", ms: 7 * 86_400_000 },
          {
            op: "upload",
            actor: owner,
            fileName: "batch2_incremental.csv",
            contentType: "text/csv",
            text: csv2,
            sha256: sha2,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: true, outputContains: { rows: batch2Incremental.length } },
          },
          {
            op: "upload",
            actor: owner,
            fileName: "batch3_ooo.csv",
            contentType: "text/csv",
            text: csv3,
            sha256: sha3,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: true, outputContains: { rows: batch3OutOfOrder.length } },
          },
          { op: "advance_clock", ms: 7 * 86_400_000 },
          {
            op: "upload",
            actor: owner,
            fileName: "batch4_day14_backfill.csv",
            contentType: "text/csv",
            text: csv4,
            sha256: sha4,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: true, outputContains: { rows: batch4Day14Backfill.length } },
          },
          { op: "list_objects", type: "tpcdi.CustomerPosition", actor: reader, expect: { ok: true, count: expectedAdmitted } },
          {
            op: "upload",
            actor: owner,
            fileName: "batch1_initial_replay.csv",
            contentType: "text/csv",
            text: csv1,
            sha256: sha1,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: true, outputContains: { rows: batch1Initial.length } },
          },
          {
            op: "upload",
            actor: owner,
            fileName: "batch4_backfill_replay.csv",
            contentType: "text/csv",
            text: csv4,
            sha256: sha4,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: true, outputContains: { rows: batch4Day14Backfill.length } },
          },
          { op: "list_objects", type: "tpcdi.CustomerPosition", actor: reader, expect: { ok: true, count: expectedAdmitted } },
          { op: "get_object", type: "tpcdi.CustomerPosition", id: "POS-001", actor: reader, expect: { ok: true, version: 1, fields: { balance_cents: 150000 } } },
          {
            op: "upload",
            actor: owner,
            fileName: "batch4_tampered.csv",
            contentType: "text/csv",
            text: tamperedCsv,
            sha256: sha4,
            mapping: "tpcdi.position.mapping",
            dataset: "Positions",
            expect: { ok: false, refusalCode: "upload.changed" },
          },
          { op: "get_object", type: "tpcdi.CustomerPosition", id: "POS-BF-14B", actor: reader, expect: { ok: true, fields: { balance_cents: 88500 } } },
          { op: "assert_quarantine", type: "tpcdi.CustomerPosition", id: "POS-BAD-INV", actor: reviewer, quarantined: true, findingCount: 1 },
          { op: "assert_quarantine", type: "tpcdi.CustomerPosition", id: "POS-BAD-NEG", actor: reviewer, quarantined: true, findingCount: 1 },
          { op: "assert_quarantine", type: "tpcdi.CustomerPosition", id: "POS-OOO-EQ", actor: reviewer, quarantined: true, findingCount: 1 },
        ],
      }

      const scenarioPath = join(work, "tpcdi_chaos.scenario.json")
      yield* writeFileText(scenarioPath, JSON.stringify(scenario))
      const proc = yield* runCmd([tools.nornCli, "test", "--json", scenarioPath], { cwd: work })
      const report = proc.stdout.trim() ? yield* parseJsonRecord(proc.stdout, "tpcdi chaos") : {}
      const chaosOk = proc.exitCode === 0
      if (!chaosOk) {
        bugs.push({ pillar: 2, component: "tpcdi_chaos_backfill", report, stderr: proc.stderr.trim() })
      }
      const metrics: JsonRecord = {
        chaos_input_unique_rows: totalUniqueInput,
        chaos_admitted_rows: chaosOk ? expectedAdmitted : 0,
        chaos_quarantined_rows: chaosOk ? expectedQuarantined : 0,
        chaos_accounting_exact: chaosOk && expectedAdmitted + expectedQuarantined === totalUniqueInput,
        chaos_idempotent_replay_zero_duplicates: chaosOk,
        chaos_tamper_upload_changed_refused: chaosOk,
      }
      return [metrics, bugs] as const
    }),
  )
}

function runMetricDecimalOracle(tools: ToolPaths): Effect.Effect<readonly [JsonRecord, readonly JsonRecord[]], AppError> {
  return Effect.gen(function* () {
    const rng = seededRng(202)
    const bugs: JsonRecord[] = []
    const currencies = ["USD", "EUR", "GBP"] as const
    const ordersData: JsonRecord[] = []
    const linesData: JsonRecord[] = []
    const linksData: JsonRecord[] = []

    const oracleCentsByCurrency = new Map<string, bigint>(currencies.map(c => [c, 0n]))
    const oracleNaiveFanoutCents = new Map<string, bigint>(currencies.map(c => [c, 0n]))

    for (let idx = 1; idx <= 24; idx++) {
      const orderId = `ORD-${String(idx).padStart(3, "0")}`
      const currency = currencies[(idx - 1) % currencies.length] ?? "USD"
      const cents = BigInt(rng.randint(1005, 95000))
      const orderTotalStr = formatDecimal(decimalFromCents(cents))
      const day = 1 + (idx % 20)
      const occurredAt = `2026-10-${String(day).padStart(2, "0")}T10:00:00Z`

      ordersData.push({
        type: "commerce.Order",
        key: orderId,
        values: {
          order_total: { $decimal: orderTotalStr },
          currency,
          occurred_at: occurredAt,
        },
      })
      oracleCentsByCurrency.set(currency, (oracleCentsByCurrency.get(currency) ?? 0n) + cents)

      const nLines = rng.randint(2, 5)
      oracleNaiveFanoutCents.set(
        currency,
        (oracleNaiveFanoutCents.get(currency) ?? 0n) + cents * BigInt(nLines),
      )
      for (let lineNum = 1; lineNum <= nLines; lineNum++) {
        const lineId = `${orderId}-L${lineNum}`
        linesData.push({
          type: "commerce.OrderLine",
          key: lineId,
          values: { sku: `SKU-${rng.randint(100, 999)}`, line_qty: rng.randint(1, 10) },
        })
        linksData.push({
          objectType: "commerce.Order",
          link: "lines",
          source: orderId,
          targetType: "commerce.OrderLine",
          target: lineId,
        })
      }
    }

    const objectTypes = [
      {
        name: "commerce.Order",
        properties: [
          {
            id: "order_total",
            type: { kind: "decimal", scale: 2, unitSource: ["currency"], additivity: { kind: "additive" } },
          },
          { id: "currency", type: { kind: "text" } },
          { id: "occurred_at", type: { kind: "timestamp", timezone: "utc" } },
        ],
        links: [
          {
            id: "lines",
            target: "commerce.OrderLine",
            cardinality: { to: "many", from: "one", required: false },
            acyclic: false,
            properties: [],
          },
        ],
      },
      {
        name: "commerce.OrderLine",
        properties: [
          { id: "sku", type: { kind: "text" } },
          { id: "line_qty", type: { kind: "integer" } },
        ],
        links: [],
      },
    ]

    const metricsDefs = [
      {
        name: "commerce.gross_order_value",
        label: "Gross Order Value",
        type: "simple",
        type_params: {
          expr: "order_total",
          metric_aggregation_params: {
            semantic_model: "commerce.Order",
            agg: "sum",
            agg_time_dimension: "occurred_at",
          },
        },
        "x-norn": {
          irVersion: "0.1",
          additivity: { kind: "additive" },
          timeDimension: { links: [], property: "occurred_at" },
          defaultFilters: [],
          owner: "finance",
          certified: true,
        },
      },
    ]

    const window = { start: "2026-10-01T00:00:00Z", end: "2026-11-01T00:00:00Z" }
    const freshness = { kind: "live", maxAgeMs: 5000 }

    const questions = [
      {
        id: "q_currency_partitioned",
        question: {
          irVersion: "0.1",
          name: "commerce.gov_by_currency",
          objectSet: "commerce.Order",
          aggregate: [{ metric: "commerce.gross_order_value" }],
          groupBy: [{ path: { links: [], property: "currency" } }],
          filter: [],
          window,
          freshness,
          calendar: "iso_utc",
        },
      },
      {
        id: "q_usd_filtered",
        question: {
          irVersion: "0.1",
          name: "commerce.gov_usd",
          objectSet: "commerce.Order",
          aggregate: [{ metric: "commerce.gross_order_value" }],
          groupBy: [],
          filter: [{ path: { links: [], property: "currency" }, operator: "eq", value: "USD" }],
          window,
          freshness,
          calendar: "iso_utc",
        },
      },
      {
        id: "q_mixed_currency_trap",
        question: {
          irVersion: "0.1",
          name: "commerce.gov_mixed_unpartitioned",
          objectSet: "commerce.Order",
          aggregate: [{ metric: "commerce.gross_order_value" }],
          groupBy: [],
          filter: [],
          window,
          freshness,
          calendar: "iso_utc",
        },
      },
      {
        id: "q_fanout_group_by_line_trap",
        question: {
          irVersion: "0.1",
          name: "commerce.gov_expanded_by_line",
          objectSet: "commerce.Order",
          aggregate: [{ metric: "commerce.gross_order_value" }],
          groupBy: [
            { path: { links: [], property: "currency" } },
            { path: { links: ["lines"], property: "sku" } },
          ],
          filter: [],
          window,
          freshness,
          calendar: "iso_utc",
        },
      },
    ]

    const resp = yield* runJsonOracle(tools.questionOracleCli, {
      scope: "org_bench",
      objectTypes,
      metrics: metricsDefs,
      batches: [
        {
          tag: "t1",
          logicalTimeMs: 1_796_000_000_000,
          objects: [...ordersData, ...linesData],
          links: linksData,
        },
      ],
      questions,
    })

    const answers = Array.isArray(resp.answers) ? resp.answers.filter(isRecord) : []
    const byId = new Map(answers.map(entry => [String(entry.id ?? ""), entry]))
    const ledgerVerified = Boolean(resp.ledgerVerified)

    const partitioned = byId.get("q_currency_partitioned") ?? {}
    let maxDecimalDrift: ExactDecimal = { unscaled: 0n, scale: 0 }
    let currencyParity = true
    if (!(partitioned.admitted && partitioned.evaluated)) {
      currencyParity = false
      bugs.push({ pillar: 2, component: "q_currency_partitioned", response: partitioned })
    } else {
      const rows = isRecord(partitioned.rows) ? partitioned.rows : {}
      for (const [curr, cents] of oracleCentsByCurrency) {
        const expectedDec = decimalFromCents(cents)
        const rawRow = rows[curr] ?? rows[JSON.stringify(curr)]
        const row = isRecord(rawRow) ? rawRow : undefined
        if (!row || row.value === undefined || row.value === null) {
          currencyParity = false
          bugs.push({ pillar: 2, component: `missing currency bucket ${curr}`, rows })
          continue
        }
        const got = yield* parseDecimal(String(row.value))
        const drift = decimalAbsDiff(got, expectedDec)
        if (decimalGreaterThan(drift, maxDecimalDrift)) {
          maxDecimalDrift = drift
        }
        if (!decimalEquals(got, expectedDec)) {
          currencyParity = false
          bugs.push({
            pillar: 2,
            component: `decimal drift for ${curr}`,
            expected: formatDecimal(expectedDec),
            got: formatDecimal(got),
          })
        }
      }
    }

    const usdFiltered = byId.get("q_usd_filtered") ?? {}
    let usdExact = false
    if (usdFiltered.admitted && usdFiltered.evaluated) {
      const rows = isRecord(usdFiltered.rows) ? usdFiltered.rows : {}
      const nullRow = isRecord(rows.null) ? rows.null : undefined
      const usdVal = yield* parseDecimal(String(nullRow?.value ?? "0"))
      const expectedUsd = decimalFromCents(oracleCentsByCurrency.get("USD") ?? 0n)
      usdExact = decimalEquals(usdVal, expectedUsd)
      if (!usdExact) {
        bugs.push({
          pillar: 2,
          component: "usd_filtered_mismatch",
          expected: formatDecimal(expectedUsd),
          got: formatDecimal(usdVal),
        })
      }
    } else {
      bugs.push({ pillar: 2, component: "q_usd_filtered", response: usdFiltered })
    }

    const mixedTrap = byId.get("q_mixed_currency_trap") ?? {}
    const mixedRefused = mixedTrap.admitted === false
    const mixedDiags = Array.isArray(mixedTrap.diagnostics) ? mixedTrap.diagnostics.filter(isRecord) : []
    const mixedDiagCodes = mixedDiags.map(d => String(d.code ?? ""))
    if (!mixedRefused) {
      bugs.push({ pillar: 2, component: "mixed_currency_not_refused", response: mixedTrap })
    }

    const fanoutTrap = byId.get("q_fanout_group_by_line_trap") ?? {}
    const fanoutRefused = fanoutTrap.admitted === false
    const fanoutDiags = Array.isArray(fanoutTrap.diagnostics) ? fanoutTrap.diagnostics.filter(isRecord) : []
    const fanoutDiagCodes = fanoutDiags.map(d => String(d.code ?? ""))
    if (!fanoutRefused) {
      bugs.push({ pillar: 2, component: "fanout_expanded_grain_not_refused", response: fanoutTrap })
    }

    let sumNaive = 0n
    let sumExact = 0n
    for (const v of oracleNaiveFanoutCents.values()) sumNaive += v
    for (const v of oracleCentsByCurrency.values()) sumExact += v
    const naiveOvercountFactor = sumExact > 0n ? Number(sumNaive) / Number(sumExact) : 0

    const metrics: JsonRecord = {
      ledger_verified: ledgerVerified,
      orders_committed: ordersData.length,
      order_lines_linked: linesData.length,
      decimal_oracle_exact_parity: currencyParity && usdExact,
      max_decimal_drift: formatDecimal(maxDecimalDrift),
      naive_sql_fanout_overcount_multiplier: Math.round(naiveOvercountFactor * 1000) / 1000,
      mixed_currency_refused: mixedRefused,
      mixed_currency_diagnostic_codes: mixedDiagCodes,
      fanout_expanded_grain_refused: fanoutRefused,
      fanout_diagnostic_codes: fanoutDiagCodes,
    }
    return [metrics, bugs] as const
  })
}

export function runPillar2(tools: ToolPaths): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    const [chaosMetrics, chaosBugs] = yield* runChaosBackfill(tools)
    const [oracleMetrics, oracleBugs] = yield* runMetricDecimalOracle(tools)
    const allBugs = [...chaosBugs, ...oracleBugs]
    const passed =
      chaosMetrics.chaos_accounting_exact === true &&
      chaosMetrics.chaos_idempotent_replay_zero_duplicates === true &&
      chaosMetrics.chaos_tamper_upload_changed_refused === true &&
      oracleMetrics.ledger_verified === true &&
      oracleMetrics.decimal_oracle_exact_parity === true &&
      oracleMetrics.mixed_currency_refused === true &&
      oracleMetrics.fanout_expanded_grain_refused === true &&
      allBugs.length === 0

    return {
      pillar: 2,
      name: "tpcdi_chaos_and_metric_decimal_oracle",
      seed: SEED,
      passed,
      metrics: { ...chaosMetrics, ...oracleMetrics },
      bugs: allBugs,
    }
  })
}

const main = Effect.gen(function* () {
  const tools = yield* discoverTools()
  const result = yield* runPillar2(tools)
  yield* writeLine(stringifySorted(result))
  return result.passed === true ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
