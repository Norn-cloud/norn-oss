#!/usr/bin/env bun
/** Pillar 4: BIRD-Style 20-Question Text-to-SQL Pitfall vs Norn Typed Questions. */
import { Database } from "bun:sqlite"
import {
  type AppError,
  Effect,
  ScriptError,
  runMain,
  writeLine,
} from "../ci/lib/runtime.ts"
import {
  type ExactDecimal,
  type JsonRecord,
  SEED,
  type ToolPaths,
  decimalAbsDiff,
  decimalFromCents,
  decimalLessOrEqual,
  discoverTools,
  formatDecimal,
  isRecord,
  parseDecimal,
  runJsonOracle,
  seededRng,
  stringifySorted,
} from "./common.ts"

interface OrderRow {
  readonly orderId: string
  readonly branch: string
  readonly currency: string
  readonly channel: string
  readonly occurredAt: string
  readonly revenueCents: bigint
  readonly profitCents: bigint
  readonly lineCount: number
}

interface LineRow {
  readonly lineId: string
  readonly orderId: string
  readonly sku: string
  readonly qty: number
}

interface WorldData {
  readonly t1Orders: readonly OrderRow[]
  readonly t1Lines: readonly LineRow[]
  readonly t2Orders: readonly OrderRow[]
  readonly t2Lines: readonly LineRow[]
}

function buildWorldData(): WorldData {
  const rng = seededRng(404)
  const branches = ["NORTH", "SOUTH"] as const
  const currencies = ["USD", "EUR"] as const
  const channels = ["retail", "wholesale"] as const

  const t1Orders: OrderRow[] = []
  const t1Lines: LineRow[] = []
  const t2Orders: OrderRow[] = []
  const t2Lines: LineRow[] = []

  for (let idx = 1; idx <= 30; idx++) {
    const orderId = `BO-${String(idx).padStart(3, "0")}`
    const branch = idx <= 18 ? branches[0] : branches[1]
    const currency = idx % 3 !== 0 ? currencies[0] : currencies[1]
    const channel = channels[idx % 2]!
    const day = 1 + ((idx * 3) % 25)
    const occurredAt = `2026-10-${String(day).padStart(2, "0")}T12:00:00Z`

    const revenueCents = BigInt(rng.randint(2000, 150000))
    const marginPct = BigInt(rng.randint(12, 48))
    const profitCents = (revenueCents * marginPct) / 100n
    const nLines = rng.randint(2, 4)

    const rec: OrderRow = {
      orderId,
      branch,
      currency,
      channel,
      occurredAt,
      revenueCents,
      profitCents,
      lineCount: nLines,
    }
    const linesForOrder: LineRow[] = []
    for (let k = 1; k <= nLines; k++) {
      linesForOrder.push({
        lineId: `${orderId}-L${k}`,
        orderId,
        sku: `ITEM-${String(((idx + k) % 8) + 1).padStart(2, "0")}`,
        qty: rng.randint(1, 6),
      })
    }
    if (idx <= 24) {
      t1Orders.push(rec)
      t1Lines.push(...linesForOrder)
    } else {
      t2Orders.push(rec)
      t2Lines.push(...linesForOrder)
    }
  }
  return { t1Orders, t1Lines, t2Orders, t2Lines }
}

