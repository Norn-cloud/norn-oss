#!/usr/bin/env python3
"""Pillar 1: Enterprise World-Model, BURR SQLite Introspect & 4-Version Rule Evolution."""

from __future__ import annotations

import json
import sqlite3
import sys
import tempfile
from pathlib import Path
from typing import Any

from common import SEED, ToolPaths, discover_tools, run_cmd, sha256_hex

ERP_DDL = """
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
"""


def _build_erp_sqlite(db_path: Path) -> None:
    conn = sqlite3.connect(str(db_path))
    try:
        conn.executescript(ERP_DDL)
        conn.execute(
            "INSERT INTO vendors VALUES ('V-001', 'ACME-US', 'Acme Industrial Supply', 'preferred', 1)"
        )
        conn.execute(
            "INSERT INTO purchase_orders VALUES ('PO-1001', 'V-001', '2026-10-01', 'USD', 12500.00, 'approved')"
        )
        conn.execute(
            "INSERT INTO po_lines VALUES ('POL-1', 'PO-1001', 'SKU-900', 50, 250.00, 12500.00)"
        )
        conn.execute(
            "INSERT INTO goods_receipts VALUES ('GR-1001', 'PO-1001', '2026-10-05', 50, 'WH-EAST')"
        )
        conn.execute(
            "INSERT INTO invoices VALUES ('INV-1001', 'PO-1001', 'INV-2026-001', '2026-10-06', 12500.00, 'matched')"
        )
        conn.execute(
            "INSERT INTO payments VALUES ('PAY-1001', 'INV-1001', '2026-10-10', 12500.00, 'ACH-88412')"
        )
        conn.commit()
    finally:
        conn.close()


def _evolution_pack_ts(version: int) -> str:
    """Build v1..v4 procurement pack demonstrating rule addition, tightening, and retirement."""
    extra_laws: list[str] = []
    precondition = "x.input.amount > 0 && x.input.received_amount >= 0"
    if version >= 2:
        extra_laws.append(
            """export const HighValueApproval = Norn.law("high_value_approval", {
  on: PurchaseOrder,
  when: po => po.amount > 10000,
  must: po => po.approved_by !== "",
  because: "v2 tightened threshold: purchase orders above 10,000 require an explicit approver",
});"""
        )
        precondition = (
            "x.input.amount > 0 && x.input.received_amount >= 0 "
            "&& (x.input.amount <= 10000 || x.input.approved_by !== '')"
        )
    if version >= 3:
        extra_laws.append(
            """export const ReceiptConservation = Norn.law("receipt_conservation", {
  on: PurchaseOrder,
  must: po => po.received_amount <= po.amount,
  because: "v3 conservation check: received value cannot exceed ordered value",
});"""
        )
        precondition += " && x.input.received_amount <= x.input.amount"
    if version >= 4:
        extra_laws.append(
            """export const RetireLegacyException = Norn.law("retire_legacy_exception", {
  on: PurchaseOrder,
  must: po => po.legacy_exception === false,
  because: "v4 policy retirement: legacy approval exceptions are retired",
});"""
        )
        precondition += " && x.input.legacy_exception === false"

    laws_block = "\n\n".join(extra_laws)
    semver = f"{version}.0.0"
    return f"""import {{ Schema }} from "effect";
import {{ Norn }} from "@norn/authoring";

const POFields = Schema.Struct({{
  po_id: Schema.String,
  vendor_code: Schema.String,
  amount: Schema.Int,
  received_amount: Schema.Int,
  approved_by: Schema.String,
  legacy_exception: Schema.Boolean,
}});

export const PurchaseOrder = Norn.type({{
  name: "erp.PurchaseOrder",
  title: "Purchase order",
  version: "{semver}",
  properties: POFields,
  identity: [{{ name: "primary", properties: ["po_id"] }}],
}});

export const PositiveAmount = Norn.law("positive_amount", {{
  on: PurchaseOrder,
  must: po => po.amount > 0 && po.received_amount >= 0,
  because: "v1 base rule: ordered amount is positive and received amount is non-negative",
}});

{laws_block}

export const CreatePO = Norn.action({{
  id: "erp.po.create",
  title: "Create purchase order",
  version: "{semver}",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: POFields,
  output: Schema.Struct({{ po_id: Schema.String }}),
  preconditions: [
    Norn.expression(Schema.Struct({{ input: POFields }}), x => {precondition}),
  ],
  writes: [{{ type: PurchaseOrder, change: "created" }}],
  effect: {{
    kind: "upsert_input_object",
    type: PurchaseOrder,
    objectIdField: "po_id",
    writeMode: {{ kind: "create_only" }},
  }},
}});
"""


def _legacy_replay_pack_ts() -> str:
    return """import { Schema } from "effect";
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
"""


