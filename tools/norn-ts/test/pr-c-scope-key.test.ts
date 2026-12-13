import { Effect } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtempSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { compileDefinitions } from "../src/native-compiler.ts"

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


test("scoped roles enforce the declared resource except for explicit identity scope", () => {
  const dir = mkdtempSync(join(tmpdir(), "scope-"))
  Effect.runSync(Effect.ensuring(Effect.sync(() => {
    for (const role of ["branch_manager", "regional_manager"]) {
      for (const mode of ["implicit", "self", "mixed", "unused", "mixedNonIdentity"]) {
        const roles = mode.startsWith("mixed") ? [role, "hr_admin"] : [role]
        const property = mode === "self" ? "id" : "branch_id"
        const filters: unknown[] = [{ role: { anyOf: roles } }]
        if (mode === "self" || mode === "mixedNonIdentity") filters.push({
          resource: { name: property, op: "eq", value: { principalAttribute: mode === "self" ? "employee_id" : "default_currency" } },
        })
        const file = join(dir, `${role}-${mode}.ts`)
        writeFileSync(file, SOURCE.replace('allOf: [{ role: { anyOf: ["branch_manager"] } }]', "allOf: " + JSON.stringify(filters))
          .replace('role: "branch_manager"', `role: "${mode === "unused" ? "ghost" : role}"`))
        const result = compileDefinitions(file, { scope: { orgId: "example", environmentId: "prod" }, sourcePath: "policy.ts" })
        assert(result.ok === (mode === "implicit" || mode === "self"), mode)
        if (!result.ok) continue
        if (mode === "implicit") filters.push({ resource: { name: property, op: "in", value: { principalAttribute: "managed_branches" } } })
        const policy = result.artifacts.find(a => (a as { artifactId: string }).artifactId === "hr.access.policy") as {
          payload: { rules: Array<{ allOf: unknown[] }> }
        }
        assert.deepEqual(policy.payload.rules[0]?.allOf, filters)
      }
    }
  }), Effect.sync(() => { rmSync(dir, { recursive: true, force: true }) })))
}, 60_000)
