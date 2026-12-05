#!/usr/bin/env python3
"""Pillar 2: TPC-DI Chaos Backfill & Metric Decimal Differential Oracle."""

from __future__ import annotations

import json
import sys
import tempfile
from decimal import Decimal
from pathlib import Path
from typing import Any

from common import (
    REPO_ROOT,
    SEED,
    ToolPaths,
    discover_tools,
    run_cmd,
    run_json_oracle,
    seeded_rng,
    sha256_hex,
)

TPCDI_PACK_TS = """import { Schema } from "effect";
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
"""


def _format_csv(rows: list[tuple[str, str, str, str, str, int]]) -> str:
    lines = ["id,account_id,batch_tag,starts_at,ends_at,balance_cents"]
    for row in rows:
        lines.append(",".join(str(cell) for cell in row))
    return "\n".join(lines) + "\n"


def _run_chaos_backfill(tools: ToolPaths) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    """Run initial load, incremental, out-of-order TimeInterval, Day-14 backfill, idempotent replay, tamper refusal."""
    bugs: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="norn-p2-chaos-") as tmp:
        work = Path(tmp)
        (work / "tpcdi.ts").write_text(TPCDI_PACK_TS, encoding="utf-8")

        batch1_initial = [
            ("POS-001", "ACC-1", "initial", "2026-10-01T00:00:00Z", "2026-10-05T00:00:00Z", 150000),
            ("POS-002", "ACC-2", "initial", "2026-10-01T00:00:00Z", "2026-10-10T00:00:00Z", 275050),
            ("POS-003", "ACC-3", "initial", "2026-10-02T00:00:00Z", "2026-10-08T00:00:00Z", 99000),
            ("POS-BAD-INV", "ACC-4", "initial", "2026-10-10T00:00:00Z", "2026-10-05T00:00:00Z", 50000),
            ("POS-BAD-NEG", "ACC-5", "initial", "2026-10-01T00:00:00Z", "2026-10-06T00:00:00Z", -1200),
        ]
        batch2_incremental = [
            ("POS-004", "ACC-1", "inc-d07", "2026-10-05T00:00:00Z", "2026-10-12T00:00:00Z", 182500),
            ("POS-005", "ACC-6", "inc-d07", "2026-10-07T00:00:00Z", "2026-10-14T00:00:00Z", 410000),
        ]
        batch3_out_of_order = [
            ("POS-OOO-1", "ACC-7", "ooo-late", "2026-09-25T00:00:00Z", "2026-10-01T00:00:00Z", 64000),
            ("POS-OOO-EQ", "ACC-8", "ooo-late", "2026-09-28T12:00:00Z", "2026-09-28T12:00:00Z", 32000),
        ]
        batch4_day14_backfill = [
            ("POS-BF-14A", "ACC-2", "backfill-d14", "2026-10-01T00:00:00Z", "2026-10-02T00:00:00Z", 120000),
            ("POS-BF-14B", "ACC-9", "backfill-d14", "2026-10-03T00:00:00Z", "2026-10-04T00:00:00Z", 88500),
        ]

        csv1 = _format_csv(batch1_initial)
        csv2 = _format_csv(batch2_incremental)
        csv3 = _format_csv(batch3_out_of_order)
        csv4 = _format_csv(batch4_day14_backfill)
        sha1 = sha256_hex(csv1.encode("utf-8"))
        sha2 = sha256_hex(csv2.encode("utf-8"))
        sha3 = sha256_hex(csv3.encode("utf-8"))
        sha4 = sha256_hex(csv4.encode("utf-8"))

        tampered_csv = csv4.replace("88500", "99999")

        total_unique_input = (
            len(batch1_initial)
            + len(batch2_incremental)
            + len(batch3_out_of_order)
            + len(batch4_day14_backfill)
        )
        expected_admitted = 8
        expected_quarantined = 3

        owner = {"userId": "owner", "roles": ["owner"]}
        reader = {"userId": "reader", "roles": ["member"]}
        reviewer = {"userId": "reviewer", "roles": ["admin"]}

        base_time = str(REPO_ROOT / "registry" / "core" / "artifacts" / "core.time.json")
        base_interval = str(
            REPO_ROOT / "registry" / "core" / "artifacts" / "core.TimeInterval.interface.json"
        )

        scenario = {
            "name": "p2-tpcdi-chaos-backfill",
            "org": "org_bench",
            "env": "bench",
            "clockMs": 1_796_000_000_000,
            "basePacks": [base_time, base_interval],
            "pack": {"source": "tpcdi.ts"},
            "steps": [
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch1_initial.csv",
                    "contentType": "text/csv",
                    "text": csv1,
                    "sha256": sha1,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": True, "outputContains": {"rows": len(batch1_initial)}},
                },
                {"op": "advance_clock", "ms": 7 * 86_400_000},
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch2_incremental.csv",
                    "contentType": "text/csv",
                    "text": csv2,
                    "sha256": sha2,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": True, "outputContains": {"rows": len(batch2_incremental)}},
                },
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch3_ooo.csv",
                    "contentType": "text/csv",
                    "text": csv3,
                    "sha256": sha3,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": True, "outputContains": {"rows": len(batch3_out_of_order)}},
                },
                {"op": "advance_clock", "ms": 7 * 86_400_000},
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch4_day14_backfill.csv",
                    "contentType": "text/csv",
                    "text": csv4,
                    "sha256": sha4,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": True, "outputContains": {"rows": len(batch4_day14_backfill)}},
                },
                {
                    "op": "list_objects",
                    "type": "tpcdi.CustomerPosition",
                    "actor": reader,
                    "expect": {"ok": True, "count": expected_admitted},
                },
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch1_initial_replay.csv",
                    "contentType": "text/csv",
                    "text": csv1,
                    "sha256": sha1,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": True, "outputContains": {"rows": len(batch1_initial)}},
                },
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch4_backfill_replay.csv",
                    "contentType": "text/csv",
                    "text": csv4,
                    "sha256": sha4,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": True, "outputContains": {"rows": len(batch4_day14_backfill)}},
                },
                {
                    "op": "list_objects",
                    "type": "tpcdi.CustomerPosition",
                    "actor": reader,
                    "expect": {"ok": True, "count": expected_admitted},
                },
                {
                    "op": "get_object",
                    "type": "tpcdi.CustomerPosition",
                    "id": "POS-001",
                    "actor": reader,
                    "expect": {"ok": True, "version": 1, "fields": {"balance_cents": 150000}},
                },
                {
                    "op": "upload",
                    "actor": owner,
                    "fileName": "batch4_tampered.csv",
                    "contentType": "text/csv",
                    "text": tampered_csv,
                    "sha256": sha4,
                    "mapping": "tpcdi.position.mapping",
                    "dataset": "Positions",
                    "expect": {"ok": False, "refusalCode": "upload.changed"},
                },
                {
                    "op": "get_object",
                    "type": "tpcdi.CustomerPosition",
                    "id": "POS-BF-14B",
                    "actor": reader,
                    "expect": {"ok": True, "fields": {"balance_cents": 88500}},
                },
                {
                    "op": "assert_quarantine",
                    "type": "tpcdi.CustomerPosition",
                    "id": "POS-BAD-INV",
                    "actor": reviewer,
                    "quarantined": True,
                    "findingCount": 1,
                },
                {
                    "op": "assert_quarantine",
                    "type": "tpcdi.CustomerPosition",
                    "id": "POS-BAD-NEG",
                    "actor": reviewer,
                    "quarantined": True,
                    "findingCount": 1,
                },
                {
                    "op": "assert_quarantine",
                    "type": "tpcdi.CustomerPosition",
                    "id": "POS-OOO-EQ",
                    "actor": reviewer,
                    "quarantined": True,
                    "findingCount": 1,
                },
            ],
        }

        scenario_path = work / "tpcdi_chaos.scenario.json"
        scenario_path.write_text(json.dumps(scenario), encoding="utf-8")
        proc = run_cmd([str(tools.norn_cli), "test", "--json", str(scenario_path)], cwd=work)
        report = json.loads(proc.stdout) if proc.stdout.strip() else {}
        chaos_ok = proc.returncode == 0
        if not chaos_ok:
            bugs.append(
                {
                    "pillar": 2,
                    "component": "tpcdi_chaos_backfill",
                    "report": report,
                    "stderr": proc.stderr.strip(),
                }
            )

        metrics = {
            "chaos_input_unique_rows": total_unique_input,
            "chaos_admitted_rows": expected_admitted if chaos_ok else 0,
            "chaos_quarantined_rows": expected_quarantined if chaos_ok else 0,
            "chaos_accounting_exact": chaos_ok
            and (expected_admitted + expected_quarantined == total_unique_input),
            "chaos_idempotent_replay_zero_duplicates": chaos_ok,
            "chaos_tamper_upload_changed_refused": chaos_ok,
        }
        return metrics, bugs


