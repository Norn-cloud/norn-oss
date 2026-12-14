import { spawnSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const nornBin = process.env.NORN_BIN?.trim();
if (!nornBin) {
  console.error("NORN_BIN must point to the norn CLI executable");
  process.exit(2);
}

const ORG_UNIT_SEED_TS = `import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const access = { artifactId: "journey.org_unit.access.policy", version }
const orgUnit = "org.OrgUnit"
const Empty = Schema.Struct({})
const Id = Schema.Struct({ id: Schema.String })
const OrgUnitInput = Schema.Struct({ id: Schema.String, display_name: Schema.String, unit_code: Schema.String })

export const OrgUnitSeed = Norn.type({
  name: "journey.OrgUnitSeed", title: "Organizational unit seed input", version,
  properties: Id,
  identity: [{ name: "primary", properties: ["id"] }],
})

export const EmitOrgUnit = Norn.decision({
  id: "journey.org_unit.emit", title: "Emit a foundation organizational unit", version, contract: "decide",
  scopeRequired: scope,
  input: Schema.Struct({
    slice: Empty,
    event: Schema.Struct({ input: OrgUnitInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("create"), objectType: Schema.Literal("org.OrgUnit"), key: Schema.String,
      values: Schema.Struct({
        id: Schema.String, display_name: Schema.String, unit_code: Schema.String, kind: Schema.Literal("organization"),
      }),
    })),
    commands: Schema.Array(Empty),
    timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{
    op: "create", objectType: "org.OrgUnit", key: ctx.event.input.id,
    values: {
      id: ctx.event.input.id, display_name: ctx.event.input.display_name, unit_code: ctx.event.input.unit_code, kind: "organization",
    },
  }],
  commands: [], timers: [],
}))

export const SeedOrgUnit = Norn.action({
  id: "journey.org_unit.seed", title: "Seed an organizational unit", version, access, scopeRequired: scope,
  input: OrgUnitInput, output: Id, idempotent: true, ledgered: true,
  dependencies: [{ artifactId: "org.OrgUnit.entity", version: "0.1.0", kind: "entity" }],
  effect: { kind: "upsert_input_object", type: OrgUnitSeed, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: EmitOrgUnit,
  writes: [{ type: OrgUnitSeed, change: "created" }, { type: orgUnit, change: "created" }],
})

export const SeedAccess = Norn.access({
  id: "journey.org_unit.access", title: "Journey org unit seed authority", version,
  rules: [
    { ruleId: "seed_fixture", resourceType: OrgUnitSeed, actions: [SeedOrgUnit],
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["fixture_loader"] } }] },
    { ruleId: "seed_org_unit", resourceType: orgUnit, actions: [SeedOrgUnit],
      scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["fixture_loader"] } }] },
  ],
})
`;

const SCENARIO = {
  name: "Independent cross-pack prepaid commerce journey",
  org: "org_demo",
  env: "env_test",
  clockMs: 1796565600000,
  basePacks: ["org-unit-seed.ts"],
  steps: [
    {
      op: "action",
      actionId: "journey.org_unit.seed",
      idempotencyKey: "seed:ops-north",
      actor: { userId: "seed-bot", roles: ["fixture_loader"] },
      input: { id: "ops-north", display_name: "North Fulfillment", unit_code: "NORTH" },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.party.create",
      idempotencyKey: "party:acme-seller",
      actor: { userId: "dir-admin", roles: ["org_admin"] },
      input: {
        id: "acme-seller",
        party_code: "ACME-SELLER",
        display_name: "Acme Industrial Supply",
        kind: "organization",
        org_unit_id: "ops-north",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.party.create",
      idempotencyKey: "party:globex-buyer",
      actor: { userId: "dir-admin", roles: ["org_admin"] },
      input: {
        id: "globex-buyer",
        party_code: "GLOBEX-BUYER",
        display_name: "Globex Manufacturing",
        kind: "organization",
        org_unit_id: null,
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.facility.register",
      idempotencyKey: "facility:hub-north",
      actor: { userId: "dir-admin", roles: ["org_admin"] },
      input: {
        id: "hub-north",
        facility_code: "HUB-NORTH",
        display_name: "North Regional Warehouse",
        facility_kind: "warehouse",
        org_unit_id: "ops-north",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.agreement.create",
      idempotencyKey: "agreement:prepay-usd-500",
      actor: { userId: "fin-controller", roles: ["finance_controller"] },
      input: {
        id: "prepay-usd-500",
        title: "Globex USD prepayment facility",
        agreement_kind: "prepayment",
        party_id: "globex-buyer",
        counterparty_id: "acme-seller",
        facility_id: "hub-north",
        currency: "USD",
        committed_amount: "500",
        effective_from: "2026-01-01",
        effective_to: "2027-01-01",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.agreement.activate",
      idempotencyKey: "agreement:activate:prepay-usd-500",
      actor: { userId: "fin-controller", roles: ["finance_controller"] },
      input: { id: "prepay-usd-500" },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.agreement.create",
      idempotencyKey: "agreement:prepay-eur-mismatch",
      actor: { userId: "fin-controller", roles: ["finance_controller"] },
      input: {
        id: "prepay-eur-mismatch",
        title: "Globex EUR prepayment mismatch",
        agreement_kind: "prepayment",
        party_id: "globex-buyer",
        counterparty_id: "acme-seller",
        facility_id: "hub-north",
        currency: "EUR",
        committed_amount: "500",
        effective_from: "2026-01-01",
        effective_to: "2027-01-01",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "directory.agreement.activate",
      idempotencyKey: "agreement:activate:prepay-eur-mismatch",
      actor: { userId: "fin-controller", roles: ["finance_controller"] },
      input: { id: "prepay-eur-mismatch" },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.product.register",
      idempotencyKey: "product:valve-v1",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: {
        id: "valve-v1",
        resource_code: "VALVE-V1",
        title: "Industrial check valve",
        product_kind: "good",
        taxonomy_code: "VALVE_HARDWARE",
        quantity: "0",
        unit: "1",
        valuation_method: "fifo",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.asset.receive",
      idempotencyKey: "asset:valve-01",
      actor: { userId: "warehouse-ops", roles: ["warehouse_operator"] },
      input: {
        id: "asset-valve-01",
        resource_code: "SER-V01",
        product_id: "valve-v1",
        facility_id: "hub-north",
        owner_id: "acme-seller",
        custodian_id: "acme-seller",
        serial_or_lot: "SER-V01",
        customer_custody: false,
        quantity: "1",
        unit: "1",
        valuation_method: "fifo",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.order.create",
      idempotencyKey: "order:ord-1001",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: {
        id: "ord-1001",
        order_no: "ORD-1001",
        order_kind: "sales",
        facility_id: "hub-north",
        provider_id: "acme-seller",
        receiver_id: "globex-buyer",
        product_id: "valve-v1",
        due_at: "2026-12-15T10:00:00Z",
        quantity: "1",
        unit: "1",
        total_amount: "250",
        price_currency: "USD",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.commitment_approval.request",
      idempotencyKey: "approval:req:appr-1001",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: {
        id: "appr-1001",
        approval_scope: "prepayment",
        subject_ref: "ord-1001",
        facility_id: "hub-north",
        amount: "250",
        currency: "USD",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.commitment_approval.approve",
      idempotencyKey: "approval:ok:appr-1001",
      actor: { userId: "risk-approver", roles: ["commerce_approver"] },
      input: {
        id: "appr-1001",
        rationale: "Verified prepayment agreement and order terms",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.order.promise_prepaid",
      idempotencyKey: "order:promise:mismatch",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: {
        id: "ord-1001",
        approval_id: "appr-1001",
        agreement_id: "prepay-eur-mismatch",
      },
      expect: { ok: false, refusalCode: "action.precondition_failed" },
    },
    {
      op: "get_object",
      type: "commerce.Order",
      id: "ord-1001",
      actor: { userId: "ext-auditor", roles: ["auditor"] },
      expect: { ok: true, fields: { status: "requested", phase: "draft", agreement_id: null } },
    },
    {
      op: "action",
      actionId: "commerce.order.promise_prepaid",
      idempotencyKey: "order:promise:ord-1001",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: {
        id: "ord-1001",
        approval_id: "appr-1001",
        agreement_id: "prepay-usd-500",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.order.promise_prepaid",
      idempotencyKey: "order:promise:ord-1001",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: {
        id: "ord-1001",
        approval_id: "appr-1001",
        agreement_id: "prepay-usd-500",
      },
      expect: { ok: true, replayed: true },
    },
    {
      op: "action",
      actionId: "commerce.shipment.prepare_order",
      idempotencyKey: "ship:prepare:ship-1001",
      actor: { userId: "warehouse-ops", roles: ["warehouse_operator"] },
      input: {
        id: "ship-1001",
        shipment_no: "SHIP-1001",
        shipment_kind: "outbound",
        facility_id: "hub-north",
        asset_id: "asset-valve-01",
        provider_id: "acme-seller",
        receiver_id: "globex-buyer",
        occurred_at: "2026-12-06T12:00:00Z",
        quantity: "1",
        unit: "1",
        order_id: "ord-1001",
      },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.shipment.dispatch",
      idempotencyKey: "ship:dispatch:ship-1001",
      actor: { userId: "warehouse-ops", roles: ["warehouse_operator"] },
      input: { id: "ship-1001" },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.shipment.deliver",
      idempotencyKey: "ship:deliver:ship-1001",
      actor: { userId: "warehouse-ops", roles: ["warehouse_operator"] },
      input: { id: "ship-1001", asset_id: "asset-valve-01" },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "action",
      actionId: "commerce.order.fulfil",
      idempotencyKey: "order:fulfil:ord-1001",
      actor: { userId: "sales-ops", roles: ["commerce_operator"] },
      input: { id: "ord-1001", shipment_id: "ship-1001" },
      expect: { ok: true, assertReceipt: true },
    },
    {
      op: "get_object",
      type: "commerce.Order",
      id: "ord-1001",
      actor: { userId: "ext-auditor", roles: ["auditor"] },
      expect: {
        ok: true,
        fields: {
          status: "fulfilled",
          phase: "closed",
          agreement_id: "prepay-usd-500",
          facility_id: "hub-north",
          provider_id: "acme-seller",
          receiver_id: "globex-buyer",
          prepared_by: "sales-ops",
        },
      },
    },
    {
      op: "get_object",
      type: "directory.Agreement",
      id: "prepay-usd-500",
      actor: { userId: "ext-auditor", roles: ["auditor"] },
      expect: {
        ok: true,
        fields: {
          status: "active",
          agreement_kind: "prepayment",
          party_id: "globex-buyer",
          counterparty_id: "acme-seller",
          facility_id: "hub-north",
          currency: "USD",
          committed_amount: 500,
        },
      },
    },
    {
      op: "get_object",
      type: "commerce.CommitmentApproval",
      id: "appr-1001",
      actor: { userId: "ext-auditor", roles: ["auditor"] },
      expect: {
        ok: true,
        fields: {
          decision: "approved",
          subject_ref: "ord-1001",
          facility_id: "hub-north",
          requester_principal: "sales-ops",
          approver_principal: "risk-approver",
        },
      },
    },
  ],
};

const FOUNDATION_BASES = [
  "registry/core/artifacts",
  "registry/packs/rea/artifacts",
  "registry/packs/org/artifacts",
  "registry/packs/place/artifacts",
  "registry/packs/time/artifacts",
  "registry/packs/goals/artifacts",
  "registry/packs/governance/artifacts",
  "registry/packs/agreements/artifacts",
  "registry/packs/data/artifacts",
  "registry/packs/analytics/artifacts",
  "registry/packs/sources/artifacts",
  "registry/packs/canon/artifacts",
];

const scratchDir = realpathSync(dirname(fileURLToPath(import.meta.url)));
const tmpDir = realpathSync(mkdtempSync(join(scratchDir, "run-")));

try {
  writeFileSync(join(tmpDir, "org-unit-seed.ts"), ORG_UNIT_SEED_TS, "utf8");
  const scenarioPath = join(tmpDir, "journey.scenario.json");
  writeFileSync(scenarioPath, JSON.stringify(SCENARIO, null, 2), "utf8");

  const args = [
    "test",
    "--json",
    "--org",
    "org_demo",
    "--env",
    "env_test",
    "--artifacts",
    "registry/packs/business-commerce/compiled/artifacts.json",
    ...FOUNDATION_BASES.flatMap((base) => ["--base", base]),
    "--base",
    "registry/packs/business-party-org/compiled/artifacts.json",
    scenarioPath,
  ];

  const run = spawnSync(nornBin, args, {
    cwd: process.cwd(),
    encoding: "utf8",
  });

  if (run.stdout) process.stdout.write(run.stdout);
  if (run.stderr) process.stderr.write(run.stderr);
  if (run.error) {
    console.error(`Failed to execute NORN_BIN (${nornBin}): ${run.error.message}`);
    process.exit(2);
  }
  if (run.status !== 0) {
    process.exit(run.status ?? 1);
  }

  const parsed = JSON.parse(run.stdout) as { ok?: boolean; scenarios?: Array<{ passed?: boolean }> };
  if (parsed.ok !== true || !Array.isArray(parsed.scenarios) || parsed.scenarios.length !== 1 || parsed.scenarios[0]?.passed !== true) {
    console.error("Unexpected norn test JSON outcome");
    process.exit(1);
  }
} finally {
  rmSync(tmpDir, { recursive: true, force: true });
}
