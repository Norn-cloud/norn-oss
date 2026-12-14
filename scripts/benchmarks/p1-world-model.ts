#!/usr/bin/env bun
/** Pillar 1: Enterprise World-Model, BURR SQLite Introspect & 4-Version Rule Evolution. */
import { Database } from "bun:sqlite"
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  ensureDir,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "../ci/lib/runtime.ts"
import {
  type JsonRecord,
  SEED,
  type ToolPaths,
  discoverTools,
  isRecord,
  parseJsonRecord,
  runCmd,
  sha256Hex,
  stringifySorted,
} from "./common.ts"

const ERP_DDL = `
PRAGMA foreign_keys = ON;

CREATE TABLE vendors (
    vendor_id TEXT PRIMARY KEY,
    vendor_code TEXT NOT NULL UNIQUE,
    legal_name TEXT NOT NULL,
    tier TEXT NOT NULL CHECK (tier IN ('preferred', 'standard', 'probation')),
    active INTEGER NOT NULL
);

CREATE TABLE purchase_orders (
    po_id TEXT PRIMARY KEY,
    vendor_id TEXT NOT NULL REFERENCES vendors(vendor_id),
    order_date DATE NOT NULL,
    currency TEXT NOT NULL CHECK (currency IN ('USD', 'EUR')),
    total_amount DECIMAL(12,2) NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'approved', 'closed'))
);

CREATE TABLE po_lines (
    line_id TEXT PRIMARY KEY,
    po_id TEXT NOT NULL REFERENCES purchase_orders(po_id),
    sku TEXT NOT NULL,
    quantity INTEGER NOT NULL,
    unit_price DECIMAL(12,2) NOT NULL,
    line_total DECIMAL(12,2) NOT NULL
);

CREATE TABLE goods_receipts (
    receipt_id TEXT PRIMARY KEY,
    po_id TEXT NOT NULL REFERENCES purchase_orders(po_id),
    received_date DATE NOT NULL,
    received_qty INTEGER NOT NULL,
    warehouse_code TEXT NOT NULL
);

CREATE TABLE invoices (
    invoice_id TEXT PRIMARY KEY,
    po_id TEXT NOT NULL REFERENCES purchase_orders(po_id),
    invoice_number TEXT NOT NULL UNIQUE,
    invoice_date DATE NOT NULL,
    billed_amount DECIMAL(12,2) NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'matched', 'paid'))
);

CREATE TABLE payments (
    payment_id TEXT PRIMARY KEY,
    invoice_id TEXT NOT NULL REFERENCES invoices(invoice_id),
    paid_date DATE NOT NULL,
    paid_amount DECIMAL(12,2) NOT NULL,
    reference_code TEXT NOT NULL UNIQUE
);
`

function buildErpSqlite(dbPath: string): Effect.Effect<void, ScriptError> {
  return Effect.try({
    try: () => {
      const db = new Database(dbPath)
      db.exec(ERP_DDL)
      db.exec("INSERT INTO vendors VALUES ('V-001', 'ACME-US', 'Acme Industrial Supply', 'preferred', 1)")
      db.exec("INSERT INTO purchase_orders VALUES ('PO-1001', 'V-001', '2026-10-01', 'USD', 12500.00, 'approved')")
      db.exec("INSERT INTO po_lines VALUES ('POL-1', 'PO-1001', 'SKU-900', 50, 250.00, 12500.00)")
      db.exec("INSERT INTO goods_receipts VALUES ('GR-1001', 'PO-1001', '2026-10-05', 50, 'WH-EAST')")
      db.exec("INSERT INTO invoices VALUES ('INV-1001', 'PO-1001', 'INV-2026-001', '2026-10-06', 12500.00, 'matched')")
      db.exec("INSERT INTO payments VALUES ('PAY-1001', 'INV-1001', '2026-10-10', 12500.00, 'ACH-88412')")
      db.close()
    },
    catch: cause => new ScriptError({ message: `failed to build ERP SQLite DB: ${String(cause)}` }),
  })
}