def _run_metric_decimal_oracle(tools: ToolPaths) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    """Compare Norn 1:N order/line join totals & currency partitioning against Python Decimal oracle."""
    rng = seeded_rng(salt=202)
    bugs: list[dict[str, Any]] = []

    currencies = ["USD", "EUR", "GBP"]
    orders_data: list[dict[str, Any]] = []
    lines_data: list[dict[str, Any]] = []
    links_data: list[dict[str, Any]] = []

    oracle_by_currency: dict[str, Decimal] = {c: Decimal("0.00") for c in currencies}
    oracle_naive_fanout_by_currency: dict[str, Decimal] = {c: Decimal("0.00") for c in currencies}

    for idx in range(1, 25):
        order_id = f"ORD-{idx:03d}"
        currency = currencies[(idx - 1) % len(currencies)]
        cents = rng.randint(1005, 95000)
        order_total = Decimal(cents) / Decimal("100")
        order_total_str = f"{order_total:.2f}"
        day = 1 + (idx % 20)
        occurred_at = f"2026-10-{day:02d}T10:00:00Z"

        orders_data.append(
            {
                "type": "commerce.Order",
                "key": order_id,
                "values": {
                    "order_total": {"$decimal": order_total_str},
                    "currency": currency,
                    "occurred_at": occurred_at,
                },
            }
        )
        oracle_by_currency[currency] += order_total

        n_lines = rng.randint(2, 5)
        oracle_naive_fanout_by_currency[currency] += order_total * n_lines
        for line_num in range(1, n_lines + 1):
            line_id = f"{order_id}-L{line_num}"
            lines_data.append(
                {
                    "type": "commerce.OrderLine",
                    "key": line_id,
                    "values": {
                        "sku": f"SKU-{rng.randint(100, 999)}",
                        "line_qty": rng.randint(1, 10),
                    },
                }
            )
            links_data.append(
                {
                    "objectType": "commerce.Order",
                    "link": "lines",
                    "source": order_id,
                    "targetType": "commerce.OrderLine",
                    "target": line_id,
                }
            )

    object_types = [
        {
            "name": "commerce.Order",
            "properties": [
                {
                    "id": "order_total",
                    "type": {
                        "kind": "decimal",
                        "scale": 2,
                        "unitSource": ["currency"],
                        "additivity": {"kind": "additive"},
                    },
                },
                {"id": "currency", "type": {"kind": "text"}},
                {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
            ],
            "links": [
                {
                    "id": "lines",
                    "target": "commerce.OrderLine",
                    "cardinality": {"to": "many", "from": "one", "required": False},
                    "acyclic": False,
                    "properties": [],
                }
            ],
        },
        {
            "name": "commerce.OrderLine",
            "properties": [
                {"id": "sku", "type": {"kind": "text"}},
                {"id": "line_qty", "type": {"kind": "integer"}},
            ],
            "links": [],
        },
    ]

    metrics_defs = [
        {
            "name": "commerce.gross_order_value",
            "label": "Gross Order Value",
            "type": "simple",
            "type_params": {
                "expr": "order_total",
                "metric_aggregation_params": {
                    "semantic_model": "commerce.Order",
                    "agg": "sum",
                    "agg_time_dimension": "occurred_at",
                },
            },
            "x-norn": {
                "irVersion": "0.1",
                "additivity": {"kind": "additive"},
                "timeDimension": {"links": [], "property": "occurred_at"},
                "defaultFilters": [],
                "owner": "finance",
                "certified": True,
            },
        }
    ]

    window = {"start": "2026-10-01T00:00:00Z", "end": "2026-11-01T00:00:00Z"}
    freshness = {"kind": "live", "maxAgeMs": 5000}

    questions = [
        {
            "id": "q_currency_partitioned",
            "question": {
                "irVersion": "0.1",
                "name": "commerce.gov_by_currency",
                "objectSet": "commerce.Order",
                "aggregate": [{"metric": "commerce.gross_order_value"}],
                "groupBy": [{"path": {"links": [], "property": "currency"}}],
                "filter": [],
                "window": window,
                "freshness": freshness,
                "calendar": "iso_utc",
            },
        },
        {
            "id": "q_usd_filtered",
            "question": {
                "irVersion": "0.1",
                "name": "commerce.gov_usd",
                "objectSet": "commerce.Order",
                "aggregate": [{"metric": "commerce.gross_order_value"}],
                "groupBy": [],
                "filter": [
                    {"path": {"links": [], "property": "currency"}, "operator": "eq", "value": "USD"}
                ],
                "window": window,
                "freshness": freshness,
                "calendar": "iso_utc",
            },
        },
        {
            "id": "q_mixed_currency_trap",
            "question": {
                "irVersion": "0.1",
                "name": "commerce.gov_mixed_unpartitioned",
                "objectSet": "commerce.Order",
                "aggregate": [{"metric": "commerce.gross_order_value"}],
                "groupBy": [],
                "filter": [],
                "window": window,
                "freshness": freshness,
                "calendar": "iso_utc",
            },
        },
        {
            "id": "q_fanout_group_by_line_trap",
            "question": {
                "irVersion": "0.1",
                "name": "commerce.gov_expanded_by_line",
                "objectSet": "commerce.Order",
                "aggregate": [{"metric": "commerce.gross_order_value"}],
                "groupBy": [
                    {"path": {"links": [], "property": "currency"}},
                    {"path": {"links": ["lines"], "property": "sku"}},
                ],
                "filter": [],
                "window": window,
                "freshness": freshness,
                "calendar": "iso_utc",
            },
        },
    ]

    request = {
        "scope": "org_bench",
        "objectTypes": object_types,
        "metrics": metrics_defs,
        "batches": [
            {
                "tag": "t1",
                "logicalTimeMs": 1_796_000_000_000,
                "objects": orders_data + lines_data,
                "links": links_data,
            }
        ],
        "questions": questions,
    }

    resp = run_json_oracle(tools.question_oracle_cli, request)
    by_id = {entry["id"]: entry for entry in resp["answers"]}
    ledger_verified = bool(resp.get("ledgerVerified", False))

    partitioned = by_id["q_currency_partitioned"]
    max_decimal_drift = Decimal("0")
    currency_parity = True
    if not (partitioned.get("admitted") and partitioned.get("evaluated")):
        currency_parity = False
        bugs.append({"pillar": 2, "component": "q_currency_partitioned", "response": partitioned})
    else:
        for curr, expected_dec in oracle_by_currency.items():
            row = partitioned["rows"].get(curr) or partitioned["rows"].get(json.dumps(curr))
            if not row or row.get("value") is None:
                currency_parity = False
                bugs.append(
                    {"pillar": 2, "component": f"missing currency bucket {curr}", "rows": partitioned["rows"]}
                )
                continue
            got = Decimal(row["value"])
            drift = abs(got - expected_dec)
            if drift > max_decimal_drift:
                max_decimal_drift = drift
            if got != expected_dec:
                currency_parity = False
                bugs.append(
                    {
                        "pillar": 2,
                        "component": f"decimal drift for {curr}",
                        "expected": str(expected_dec),
                        "got": str(got),
                    }
                )

    usd_filtered = by_id["q_usd_filtered"]
    usd_exact = False
    if usd_filtered.get("admitted") and usd_filtered.get("evaluated"):
        usd_val = Decimal(usd_filtered["rows"]["null"]["value"])
        usd_exact = usd_val == oracle_by_currency["USD"]
        if not usd_exact:
            bugs.append(
                {
                    "pillar": 2,
                    "component": "usd_filtered_mismatch",
                    "expected": str(oracle_by_currency["USD"]),
                    "got": str(usd_val),
                }
            )
    else:
        bugs.append({"pillar": 2, "component": "q_usd_filtered", "response": usd_filtered})

    mixed_trap = by_id["q_mixed_currency_trap"]
    mixed_refused = mixed_trap.get("admitted") is False
    mixed_diag_codes = [d["code"] for d in mixed_trap.get("diagnostics", [])]
    if not mixed_refused:
        bugs.append(
            {
                "pillar": 2,
                "component": "mixed_currency_not_refused",
                "response": mixed_trap,
            }
        )

    fanout_trap = by_id["q_fanout_group_by_line_trap"]
    fanout_refused = fanout_trap.get("admitted") is False
    fanout_diag_codes = [d["code"] for d in fanout_trap.get("diagnostics", [])]
    if not fanout_refused:
        bugs.append(
            {
                "pillar": 2,
                "component": "fanout_expanded_grain_not_refused",
                "response": fanout_trap,
            }
        )

    naive_overcount_factor = float(
        sum(oracle_naive_fanout_by_currency.values()) / sum(oracle_by_currency.values())
    )

    metrics = {
        "ledger_verified": ledger_verified,
        "orders_committed": len(orders_data),
        "order_lines_linked": len(lines_data),
        "decimal_oracle_exact_parity": currency_parity and usd_exact,
        "max_decimal_drift": str(max_decimal_drift),
        "naive_sql_fanout_overcount_multiplier": round(naive_overcount_factor, 3),
        "mixed_currency_refused": mixed_refused,
        "mixed_currency_diagnostic_codes": mixed_diag_codes,
        "fanout_expanded_grain_refused": fanout_refused,
        "fanout_diagnostic_codes": fanout_diag_codes,
    }
    return metrics, bugs


def run_pillar_2(tools: ToolPaths) -> dict[str, Any]:
    """Execute Pillar 2 (TPC-DI chaos backfill + Metric Decimal differential oracle)."""
    chaos_metrics, chaos_bugs = _run_chaos_backfill(tools)
    oracle_metrics, oracle_bugs = _run_metric_decimal_oracle(tools)
    all_bugs = chaos_bugs + oracle_bugs
    passed = (
        chaos_metrics["chaos_accounting_exact"]
        and chaos_metrics["chaos_idempotent_replay_zero_duplicates"]
        and chaos_metrics["chaos_tamper_upload_changed_refused"]
        and oracle_metrics["ledger_verified"]
        and oracle_metrics["decimal_oracle_exact_parity"]
        and oracle_metrics["mixed_currency_refused"]
        and oracle_metrics["fanout_expanded_grain_refused"]
        and len(all_bugs) == 0
    )
    return {
        "pillar": 2,
        "name": "tpcdi_chaos_and_metric_decimal_oracle",
        "seed": SEED,
        "passed": passed,
        "metrics": {**chaos_metrics, **oracle_metrics},
        "bugs": all_bugs,
    }


def main() -> int:
    tools = discover_tools()
    result = run_pillar_2(tools)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
