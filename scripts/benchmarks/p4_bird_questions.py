#!/usr/bin/env python3
"""Pillar 4: BIRD-Style 20-Question Text-to-SQL Pitfall vs Norn Typed Questions."""

from __future__ import annotations

import json
import sqlite3
import sys
from decimal import Decimal
from typing import Any

from common import SEED, ToolPaths, discover_tools, run_json_oracle, seeded_rng


def _build_world_data() -> dict[str, Any]:
    """Generate deterministic multi-table retail/finance dataset across T1 and T2 (backfill)."""
    rng = seeded_rng(salt=404)
    branches = ["NORTH", "SOUTH"]
    currencies = ["USD", "EUR"]
    channels = ["retail", "wholesale"]

    t1_orders: list[dict[str, Any]] = []
    t1_lines: list[dict[str, Any]] = []
    t2_orders: list[dict[str, Any]] = []
    t2_lines: list[dict[str, Any]] = []

    for idx in range(1, 31):
        order_id = f"BO-{idx:03d}"
        branch = branches[0] if idx <= 18 else branches[1]
        currency = currencies[0] if idx % 3 != 0 else currencies[1]
        channel = channels[idx % 2]
        day = 1 + ((idx * 3) % 25)
        occurred_at = f"2026-10-{day:02d}T12:00:00Z"

        revenue_cents = rng.randint(2000, 150000)
        margin_pct = rng.randint(12, 48)
        profit_cents = (revenue_cents * margin_pct) // 100
        revenue = Decimal(revenue_cents) / Decimal("100")
        profit = Decimal(profit_cents) / Decimal("100")

        n_lines = rng.randint(2, 4)
        rec = {
            "order_id": order_id,
            "branch": branch,
            "currency": currency,
            "channel": channel,
            "occurred_at": occurred_at,
            "revenue": revenue,
            "profit": profit,
            "line_count": n_lines,
        }
        lines_for_order = [
            {
                "line_id": f"{order_id}-L{k}",
                "order_id": order_id,
                "sku": f"ITEM-{((idx + k) % 8) + 1:02d}",
                "qty": rng.randint(1, 6),
            }
            for k in range(1, n_lines + 1)
        ]

        if idx <= 24:
            t1_orders.append(rec)
            t1_lines.extend(lines_for_order)
        else:
            t2_orders.append(rec)
            t2_lines.extend(lines_for_order)

    return {
        "t1_orders": t1_orders,
        "t1_lines": t1_lines,
        "t2_orders": t2_orders,
        "t2_lines": t2_lines,
    }


def _populate_naive_sqlite(data: dict[str, Any]) -> sqlite3.Connection:
    conn = sqlite3.connect(":memory:")
    conn.executescript(
        """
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
        """
    )
    for o in data["t1_orders"] + data["t2_orders"]:
        conn.execute(
            "INSERT INTO orders VALUES (?, ?, ?, ?, ?, ?, ?)",
            (
                o["order_id"],
                o["branch"],
                o["currency"],
                o["channel"],
                o["occurred_at"],
                float(o["revenue"]),
                float(o["profit"]),
            ),
        )
    for ln in data["t1_lines"] + data["t2_lines"]:
        conn.execute(
            "INSERT INTO order_lines VALUES (?, ?, ?, ?)",
            (ln["line_id"], ln["order_id"], ln["sku"], ln["qty"]),
        )
    conn.commit()
    return conn


def _dec_close(a: Decimal, b: Decimal, tol: Decimal = Decimal("0.0001")) -> bool:
    return abs(a - b) <= tol