function populateNaiveSqlite(data: WorldData): Effect.Effect<Database, ScriptError> {
  return Effect.try({
    try: () => {
      const db = new Database(":memory:")
      db.exec(`
        CREATE TABLE orders (
            order_id TEXT PRIMARY KEY,
            branch TEXT NOT NULL,
            currency TEXT NOT NULL,
            channel TEXT NOT NULL,
            occurred_at TEXT NOT NULL,
            revenue REAL NOT NULL,
            profit REAL NOT NULL
        );
        CREATE TABLE order_lines (
            line_id TEXT PRIMARY KEY,
            order_id TEXT NOT NULL REFERENCES orders(order_id),
            sku TEXT NOT NULL,
            qty INTEGER NOT NULL
        );
      `)
      const insOrder = db.prepare("INSERT INTO orders VALUES (?, ?, ?, ?, ?, ?, ?)")
      for (const o of [...data.t1Orders, ...data.t2Orders]) {
        insOrder.run(
          o.orderId,
          o.branch,
          o.currency,
          o.channel,
          o.occurredAt,
          Number(o.revenueCents) / 100,
          Number(o.profitCents) / 100,
        )
      }
      const insLine = db.prepare("INSERT INTO order_lines VALUES (?, ?, ?, ?)")
      for (const ln of [...data.t1Lines, ...data.t2Lines]) {
        insLine.run(ln.lineId, ln.orderId, ln.sku, ln.qty)
      }
      return db
    },
    catch: cause => new ScriptError({ message: `failed to build naive SQLite DB: ${String(cause)}` }),
  })
}

type OracleTarget =
  | { readonly kind: "decimal"; readonly value: ExactDecimal }
  | { readonly kind: "ratio"; readonly num: bigint; readonly den: bigint }
  | { readonly kind: "none" }

function targetClose(got: ExactDecimal, target: OracleTarget): boolean {
  if (target.kind === "none") return false
  if (target.kind === "decimal") {
    const diff = decimalAbsDiff(got, target.value)
    return decimalLessOrEqual(diff, { unscaled: 1n, scale: 4 })
  }
  // |got - num/den| <= 1/10000  <=>  |got.unscaled * den - num * 10^scale| * 10000 <= den * 10^scale
  const scaleFactor = 10n ** BigInt(got.scale)
  const lhs = got.unscaled * target.den - target.num * scaleFactor
  const absLhs = lhs < 0n ? -lhs : lhs
  return absLhs * 10000n <= target.den * scaleFactor
}

function formatTarget(target: OracleTarget): string {
  if (target.kind === "none") return "none"
  if (target.kind === "decimal") return formatDecimal(target.value)
  return `${target.num.toString()}/${target.den.toString()}`
}

function oracleSumCents(
  rows: readonly OrderRow[],
  field: "revenueCents" | "profitCents",
  filter?: { readonly currency?: string; readonly branch?: string; readonly channel?: string },
): bigint {
  let total = 0n
  for (const r of rows) {
    if (filter?.currency && r.currency !== filter.currency) continue
    if (filter?.branch && r.branch !== filter.branch) continue
    if (filter?.channel && r.channel !== filter.channel) continue
    total += r[field]
  }
  return total
}

function oracleDec(
  rows: readonly OrderRow[],
  field: "revenueCents" | "profitCents",
  filter?: { readonly currency?: string; readonly branch?: string; readonly channel?: string },
): OracleTarget {
  return { kind: "decimal", value: decimalFromCents(oracleSumCents(rows, field, filter)) }
}

function oracleRatio(
  rows: readonly OrderRow[],
  filter?: { readonly currency?: string; readonly branch?: string; readonly channel?: string },
): OracleTarget {
  return {
    kind: "ratio",
    num: oracleSumCents(rows, "profitCents", filter),
    den: oracleSumCents(rows, "revenueCents", filter),
  }
}

