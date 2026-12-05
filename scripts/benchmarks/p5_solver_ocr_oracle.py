#!/usr/bin/env python3
"""Pillar 5: Solver Cross-Oracle (INRC-II/Curtois Rostering + CVaR PO Allocation) & CORD OCR Quarantine."""

from __future__ import annotations

import heapq
import json
import math
import sys
import tempfile
from pathlib import Path
from typing import Any

from common import SEED, ToolPaths, discover_tools, run_cmd, run_json_oracle, seeded_rng, sha256_hex

try:
    import numpy as np
    from scipy.optimize import Bounds, LinearConstraint, milp as scipy_milp

    HAS_SCIPY_HIGHS = True
except Exception:
    HAS_SCIPY_HIGHS = False


def _expand_cvar_for_oracle(
    problem: dict[str, Any],
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Independently lower Rockafellar-Uryasev CVaR epigraph constraints in Python."""
    variables = [dict(v) for v in problem["variables"]]
    constraints = [
        {"name": c["name"], "terms": dict(c["terms"]), "sense": c["sense"], "rhs": float(c["rhs"])}
        for c in problem.get("constraints", [])
    ]
    for cvar in problem.get("cvarConstraints", []):
        cname = cvar["name"]
        alpha = float(cvar["alphaBps"]) / 10_000.0
        tail_mass = 1.0 - alpha
        eta_name = f"__oracle_cvar_{cname}_eta"
        variables.append({"name": eta_name, "kind": "continuous", "lower": "-inf", "upper": "inf"})
        tail_terms: dict[str, float] = {eta_name: 1.0}
        for draw in cvar["scenarios"]:
            sid = draw["scenarioId"]
            z_name = f"__oracle_cvar_{cname}_z_{sid}"
            variables.append({"name": z_name, "kind": "continuous", "lower": 0.0, "upper": "inf"})
            row_terms = {k: float(v) for k, v in draw["coefficients"].items()}
            row_terms[eta_name] = row_terms.get(eta_name, 0.0) - 1.0
            row_terms[z_name] = row_terms.get(z_name, 0.0) - 1.0
            constraints.append(
                {
                    "name": f"__oracle_cvar_{cname}_s_{sid}",
                    "terms": row_terms,
                    "sense": "le",
                    "rhs": float(draw.get("rhs", 0.0)),
                }
            )
            tail_terms[z_name] = float(draw["probability"]) / tail_mass
        constraints.append(
            {
                "name": f"__oracle_cvar_{cname}_cap",
                "terms": tail_terms,
                "sense": "le",
                "rhs": float(cvar["maxTailLoss"]),
            }
        )
    return variables, constraints


def _parse_bound(val: Any, default: float) -> float:
    if val is None:
        return default
    if isinstance(val, (int, float)):
        return float(val)
    if val in ("inf", "+inf", "Infinity"):
        return math.inf
    if val in ("-inf", "-Infinity"):
        return -math.inf
    raise ValueError(f"Unsupported bound: {val!r}")


def _solve_with_scipy_highs(problem: dict[str, Any]) -> dict[str, Any]:
    """Independent zero-shared-code HiGHS MILP/LP oracle via scipy.optimize.milp."""
    variables, constraints = _expand_cvar_for_oracle(problem)
    n_vars = len(variables)
    var_idx = {v["name"]: i for i, v in enumerate(variables)}

    sense = problem["objective"]["sense"]
    sign = 1.0 if sense == "minimize" else -1.0
    c = np.zeros(n_vars, dtype=float)
    for name, coeff in problem["objective"]["terms"].items():
        c[var_idx[name]] = sign * float(coeff)

    lb = np.zeros(n_vars, dtype=float)
    ub = np.zeros(n_vars, dtype=float)
    integrality = np.zeros(n_vars, dtype=int)
    for i, v in enumerate(variables):
        kind = v["kind"]
        if kind == "binary":
            lb[i] = _parse_bound(v.get("lower"), 0.0)
            ub[i] = _parse_bound(v.get("upper"), 1.0)
            integrality[i] = 1
        elif kind == "integer":
            lb[i] = _parse_bound(v.get("lower"), 0.0)
            ub[i] = _parse_bound(v.get("upper"), math.inf)
            integrality[i] = 1
        else:
            lb[i] = _parse_bound(v.get("lower"), 0.0)
            ub[i] = _parse_bound(v.get("upper"), math.inf)
            integrality[i] = 0

    m = len(constraints)
    if m > 0:
        a_mat = np.zeros((m, n_vars), dtype=float)
        c_lb = np.full(m, -math.inf, dtype=float)
        c_ub = np.full(m, math.inf, dtype=float)
        for row_i, con in enumerate(constraints):
            for name, coeff in con["terms"].items():
                a_mat[row_i, var_idx[name]] += float(coeff)
            rhs = float(con["rhs"])
            if con["sense"] == "le":
                c_ub[row_i] = rhs
            elif con["sense"] == "ge":
                c_lb[row_i] = rhs
            elif con["sense"] == "eq":
                c_lb[row_i] = rhs
                c_ub[row_i] = rhs
            else:
                raise ValueError(f"Unknown sense {con['sense']}")
        lin_cons = LinearConstraint(a_mat, c_lb, c_ub)
        res = scipy_milp(c=c, integrality=integrality, bounds=Bounds(lb, ub), constraints=lin_cons)
    else:
        res = scipy_milp(c=c, integrality=integrality, bounds=Bounds(lb, ub))

    if res.status == 0 and res.x is not None:
        const_off = float(problem["objective"].get("constant", 0.0))
        obj_val = sign * float(res.fun) + const_off
        sol = {v["name"]: float(res.x[i]) for i, v in enumerate(variables)}
        return {"status": "optimal", "objectiveValue": obj_val, "solution": sol}
    if res.status == 2:
        return {"status": "infeasible", "objectiveValue": None, "solution": {}}
    if res.status == 3:
        return {"status": "unbounded", "objectiveValue": None, "solution": {}}
    return {"status": f"other_{res.status}", "objectiveValue": None, "solution": {}}


def _simplex_minimize(
    c: list[float],
    a_le: list[list[float]],
    b_le: list[float],
    a_eq: list[list[float]],
    b_eq: list[float],
    tol: float = 1e-9,
    max_iters: int = 20000,
) -> tuple[str, float | None, list[float]]:
    """Standalone Two-Phase Simplex (min c^T x s.t. A_le x <= b_le, A_eq x = b_eq, x >= 0)."""
    n = len(c)
    rows_a: list[list[float]] = []
    rows_b: list[float] = []
    row_types: list[str] = []

    for row, rhs in zip(a_le, b_le):
        if rhs >= -tol:
            rows_a.append(list(row))
            rows_b.append(max(rhs, 0.0))
            row_types.append("le")
        else:
            rows_a.append([-v for v in row])
            rows_b.append(-rhs)
            row_types.append("ge")

    for row, rhs in zip(a_eq, b_eq):
        if rhs >= -tol:
            rows_a.append(list(row))
            rows_b.append(max(rhs, 0.0))
            row_types.append("eq")
        else:
            rows_a.append([-v for v in row])
            rows_b.append(-rhs)
            row_types.append("eq")

    m = len(rows_a)
    n_slack = sum(1 for t in row_types if t in ("le", "ge"))
    n_art = sum(1 for t in row_types if t in ("ge", "eq"))
    total_cols = n + n_slack + n_art

    tableau: list[list[float]] = [[0.0] * (total_cols + 1) for _ in range(m + 1)]
    basis: list[int] = [-1] * m
    slack_col = n
    art_col = n + n_slack
    art_cols: list[int] = []

    for i in range(m):
        for j in range(n):
            tableau[i][j] = rows_a[i][j]
        tableau[i][total_cols] = rows_b[i]
        if row_types[i] == "le":
            tableau[i][slack_col] = 1.0
            basis[i] = slack_col
            slack_col += 1
        elif row_types[i] == "ge":
            tableau[i][slack_col] = -1.0
            slack_col += 1
            tableau[i][art_col] = 1.0
            basis[i] = art_col
            art_cols.append(art_col)
            art_col += 1
        else:
            tableau[i][art_col] = 1.0
            basis[i] = art_col
            art_cols.append(art_col)
            art_col += 1

    def pivot(p_row: int, p_col: int) -> None:
        pv = tableau[p_row][p_col]
        inv_pv = 1.0 / pv
        row_p = tableau[p_row]
        for j in range(total_cols + 1):
            row_p[j] *= inv_pv
        for r in range(m + 1):
            if r == p_row:
                continue
            factor = tableau[r][p_col]
            if abs(factor) > 1e-15:
                row_r = tableau[r]
                for j in range(total_cols + 1):
                    row_r[j] -= factor * row_p[j]
        basis[p_row] = p_col

    def run_phase(active_cols: int) -> str:
        for _ in range(max_iters):
            enter = -1
            for j in range(active_cols):
                if tableau[m][j] < -tol:
                    enter = j
                    break
            if enter == -1:
                return "optimal"
            leave = -1
            best_ratio = math.inf
            for i in range(m):
                aij = tableau[i][enter]
                if aij > tol:
                    ratio = tableau[i][total_cols] / aij
                    if ratio < best_ratio - 1e-12 or (
                        abs(ratio - best_ratio) <= 1e-12 and (leave == -1 or basis[i] < basis[leave])
                    ):
                        best_ratio = ratio
                        leave = i
            if leave == -1:
                return "unbounded"
            pivot(leave, enter)
        return "budget"

    if art_cols:
        for j in range(total_cols + 1):
            tableau[m][j] = 0.0
        for ac in art_cols:
            tableau[m][ac] = 1.0
        for i in range(m):
            if basis[i] in art_cols:
                for j in range(total_cols + 1):
                    tableau[m][j] -= tableau[i][j]
        st1 = run_phase(total_cols)
        if st1 != "optimal" or -tableau[m][total_cols] > 1e-6:
            return "infeasible", None, []
        for i in range(m):
            if basis[i] in art_cols:
                for j in range(n + n_slack):
                    if abs(tableau[i][j]) > tol:
                        pivot(i, j)
                        break

    for j in range(total_cols + 1):
        tableau[m][j] = 0.0
    for j in range(n):
        tableau[m][j] = c[j]
    for i in range(m):
        cb = c[basis[i]] if basis[i] < n else 0.0
        if abs(cb) > 1e-15:
            for j in range(total_cols + 1):
                tableau[m][j] -= cb * tableau[i][j]

    st2 = run_phase(n + n_slack)
    if st2 != "optimal":
        return st2, None, []

    x = [0.0] * n
    for i in range(m):
        if basis[i] < n:
            x[basis[i]] = max(0.0, tableau[i][total_cols])
    obj = sum(c[j] * x[j] for j in range(n))
    return "optimal", obj, x


def _solve_pure_python_milp(problem: dict[str, Any]) -> dict[str, Any]:
    """Zero-dependency pure-Python LP/MILP oracle (Two-Phase Simplex + Branch-and-Bound)."""
    variables, constraints = _expand_cvar_for_oracle(problem)
    n_orig = len(variables)
    var_idx = {v["name"]: i for i, v in enumerate(variables)}
    sense = problem["objective"]["sense"]
    sign = 1.0 if sense == "minimize" else -1.0

    # Split each variable x_i into (x_i+ - x_i-) if lower < 0, else shift if finite lower > 0.
    base_lb = [
        _parse_bound(v.get("lower"), 0.0) for v in variables
    ]
    base_ub = [
        _parse_bound(v.get("upper"), 1.0 if v["kind"] == "binary" else math.inf) for v in variables
    ]
    int_indices = [i for i, v in enumerate(variables) if v["kind"] in ("binary", "integer")]

    def solve_lp_bounds(lb: list[float], ub: list[float]) -> tuple[str, float | None, list[float]]:
        col_map: list[tuple[int, float]] = []
        shift = [0.0] * n_orig
        for i in range(n_orig):
            if lb[i] > ub[i] + 1e-9:
                return "infeasible", None, []
            if math.isfinite(lb[i]):
                shift[i] = lb[i]
                col_map.append((i, 1.0))
            else:
                shift[i] = 0.0
                col_map.append((i, 1.0))
                col_map.append((i, -1.0))

        n_cols = len(col_map)
        c_vec = [0.0] * n_cols
        obj_const = 0.0
        for name, coeff in problem["objective"]["terms"].items():
            idx = var_idx[name]
            sc = sign * float(coeff)
            obj_const += sc * shift[idx]
            for col_j, (vi, sgn) in enumerate(col_map):
                if vi == idx:
                    c_vec[col_j] += sc * sgn

        a_le: list[list[float]] = []
        b_le: list[float] = []
        a_eq: list[list[float]] = []
        b_eq: list[float] = []

        for i in range(n_orig):
            if math.isfinite(ub[i]):
                row = [0.0] * n_cols
                for col_j, (vi, sgn) in enumerate(col_map):
                    if vi == i:
                        row[col_j] += sgn
                a_le.append(row)
                b_le.append(ub[i] - shift[i])

        for con in constraints:
            row = [0.0] * n_cols
            rhs = float(con["rhs"])
            for name, coeff in con["terms"].items():
                idx = var_idx[name]
                cf = float(coeff)
                rhs -= cf * shift[idx]
                for col_j, (vi, sgn) in enumerate(col_map):
                    if vi == idx:
                        row[col_j] += cf * sgn
            if con["sense"] == "le":
                a_le.append(row)
                b_le.append(rhs)
            elif con["sense"] == "ge":
                a_le.append([-v for v in row])
                b_le.append(-rhs)
            else:
                a_eq.append(row)
                b_eq.append(rhs)

        st, lp_obj, y = _simplex_minimize(c_vec, a_le, b_le, a_eq, b_eq)
        if st != "optimal" or lp_obj is None:
            return st, None, []
        x = list(shift)
        for col_j, (vi, sgn) in enumerate(col_map):
            x[vi] += sgn * y[col_j]
        return "optimal", lp_obj + obj_const, x

    if not int_indices:
        st, obj, x = solve_lp_bounds(base_lb, base_ub)
        if st != "optimal" or obj is None:
            return {"status": st, "objectiveValue": None, "solution": {}}
        const_off = float(problem["objective"].get("constant", 0.0))
        return {
            "status": "optimal",
            "objectiveValue": sign * obj + const_off,
            "solution": {variables[i]["name"]: x[i] for i in range(n_orig)},
        }

    best_obj = math.inf
    best_x: list[float] | None = None
    heap: list[tuple[float, int, list[float], list[float]]] = []
    node_id = 0
    st0, obj0, x0 = solve_lp_bounds(base_lb, base_ub)
    if st0 != "optimal" or obj0 is None:
        return {"status": st0, "objectiveValue": None, "solution": {}}
    heapq.heappush(heap, (obj0, node_id, base_lb, base_ub))
    nodes = 0
    while heap and nodes < 5000:
        lb_obj, _nid, lb, ub = heapq.heappop(heap)
        if lb_obj >= best_obj - 1e-7:
            continue
        nodes += 1
        st, obj, x = solve_lp_bounds(lb, ub)
        if st != "optimal" or obj is None or obj >= best_obj - 1e-7:
            continue
        frac_idx = -1
        best_dist = 0.0
        for idx in int_indices:
            dist = abs(x[idx] - round(x[idx]))
            if dist > 1e-6 and dist > best_dist:
                best_dist = dist
                frac_idx = idx
        if frac_idx == -1:
            best_obj = obj
            best_x = x
            continue
        val = x[frac_idx]
        fl = math.floor(val)
        cl = math.ceil(val)
        left_ub = list(ub)
        left_ub[frac_idx] = min(left_ub[frac_idx], float(fl))
        right_lb = list(lb)
        right_lb[frac_idx] = max(right_lb[frac_idx], float(cl))
        node_id += 1
        heapq.heappush(heap, (obj, node_id, lb, left_ub))
        node_id += 1
        heapq.heappush(heap, (obj, node_id, right_lb, ub))

    if best_x is None:
        return {"status": "infeasible", "objectiveValue": None, "solution": {}}
    const_off = float(problem["objective"].get("constant", 0.0))
    return {
        "status": "optimal",
        "objectiveValue": sign * best_obj + const_off,
        "solution": {variables[i]["name"]: best_x[i] for i in range(n_orig)},
    }


def _solve_oracle(problem: dict[str, Any]) -> dict[str, Any]:
    if HAS_SCIPY_HIGHS:
        return _solve_with_scipy_highs(problem)
    return _solve_pure_python_milp(problem)


def _make_rostering_instance(
    idx: int, nurses: int, days: int, rng: Any, infeasible: bool = False
) -> dict[str, Any]:
    """Build an INRC-II/Curtois-shaped shift rostering MILP instance."""
    shifts = ["M", "N"]
    variables: list[dict[str, Any]] = []
    obj_terms: dict[str, float] = {}
    constraints: list[dict[str, Any]] = []

    for n in range(nurses):
        for d in range(days):
            for s in shifts:
                vname = f"x_n{n}_d{d}_{s}"
                variables.append({"name": vname, "kind": "binary"})
                cost = float(rng.randint(10, 40) + (8 if s == "N" else 0))
                obj_terms[vname] = cost

    # At most one shift per nurse per day.
    for n in range(nurses):
        for d in range(days):
            constraints.append(
                {
                    "name": f"one_shift_n{n}_d{d}",
                    "terms": {f"x_n{n}_d{d}_M": 1.0, f"x_n{n}_d{d}_N": 1.0},
                    "sense": "le",
                    "rhs": 1.0,
                }
            )

    # Forbidden Night -> next-day Morning transition (rest requirement).
    for n in range(nurses):
        for d in range(days - 1):
            constraints.append(
                {
                    "name": f"rest_n{n}_d{d}",
                    "terms": {f"x_n{n}_d{d}_N": 1.0, f"x_n{n}_d{d + 1}_M": 1.0},
                    "sense": "le",
                    "rhs": 1.0,
                }
            )

    # Max shifts per nurse over horizon.
    max_shifts = days if not infeasible else 1
    for n in range(nurses):
        terms = {f"x_n{n}_d{d}_{s}": 1.0 for d in range(days) for s in shifts}
        constraints.append(
            {
                "name": f"max_shifts_n{n}",
                "terms": terms,
                "sense": "le",
                "rhs": float(max_shifts),
            }
        )

    # Minimum coverage per (day, shift).
    for d in range(days):
        for s in shifts:
            demand = nurses if infeasible else 1
            terms = {f"x_n{n}_d{d}_{s}": 1.0 for n in range(nurses)}
            constraints.append(
                {
                    "name": f"cover_d{d}_{s}",
                    "terms": terms,
                    "sense": "ge",
                    "rhs": float(demand),
                }
            )

    return {
        "instanceId": f"inrc_roster_{idx:02d}" + ("_infeasible" if infeasible else ""),
        "family": "inrc_curtois_rostering",
        "expectedStatus": "infeasible" if infeasible else "optimal",
        "problem": {
            "kind": "milp",
            "variables": variables,
            "constraints": constraints,
            "objective": {"sense": "minimize", "terms": obj_terms, "constant": 0.0},
        },
        "meta": {"nurses": nurses, "days": days, "shifts": shifts},
    }


def _make_cvar_po_instance(idx: int, rng: Any, infeasible: bool = False) -> dict[str, Any]:
    """Build a CVaR Purchase-Order Allocation LP/MILP instance."""
    n_suppliers = 3
    integer_mode = idx % 2 == 0
    variables: list[dict[str, Any]] = []
    obj_terms: dict[str, float] = {}
    caps: list[float] = []
    for s in range(n_suppliers):
        cap = float(rng.randint(30, 60))
        caps.append(cap)
        unit_cost = float(rng.randint(12, 30))
        variables.append(
            {
                "name": f"q_s{s}",
                "kind": "integer" if integer_mode else "continuous",
                "lower": 0.0,
                "upper": cap,
            }
        )
        obj_terms[f"q_s{s}"] = unit_cost

    demand = 40.0
    constraints = [
        {
            "name": "meet_total_demand",
            "terms": {f"q_s{s}": 1.0 for s in range(n_suppliers)},
            "sense": "ge",
            "rhs": demand,
        },
        {
            "name": "cap_total_budget_units",
            "terms": {f"q_s{s}": 1.0 for s in range(n_suppliers)},
            "sense": "le",
            "rhs": sum(caps),
        },
    ]

    # 5 discrete disruption scenarios with exact probabilities summing to 1.0.
    probs = [0.40, 0.25, 0.15, 0.10, 0.10]
    scenarios: list[dict[str, Any]] = []
    for sc_i, prob in enumerate(probs):
        coeffs = {
            f"q_s{s}": round(float(rng.randint(1, 5 + sc_i * 2)) * 0.5, 2)
            for s in range(n_suppliers)
        }
        scenarios.append(
            {
                "scenarioId": f"sc_{sc_i}",
                "probability": prob,
                "coefficients": coeffs,
                "rhs": 0.0,
            }
        )

    max_tail_loss = 5.0 if infeasible else 450.0
    cvar = {
        "name": "po_tail_risk",
        "alphaBps": 9000,
        "maxTailLoss": max_tail_loss,
        "scenarios": scenarios,
    }

    return {
        "instanceId": f"cvar_po_{idx:02d}" + ("_infeasible" if infeasible else ""),
        "family": "cvar_po_allocation",
        "expectedStatus": "infeasible" if infeasible else "optimal",
        "problem": {
            "kind": "milp",
            "variables": variables,
            "constraints": constraints,
            "objective": {"sense": "minimize", "terms": obj_terms, "constant": 0.0},
            "cvarConstraints": [cvar],
        },
        "meta": {"demand": demand, "caps": caps},
    }


def _verify_optimal_plan_in_live_cell(
    tools: ToolPaths, roster_meta: dict[str, Any], roster_sol: dict[str, float]
) -> tuple[bool, list[dict[str, Any]]]:
    """Commit the certified optimal shift roster into a live Norn cell to prove 100% law conformance."""
    bugs: list[dict[str, Any]] = []
    pack_ts = """import { Schema } from "effect";
import { Norn } from "@norn/authoring";

const ShiftFields = Schema.Struct({
  id: Schema.String,
  nurse_id: Schema.String,
  day_index: Schema.Int,
  morning_assigned: Schema.Int,
  night_assigned: Schema.Int,
});

export const NurseDayPlan = Norn.type({
  name: "roster.NurseDayPlan",
  title: "Admitted nurse shift plan per day",
  version: "1.0.0",
  properties: ShiftFields,
  identity: [{ name: "primary", properties: ["id"] }],
});

export const AtMostOneShiftPerDay = Norn.law("at_most_one_shift_per_day", {
  on: NurseDayPlan,
  must: row =>
    row.morning_assigned >= 0 &&
    row.morning_assigned <= 1 &&
    row.night_assigned >= 0 &&
    row.night_assigned <= 1 &&
    row.morning_assigned + row.night_assigned <= 1,
  because: "A nurse cannot work both Morning and Night shifts on the same day",
});

export const CommitRosterDay = Norn.action({
  id: "roster.plan.commit",
  title: "Commit nurse day shift assignment",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: ShiftFields,
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: NurseDayPlan, change: "created" }],
  effect: {
    kind: "upsert_input_object",
    type: NurseDayPlan,
    objectIdField: "id",
    writeMode: { kind: "create_only" },
  },
});
"""
    with tempfile.TemporaryDirectory(prefix="norn-p5-roster-") as tmp:
        work = Path(tmp)
        (work / "roster.ts").write_text(pack_ts, encoding="utf-8")
        planner = {"userId": "planner", "roles": ["member"]}
        steps: list[dict[str, Any]] = []
        nurses = roster_meta["nurses"]
        days = roster_meta["days"]
        for n in range(nurses):
            for d in range(days):
                m_val = int(round(roster_sol.get(f"x_n{n}_d{d}_M", 0.0)))
                n_val = int(round(roster_sol.get(f"x_n{n}_d{d}_N", 0.0)))
                steps.append(
                    {
                        "op": "action",
                        "actionId": "roster.plan.commit",
                        "idempotencyKey": f"commit-n{n}-d{d}",
                        "actor": planner,
                        "input": {
                            "id": f"N{n}-D{d}",
                            "nurse_id": f"N{n}",
                            "day_index": d,
                            "morning_assigned": m_val,
                            "night_assigned": n_val,
                        },
                        "expect": {"ok": True, "assertReceipt": True},
                    }
                )
        steps.append(
            {
                "op": "list_objects",
                "type": "roster.NurseDayPlan",
                "actor": planner,
                "expect": {"ok": True, "count": nurses * days},
            }
        )
        scenario_path = work / "roster_commit.scenario.json"
        scenario_path.write_text(
            json.dumps(
                {
                    "name": "p5-optimal-roster-live-cell",
                    "org": "org_bench",
                    "env": "bench",
                    "clockMs": 1_796_000_000_000,
                    "pack": {"source": "roster.ts"},
                    "steps": steps,
                }
            ),
            encoding="utf-8",
        )
        proc = run_cmd([str(tools.norn_cli), "test", "--json", str(scenario_path)], cwd=work)
        if proc.returncode != 0:
            bugs.append(
                {
                    "pillar": 5,
                    "component": "optimal_roster_live_cell_commit",
                    "stdout": proc.stdout.strip(),
                    "stderr": proc.stderr.strip(),
                }
            )
            return False, bugs
        return True, bugs


def _run_cord_ocr_quarantine(tools: ToolPaths) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    """Run 24 synthetic CORD-shaped receipt OCR rows (16 clean + 8 corrupted) through Norn mapped upload."""
    rng = seeded_rng(salt=505)
    bugs: list[dict[str, Any]] = []

    cord_pack_ts = """import { Schema } from "effect";
