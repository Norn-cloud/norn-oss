import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtempSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { compileDefinitions } from "../src/native-compiler.ts"
import { Arbitrary, Effect, checkContract, literals, matching, oneOf } from "./property.ts"

const SOURCE = `
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Rule = Norn.type({
  name: "hr.SafeDepartureRule",
  title: "Safe departure rule",
  version: "0.1.0",
  properties: Schema.Struct({ id: Schema.String, branch_id: Schema.String }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const SetRule = Norn.action({
  id: "hr.safe_departure.set",
  title: "Set rule",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: Schema.Struct({ id: Schema.String, branch_id: Schema.String }),
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Rule, change: "created" }],
  effect: { kind: "upsert_input_object", type: Rule, objectIdField: "id", writeMode: { kind: "create_only" } },
})

export const Policy = Norn.access({
  id: "hr.access",
  title: "HR access",
  version: "0.1.0",
  scopedRoles: [{ role: "branch_manager", attribute: "managed_branches", property: "branch_id" }],
  rules: [
    {
      ruleId: "bm_rule",
      actions: [SetRule],
      resourceType: Rule,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["branch_manager"] } }],
    },
  ],
})
`


const MODES = ["implicit", "self", "mixed", "unused", "mixedNonIdentity"] as const

test("scoped roles enforce the declared resource except for explicit identity scope", () => Effect.runPromise(checkContract(
  "a scoped role compiles only alone or with an explicit identity filter and then gains its resource filter",
  Arbitrary.all({ role: oneOf(literals(["branch_manager", "regional_manager"]), matching(/^[a-z][a-z_]{2,14}$/)), mode: literals(MODES) }),
  ({ role, mode }) => Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(tmpdir(), "scope-"))),
    dir => Effect.sync(() => {
      const roles = mode.startsWith("mixed") ? [role, role === "hr_admin" ? "hr_auditor" : "hr_admin"] : [role]
      const property = mode === "self" ? "id" : "branch_id"
      const filters: unknown[] = [{ role: { anyOf: roles } }]
      if (mode === "self" || mode === "mixedNonIdentity") filters.push({
        resource: { name: property, op: "eq", value: { principalAttribute: mode === "self" ? "employee_id" : "default_currency" } },
      })
      const file = join(dir, "policy.ts")
      writeFileSync(file, SOURCE.replace('allOf: [{ role: { anyOf: ["branch_manager"] } }]', "allOf: " + JSON.stringify(filters))
        .replace('role: "branch_manager"', `role: "${mode === "unused" ? `ghost_${role}` : role}"`))
      return { filters, property, result: compileDefinitions(file, { scope: { orgId: "example", environmentId: "prod" }, sourcePath: "policy.ts" }) }
    }),
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  ),
  ({ mode }, { filters, property, result }) => Effect.sync(() => {
    assert(result.ok === (mode === "implicit" || mode === "self"), mode)
    if (!result.ok) return
    if (mode === "implicit") filters.push({ resource: { name: property, op: "in", value: { principalAttribute: "managed_branches" } } })
    const policy = result.artifacts.find(a => (a as { artifactId: string }).artifactId === "hr.access.policy") as {
      payload: { rules: Array<{ allOf: unknown[] }> }
    }
    assert.deepEqual(policy.payload.rules[0]?.allOf, filters)
  }),
  { runs: 15, maxShrinks: 5 },
)), 120_000)