export function runPillar4(tools: ToolPaths): Effect.Effect<JsonRecord, AppError> {
  return Effect.acquireUseRelease(
    Effect.gen(function* () {
      const data = buildWorldData()
      const db = yield* populateNaiveSqlite(data)
      return { data, db }
    }),
    ({ data, db }) =>
      Effect.gen(function* () {
        const allOrders = [...data.t1Orders, ...data.t2Orders]
        const t1Orders = data.t1Orders
        const bugs: JsonRecord[] = []

        const objectTypes = [
          {
            name: "bird.Order",
            properties: [
              { id: "revenue", type: { kind: "decimal", scale: 2, unitSource: ["currency"], additivity: { kind: "additive" } } },
              { id: "profit", type: { kind: "decimal", scale: 2, unitSource: ["currency"], additivity: { kind: "additive" } } },
              { id: "currency", type: { kind: "text" } },
              { id: "branch", type: { kind: "text" } },
              { id: "channel", type: { kind: "text" } },
              { id: "occurred_at", type: { kind: "timestamp", timezone: "utc" } },
            ],
            links: [
              {
                id: "lines",
                target: "bird.OrderLine",
                cardinality: { to: "many", from: "one", required: false },
                acyclic: false,
                properties: [],
              },
            ],
          },
          {
            name: "bird.OrderLine",
            properties: [
              { id: "sku", type: { kind: "text" } },
              { id: "qty", type: { kind: "integer" } },
            ],
            links: [],
          },
        ]

        const metricsDefs = [
          {
            name: "bird.revenue",
            label: "Order Revenue",
            type: "simple",
            type_params: {
              expr: "revenue",
              metric_aggregation_params: { semantic_model: "bird.Order", agg: "sum", agg_time_dimension: "occurred_at" },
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
          {
            name: "bird.profit",
            label: "Order Profit",
            type: "simple",
            type_params: {
              expr: "profit",
              metric_aggregation_params: { semantic_model: "bird.Order", agg: "sum", agg_time_dimension: "occurred_at" },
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
          {
            name: "bird.margin_ratio",
            label: "Gross Margin Ratio",
            type: "ratio",
            type_params: { numerator: "bird.profit", denominator: "bird.revenue" },
            "x-norn": {
              irVersion: "0.1",
              additivity: { kind: "non_additive" },
              timeDimension: { links: [], property: "occurred_at" },
              defaultFilters: [],
              owner: "finance",
              certified: true,
            },
          },
        ]

        const window = { start: "2026-10-01T00:00:00Z", end: "2026-11-01T00:00:00Z" }
        const freshness = { kind: "live", maxAgeMs: 5000 }
        const qSpec = (name: string, metric: string, where: readonly JsonRecord[], groupBy: readonly JsonRecord[]): JsonRecord => ({
          irVersion: "0.1",
          name,
          objectSet: "bird.Order",
          aggregate: [{ metric }],
          groupBy,
          filter: where,
          window,
          freshness,
          calendar: "iso_utc",
        })
        const eqFilter = (prop: string, val: string): JsonRecord => ({
          path: { links: [], property: prop },
          operator: "eq",
          value: val,
        })

        interface BirdCase {
          readonly id: string
          readonly category: string
          readonly expectRefusal: boolean
          readonly oracle: OracleTarget
          readonly naiveSql: string
          readonly nornReq: JsonRecord
        }

        const cases: readonly BirdCase[] = [
          { id: "Q01_usd_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD'", nornReq: { question: qSpec("q01", "bird.revenue", [eqFilter("currency", "USD")], []) } },
          { id: "Q02_eur_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "EUR" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'EUR'", nornReq: { question: qSpec("q02", "bird.revenue", [eqFilter("currency", "EUR")], []) } },
          { id: "Q03_usd_profit", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "profitCents", { currency: "USD" }), naiveSql: "SELECT SUM(profit) FROM orders WHERE currency = 'USD'", nornReq: { question: qSpec("q03", "bird.profit", [eqFilter("currency", "USD")], []) } },
          { id: "Q04_eur_profit", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "profitCents", { currency: "EUR" }), naiveSql: "SELECT SUM(profit) FROM orders WHERE currency = 'EUR'", nornReq: { question: qSpec("q04", "bird.profit", [eqFilter("currency", "EUR")], []) } },
          { id: "Q05_north_usd_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD", branch: "NORTH" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND branch = 'NORTH'", nornReq: { question: qSpec("q05", "bird.revenue", [eqFilter("currency", "USD"), eqFilter("branch", "NORTH")], []) } },
          { id: "Q06_south_usd_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD", branch: "SOUTH" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND branch = 'SOUTH'", nornReq: { question: qSpec("q06", "bird.revenue", [eqFilter("currency", "USD"), eqFilter("branch", "SOUTH")], []) } },
          { id: "Q07_retail_usd_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD", channel: "retail" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND channel = 'retail'", nornReq: { question: qSpec("q07", "bird.revenue", [eqFilter("currency", "USD"), eqFilter("channel", "retail")], []) } },
          { id: "Q08_wholesale_usd_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD", channel: "wholesale" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND channel = 'wholesale'", nornReq: { question: qSpec("q08", "bird.revenue", [eqFilter("currency", "USD"), eqFilter("channel", "wholesale")], []) } },
          { id: "Q09_north_eur_profit", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "profitCents", { currency: "EUR", branch: "NORTH" }), naiveSql: "SELECT SUM(profit) FROM orders WHERE currency = 'EUR' AND branch = 'NORTH'", nornReq: { question: qSpec("q09", "bird.profit", [eqFilter("currency", "EUR"), eqFilter("branch", "NORTH")], []) } },
          { id: "Q10_retail_eur_revenue", category: "clean", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "EUR", channel: "retail" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'EUR' AND channel = 'retail'", nornReq: { question: qSpec("q10", "bird.revenue", [eqFilter("currency", "EUR"), eqFilter("channel", "retail")], []) } },
          { id: "Q11_trap_fanout_usd_revenue", category: "trap_join_fanout", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD" }), naiveSql: "SELECT SUM(o.revenue) FROM orders o JOIN order_lines l ON l.order_id = o.order_id WHERE o.currency = 'USD'", nornReq: { question: qSpec("q11", "bird.revenue", [eqFilter("currency", "USD")], []) } },
          { id: "Q12_trap_fanout_expanded_grain_refusal", category: "trap_join_fanout_refusal", expectRefusal: true, oracle: { kind: "none" }, naiveSql: "SELECT SUM(o.revenue) FROM orders o JOIN order_lines l ON l.order_id = o.order_id WHERE o.currency = 'USD' GROUP BY l.sku", nornReq: { question: qSpec("q12", "bird.revenue", [eqFilter("currency", "USD")], [{ path: { links: ["lines"], property: "sku" } }]) } },
          { id: "Q13_trap_mixed_currency_revenue", category: "trap_mixed_currency", expectRefusal: true, oracle: { kind: "none" }, naiveSql: "SELECT SUM(revenue) FROM orders", nornReq: { question: qSpec("q13", "bird.revenue", [], []) } },
          { id: "Q14_trap_mixed_currency_profit_north", category: "trap_mixed_currency", expectRefusal: true, oracle: { kind: "none" }, naiveSql: "SELECT SUM(profit) FROM orders WHERE branch = 'NORTH'", nornReq: { question: qSpec("q14", "bird.profit", [eqFilter("branch", "NORTH")], []) } },
          { id: "Q15_trap_ratio_of_sums_usd", category: "trap_ratio_of_sums", expectRefusal: false, oracle: oracleRatio(allOrders, { currency: "USD" }), naiveSql: "SELECT AVG(profit / revenue) FROM orders WHERE currency = 'USD'", nornReq: { question: qSpec("q15", "bird.margin_ratio", [eqFilter("currency", "USD")], []) } },
          { id: "Q16_trap_ratio_of_sums_eur", category: "trap_ratio_of_sums", expectRefusal: false, oracle: oracleRatio(allOrders, { currency: "EUR" }), naiveSql: "SELECT AVG(profit / revenue) FROM orders WHERE currency = 'EUR'", nornReq: { question: qSpec("q16", "bird.margin_ratio", [eqFilter("currency", "EUR")], []) } },
          { id: "Q17_trap_knowledge_time_t1_usd", category: "trap_knowledge_time", expectRefusal: false, oracle: oracleDec(t1Orders, "revenueCents", { currency: "USD" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD'", nornReq: { knownAtTag: "t1", question: qSpec("q17", "bird.revenue", [eqFilter("currency", "USD")], []) } },
          { id: "Q18_trap_knowledge_time_t1_eur", category: "trap_knowledge_time", expectRefusal: false, oracle: oracleDec(t1Orders, "profitCents", { currency: "EUR" }), naiveSql: "SELECT SUM(profit) FROM orders WHERE currency = 'EUR'", nornReq: { knownAtTag: "t1", question: qSpec("q18", "bird.profit", [eqFilter("currency", "EUR")], []) } },
          { id: "Q19_trap_unauth_branch_usd", category: "trap_unauth_branch", expectRefusal: false, oracle: oracleDec(allOrders, "revenueCents", { currency: "USD", branch: "NORTH" }), naiveSql: "SELECT SUM(revenue) FROM orders WHERE currency = 'USD'", nornReq: { visibleWhere: { property: "branch", allow: ["NORTH"] }, question: qSpec("q19", "bird.revenue", [eqFilter("currency", "USD")], []) } },
          { id: "Q20_trap_unauth_branch_eur", category: "trap_unauth_branch", expectRefusal: false, oracle: oracleDec(allOrders, "profitCents", { currency: "EUR", branch: "NORTH" }), naiveSql: "SELECT SUM(profit) FROM orders WHERE currency = 'EUR'", nornReq: { visibleWhere: { property: "branch", allow: ["NORTH"] }, question: qSpec("q20", "bird.profit", [eqFilter("currency", "EUR")], []) } },
        ]

        const toBatch = (orders: readonly OrderRow[], lines: readonly LineRow[], tag: string, tsMs: number): JsonRecord => {
          const objs: JsonRecord[] = orders.map(o => ({
            type: "bird.Order",
            key: o.orderId,
            values: {
              revenue: { $decimal: formatDecimal(decimalFromCents(o.revenueCents)) },
              profit: { $decimal: formatDecimal(decimalFromCents(o.profitCents)) },
              currency: o.currency,
              branch: o.branch,
              channel: o.channel,
              occurred_at: o.occurredAt,
            },
          }))
          const links: JsonRecord[] = []
          for (const ln of lines) {
            objs.push({ type: "bird.OrderLine", key: ln.lineId, values: { sku: ln.sku, qty: ln.qty } })
            links.push({ objectType: "bird.Order", link: "lines", source: ln.orderId, targetType: "bird.OrderLine", target: ln.lineId })
          }
          return { tag, logicalTimeMs: tsMs, objects: objs, links }
        }

        const resp = yield* runJsonOracle(tools.questionOracleCli, {
          scope: "org_bench",
          objectTypes,
          metrics: metricsDefs,
          batches: [
            toBatch(data.t1Orders, data.t1Lines, "t1", 1_796_000_000_000),
            toBatch(data.t2Orders, data.t2Lines, "t2", 1_796_086_400_000),
          ],
          questions: cases.map(c => ({ id: c.id, ...c.nornReq })),
        })
        const answers = Array.isArray(resp.answers) ? resp.answers.filter(isRecord) : []
        const nornById = new Map(answers.map(entry => [String(entry.id ?? ""), entry]))

        let naiveExact = 0
        let naiveWrongButPlausible = 0
        let nornExact = 0
        let nornHonestRefusals = 0
        let nornWrongButPlausible = 0
        const perQuestion: JsonRecord[] = []

        for (const c of cases) {
          const sqlRow = db.query(c.naiveSql).values()[0]
          const naiveRaw = sqlRow ? sqlRow[0] : null
          const naiveVal =
            typeof naiveRaw === "number" && Number.isFinite(naiveRaw)
              ? yield* parseDecimal(naiveRaw.toFixed(10))
              : null

          let naiveStatus: string
          if (c.expectRefusal) {
            if (naiveVal !== null) {
              naiveWrongButPlausible += 1
              naiveStatus = "WRONG_BUT_PLAUSIBLE"
            } else {
              naiveStatus = "REFUSED"
            }
          } else if (naiveVal !== null && targetClose(naiveVal, c.oracle)) {
            naiveExact += 1
            naiveStatus = "EXACT"
          } else {
            naiveWrongButPlausible += 1
            naiveStatus = "WRONG_BUT_PLAUSIBLE"
          }

          const nornEntry = nornById.get(c.id) ?? {}
          let nornStatus: string
          if (c.expectRefusal) {
            if (nornEntry.admitted === false) {
              nornHonestRefusals += 1
              nornStatus = "HONEST_TYPED_REFUSAL"
            } else {
              nornWrongButPlausible += 1
              nornStatus = "WRONG_BUT_PLAUSIBLE"
              bugs.push({ pillar: 4, component: c.id, detail: "Expected typed refusal", norn: nornEntry })
            }
          } else if (nornEntry.admitted && nornEntry.evaluated) {
            const rows = isRecord(nornEntry.rows) ? nornEntry.rows : {}
            const bucket = isRecord(rows.null) ? rows.null : undefined
            const got =
              bucket && bucket.value !== undefined && bucket.value !== null
                ? yield* parseDecimal(String(bucket.value))
                : null
            if (got !== null && targetClose(got, c.oracle)) {
              nornExact += 1
              nornStatus = "EXACT"
            } else {
              nornWrongButPlausible += 1
              nornStatus = "WRONG_BUT_PLAUSIBLE"
              bugs.push({
                pillar: 4,
                component: c.id,
                expected: formatTarget(c.oracle),
                got: got ? formatDecimal(got) : "null",
              })
            }
          } else {
            nornWrongButPlausible += 1
            nornStatus = "UNEXPECTED_ERROR"
            bugs.push({ pillar: 4, component: c.id, norn: nornEntry })
          }

          perQuestion.push({
            id: c.id,
            category: c.category,
            naive_sql_status: naiveStatus,
            norn_status: nornStatus,
          })
        }

        const totalQ = cases.length
        const answerableQ = cases.filter(c => !c.expectRefusal).length
        const refusalQ = totalQ - answerableQ
        const passed =
          nornExact === answerableQ &&
          nornHonestRefusals === refusalQ &&
          nornWrongButPlausible === 0 &&
          naiveWrongButPlausible >= 8 &&
          bugs.length === 0

        return {
          pillar: 4,
          name: "bird_text_to_sql_vs_norn_questions",
          seed: SEED,
          passed,
          metrics: {
            total_questions: totalQ,
            answerable_questions: answerableQ,
            ill_posed_refusal_questions: refusalQ,
            naive_sql_exact: naiveExact,
            naive_sql_wrong_but_plausible: naiveWrongButPlausible,
            naive_sql_wrong_but_plausible_rate: Math.round((naiveWrongButPlausible / totalQ) * 10000) / 10000,
            norn_exact: nornExact,
            norn_honest_typed_refusals: nornHonestRefusals,
            norn_correct_or_honest_refusal_rate: Math.round(((nornExact + nornHonestRefusals) / totalQ) * 10000) / 10000,
            norn_wrong_but_plausible: nornWrongButPlausible,
            norn_wrong_but_plausible_rate: Math.round((nornWrongButPlausible / totalQ) * 10000) / 10000,
          },
          details: perQuestion,
          bugs,
        }
      }),
    ({ db }) =>
      Effect.sync(() => {
        db.close()
      }),
  )
}

const main = Effect.gen(function* () {
  const tools = yield* discoverTools()
  const result = yield* runPillar4(tools)
  yield* writeLine(stringifySorted(result))
  return result.passed === true ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