function evolutionPackTs(version: number): string {
  const extraLaws: string[] = []
  let precondition = "x.input.amount > 0 && x.input.received_amount >= 0"
  if (version >= 2) {
    extraLaws.push(`export const HighValueApproval = Norn.law("high_value_approval", {
  on: PurchaseOrder,
  when: po => po.amount > 10000,
  must: po => po.approved_by !== "",
  because: "v2 tightened threshold: purchase orders above 10,000 require an explicit approver",
});`)
    precondition =
      "x.input.amount > 0 && x.input.received_amount >= 0 " +
      "&& (x.input.amount <= 10000 || x.input.approved_by !== '')"
  }
  if (version >= 3) {
    extraLaws.push(`export const ReceiptConservation = Norn.law("receipt_conservation", {
  on: PurchaseOrder,
  must: po => po.received_amount <= po.amount,
  because: "v3 conservation check: received value cannot exceed ordered value",
});`)
    precondition += " && x.input.received_amount <= x.input.amount"
  }
  if (version >= 4) {
    extraLaws.push(`export const RetireLegacyException = Norn.law("retire_legacy_exception", {
  on: PurchaseOrder,
  must: po => po.legacy_exception === false,
  because: "v4 policy retirement: legacy approval exceptions are retired",
});`)
    precondition += " && x.input.legacy_exception === false"
  }
  const lawsBlock = extraLaws.join("\n\n")
  const semver = `${version}.0.0`
  return `import { Schema } from "effect";
import { Norn } from "@norn/authoring";

const POFields = Schema.Struct({
  po_id: Schema.String,
  vendor_code: Schema.String,
  amount: Schema.Int,
  received_amount: Schema.Int,
  approved_by: Schema.String,
  legacy_exception: Schema.Boolean,
});

export const PurchaseOrder = Norn.type({
  name: "erp.PurchaseOrder",
  title: "Purchase order",
  version: "${semver}",
  properties: POFields,
  identity: [{ name: "primary", properties: ["po_id"] }],
});

export const PositiveAmount = Norn.law("positive_amount", {
  on: PurchaseOrder,
  must: po => po.amount > 0 && po.received_amount >= 0,
  because: "v1 base rule: ordered amount is positive and received amount is non-negative",
});

${lawsBlock}

export const CreatePO = Norn.action({
  id: "erp.po.create",
  title: "Create purchase order",
  version: "${semver}",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: POFields,
  output: Schema.Struct({ po_id: Schema.String }),
  preconditions: [
    Norn.expression(Schema.Struct({ input: POFields }), x => ${precondition}),
  ],
  writes: [{ type: PurchaseOrder, change: "created" }],
  effect: {
    kind: "upsert_input_object",
    type: PurchaseOrder,
    objectIdField: "po_id",
    writeMode: { kind: "create_only" },
  },
});
`
}

const LEGACY_REPLAY_PACK_TS = `import { Schema } from "effect";
import { Norn } from "@norn/authoring";

export const IdentifiedShipment = Norn.interfaceType({
  name: "legacy.IdentifiedShipment",
  title: "Identified legacy shipment",
  version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String }),
});

export const LegacyShipment = Norn.type({
  name: "legacy.Shipment",
  title: "Legacy ERP shipment record",
  version: "1.0.0",
  implements: [IdentifiedShipment],
  properties: Schema.Struct({
    id: Schema.String,
    po_ref: Schema.String,
    quantity: Schema.Int,
    invoiced_cents: Schema.Int,
    paid_cents: Schema.Int,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
});

export const PositiveQuantity = Norn.law("positive_quantity", {
  on: LegacyShipment,
  must: row => row.quantity > 0,
  because: "Shipped quantity must be strictly positive",
});

export const PaidBeforeSettlement = Norn.law("paid_matches_invoiced", {
  on: LegacyShipment,
  must: row => row.invoiced_cents > 0 && row.paid_cents >= row.invoiced_cents,
  because: "Closed legacy shipments must be fully paid with positive invoice value",
});

export const Source = Norn.sourceSchema({
  id: "legacy.erp.source",
  title: "Legacy ERP shipment export",
  version: "1.0.0",
  source: { system: "legacy-erp", instance: "hist-01" },
  observedAt: "2026-11-01T00:00:00Z",
  adapter: { name: "csv-replay", version: "1.0.0" },
  rawMetadata: {
    uri: "evidence://legacy/shipments",
    sha256: "0000000000000000000000000000000000000000000000000000000000000000",
  },
  datasets: [{ id: "Shipments", nativeName: "Shipments", kind: "table" }],
  fields: [
    { dataset: "Shipments", name: "id", ordinal: 0, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Shipments", name: "po_ref", ordinal: 1, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Shipments", name: "quantity", ordinal: 2, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Shipments", name: "invoiced_cents", ordinal: 3, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Shipments", name: "paid_cents", ordinal: 4, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
  ],
});

const RowInput = Schema.Struct({
  id: Schema.String,
  po_ref: Schema.String,
  quantity: Schema.Int,
  invoiced_cents: Schema.Int,
  paid_cents: Schema.Int,
});

export const ShipmentMapping = Norn.mapping({
  id: "legacy.shipment.mapping",
  title: "Legacy shipment mapping",
  version: "1.0.0",
  source: Source,
  interfaces: [IdentifiedShipment],
  maps: [
    {
      id: "shipment",
      source: { dataset: "Shipments" },
      target: { type: LegacyShipment, interface: IdentifiedShipment },
      subject: Norn.expression(RowInput, input => input.id),
      sourceRecord: Norn.expression(RowInput, input => input.id),
      properties: [
        { property: "id", value: Norn.expression(RowInput, input => input.id) },
        { property: "po_ref", value: Norn.expression(RowInput, input => input.po_ref) },
        { property: "quantity", value: Norn.expression(RowInput, input => input.quantity) },
        { property: "invoiced_cents", value: Norn.expression(RowInput, input => input.invoiced_cents) },
        { property: "paid_cents", value: Norn.expression(RowInput, input => input.paid_cents) },
      ],
    },
  ],
});
`