import { Norn } from "@norn/authoring";

export const IdentifiedReceipt = Norn.interfaceType({
  name: "cord.IdentifiedReceipt",
  title: "Identified OCR receipt",
  version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String }),
});

export const OcrReceipt = Norn.type({
  name: "cord.OcrReceipt",
  title: "CORD-shaped scanned receipt",
  version: "1.0.0",
  implements: [IdentifiedReceipt],
  properties: Schema.Struct({
    id: Schema.String,
    merchant: Schema.String,
    line_sum_cents: Schema.Int,
    subtotal_cents: Schema.Int,
    tax_cents: Schema.Int,
    grand_total_cents: Schema.Int,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
});

export const LineSumMatchesSubtotal = Norn.law("line_sum_matches_subtotal", {
  on: OcrReceipt,
  must: r => r.line_sum_cents === r.subtotal_cents,
  because: "OCR sum of extracted line totals must equal extracted subtotal",
});

export const ArithmeticGrandTotal = Norn.law("arithmetic_grand_total", {
  on: OcrReceipt,
  must: r => r.subtotal_cents + r.tax_cents === r.grand_total_cents,
  because: "OCR subtotal plus tax must exactly equal printed grand total",
});

export const NonNegativeTaxAndPositiveTotal = Norn.law("non_negative_tax_and_positive_total", {
  on: OcrReceipt,
  must: r => r.tax_cents >= 0 && r.grand_total_cents > 0 && r.subtotal_cents > 0,
  because: "OCR tax cannot be negative and receipt totals must be strictly positive",
});

export const Source = Norn.sourceSchema({
  id: "cord.ocr.source",
  title: "Synthetic CORD OCR extractor feed",
  version: "1.0.0",
  source: { system: "cord-ocr", instance: "v1" },
  observedAt: "2026-11-05T00:00:00Z",
  adapter: { name: "ocr-csv", version: "1.0.0" },
  rawMetadata: {
    uri: "evidence://cord/ocr-batch",
    sha256: "0000000000000000000000000000000000000000000000000000000000000000",
  },
  datasets: [{ id: "Receipts", nativeName: "Receipts", kind: "table" }],
  fields: [
    { dataset: "Receipts", name: "id", ordinal: 0, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "merchant", ordinal: 1, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "line_sum_cents", ordinal: 2, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "subtotal_cents", ordinal: 3, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "tax_cents", ordinal: 4, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Receipts", name: "grand_total_cents", ordinal: 5, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true },
  ],
});

const RowInput = Schema.Struct({
  id: Schema.String,
  merchant: Schema.String,
  line_sum_cents: Schema.Int,
  subtotal_cents: Schema.Int,
  tax_cents: Schema.Int,
  grand_total_cents: Schema.Int,
});

export const ReceiptMapping = Norn.mapping({
  id: "cord.receipt.mapping",
  title: "CORD OCR receipt mapping",
  version: "1.0.0",
  source: Source,
  interfaces: [IdentifiedReceipt],
  maps: [
    {
      id: "receipt",
      source: { dataset: "Receipts" },
      target: { type: OcrReceipt, interface: IdentifiedReceipt },
      subject: Norn.expression(RowInput, input => input.id),
      sourceRecord: Norn.expression(RowInput, input => input.id),
      properties: [
        { property: "id", value: Norn.expression(RowInput, input => input.id) },
        { property: "merchant", value: Norn.expression(RowInput, input => input.merchant) },
        { property: "line_sum_cents", value: Norn.expression(RowInput, input => input.line_sum_cents) },
        { property: "subtotal_cents", value: Norn.expression(RowInput, input => input.subtotal_cents) },
        { property: "tax_cents", value: Norn.expression(RowInput, input => input.tax_cents) },
        { property: "grand_total_cents", value: Norn.expression(RowInput, input => input.grand_total_cents) },
      ],
    },
  ],
});
"""

    clean_rows: list[tuple[str, str, int, int, int, int]] = []
    for i in range(1, 17):
        sub = rng.randint(500, 15000)
        tax = (sub * 8) // 100
        clean_rows.append((f"CORD-OK-{i:02d}", f"Cafe-{i:02d}", sub, sub, tax, sub + tax))

    corrupted_rows: list[tuple[str, str, int, int, int, int, int]] = [
        ("CORD-BAD-01", "OCR-LineDrift-1", 2500, 2400, 200, 2600, 1),
        ("CORD-BAD-02", "OCR-TotalDrift-2", 3000, 3000, 240, 3940, 1),
        ("CORD-BAD-03", "OCR-NegTax-3", 4000, 4000, -150, 3850, 1),
        ("CORD-BAD-04", "OCR-NegTaxAndSum-4", 4000, 4000, -100, 4100, 2),
        ("CORD-BAD-05", "OCR-DigitDrop-5", 12500, 1250, 100, 1350, 1),
        ("CORD-BAD-06", "OCR-ZeroTotal-6", 0, 0, 0, 0, 1),
        ("CORD-BAD-07", "OCR-AllBroken-7", 9999, 5000, -50, 1234, 3),
        ("CORD-BAD-08", "OCR-ExtraZero-8", 1800, 1800, 144, 19440, 1),
    ]

    csv_lines = ["id,merchant,line_sum_cents,subtotal_cents,tax_cents,grand_total_cents"]
    for row in clean_rows:
        csv_lines.append(",".join(str(x) for x in row))
    for rid, merch, ls, sub, tax, gt, _findings in corrupted_rows:
        csv_lines.append(f"{rid},{merch},{ls},{sub},{tax},{gt}")
    csv_text = "\n".join(csv_lines) + "\n"
    csv_sha = sha256_hex(csv_text.encode("utf-8"))

    owner = {"userId": "owner", "roles": ["owner"]}
    reader = {"userId": "reader", "roles": ["member"]}
    reviewer = {"userId": "reviewer", "roles": ["admin"]}

    steps: list[dict[str, Any]] = [
        {
            "op": "upload",
            "actor": owner,
            "fileName": "cord_ocr_batch.csv",
            "contentType": "text/csv",
            "text": csv_text,
            "sha256": csv_sha,
            "mapping": "cord.receipt.mapping",
            "dataset": "Receipts",
            "expect": {"ok": True, "outputContains": {"rows": len(clean_rows) + len(corrupted_rows)}},
        },
        {
            "op": "list_objects",
            "type": "cord.OcrReceipt",
            "actor": reader,
            "expect": {"ok": True, "count": len(clean_rows)},
        },
    ]
    for rid, _merch, _ls, _sub, _tax, _gt, findings in corrupted_rows:
        steps.append(
            {
                "op": "assert_quarantine",
                "type": "cord.OcrReceipt",
                "id": rid,
                "actor": reviewer,
                "quarantined": True,
                "findingCount": findings,
            }
        )
        steps.append(
            {
                "op": "get_object",
                "type": "cord.OcrReceipt",
                "id": rid,
                "actor": reader,
                "expect": {"ok": False, "refusalCode": "object.not_found"},
            }
        )

    with tempfile.TemporaryDirectory(prefix="norn-p5-cord-") as tmp:
        work = Path(tmp)
        (work / "cord.ts").write_text(cord_pack_ts, encoding="utf-8")
        scenario_path = work / "cord_ocr.scenario.json"
        scenario_path.write_text(
            json.dumps(
                {
                    "name": "p5-cord-ocr-quarantine",
                    "org": "org_bench",
                    "env": "bench",
                    "clockMs": 1_796_000_000_000,
                    "pack": {"source": "cord.ts"},
                    "steps": steps,
                }
            ),
            encoding="utf-8",
        )
        proc = run_cmd([str(tools.norn_cli), "test", "--json", str(scenario_path)], cwd=work)
        ocr_ok = proc.returncode == 0
        if not ocr_ok:
            bugs.append(
                {
                    "pillar": 5,
                    "component": "cord_ocr_quarantine",
                    "stdout": proc.stdout.strip(),
                    "stderr": proc.stderr.strip(),
                }
            )

    metrics = {
        "cord_total_rows": len(clean_rows) + len(corrupted_rows),
        "cord_clean_rows_admitted": len(clean_rows) if ocr_ok else 0,
        "cord_corrupted_rows_quarantined": len(corrupted_rows) if ocr_ok else 0,
        "cord_silent_bad_promotion_rate": 0.0 if ocr_ok else 1.0,
    }
    return metrics, bugs


def run_pillar_5(tools: ToolPaths) -> dict[str, Any]:
    """Run Pillar 5: 12-instance Solver Cross-Oracle + Live-Cell Roster Commit + CORD OCR Quarantine."""
    rng = seeded_rng(salt=500)
    bugs: list[dict[str, Any]] = []

    instances: list[dict[str, Any]] = [
        _make_rostering_instance(1, 3, 2, rng, infeasible=False),
        _make_rostering_instance(2, 3, 3, rng, infeasible=False),
        _make_rostering_instance(3, 4, 2, rng, infeasible=False),
        _make_rostering_instance(4, 4, 3, rng, infeasible=False),
        _make_rostering_instance(5, 3, 3, rng, infeasible=False),
        _make_rostering_instance(6, 2, 2, rng, infeasible=True),
        _make_cvar_po_instance(1, rng, infeasible=False),
        _make_cvar_po_instance(2, rng, infeasible=False),
        _make_cvar_po_instance(3, rng, infeasible=False),
        _make_cvar_po_instance(4, rng, infeasible=False),
        _make_cvar_po_instance(5, rng, infeasible=False),
        _make_cvar_po_instance(6, rng, infeasible=True),
    ]

    parity_matches = 0
    max_obj_diff = 0.0
    max_constraint_residual = 0.0
    cvar_certs_checked = 0
    cvar_certs_satisfied = 0
    first_optimal_roster: tuple[dict[str, Any], dict[str, float]] | None = None
    instance_results: list[dict[str, Any]] = []

    for inst in instances:
        iid = inst["instanceId"]
        norn_res = run_json_oracle(tools.solver_oracle_cli, inst["problem"])
        oracle_res = _solve_oracle(inst["problem"])

        norn_status = norn_res["status"]
        oracle_status = oracle_res["status"]
        status_match = norn_status == oracle_status and norn_status == inst["expectedStatus"]

        obj_diff: float | None = None
        obj_match = True
        if norn_status == "optimal" and oracle_status == "optimal":
            n_obj = float(norn_res["objectiveValue"])
            o_obj = float(oracle_res["objectiveValue"])
            obj_diff = abs(n_obj - o_obj)
            max_obj_diff = max(max_obj_diff, obj_diff)
            obj_match = obj_diff <= 1e-6
            residual = float(norn_res.get("maxConstraintViolation", 0.0))
            max_constraint_residual = max(max_constraint_residual, residual)
            if residual > 1e-6:
                obj_match = False
            if inst["family"] == "inrc_curtois_rostering" and first_optimal_roster is None:
                first_optimal_roster = (inst["meta"], norn_res["solution"])

        for cert in norn_res.get("cvarCertificates", []):
            cvar_certs_checked += 1
            if cert.get("satisfied") is True:
                cvar_certs_satisfied += 1
            else:
                obj_match = False
                bugs.append({"pillar": 5, "component": f"cvar_cert_{iid}", "certificate": cert})

        ok = status_match and obj_match
        if ok:
            parity_matches += 1
        else:
            bugs.append(
                {
                    "pillar": 5,
                    "component": f"solver_parity_{iid}",
                    "expectedStatus": inst["expectedStatus"],
                    "nornStatus": norn_status,
                    "oracleStatus": oracle_status,
                    "nornObj": norn_res.get("objectiveValue"),
                    "oracleObj": oracle_res.get("objectiveValue"),
                    "objDiff": obj_diff,
                }
            )

        instance_results.append(
            {
                "id": iid,
                "family": inst["family"],
                "norn_status": norn_status,
                "oracle_status": oracle_status,
                "norn_obj": norn_res.get("objectiveValue"),
                "oracle_obj": oracle_res.get("objectiveValue"),
                "obj_diff": obj_diff,
                "passed": ok,
            }
        )

    live_cell_ok = False
    if first_optimal_roster is not None:
        live_cell_ok, live_bugs = _verify_optimal_plan_in_live_cell(
            tools, first_optimal_roster[0], first_optimal_roster[1]
        )
        bugs.extend(live_bugs)
    else:
        bugs.append({"pillar": 5, "component": "live_cell_roster", "detail": "No optimal roster found"})

    ocr_metrics, ocr_bugs = _run_cord_ocr_quarantine(tools)
    bugs.extend(ocr_bugs)

    passed = (
        parity_matches == len(instances)
        and cvar_certs_checked == cvar_certs_satisfied
        and cvar_certs_checked >= 5
        and live_cell_ok
        and ocr_metrics["cord_silent_bad_promotion_rate"] == 0.0
        and len(bugs) == 0
    )

    return {
        "pillar": 5,
        "name": "solver_cross_oracle_and_cord_ocr_quarantine",
        "seed": SEED,
        "passed": passed,
        "metrics": {
            "oracle_backend": "scipy.optimize.milp (HiGHS)"
            if HAS_SCIPY_HIGHS
            else "pure_python_exact_simplex_bnb",
            "solver_instances_total": len(instances),
            "solver_instances_parity_passed": parity_matches,
            "solver_max_objective_diff": max_obj_diff,
            "solver_max_constraint_residual": max_constraint_residual,
            "cvar_certificates_verified": cvar_certs_checked,
            "cvar_certificates_satisfied": cvar_certs_satisfied,
            "optimal_roster_live_cell_law_conformance": live_cell_ok,
            **ocr_metrics,
        },
        "instances": instance_results,
        "bugs": bugs,
    }


def main() -> int:
    tools = discover_tools()
    result = run_pillar_5(tools)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
