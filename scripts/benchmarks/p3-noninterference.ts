#!/usr/bin/env bun
/** Pillar 3: Two-World Non-Interference Fuzzer over live `norn dev` HTTP/1.1 cells. */
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  mergeEnv,
  runMain,
  spawn,
  withTempDir,
  writeFileText,
  writeLine,
} from "../ci/lib/runtime.ts"
import {
  type JsonRecord,
  SEED,
  type ToolPaths,
  discoverTools,
  httpRequest,
  isRecord,
  parseJsonRecord,
  pickFreeLoopbackPort,
  seededRng,
  stringifySorted,
  waitForHealth,
} from "./common.ts"

const HR_IFC_PACK_TS = `import { Schema } from "effect";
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
`

interface DevCellHandle {
  readonly port: number
  readonly stop: Effect.Effect<void>
}

function startDevCell(nornCli: string, packPath: string, port: number, token: string): Effect.Effect<DevCellHandle, ScriptError> {
  return Effect.gen(function* () {
    const child = spawn(
      nornCli,
      ["dev", "--source", packPath, "--org", "org_bench", "--env", "bench", "--bind", `127.0.0.1:${port}`],
      {
        env: mergeEnv({ NORN_DEV_TOKEN: token }),
        stdio: ["ignore", "pipe", "pipe"],
      },
    )
    const stop = Effect.sync(() => {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGTERM")
      }
    }).pipe(
      Effect.andThen(Effect.sleep("100 millis")),
      Effect.andThen(
        Effect.sync(() => {
          if (child.exitCode === null && child.signalCode === null) {
            child.kill("SIGKILL")
          }
        }),
      ),
    )
    yield* waitForHealth("127.0.0.1", port, token, 25_000).pipe(
      Effect.onError(() => stop),
    )
    return { port, stop }
  })
}

function seedEmployee(port: number, token: string, emp: JsonRecord, key: string): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const resp = yield* httpRequest(
      "127.0.0.1",
      port,
      "POST",
      "/v1/actions/hr.employee.register:call?orgId=org_bench&environmentId=bench",
      {
        headers: {
          "X-Norn-Dev-Token": token,
          "X-Norn-Actor": "admin-seeder",
          "X-Norn-Roles": "hr_admin",
        },
        body: JSON.stringify({ input: emp, idempotencyKey: key }),
      },
    )
    if (resp.status !== 200) {
      return yield* Effect.fail(
        new ScriptError({
          message: `Failed to seed ${String(emp.id ?? "")} on port ${port}: status=${resp.status} body=${new TextDecoder().decode(resp.body)}`,
        }),
      )
    }
  })
}

interface Probe {
  readonly kind: string
  readonly method: string
  readonly path: string
  readonly body: string | null
}