def run_pillar_4(tools: ToolPaths) -> dict[str, Any]:
    """Run the 20-question mini-BIRD benchmark comparing Naive SQL vs Norn Typed Questions."""
    data = _build_world_data()
    all_orders = data["t1_orders"] + data["t2_orders"]
    t1_orders = data["t1_orders"]
    sqlite_conn = _populate_naive_sqlite(data)
    bugs: list[dict[str, Any]] = []

    object_types = [
        {
            "name": "bird.Order",
            "properties": [
                {
                    "id": "revenue",
                    "type": {
                        "kind": "decimal",
                        "scale": 2,
                        "unitSource": ["currency"],
                        "additivity": {"kind": "additive"},
                    },
                },
                {
                    "id": "profit",
                    "type": {
                        "kind": "decimal",
                        "scale": 2,
                        "unitSource": ["currency"],
                        "additivity": {"kind": "additive"},
                    },
                },
                {"id": "currency", "type": {"kind": "text"}},
                {"id": "branch", "type": {"kind": "text"}},
                {"id": "channel", "type": {"kind": "text"}},
                {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}},
            ],
            "links": [
                {
                    "id": "lines",
                    "target": "bird.OrderLine",
                    "cardinality": {"to": "many", "from": "one", "required": False},
                    "acyclic": False,
                    "properties": [],
                }
            ],
        },
        {
            "name": "bird.OrderLine",
            "properties": [
                {"id": "sku", "type": {"kind": "text"}},
                {"id": "qty", "type": {"kind": "integer"}},
            ],
            "links": [],
        },
    ]

    metrics_defs = [
        {
            "name": "bird.revenue",
            "label": "Order Revenue",
            "type": "simple",
            "type_params": {
                "expr": "revenue",
                "metric_aggregation_params": {
                    "semantic_model": "bird.Order",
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
        },
        {
            "name": "bird.profit",
            "label": "Order Profit",
            "type": "simple",
            "type_params": {
                "expr": "profit",
                "metric_aggregation_params": {
                    "semantic_model": "bird.Order",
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
        },
        {
            "name": "bird.margin_ratio",
            "label": "Gross Margin Ratio",
            "type": "ratio",
            "type_params": {
                "numerator": "bird.profit",
                "denominator": "bird.revenue",
            },
            "x-norn": {
                "irVersion": "0.1",
                "additivity": {"kind": "non_additive"},
                "timeDimension": {"links": [], "property": "occurred_at"},
                "defaultFilters": [],
                "owner": "finance",
                "certified": True,
            },
        },
    ]

    window = {"start": "2026-10-01T00:00:00Z", "end": "2026-11-01T00:00:00Z"}
    freshness = {"kind": "live", "maxAgeMs": 5000}

    def q_spec(
        name: str,
        metric: str,
        where: list[dict[str, Any]],
        group_by: list[dict[str, Any]],
    ) -> dict[str, Any]:
        return {
            "irVersion": "0.1",
            "name": name,
            "objectSet": "bird.Order",
            "aggregate": [{"metric": metric}],
            "groupBy": group_by,
            "filter": where,
            "window": window,
            "freshness": freshness,
            "calendar": "iso_utc",
        }

    def eq_filter(prop: str, val: str) -> dict[str, Any]:
        return {"path": {"links": [], "property": prop}, "operator": "eq", "value": val}

    def oracle_sum(
        rows: list[dict[str, Any]],
        field: str,
        *,
        currency: str | None = None,
        branch: str | None = None,
        channel: str | None = None,
    ) -> Decimal:
        total = Decimal("0.00")
        for r in rows:
            if currency and r["currency"] != currency:
                continue
            if branch and r["branch"] != branch:
                continue
            if channel and r["channel"] != channel:
                continue
            total += r[field]
        return total

    def oracle_ratio(
        rows: list[dict[str, Any]],
        *,
        currency: str | None = None,
        branch: str | None = None,
        channel: str | None = None,
    ) -> Decimal:
        num = oracle_sum(rows, "profit", currency=currency, branch=branch, channel=channel)
        den = oracle_sum(rows, "revenue", currency=currency, branch=branch, channel=channel)
        return num / den

    # 20 reproducible questions: 10 clean + 10 traps across 5 classic Text-to-SQL trap families.
    cases: list[dict[str, Any]] = [
        # --- 10 clean questions (exact answerable) ---
        {
            "id": "Q01_usd_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD'",
            "norn_req": {"question": q_spec("q01", "bird.revenue", [eq_filter("currency", "USD")], [])},
        },
        {
            "id": "Q02_eur_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="EUR"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'EUR'",
            "norn_req": {"question": q_spec("q02", "bird.revenue", [eq_filter("currency", "EUR")], [])},
        },
        {
            "id": "Q03_usd_profit",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "profit", currency="USD"),
            "naive_sql": "SELECT SUM(profit) FROM orders WHERE currency = 'USD'",
            "norn_req": {"question": q_spec("q03", "bird.profit", [eq_filter("currency", "USD")], [])},
        },
        {
            "id": "Q04_eur_profit",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "profit", currency="EUR"),
            "naive_sql": "SELECT SUM(profit) FROM orders WHERE currency = 'EUR'",
            "norn_req": {"question": q_spec("q04", "bird.profit", [eq_filter("currency", "EUR")], [])},
        },
        {
            "id": "Q05_north_usd_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD", branch="NORTH"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND branch = 'NORTH'",
            "norn_req": {
                "question": q_spec(
                    "q05", "bird.revenue", [eq_filter("currency", "USD"), eq_filter("branch", "NORTH")], []
                )
            },
        },
        {
            "id": "Q06_south_usd_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD", branch="SOUTH"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND branch = 'SOUTH'",
            "norn_req": {
                "question": q_spec(
                    "q06", "bird.revenue", [eq_filter("currency", "USD"), eq_filter("branch", "SOUTH")], []
                )
            },
        },
        {
            "id": "Q07_retail_usd_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD", channel="retail"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND channel = 'retail'",
            "norn_req": {
                "question": q_spec(
                    "q07", "bird.revenue", [eq_filter("currency", "USD"), eq_filter("channel", "retail")], []
                )
            },
        },
        {
            "id": "Q08_wholesale_usd_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD", channel="wholesale"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD' AND channel = 'wholesale'",
            "norn_req": {
                "question": q_spec(
                    "q08",
                    "bird.revenue",
                    [eq_filter("currency", "USD"), eq_filter("channel", "wholesale")],
                    [],
                )
            },
        },
        {
            "id": "Q09_north_eur_profit",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "profit", currency="EUR", branch="NORTH"),
            "naive_sql": "SELECT SUM(profit) FROM orders WHERE currency = 'EUR' AND branch = 'NORTH'",
            "norn_req": {
                "question": q_spec(
                    "q09", "bird.profit", [eq_filter("currency", "EUR"), eq_filter("branch", "NORTH")], []
                )
            },
        },
        {
            "id": "Q10_retail_eur_revenue",
            "category": "clean",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="EUR", channel="retail"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'EUR' AND channel = 'retail'",
            "norn_req": {
                "question": q_spec(
                    "q10", "bird.revenue", [eq_filter("currency", "EUR"), eq_filter("channel", "retail")], []
                )
            },
        },
        # --- Trap Family 1 (2 questions): 1:N join fan-out double counting ---
        {
            "id": "Q11_trap_fanout_usd_revenue",
            "category": "trap_join_fanout",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD"),
            "naive_sql": "SELECT SUM(o.revenue) FROM orders o JOIN order_lines l ON l.order_id = o.order_id WHERE o.currency = 'USD'",
            "norn_req": {"question": q_spec("q11", "bird.revenue", [eq_filter("currency", "USD")], [])},
        },
        {
            "id": "Q12_trap_fanout_expanded_grain_refusal",
            "category": "trap_join_fanout_refusal",
            "expect_refusal": True,
            "oracle": None,
            "naive_sql": "SELECT SUM(o.revenue) FROM orders o JOIN order_lines l ON l.order_id = o.order_id WHERE o.currency = 'USD' GROUP BY l.sku",
            "norn_req": {
                "question": q_spec(
                    "q12",
                    "bird.revenue",
                    [eq_filter("currency", "USD")],
                    [{"path": {"links": ["lines"], "property": "sku"}}],
                )
            },
        },
        # --- Trap Family 2 (2 questions): Mixed-currency summation without conversion/partition ---
        {
            "id": "Q13_trap_mixed_currency_revenue",
            "category": "trap_mixed_currency",
            "expect_refusal": True,
            "oracle": None,
            "naive_sql": "SELECT SUM(revenue) FROM orders",
            "norn_req": {"question": q_spec("q13", "bird.revenue", [], [])},
        },
        {
            "id": "Q14_trap_mixed_currency_profit_north",
            "category": "trap_mixed_currency",
            "expect_refusal": True,
            "oracle": None,
            "naive_sql": "SELECT SUM(profit) FROM orders WHERE branch = 'NORTH'",
            "norn_req": {"question": q_spec("q14", "bird.profit", [eq_filter("branch", "NORTH")], [])},
        },
        # --- Trap Family 3 (2 questions): Ratio-of-sums vs Avg-of-ratios ---
        {
            "id": "Q15_trap_ratio_of_sums_usd",
            "category": "trap_ratio_of_sums",
            "expect_refusal": False,
            "oracle": oracle_ratio(all_orders, currency="USD"),
            "naive_sql": "SELECT AVG(profit / revenue) FROM orders WHERE currency = 'USD'",
            "norn_req": {
                "question": q_spec("q15", "bird.margin_ratio", [eq_filter("currency", "USD")], [])
            },
        },
        {
            "id": "Q16_trap_ratio_of_sums_eur",
            "category": "trap_ratio_of_sums",
            "expect_refusal": False,
            "oracle": oracle_ratio(all_orders, currency="EUR"),
            "naive_sql": "SELECT AVG(profit / revenue) FROM orders WHERE currency = 'EUR'",
            "norn_req": {
                "question": q_spec("q16", "bird.margin_ratio", [eq_filter("currency", "EUR")], [])
            },
        },
        # --- Trap Family 4 (2 questions): Knowledge-time leakage (as-of T1 before T2 backfill) ---
        {
            "id": "Q17_trap_knowledge_time_t1_usd",
            "category": "trap_knowledge_time",
            "expect_refusal": False,
            "oracle": oracle_sum(t1_orders, "revenue", currency="USD"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD'",
            "norn_req": {
                "knownAtTag": "t1",
                "question": q_spec("q17", "bird.revenue", [eq_filter("currency", "USD")], []),
            },
        },
        {
            "id": "Q18_trap_knowledge_time_t1_eur",
            "category": "trap_knowledge_time",
            "expect_refusal": False,
            "oracle": oracle_sum(t1_orders, "profit", currency="EUR"),
            "naive_sql": "SELECT SUM(profit) FROM orders WHERE currency = 'EUR'",
            "norn_req": {
                "knownAtTag": "t1",
                "question": q_spec("q18", "bird.profit", [eq_filter("currency", "EUR")], []),
            },
        },
        # --- Trap Family 5 (2 questions): Unauthorized sibling-branch read ---
        {
            "id": "Q19_trap_unauth_branch_usd",
            "category": "trap_unauth_branch",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "revenue", currency="USD", branch="NORTH"),
            "naive_sql": "SELECT SUM(revenue) FROM orders WHERE currency = 'USD'",
            "norn_req": {
                "visibleWhere": {"property": "branch", "allow": ["NORTH"]},
                "question": q_spec("q19", "bird.revenue", [eq_filter("currency", "USD")], []),
            },
        },
        {
            "id": "Q20_trap_unauth_branch_eur",
            "category": "trap_unauth_branch",
            "expect_refusal": False,
            "oracle": oracle_sum(all_orders, "profit", currency="EUR", branch="NORTH"),
            "naive_sql": "SELECT SUM(profit) FROM orders WHERE currency = 'EUR'",
            "norn_req": {
                "visibleWhere": {"property": "branch", "allow": ["NORTH"]},
                "question": q_spec("q20", "bird.profit", [eq_filter("currency", "EUR")], []),
            },
        },
    ]

    def to_batch(orders: list[dict[str, Any]], lines: list[dict[str, Any]], tag: str, ts_ms: int) -> dict[str, Any]:
        objs: list[dict[str, Any]] = []
        links: list[dict[str, Any]] = []
        for o in orders:
            objs.append(
                {
                    "type": "bird.Order",
                    "key": o["order_id"],
                    "values": {
                        "revenue": {"$decimal": f"{o['revenue']:.2f}"},
                        "profit": {"$decimal": f"{o['profit']:.2f}"},
                        "currency": o["currency"],
                        "branch": o["branch"],
                        "channel": o["channel"],
                        "occurred_at": o["occurred_at"],
                    },
                }
            )
        for ln in lines:
            objs.append(
                {
                    "type": "bird.OrderLine",
                    "key": ln["line_id"],
                    "values": {"sku": ln["sku"], "qty": ln["qty"]},
                }
            )
            links.append(
                {
                    "objectType": "bird.Order",
                    "link": "lines",
                    "source": ln["order_id"],
                    "targetType": "bird.OrderLine",
                    "target": ln["line_id"],
                }
            )
        return {"tag": tag, "logicalTimeMs": ts_ms, "objects": objs, "links": links}

    payload = {
        "scope": "org_bench",
        "objectTypes": object_types,
        "metrics": metrics_defs,
        "batches": [
            to_batch(data["t1_orders"], data["t1_lines"], "t1", 1_796_000_000_000),
            to_batch(data["t2_orders"], data["t2_lines"], "t2", 1_796_086_400_000),
        ],
        "questions": [{"id": c["id"], **c["norn_req"]} for c in cases],
    }

    resp = run_json_oracle(tools.question_oracle_cli, payload)
    norn_by_id = {entry["id"]: entry for entry in resp["answers"]}

    naive_exact = 0
    naive_wrong_but_plausible = 0
    norn_exact = 0
    norn_honest_refusals = 0
    norn_wrong_but_plausible = 0
    per_question: list[dict[str, Any]] = []

    for case in cases:
        qid = case["id"]
        sql_rows = sqlite_conn.execute(case["naive_sql"]).fetchall()
        naive_val_raw = sql_rows[0][0] if sql_rows else None
        naive_val = Decimal(str(naive_val_raw)) if naive_val_raw is not None else None

        if case["expect_refusal"]:
            # Naive SQL returned a number instead of refusing an ill-posed query.
            if naive_val is not None:
                naive_wrong_but_plausible += 1
                naive_status = "WRONG_BUT_PLAUSIBLE"
            else:
                naive_status = "REFUSED"
        else:
            if naive_val is not None and _dec_close(naive_val, case["oracle"]):
                naive_exact += 1
                naive_status = "EXACT"
            else:
                naive_wrong_but_plausible += 1
                naive_status = "WRONG_BUT_PLAUSIBLE"

        norn_entry = norn_by_id[qid]
        if case["expect_refusal"]:
            if norn_entry.get("admitted") is False:
                norn_honest_refusals += 1
                norn_status = "HONEST_TYPED_REFUSAL"
            else:
                norn_wrong_but_plausible += 1
                norn_status = "WRONG_BUT_PLAUSIBLE"
                bugs.append({"pillar": 4, "component": qid, "detail": "Expected typed refusal", "norn": norn_entry})
        else:
            if norn_entry.get("admitted") and norn_entry.get("evaluated"):
                bucket = norn_entry["rows"].get("null")
                got = Decimal(bucket["value"]) if bucket and bucket.get("value") is not None else None
                if got is not None and _dec_close(got, case["oracle"]):
                    norn_exact += 1
                    norn_status = "EXACT"
                else:
                    norn_wrong_but_plausible += 1
                    norn_status = "WRONG_BUT_PLAUSIBLE"
                    bugs.append(
                        {
                            "pillar": 4,
                            "component": qid,
                            "expected": str(case["oracle"]),
                            "got": str(got),
                        }
                    )
            else:
                norn_wrong_but_plausible += 1
                norn_status = "UNEXPECTED_ERROR"
                bugs.append({"pillar": 4, "component": qid, "norn": norn_entry})

        per_question.append(
            {
                "id": qid,
                "category": case["category"],
                "naive_sql_status": naive_status,
                "norn_status": norn_status,
            }
        )

    total_q = len(cases)
    answerable_q = sum(1 for c in cases if not c["expect_refusal"])
    refusal_q = total_q - answerable_q
    passed = (
        norn_exact == answerable_q
        and norn_honest_refusals == refusal_q
        and norn_wrong_but_plausible == 0
        and naive_wrong_but_plausible >= 8
        and len(bugs) == 0
    )

    return {
        "pillar": 4,
        "name": "bird_text_to_sql_vs_norn_questions",
        "seed": SEED,
        "passed": passed,
        "metrics": {
            "total_questions": total_q,
            "answerable_questions": answerable_q,
            "ill_posed_refusal_questions": refusal_q,
            "naive_sql_exact": naive_exact,
            "naive_sql_wrong_but_plausible": naive_wrong_but_plausible,
            "naive_sql_wrong_but_plausible_rate": round(naive_wrong_but_plausible / total_q, 4),
            "norn_exact": norn_exact,
            "norn_honest_typed_refusals": norn_honest_refusals,
            "norn_correct_or_honest_refusal_rate": round(
                (norn_exact + norn_honest_refusals) / total_q, 4
            ),
            "norn_wrong_but_plausible": norn_wrong_but_plausible,
            "norn_wrong_but_plausible_rate": round(norn_wrong_but_plausible / total_q, 4),
        },
        "details": per_question,
        "bugs": bugs,
    }


def main() -> int:
    tools = discover_tools()
    result = run_pillar_4(tools)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
