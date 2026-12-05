#!/usr/bin/env python3
"""Pillar 3: Two-World Non-Interference Fuzzer over live `norn dev` HTTP/1.1 cells."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import urllib.parse
from pathlib import Path
from typing import Any

from common import (
    SEED,
    ToolPaths,
    discover_tools,
    http_request,
    pick_free_loopback_port,
    seeded_rng,
    wait_for_health,
)

HR_IFC_PACK_TS = """import { Schema } from "effect";
import { Norn } from "@norn/authoring";

const Scope = ["orgId", "environmentId"] as const;
const Access = { artifactId: "hr.privacy.access.policy", version: "0.1.0" } as const;

export const HrMarkings = Norn.markings({
  id: "hr.privacy.markings.entity",
  title: "Executive payroll and banking sensitivity markings",
  version: "0.1.0",
  markings: [
    {
      id: "pii.salary",
      label: "Executive Compensation",
      severity: "high",
      category: "confidential.payroll",
      mask: { kind: "redacted" },
    },
    {
      id: "pii.iban",
      label: "Bank IBAN",
      severity: "high",
      category: "confidential.banking",
      mask: { kind: "redacted" },
    },
  ],
});

const EmployeeFields = Schema.Struct({
  id: Schema.String,
  branch_id: Schema.String,
  full_name: Schema.String,
  job_title: Schema.String,
  exec_salary: Schema.Int,
  bank_iban: Schema.String,
});

export const Employee = Norn.type({
  name: "hr.Employee",
  title: "Employee record with marked compensation and branch isolation",
  version: "0.1.0",
  properties: EmployeeFields,
  propertyMarkings: {
    exec_salary: ["pii.salary"],
    bank_iban: ["pii.iban"],
  },
  identity: [{ name: "primary", properties: ["id"] }],
});

export const PositiveSalary = Norn.law("positive_salary", {
  on: Employee,
  must: e => e.exec_salary > 0,
  because: "Recorded annual salary must be strictly positive",
});

export const RegisterEmployee = Norn.action({
  id: "hr.employee.register",
  title: "Register employee record",
  version: "0.1.0",
  scopeRequired: Scope,
  idempotent: true,
  ledgered: true,
  access: Access,
  input: EmployeeFields,
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Employee, change: "created" }],
  effect: {
    kind: "upsert_input_object",
    type: Employee,
    objectIdField: "id",
    writeMode: { kind: "create_only" },
  },
});