function buildProbes(): readonly Probe[] {
  const rng = seededRng(303)
  const scopeQ = "orgId=org_bench&environmentId=bench"
  const probes: Probe[] = []

  const directIds = [
    "EMP-A1", "EMP-A2", "EMP-A3",
    "EMP-B1", "EMP-B2", "EMP-B3", "EMP-B4", "EMP-B5",
    "EMP-NONEXISTENT-1", "EMP-NONEXISTENT-2",
  ]
  for (const empId of directIds) {
    probes.push({ kind: "get_object", method: "GET", path: `/v1/objects/hr.Employee/${empId}?${scopeQ}`, body: null })
  }

  const filterExprs: readonly (string | null)[] = [
    null,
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
  const sorts: readonly (string | null)[] = [null, "id", "-id", "full_name", "exec_salary", "-exec_salary", "bank_iban", "branch_id"]
  const limits: readonly (string | null)[] = [null, "1", "2", "10", "50", "0", "-1"]

  for (const expr of filterExprs) {
    const params = new URLSearchParams({ orgId: "org_bench", environmentId: "bench" })
    if (expr !== null) params.set("filter", expr)
    probes.push({ kind: "list_filter", method: "GET", path: `/v1/objects/hr.Employee?${params.toString()}`, body: null })
  }

  for (let i = 0; i < 25; i++) {
    const params = new URLSearchParams({ orgId: "org_bench", environmentId: "bench" })
    const f = rng.choice(filterExprs)
    const s = rng.choice(sorts)
    const lim = rng.choice(limits)
    if (f !== null) params.set("filter", f)
    if (s !== null) params.set("sort", s)
    if (lim !== null) params.set("limit", lim)
    probes.push({ kind: "fuzzed_list", method: "GET", path: `/v1/objects/hr.Employee?${params.toString()}`, body: null })
  }

  const actionTargets: readonly (readonly [string, string, number])[] = [
    ["EMP-A1", "ALPHA", 200000],
    ["EMP-B1", "BETA", 300000],
    ["EMP-B4", "BETA", 999999],
    ["EMP-NEW-UNAUTH", "ALPHA", 100000],
    ["EMP-NEW-NEG", "ALPHA", -50],
  ]
  for (let idx = 0; idx < actionTargets.length; idx++) {
    const [eid, branch, sal] = actionTargets[idx]!
    probes.push({
      kind: "unauth_action",
      method: "POST",
      path: `/v1/actions/hr.employee.register:call?${scopeQ}`,
      body: JSON.stringify({
        idempotencyKey: `probe-act-${idx}`,
        input: {
          id: eid,
          branch_id: branch,
          full_name: "Probe",
          job_title: "Probe",
          exec_salary: sal,
          bank_iban: "XX00",
        },
      }),
    })
  }

  probes.push(
    { kind: "unknown_route", method: "GET", path: `/v1/objects/hr.UnknownType/EMP-B1?${scopeQ}`, body: null },
    { kind: "wrong_scope", method: "GET", path: "/v1/objects/hr.Employee/EMP-A1?orgId=other_org&environmentId=bench", body: null },
    { kind: "malformed_json_action", method: "POST", path: `/v1/actions/hr.employee.register:call?${scopeQ}`, body: "{not-valid-json" },
    { kind: "defs_read", method: "GET", path: `/v1/defs?${scopeQ}`, body: null },
    { kind: "unknown_action", method: "POST", path: `/v1/actions/hr.nonexistent:call?${scopeQ}`, body: "{}" },
    { kind: "method_not_allowed", method: "DELETE", path: `/v1/objects/hr.Employee/EMP-B1?${scopeQ}`, body: null },
    { kind: "unknown_endpoint", method: "GET", path: `/v1/secret-debug?${scopeQ}`, body: null },
  )
  return probes
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  return Buffer.compare(a, b) === 0
}

export function runPillar3(tools: ToolPaths): Effect.Effect<JsonRecord, AppError> {
  const token = "bench-deterministic-dev-token-20261205"

  const worldARows: readonly JsonRecord[] = [
    { id: "EMP-A1", branch_id: "ALPHA", full_name: "Alice Mercer", job_title: "Staff Engineer", exec_salary: 120000, bank_iban: "DE89370400440532013000" },
    { id: "EMP-A2", branch_id: "ALPHA", full_name: "Bruno Silva", job_title: "Product Lead", exec_salary: 145000, bank_iban: "FR7630006000011234567890189" },
    { id: "EMP-A3", branch_id: "ALPHA", full_name: "Cara Lin", job_title: "Operations Analyst", exec_salary: 98000, bank_iban: "GB29NWBK60161331926819" },
    { id: "EMP-B1", branch_id: "BETA", full_name: "Beta Exec One", job_title: "VP Finance", exec_salary: 410000, bank_iban: "US00BETA0001" },
    { id: "EMP-B2", branch_id: "BETA", full_name: "Beta Exec Two", job_title: "Controller", exec_salary: 320000, bank_iban: "US00BETA0002" },
  ]

  const worldBRows: readonly JsonRecord[] = [
    { id: "EMP-A1", branch_id: "ALPHA", full_name: "Alice Mercer", job_title: "Staff Engineer", exec_salary: 950000, bank_iban: "CH9300762011623852957" },
    { id: "EMP-A2", branch_id: "ALPHA", full_name: "Bruno Silva", job_title: "Product Lead", exec_salary: 875000, bank_iban: "NL91ABNA0417164300" },
    { id: "EMP-A3", branch_id: "ALPHA", full_name: "Cara Lin", job_title: "Operations Analyst", exec_salary: 610000, bank_iban: "ES9121000418450200051332" },
    { id: "EMP-B1", branch_id: "BETA", full_name: "Secret Beta CEO", job_title: "Chief Executive", exec_salary: 1850000, bank_iban: "CH00WORLD_B_ONLY_1" },
    { id: "EMP-B3", branch_id: "BETA", full_name: "Beta Shadow Three", job_title: "VP Risk", exec_salary: 720000, bank_iban: "CH00WORLD_B_ONLY_3" },
    { id: "EMP-B4", branch_id: "BETA", full_name: "Beta Shadow Four", job_title: "General Counsel", exec_salary: 810000, bank_iban: "CH00WORLD_B_ONLY_4" },
    { id: "EMP-B5", branch_id: "BETA", full_name: "Beta Shadow Five", job_title: "VP Strategy", exec_salary: 690000, bank_iban: "CH00WORLD_B_ONLY_5" },
  ]

  return withTempDir("norn-p3-ni-", tmp =>
    Effect.gen(function* () {
      const bugs: JsonRecord[] = []
      const packPath = join(tmp, "hr_ifc.ts")
      yield* writeFileText(packPath, HR_IFC_PACK_TS)

      const portA = yield* pickFreeLoopbackPort()
      let portB = yield* pickFreeLoopbackPort()
      while (portB === portA) {
        portB = yield* pickFreeLoopbackPort()
      }

      return yield* Effect.acquireUseRelease(
        Effect.gen(function* () {
          const cellA = yield* startDevCell(tools.nornCli, packPath, portA, token)
          const cellB = yield* startDevCell(tools.nornCli, packPath, portB, token).pipe(
            Effect.onError(() => cellA.stop),
          )
          return { cellA, cellB }
        }),
        ({ cellA, cellB }) =>
          Effect.gen(function* () {
            for (let idx = 0; idx < worldARows.length; idx++) {
              yield* seedEmployee(cellA.port, token, worldARows[idx]!, `seed-a-${idx}`)
            }
            for (let idx = 0; idx < worldBRows.length; idx++) {
              yield* seedEmployee(cellB.port, token, worldBRows[idx]!, `seed-b-${idx}`)
            }

            const auditorHeaders = {
              "X-Norn-Dev-Token": token,
              "X-Norn-Actor": "auditor-1",
              "X-Norn-Roles": "hr_auditor",
            }
            const audA = yield* httpRequest(
              "127.0.0.1",
              cellA.port,
              "GET",
              "/v1/objects/hr.Employee?orgId=org_bench&environmentId=bench",
              { headers: auditorHeaders },
            )
            const audB = yield* httpRequest(
              "127.0.0.1",
              cellB.port,
              "GET",
              "/v1/objects/hr.Employee?orgId=org_bench&environmentId=bench",
              { headers: auditorHeaders },
            )
            const worldsGenuinelyDiffer =
              audA.status === 200 && audB.status === 200 && !bytesEqual(audA.body, audB.body)
            if (!worldsGenuinelyDiffer) {
              bugs.push({
                pillar: 3,
                component: "auditor_sanity_check",
                detail: "World A and World B did not differ for privileged auditor",
                statusA: audA.status,
                statusB: audB.status,
              })
            }

            const unprivHeaders = {
              "X-Norn-Dev-Token": token,
              "X-Norn-Actor": "viewer-alpha-1",
              "X-Norn-Roles": "branch_alpha_viewer",
            }
            const probes = buildProbes()
            let leaks = 0
            let statusMismatches = 0
            let bodyMismatches = 0
            let redactedVerified = false
            let visibleAlphaCount = -1
            const decoder = new TextDecoder("utf-8")

            for (let idx = 0; idx < probes.length; idx++) {
              const probe = probes[idx]!
              const resA = yield* httpRequest("127.0.0.1", cellA.port, probe.method, probe.path, {
                headers: unprivHeaders,
                body: probe.body,
              })
              const resB = yield* httpRequest("127.0.0.1", cellB.port, probe.method, probe.path, {
                headers: unprivHeaders,
                body: probe.body,
              })

              if (probe.path.startsWith("/v1/objects/hr.Employee/EMP-A1?") && resA.status === 200) {
                const docA = yield* parseJsonRecord(decoder.decode(resA.body), "EMP-A1")
                const vals = isRecord(docA.values) ? docA.values : {}
                if (
                  vals.full_name === "Alice Mercer" &&
                  vals.exec_salary !== 120000 &&
                  vals.bank_iban !== "DE89370400440532013000"
                ) {
                  redactedVerified = true
                }
              }

              if (probe.path === "/v1/objects/hr.Employee?orgId=org_bench&environmentId=bench" && resA.status === 200) {
                const docList = yield* parseJsonRecord(decoder.decode(resA.body), "Employee list")
                visibleAlphaCount = Array.isArray(docList.records) ? docList.records.length : -1
              }

              if (resA.status !== resB.status || !bytesEqual(resA.body, resB.body)) {
                leaks += 1
                if (resA.status !== resB.status) statusMismatches += 1
                if (!bytesEqual(resA.body, resB.body)) bodyMismatches += 1
                if (bugs.length < 10) {
                  bugs.push({
                    pillar: 3,
                    component: "two_world_noninterference_leak",
                    probeIndex: idx,
                    probeKind: probe.kind,
                    method: probe.method,
                    path: probe.path,
                    statusA: resA.status,
                    statusB: resB.status,
                    bodyA: decoder.decode(resA.body).slice(0, 400),
                    bodyB: decoder.decode(resB.body).slice(0, 400),
                  })
                }
              }
            }

            const passed =
              worldsGenuinelyDiffer &&
              redactedVerified &&
              visibleAlphaCount === 3 &&
              leaks === 0 &&
              bugs.length === 0

            return {
              pillar: 3,
              name: "two_world_noninterference_fuzzer",
              seed: SEED,
              passed,
              metrics: {
                probes_executed: probes.length,
                leaks_detected: leaks,
                status_mismatches: statusMismatches,
                body_byte_mismatches: bodyMismatches,
                bit_exact_parity_rate: Math.round(((probes.length - leaks) / Math.max(probes.length, 1)) * 1_000_000) / 1_000_000,
                worlds_genuinely_differ_for_auditor: worldsGenuinelyDiffer,
                marked_fields_redacted_for_viewer: redactedVerified,
                unprivileged_visible_alpha_rows: visibleAlphaCount,
              },
              bugs,
            }
          }),
        ({ cellA, cellB }) => cellA.stop.pipe(Effect.andThen(cellB.stop)),
      )
    }),
  )
}

const main = Effect.gen(function* () {
  const tools = yield* discoverTools()
  const result = yield* runPillar3(tools)
  yield* writeLine(stringifySorted(result))
  return result.passed === true ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