def _extract_diagnostics(doc: dict[str, Any]) -> list[Any]:
    raw = doc.get("diagnostics", [])
    if isinstance(raw, dict):
        inner = raw.get("diagnostics", [])
        return inner if isinstance(inner, list) else []
    return raw if isinstance(raw, list) else []


def run_pillar_1(tools: ToolPaths) -> dict[str, Any]:
    """Execute Pillar 1 end-to-end against the real `norn` CLI."""
    bugs: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="norn-p1-") as tmp:
        work = Path(tmp)

        db_path = work / "erp_burr.sqlite"
        draft_path = work / "erp_burr.draft.ts"
        _build_erp_sqlite(db_path)

        intro = run_cmd(
            [
                str(tools.norn_cli),
                "source",
                "introspect",
                db_path.name,
                "--namespace",
                "erp.burr",
                "--out",
                draft_path.name,
                "--json",
            ],
            cwd=work,
        )
        if intro.returncode != 0:
            bugs.append(
                {
                    "pillar": 1,
                    "component": "norn source introspect",
                    "detail": intro.stderr.strip() or intro.stdout.strip(),
                }
            )
            return {"pillar": 1, "name": "world_model_burr_evolution", "passed": False, "bugs": bugs}

        intro_report = json.loads(intro.stdout)
        table_count = len(intro_report.get("tables", []))
        fk_links = sum(len(t.get("links", [])) for t in intro_report.get("tables", []))

        check_intro = run_cmd(
            [
                str(tools.norn_cli),
                "check",
                "--source",
                str(draft_path),
                "--org",
                "org_bench",
                "--env",
                "bench",
                "--json",
            ],
            cwd=work,
        )
        intro_check_doc = json.loads(check_intro.stdout) if check_intro.stdout.strip() else {}
        intro_admitted = bool(intro_check_doc.get("admitted", False))
        intro_diags = _extract_diagnostics(intro_check_doc)
        intro_diag_count = len(intro_diags)
        if check_intro.returncode != 0 or not intro_admitted or intro_diag_count != 0:
            bugs.append(
                {
                    "pillar": 1,
                    "component": "norn check on introspected SQLite draft",
                    "exitCode": check_intro.returncode,
                    "admitted": intro_admitted,
                    "diagnostics": intro_diags,
                    "stderr": check_intro.stderr.strip(),
                }
            )

        evo_dir = work / "evolution"
        evo_dir.mkdir()
        version_checks: list[dict[str, Any]] = []
        for ver in (1, 2, 3, 4):
            src = evo_dir / f"v{ver}.ts"
            src.write_text(_evolution_pack_ts(ver), encoding="utf-8")
            chk = run_cmd(
                [
                    str(tools.norn_cli),
                    "check",
                    "--source",
                    str(src),
                    "--org",
                    "org_bench",
                    "--env",
                    "bench",
                    "--json",
                ],
                cwd=evo_dir,
            )
            doc = json.loads(chk.stdout) if chk.stdout.strip() else {}
            diags = _extract_diagnostics(doc)
            ok = chk.returncode == 0 and doc.get("admitted") is True and len(diags) == 0
            version_checks.append(
                {
                    "version": f"v{ver}",
                    "admitted": bool(doc.get("admitted", False)),
                    "diagnostics": len(diags),
                }
            )
            if not ok:
                bugs.append(
                    {
                        "pillar": 1,
                        "component": f"norn check v{ver}",
                        "diagnostics": diags,
                        "stderr": chk.stderr.strip(),
                    }
                )

        admin = {"userId": "admin1", "roles": ["admin"]}
        buyer = {"userId": "buyer1", "roles": ["member"]}
        evo_scenario = {
            "name": "p1-rule-evolution-v1-to-v4",
            "org": "org_bench",
            "env": "bench",
            "clockMs": 1_796_000_000_000,
            "pack": {"source": "v1.ts"},
            "steps": [
                {
                    "op": "action",
                    "actionId": "erp.po.create",
                    "idempotencyKey": "v1-po-small",
                    "actor": buyer,
                    "input": {
                        "po_id": "PO-1",
                        "vendor_code": "V-001",
                        "amount": 8000,
                        "received_amount": 4000,
                        "approved_by": "",
                        "legacy_exception": False,
                    },
                    "expect": {"ok": True, "assertReceipt": True},
                },
                {
                    "op": "action",
                    "actionId": "erp.po.create",
                    "idempotencyKey": "v1-po-high-approved",
                    "actor": buyer,
                    "input": {
                        "po_id": "PO-2",
                        "vendor_code": "V-001",
                        "amount": 15000,
                        "received_amount": 10000,
                        "approved_by": "vp.finance",
                        "legacy_exception": False,
                    },
                    "expect": {"ok": True, "assertReceipt": True},
                },
                {
                    "op": "plan",
                    "actor": admin,
                    "source": "v2.ts",
                    "expect": {"ok": True, "unchanged": False, "baseVersion": 2, "nextVersion": 3},
                },
                {
                    "op": "apply",
                    "actor": admin,
                    "source": "v2.ts",
                    "expectedVersion": 2,
                    "expect": {"ok": True, "definitionsVersion": 3},
                },
                {
                    "op": "action",
                    "actionId": "erp.po.create",
                    "idempotencyKey": "v2-unapproved-high-refused",
                    "actor": buyer,
                    "input": {
                        "po_id": "PO-3-BAD",
                        "vendor_code": "V-001",
                        "amount": 12000,
                        "received_amount": 0,
                        "approved_by": "",
                        "legacy_exception": False,
                    },
                    "expect": {"ok": False},
                },
                {
                    "op": "plan",
                    "actor": admin,
                    "source": "v3.ts",
                    "expect": {"ok": True, "unchanged": False, "baseVersion": 3, "nextVersion": 4},
                },
                {
                    "op": "apply",
                    "actor": admin,
                    "source": "v3.ts",
                    "expectedVersion": 3,
                    "expect": {"ok": True, "definitionsVersion": 4},
                },
                {
                    "op": "action",
                    "actionId": "erp.po.create",
                    "idempotencyKey": "v3-over-receipt-refused",
                    "actor": buyer,
                    "input": {
                        "po_id": "PO-4-BAD",
                        "vendor_code": "V-001",
                        "amount": 5000,
                        "received_amount": 6000,
                        "approved_by": "vp.finance",
                        "legacy_exception": False,
                    },
                    "expect": {"ok": False},
                },
                {
                    "op": "plan",
                    "actor": admin,
                    "source": "v4.ts",
                    "expect": {"ok": True, "unchanged": False, "baseVersion": 4, "nextVersion": 5},
                },
                {
                    "op": "apply",
                    "actor": admin,
                    "source": "v4.ts",
                    "expectedVersion": 4,
                    "expect": {"ok": True, "definitionsVersion": 5},
                },
                {
                    "op": "action",
                    "actionId": "erp.po.create",
                    "idempotencyKey": "v4-legacy-exception-refused",
                    "actor": buyer,
                    "input": {
                        "po_id": "PO-5-LEGACY",
                        "vendor_code": "V-001",
                        "amount": 4000,
                        "received_amount": 4000,
                        "approved_by": "vp.finance",
                        "legacy_exception": True,
                    },
                    "expect": {"ok": False},
                },
                {
                    "op": "action",
                    "actionId": "erp.po.create",
                    "idempotencyKey": "v4-valid-po",
                    "actor": buyer,
                    "input": {
                        "po_id": "PO-6-OK",
                        "vendor_code": "V-001",
                        "amount": 18000,
                        "received_amount": 18000,
                        "approved_by": "cfo",
                        "legacy_exception": False,
                    },
                    "expect": {"ok": True, "assertReceipt": True},
                },
            ],
        }
        evo_scenario_path = evo_dir / "evolution.scenario.json"
        evo_scenario_path.write_text(json.dumps(evo_scenario), encoding="utf-8")
        evo_run = run_cmd(
            [str(tools.norn_cli), "test", "--json", str(evo_scenario_path)],
            cwd=evo_dir,
        )
        evo_report = json.loads(evo_run.stdout) if evo_run.stdout.strip() else {}
        evo_ok = evo_run.returncode == 0
        if not evo_ok:
            bugs.append(
                {
                    "pillar": 1,
                    "component": "4-version rule evolution scenario",
                    "report": evo_report,
                    "stderr": evo_run.stderr.strip(),
                }
            )

        replay_dir = work / "replay"
        replay_dir.mkdir()
        (replay_dir / "legacy.ts").write_text(_legacy_replay_pack_ts(), encoding="utf-8")

        legacy_rows = [
            ("SHP-001", "PO-101", 10, 50000, 50000, "MATCH"),
            ("SHP-002", "PO-102", 25, 125000, 125000, "MATCH"),
            ("SHP-003", "PO-103", 5, 20000, 20000, "MATCH"),
            ("SHP-001", "PO-101", 10, 50000, 50000, "MATCH_DUPLICATE_IDEMPOTENT"),
            ("SHP-NEG", "PO-104", -4, 10000, 10000, "INTENTIONAL_NORN_STRICTER"),
            ("SHP-UNPAID", "PO-105", 8, 40000, 15000, "INTENTIONAL_NORN_STRICTER"),
            ("SHP-BOTH", "PO-106", -2, 30000, 0, "INTENTIONAL_NORN_STRICTER"),
        ]
        csv_lines = ["id,po_ref,quantity,invoiced_cents,paid_cents"]
        for row_id, po_ref, qty, inv, paid, _cls in legacy_rows:
            csv_lines.append(f"{row_id},{po_ref},{qty},{inv},{paid}")
        csv_text = "\n".join(csv_lines) + "\n"
        csv_sha = sha256_hex(csv_text.encode("utf-8"))

        owner = {"userId": "owner1", "roles": ["owner"]}
        reader = {"userId": "reader1", "roles": ["member"]}
        reviewer = {"userId": "reviewer1", "roles": ["admin"]}
        replay_scenario = {
            "name": "p1-legacy-csv-replay",
            "org": "org_bench",
            "env": "bench",
            "clockMs": 1_796_000_100_000,
            "pack": {"source": "legacy.ts"},
            "steps": [
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "legacy_shipments.csv",
                    "contentType": "text/csv",
                    "text": csv_text,
                    "sha256": csv_sha,
                    "mapping": "legacy.shipment.mapping",
                    "dataset": "Shipments",
                    "expect": {"ok": True, "outputContains": {"rows": len(legacy_rows)}},
                },
                {
                    "op": "get_object",
                    "type": "legacy.Shipment",
                    "id": "SHP-001",
                    "actor": reader,
                    "expect": {"ok": True, "fields": {"id": "SHP-001", "quantity": 10}},
                },
                {
                    "op": "get_object",
                    "type": "legacy.Shipment",
                    "id": "SHP-002",
                    "actor": reader,
                    "expect": {"ok": True, "fields": {"id": "SHP-002", "quantity": 25}},
                },
                {
                    "op": "get_object",
                    "type": "legacy.Shipment",
                    "id": "SHP-003",
                    "actor": reader,
                    "expect": {"ok": True, "fields": {"id": "SHP-003", "quantity": 5}},
                },
                {
                    "op": "list_objects",
                    "type": "legacy.Shipment",
                    "actor": reader,
                    "expect": {"ok": True, "count": 3},
                },
                {
                    "op": "assert_quarantine",
                    "type": "legacy.Shipment",
                    "id": "SHP-NEG",
                    "actor": reviewer,
                    "quarantined": True,
                    "findingCount": 1,
                },
                {
                    "op": "assert_quarantine",
                    "type": "legacy.Shipment",
                    "id": "SHP-UNPAID",
                    "actor": reviewer,
                    "quarantined": True,
                    "findingCount": 1,
                },
                {
                    "op": "assert_quarantine",
                    "type": "legacy.Shipment",
                    "id": "SHP-BOTH",
                    "actor": reviewer,
                    "quarantined": True,
                    "findingCount": 2,
                },
                {
                    "op": "get_object",
                    "type": "legacy.Shipment",
                    "id": "SHP-UNPAID",
                    "actor": reader,
                    "expect": {"ok": False, "refusalCode": "object.not_found"},
                },
            ],
        }
        replay_path = replay_dir / "replay.scenario.json"
        replay_path.write_text(json.dumps(replay_scenario), encoding="utf-8")
        replay_run = run_cmd(
            [str(tools.norn_cli), "test", "--json", str(replay_path)],
            cwd=replay_dir,
        )
        replay_report = json.loads(replay_run.stdout) if replay_run.stdout.strip() else {}
        replay_ok = replay_run.returncode == 0
        if not replay_ok:
            bugs.append(
                {
                    "pillar": 1,
                    "component": "legacy CSV quarantine replay",
                    "report": replay_report,
                    "stderr": replay_run.stderr.strip(),
                }
            )

        classification = {
            "MATCH": 4 if replay_ok else 0,
            "INTENTIONAL_NORN_STRICTER": 3 if replay_ok else 0,
            "REAL_BUG": 0 if replay_ok else len(legacy_rows),
        }

        passed = (
            table_count == 6
            and fk_links >= 5
            and intro_admitted
            and intro_diag_count == 0
            and evo_ok
            and replay_ok
            and len(bugs) == 0
        )
        return {
            "pillar": 1,
            "name": "world_model_burr_evolution",
            "seed": SEED,
            "passed": passed,
            "metrics": {
                "burr_sqlite_tables_introspected": table_count,
                "burr_foreign_key_links_inferred": fk_links,
                "burr_draft_admitted": intro_admitted,
                "burr_draft_diagnostics": intro_diag_count,
                "rule_evolution_versions_checked": len(version_checks),
                "rule_evolution_live_steps_passed": evo_ok,
                "legacy_replay_input_rows": len(legacy_rows),
                "legacy_replay_unique_admitted": 3 if replay_ok else 0,
                "legacy_replay_unique_quarantined": 3 if replay_ok else 0,
                "legacy_replay_classification": classification,
            },
            "bugs": bugs,
        }


def main() -> int:
    tools = discover_tools()
    result = run_pillar_1(tools)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