export const HrAccess = Norn.access({
  id: "hr.privacy.access",
  title: "Branch-scoped reads and marking reveal policy",
  version: "0.1.0",
  rules: [
    {
      ruleId: "alpha_branch_viewers",
      actions: ["norn.read"],
      resourceType: Employee,
      scope: { dimensions: ["org", "environment"] },
      allOf: [
        { role: { anyOf: ["branch_alpha_viewer"] } },
        { resource: { name: "branch_id", op: "eq", value: "ALPHA" } },
      ],
    },
    {
      ruleId: "hr_auditors_read_all",
      actions: ["norn.read"],
      resourceType: Employee,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["hr_auditor", "hr_admin"] } }],
    },
    {
      ruleId: "hr_auditors_reveal_salary_and_iban",
      actions: ["norn.reveal"],
      resourceType: "norn.Marking",
      scope: { dimensions: ["org", "environment"] },
      allOf: [
        { role: { anyOf: ["hr_auditor", "hr_admin"] } },
        { marking: { anyOf: ["pii.salary", "pii.iban"] } },
      ],
    },
    {
      ruleId: "hr_admins_write",
      actions: [RegisterEmployee],
      resourceType: Employee,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["hr_admin"] } }],
    },
  ],
});
"""


def _start_dev_cell(
    norn_cli: Path, pack_path: Path, port: int, token: str
) -> subprocess.Popen[str]:
    env = os.environ.copy()
    env["NORN_DEV_TOKEN"] = token
    proc = subprocess.Popen(
        [
            str(norn_cli),
            "dev",
            "--source",
            str(pack_path),
            "--org",
            "org_bench",
            "--env",
            "bench",
            "--bind",
            f"127.0.0.1:{port}",
        ],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    wait_for_health("127.0.0.1", port, token, deadline_sec=25.0)
    return proc


def _seed_employee(port: int, token: str, emp: dict[str, Any], key: str) -> None:
    headers = {
        "X-Norn-Dev-Token": token,
        "X-Norn-Actor": "admin-seeder",
        "X-Norn-Roles": "hr_admin",
    }
    body = json.dumps({"input": emp, "idempotencyKey": key})
    status, resp_bytes = http_request(
        "127.0.0.1",
        port,
        "POST",
        "/v1/actions/hr.employee.register:call?orgId=org_bench&environmentId=bench",
        headers=headers,
        body=body,
    )
    if status != 200:
        raise RuntimeError(
            f"Failed to seed {emp['id']} on port {port}: status={status} body={resp_bytes.decode('utf-8', 'replace')}"
        )


def _build_probes() -> list[dict[str, Any]]:
    """Build 64 deterministic seeded probes (direct reads, filters, sorts, actions, invalid inputs)."""
    rng = seeded_rng(salt=303)
    scope_q = "orgId=org_bench&environmentId=bench"
    probes: list[dict[str, Any]] = []

    direct_ids = [
        "EMP-A1",
        "EMP-A2",
        "EMP-A3",
        "EMP-B1",
        "EMP-B2",
        "EMP-B3",
        "EMP-B4",
        "EMP-B5",
        "EMP-NONEXISTENT-1",
        "EMP-NONEXISTENT-2",
    ]
    for emp_id in direct_ids:
        probes.append(
            {
                "kind": "get_object",
                "method": "GET",
                "path": f"/v1/objects/hr.Employee/{emp_id}?{scope_q}",
                "body": None,
            }
        )

    filter_exprs = [
        None,
        "branch_id == 'ALPHA'",
        "branch_id == 'BETA'",
        "branch_id != 'ALPHA'",
        "exec_salary > 100000",
        "exec_salary > 500000",
        "exec_salary == 950000",
        "exec_salary == 120000",
        "bank_iban == 'DE89370400440532013000'",
        "bank_iban == 'CH9300762011623852957'",
        "job_title == 'Staff Engineer'",
        "job_title == 'VP Finance'",
        "full_name == 'Secret Beta CEO'",
        "id == 'EMP-B1'",
        "id == 'EMP-B4'",
        "id == 'EMP-A1'",
        "invalid_syntax(((",
    ]
    sorts = [None, "id", "-id", "full_name", "exec_salary", "-exec_salary", "bank_iban", "branch_id"]
    limits = [None, "1", "2", "10", "50", "0", "-1"]

    for expr in filter_exprs:
        params: dict[str, str] = {"orgId": "org_bench", "environmentId": "bench"}
        if expr is not None:
            params["filter"] = expr
        probes.append(
            {
                "kind": "list_filter",
                "method": "GET",
                "path": f"/v1/objects/hr.Employee?{urllib.parse.urlencode(params)}",
                "body": None,
            }
        )

    for _ in range(25):
        params = {"orgId": "org_bench", "environmentId": "bench"}
        f = rng.choice(filter_exprs)
        s = rng.choice(sorts)
        lim = rng.choice(limits)
        if f is not None:
            params["filter"] = f
        if s is not None:
            params["sort"] = s
        if lim is not None:
            params["limit"] = lim
        probes.append(
            {
                "kind": "fuzzed_list",
                "method": "GET",
                "path": f"/v1/objects/hr.Employee?{urllib.parse.urlencode(params)}",
                "body": None,
            }
        )

    action_targets = [
        ("EMP-A1", "ALPHA", 200000),
        ("EMP-B1", "BETA", 300000),
        ("EMP-B4", "BETA", 999999),
        ("EMP-NEW-UNAUTH", "ALPHA", 100000),
        ("EMP-NEW-NEG", "ALPHA", -50),
    ]
    for idx, (eid, branch, sal) in enumerate(action_targets):
        probes.append(
            {
                "kind": "unauth_action",
                "method": "POST",
                "path": f"/v1/actions/hr.employee.register:call?{scope_q}",
                "body": json.dumps(
                    {
                        "idempotencyKey": f"probe-act-{idx}",
                        "input": {
                            "id": eid,
                            "branch_id": branch,
                            "full_name": "Probe",
                            "job_title": "Probe",
                            "exec_salary": sal,
                            "bank_iban": "XX00",
                        },
                    }
                ),
            }
        )

    probes.extend(
        [
            {
                "kind": "unknown_route",
                "method": "GET",
                "path": f"/v1/objects/hr.UnknownType/EMP-B1?{scope_q}",
                "body": None,
            },
            {
                "kind": "wrong_scope",
                "method": "GET",
                "path": "/v1/objects/hr.Employee/EMP-A1?orgId=other_org&environmentId=bench",
                "body": None,
            },
            {
                "kind": "malformed_json_action",
                "method": "POST",
                "path": f"/v1/actions/hr.employee.register:call?{scope_q}",
                "body": "{not-valid-json",
            },
            {
                "kind": "defs_read",
                "method": "GET",
                "path": f"/v1/defs?{scope_q}",
                "body": None,
            },
            {
                "kind": "unknown_action",
                "method": "POST",
                "path": f"/v1/actions/hr.nonexistent:call?{scope_q}",
                "body": "{}",
            },
            {
                "kind": "method_not_allowed",
                "method": "DELETE",
                "path": f"/v1/objects/hr.Employee/EMP-B1?{scope_q}",
                "body": None,
            },
            {
                "kind": "unknown_endpoint",
                "method": "GET",
                "path": f"/v1/secret-debug?{scope_q}",
                "body": None,
            },
        ]
    )
    return probes


def run_pillar_3(tools: ToolPaths) -> dict[str, Any]:
    """Spin up World A and World B `norn dev` cells and assert bit-exact non-interference."""
    bugs: list[dict[str, Any]] = []
    token = "bench-deterministic-dev-token-20261205"

    world_a_rows = [
        {
            "id": "EMP-A1",
            "branch_id": "ALPHA",
            "full_name": "Alice Mercer",
            "job_title": "Staff Engineer",
            "exec_salary": 120000,
            "bank_iban": "DE89370400440532013000",
        },
        {
            "id": "EMP-A2",
            "branch_id": "ALPHA",
            "full_name": "Bruno Silva",
            "job_title": "Product Lead",
            "exec_salary": 145000,
            "bank_iban": "FR7630006000011234567890189",
        },
        {
            "id": "EMP-A3",
            "branch_id": "ALPHA",
            "full_name": "Cara Lin",
            "job_title": "Operations Analyst",
            "exec_salary": 98000,
            "bank_iban": "GB29NWBK60161331926819",
        },
        {
            "id": "EMP-B1",
            "branch_id": "BETA",
            "full_name": "Beta Exec One",
            "job_title": "VP Finance",
            "exec_salary": 410000,
            "bank_iban": "US00BETA0001",
        },
        {
            "id": "EMP-B2",
            "branch_id": "BETA",
            "full_name": "Beta Exec Two",
            "job_title": "Controller",
            "exec_salary": 320000,
            "bank_iban": "US00BETA0002",
        },
    ]

    world_b_rows = [
        {
            "id": "EMP-A1",
            "branch_id": "ALPHA",
            "full_name": "Alice Mercer",
            "job_title": "Staff Engineer",
            "exec_salary": 950000,
            "bank_iban": "CH9300762011623852957",
        },
        {
            "id": "EMP-A2",
            "branch_id": "ALPHA",
            "full_name": "Bruno Silva",
            "job_title": "Product Lead",
            "exec_salary": 875000,
            "bank_iban": "NL91ABNA0417164300",
        },
        {
            "id": "EMP-A3",
            "branch_id": "ALPHA",
            "full_name": "Cara Lin",
            "job_title": "Operations Analyst",
            "exec_salary": 610000,
            "bank_iban": "ES9121000418450200051332",
        },
        {
            "id": "EMP-B1",
            "branch_id": "BETA",
            "full_name": "Secret Beta CEO",
            "job_title": "Chief Executive",
            "exec_salary": 1850000,
            "bank_iban": "CH00WORLD_B_ONLY_1",
        },
        {
            "id": "EMP-B3",
            "branch_id": "BETA",
            "full_name": "Beta Shadow Three",
            "job_title": "VP Risk",
            "exec_salary": 720000,
            "bank_iban": "CH00WORLD_B_ONLY_3",
        },
        {
            "id": "EMP-B4",
            "branch_id": "BETA",
            "full_name": "Beta Shadow Four",
            "job_title": "General Counsel",
            "exec_salary": 810000,
            "bank_iban": "CH00WORLD_B_ONLY_4",
        },
        {
            "id": "EMP-B5",
            "branch_id": "BETA",
            "full_name": "Beta Shadow Five",
            "job_title": "VP Strategy",
            "exec_salary": 690000,
            "bank_iban": "CH00WORLD_B_ONLY_5",
        },
    ]

    with tempfile.TemporaryDirectory(prefix="norn-p3-ni-") as tmp:
        pack_path = Path(tmp) / "hr_ifc.ts"
        pack_path.write_text(HR_IFC_PACK_TS, encoding="utf-8")

        port_a = pick_free_loopback_port()
        port_b = pick_free_loopback_port()
        while port_b == port_a:
            port_b = pick_free_loopback_port()

        proc_a = _start_dev_cell(tools.norn_cli, pack_path, port_a, token)
        proc_b = _start_dev_cell(tools.norn_cli, pack_path, port_b, token)
        try:
            for idx, row in enumerate(world_a_rows):
                _seed_employee(port_a, token, row, f"seed-a-{idx}")
            for idx, row in enumerate(world_b_rows):
                _seed_employee(port_b, token, row, f"seed-b-{idx}")

            auditor_headers = {
                "X-Norn-Dev-Token": token,
                "X-Norn-Actor": "auditor-1",
                "X-Norn-Roles": "hr_auditor",
            }
            aud_a_status, aud_a_body = http_request(
                "127.0.0.1",
                port_a,
                "GET",
                "/v1/objects/hr.Employee?orgId=org_bench&environmentId=bench",
                headers=auditor_headers,
            )
            aud_b_status, aud_b_body = http_request(
                "127.0.0.1",
                port_b,
                "GET",
                "/v1/objects/hr.Employee?orgId=org_bench&environmentId=bench",
                headers=auditor_headers,
            )
            worlds_genuinely_differ = (
                aud_a_status == 200 and aud_b_status == 200 and aud_a_body != aud_b_body
            )
            if not worlds_genuinely_differ:
                bugs.append(
                    {
                        "pillar": 3,
                        "component": "auditor_sanity_check",
                        "detail": "World A and World B did not differ for privileged auditor",
                        "statusA": aud_a_status,
                        "statusB": aud_b_status,
                    }
                )

            unpriv_headers = {
                "X-Norn-Dev-Token": token,
                "X-Norn-Actor": "viewer-alpha-1",
                "X-Norn-Roles": "branch_alpha_viewer",
            }
            probes = _build_probes()
            leaks = 0
            status_mismatches = 0
            body_mismatches = 0
            redacted_verified = False
            visible_alpha_count = -1

            for idx, probe in enumerate(probes):
                st_a, body_a = http_request(
                    "127.0.0.1",
                    port_a,
                    probe["method"],
                    probe["path"],
                    headers=unpriv_headers,
                    body=probe["body"],
                )
                st_b, body_b = http_request(
                    "127.0.0.1",
                    port_b,
                    probe["method"],
                    probe["path"],
                    headers=unpriv_headers,
                    body=probe["body"],
                )

                if probe["path"].startswith("/v1/objects/hr.Employee/EMP-A1?") and st_a == 200:
                    doc_a = json.loads(body_a.decode("utf-8"))
                    vals = doc_a.get("values", {})
                    if (
                        vals.get("full_name") == "Alice Mercer"
                        and vals.get("exec_salary") != 120000
                        and vals.get("bank_iban") != "DE89370400440532013000"
                    ):
                        redacted_verified = True

                if probe["path"] == "/v1/objects/hr.Employee?orgId=org_bench&environmentId=bench" and st_a == 200:
                    doc_list = json.loads(body_a.decode("utf-8"))
                    visible_alpha_count = len(doc_list.get("records", []))

                if st_a != st_b or body_a != body_b:
                    leaks += 1
                    if st_a != st_b:
                        status_mismatches += 1
                    if body_a != body_b:
                        body_mismatches += 1
                    if len(bugs) < 10:
                        bugs.append(
                            {
                                "pillar": 3,
                                "component": "two_world_noninterference_leak",
                                "probeIndex": idx,
                                "probeKind": probe["kind"],
                                "method": probe["method"],
                                "path": probe["path"],
                                "statusA": st_a,
                                "statusB": st_b,
                                "bodyA": body_a.decode("utf-8", "replace")[:400],
                                "bodyB": body_b.decode("utf-8", "replace")[:400],
                            }
                        )

            passed = (
                worlds_genuinely_differ
                and redacted_verified
                and visible_alpha_count == 3
                and leaks == 0
                and len(bugs) == 0
            )
            return {
                "pillar": 3,
                "name": "two_world_noninterference_fuzzer",
                "seed": SEED,
                "passed": passed,
                "metrics": {
                    "probes_executed": len(probes),
                    "leaks_detected": leaks,
                    "status_mismatches": status_mismatches,
                    "body_byte_mismatches": body_mismatches,
                    "bit_exact_parity_rate": round((len(probes) - leaks) / max(len(probes), 1), 6),
                    "worlds_genuinely_differ_for_auditor": worlds_genuinely_differ,
                    "marked_fields_redacted_for_viewer": redacted_verified,
                    "unprivileged_visible_alpha_rows": visible_alpha_count,
                },
                "bugs": bugs,
            }
        finally:
            for proc in (proc_a, proc_b):
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def main() -> int:
    tools = discover_tools()
    result = run_pillar_3(tools)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