function extractDiagnostics(doc: JsonRecord): readonly unknown[] {
  const raw = doc.diagnostics
  if (isRecord(raw)) {
    return Array.isArray(raw.diagnostics) ? raw.diagnostics : []
  }
  return Array.isArray(raw) ? raw : []
}

export function runPillar1(tools: ToolPaths): Effect.Effect<JsonRecord, AppError> {
  return withTempDir("norn-p1-", work =>
    Effect.gen(function* () {
      const bugs: JsonRecord[] = []
      const dbPath = join(work, "erp_burr.sqlite")
      const draftPath = join(work, "erp_burr.draft.ts")
      yield* buildErpSqlite(dbPath)

      const intro = yield* runCmd(
        [tools.nornCli, "source", "introspect", "erp_burr.sqlite", "--namespace", "erp.burr", "--out", "erp_burr.draft.ts", "--json"],
        { cwd: work },
      )
      if (intro.exitCode !== 0) {
        bugs.push({
          pillar: 1,
          component: "norn source introspect",
          detail: intro.stderr.trim() || intro.stdout.trim(),
        })
        return { pillar: 1, name: "world_model_burr_evolution", passed: false, bugs }
      }

      const introReport = yield* parseJsonRecord(intro.stdout, "introspect")
      const tables = Array.isArray(introReport.tables) ? introReport.tables.filter(isRecord) : []
      const tableCount = tables.length
      const fkLinks = tables.reduce((acc, t) => acc + (Array.isArray(t.links) ? t.links.length : 0), 0)

      const checkIntro = yield* runCmd(
        [tools.nornCli, "check", "--source", draftPath, "--org", "org_bench", "--env", "bench", "--json"],
        { cwd: work },
      )
      const introCheckDoc = checkIntro.stdout.trim()
        ? yield* parseJsonRecord(checkIntro.stdout, "check intro")
        : {}
      const introAdmitted = Boolean(introCheckDoc.admitted)
      const introDiags = extractDiagnostics(introCheckDoc)
      const introDiagCount = introDiags.length
      if (checkIntro.exitCode !== 0 || !introAdmitted || introDiagCount !== 0) {
        bugs.push({
          pillar: 1,
          component: "norn check on introspected SQLite draft",
          exitCode: checkIntro.exitCode,
          admitted: introAdmitted,
          diagnostics: introDiags,
          stderr: checkIntro.stderr.trim(),
        })
      }

      const evoDir = join(work, "evolution")
      yield* ensureDir(evoDir)
      const versionChecks: JsonRecord[] = []
      for (const ver of [1, 2, 3, 4]) {
        const src = join(evoDir, `v${ver}.ts`)
        yield* writeFileText(src, evolutionPackTs(ver))
        const chk = yield* runCmd(
          [tools.nornCli, "check", "--source", src, "--org", "org_bench", "--env", "bench", "--json"],
          { cwd: evoDir },
        )
        const doc = chk.stdout.trim() ? yield* parseJsonRecord(chk.stdout, `check v${ver}`) : {}
        const diags = extractDiagnostics(doc)
        const ok = chk.exitCode === 0 && doc.admitted === true && diags.length === 0
        versionChecks.push({
          version: `v${ver}`,
          admitted: Boolean(doc.admitted),
          diagnostics: diags.length,
        })
        if (!ok) {
          bugs.push({
            pillar: 1,
            component: `norn check v${ver}`,
            diagnostics: diags,
            stderr: chk.stderr.trim(),
          })
        }
      }

      const admin = { userId: "admin1", roles: ["admin"] }
      const buyer = { userId: "buyer1", roles: ["member"] }
      const evoScenario = {
        name: "p1-rule-evolution-v1-to-v4",
        org: "org_bench",
        env: "bench",
        clockMs: 1_796_000_000_000,
        pack: { source: "v1.ts" },
        steps: [
          {
            op: "action",
            actionId: "erp.po.create",
            idempotencyKey: "v1-po-small",
            actor: buyer,
            input: { po_id: "PO-1", vendor_code: "V-001", amount: 8000, received_amount: 4000, approved_by: "", legacy_exception: false },
            expect: { ok: true, assertReceipt: true },
          },
          {
            op: "action",
            actionId: "erp.po.create",
            idempotencyKey: "v1-po-high-approved",
            actor: buyer,
            input: { po_id: "PO-2", vendor_code: "V-001", amount: 15000, received_amount: 10000, approved_by: "vp.finance", legacy_exception: false },
            expect: { ok: true, assertReceipt: true },
          },
          { op: "plan", actor: admin, source: "v2.ts", expect: { ok: true, unchanged: false, baseVersion: 2, nextVersion: 3 } },
          { op: "apply", actor: admin, source: "v2.ts", expectedVersion: 2, expect: { ok: true, definitionsVersion: 3 } },
          {
            op: "action",
            actionId: "erp.po.create",
            idempotencyKey: "v2-unapproved-high-refused",
            actor: buyer,
            input: { po_id: "PO-3-BAD", vendor_code: "V-001", amount: 12000, received_amount: 0, approved_by: "", legacy_exception: false },
            expect: { ok: false },
          },
          { op: "plan", actor: admin, source: "v3.ts", expect: { ok: true, unchanged: false, baseVersion: 3, nextVersion: 4 } },
          { op: "apply", actor: admin, source: "v3.ts", expectedVersion: 3, expect: { ok: true, definitionsVersion: 4 } },
          {
            op: "action",
            actionId: "erp.po.create",
            idempotencyKey: "v3-over-receipt-refused",
            actor: buyer,
            input: { po_id: "PO-4-BAD", vendor_code: "V-001", amount: 5000, received_amount: 6000, approved_by: "vp.finance", legacy_exception: false },
            expect: { ok: false },
          },
          { op: "plan", actor: admin, source: "v4.ts", expect: { ok: true, unchanged: false, baseVersion: 4, nextVersion: 5 } },
          { op: "apply", actor: admin, source: "v4.ts", expectedVersion: 4, expect: { ok: true, definitionsVersion: 5 } },
          {
            op: "action",
            actionId: "erp.po.create",
            idempotencyKey: "v4-legacy-exception-refused",
            actor: buyer,
            input: { po_id: "PO-5-LEGACY", vendor_code: "V-001", amount: 4000, received_amount: 4000, approved_by: "vp.finance", legacy_exception: true },
            expect: { ok: false },
          },
          {
            op: "action",
            actionId: "erp.po.create",
            idempotencyKey: "v4-valid-po",
            actor: buyer,
            input: { po_id: "PO-6-OK", vendor_code: "V-001", amount: 18000, received_amount: 18000, approved_by: "cfo", legacy_exception: false },
            expect: { ok: true, assertReceipt: true },
          },
        ],
      }
      const evoScenarioPath = join(evoDir, "evolution.scenario.json")
      yield* writeFileText(evoScenarioPath, JSON.stringify(evoScenario))
      const evoRun = yield* runCmd([tools.nornCli, "test", "--json", evoScenarioPath], { cwd: evoDir })
      const evoReport = evoRun.stdout.trim() ? yield* parseJsonRecord(evoRun.stdout, "evolution scenario") : {}
      const evoOk = evoRun.exitCode === 0
      if (!evoOk) {
        bugs.push({
          pillar: 1,
          component: "4-version rule evolution scenario",
          report: evoReport,
          stderr: evoRun.stderr.trim(),
        })
      }

      const replayDir = join(work, "replay")
      yield* ensureDir(replayDir)
      yield* writeFileText(join(replayDir, "legacy.ts"), LEGACY_REPLAY_PACK_TS)

      const legacyRows: readonly (readonly [string, string, number, number, number, string])[] = [
        ["SHP-001", "PO-101", 10, 50000, 50000, "MATCH"],
        ["SHP-002", "PO-102", 25, 125000, 125000, "MATCH"],
        ["SHP-003", "PO-103", 5, 20000, 20000, "MATCH"],
        ["SHP-001", "PO-101", 10, 50000, 50000, "MATCH_DUPLICATE_IDEMPOTENT"],
        ["SHP-NEG", "PO-104", -4, 10000, 10000, "INTENTIONAL_NORN_STRICTER"],
        ["SHP-UNPAID", "PO-105", 8, 40000, 15000, "INTENTIONAL_NORN_STRICTER"],
        ["SHP-BOTH", "PO-106", -2, 30000, 0, "INTENTIONAL_NORN_STRICTER"],
      ]
      const csvText = [
        "id,po_ref,quantity,invoiced_cents,paid_cents",
        ...legacyRows.map(([rowId, poRef, qty, inv, paid]) => `${rowId},${poRef},${qty},${inv},${paid}`),
      ].join("\n") + "\n"
      const csvSha = sha256Hex(csvText)

      const owner = { userId: "owner1", roles: ["owner"] }
      const reader = { userId: "reader1", roles: ["member"] }
      const reviewer = { userId: "reviewer1", roles: ["admin"] }
      const replayScenario = {
        name: "p1-legacy-csv-replay",
        org: "org_bench",
        env: "bench",
        clockMs: 1_796_000_100_000,
        pack: { source: "legacy.ts" },
        steps: [
          {
            op: "upload",
            actor: owner,
            fileName: "legacy_shipments.csv",
            contentType: "text/csv",
            text: csvText,
            sha256: csvSha,
            mapping: "legacy.shipment.mapping",
            dataset: "Shipments",
            expect: { ok: true, outputContains: { rows: legacyRows.length } },
          },
          { op: "get_object", type: "legacy.Shipment", id: "SHP-001", actor: reader, expect: { ok: true, fields: { id: "SHP-001", quantity: 10 } } },
          { op: "get_object", type: "legacy.Shipment", id: "SHP-002", actor: reader, expect: { ok: true, fields: { id: "SHP-002", quantity: 25 } } },
          { op: "get_object", type: "legacy.Shipment", id: "SHP-003", actor: reader, expect: { ok: true, fields: { id: "SHP-003", quantity: 5 } } },
          { op: "list_objects", type: "legacy.Shipment", actor: reader, expect: { ok: true, count: 3 } },
          { op: "assert_quarantine", type: "legacy.Shipment", id: "SHP-NEG", actor: reviewer, quarantined: true, findingCount: 1 },
          { op: "assert_quarantine", type: "legacy.Shipment", id: "SHP-UNPAID", actor: reviewer, quarantined: true, findingCount: 1 },
          { op: "assert_quarantine", type: "legacy.Shipment", id: "SHP-BOTH", actor: reviewer, quarantined: true, findingCount: 2 },
          { op: "get_object", type: "legacy.Shipment", id: "SHP-UNPAID", actor: reader, expect: { ok: false, refusalCode: "object.not_found" } },
        ],
      }
      const replayPath = join(replayDir, "replay.scenario.json")
      yield* writeFileText(replayPath, JSON.stringify(replayScenario))
      const replayRun = yield* runCmd([tools.nornCli, "test", "--json", replayPath], { cwd: replayDir })
      const replayReport = replayRun.stdout.trim() ? yield* parseJsonRecord(replayRun.stdout, "replay scenario") : {}
      const replayOk = replayRun.exitCode === 0
      if (!replayOk) {
        bugs.push({
          pillar: 1,
          component: "legacy CSV quarantine replay",
          report: replayReport,
          stderr: replayRun.stderr.trim(),
        })
      }

      const classification = {
        MATCH: replayOk ? 4 : 0,
        INTENTIONAL_NORN_STRICTER: replayOk ? 3 : 0,
        REAL_BUG: replayOk ? 0 : legacyRows.length,
      }
      const passed =
        tableCount === 6 &&
        fkLinks >= 5 &&
        introAdmitted &&
        introDiagCount === 0 &&
        evoOk &&
        replayOk &&
        bugs.length === 0

      return {
        pillar: 1,
        name: "world_model_burr_evolution",
        seed: SEED,
        passed,
        metrics: {
          burr_sqlite_tables_introspected: tableCount,
          burr_foreign_key_links_inferred: fkLinks,
          burr_draft_admitted: introAdmitted,
          burr_draft_diagnostics: introDiagCount,
          rule_evolution_versions_checked: versionChecks.length,
          rule_evolution_live_steps_passed: evoOk,
          legacy_replay_input_rows: legacyRows.length,
          legacy_replay_unique_admitted: replayOk ? 3 : 0,
          legacy_replay_unique_quarantined: replayOk ? 3 : 0,
          legacy_replay_classification: classification,
        },
        bugs,
      }
    }),
  )
}

const main = Effect.gen(function* () {
  const tools = yield* discoverTools()
  const result = yield* runPillar1(tools)
  yield* writeLine(stringifySorted(result))
  return result.passed === true ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
