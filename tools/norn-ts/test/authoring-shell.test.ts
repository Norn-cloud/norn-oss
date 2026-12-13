import { test } from "bun:test"
import { readFileSync } from "../src/file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import { REGISTRY_VALUE_TYPES } from "../src/compiler/value-types.ts"
import { Effect, checkOracle } from "./property.ts"

const REPO = join(TOOL_ROOT, "../..")
const SCALARS = new Set(["decimal", "integer", "text", "boolean", "timestamp", "date"])
const committed = new Map<string, unknown>()
for (const file of ["core.value_types.entity.json", "std.value_types.entity.json"]) {
  const artifact = JSON.parse(readFileSync(join(REPO, "registry/core/artifacts", file), "utf8"))
  for (const def of artifact.payload.propertyTypes as { name: string; type: { kind: string; format?: string } }[]) {
    if (!SCALARS.has(def.type.kind)) continue
    const { format: _format, ...type } = def.type
    committed.set(def.name, type)
  }
}
const table: Record<string, unknown> = REGISTRY_VALUE_TYPES

test("the registry value-type table follows the committed core and std value types", () => Effect.runPromise(checkOracle(
  "every scalar value type name resolves identically in the table and the registry",
  [...new Set([...committed.keys(), ...Object.keys(table)])].sort(),
  {
    oracle: name => Effect.succeed(committed.get(name)),
    subject: name => Effect.succeed(Object.hasOwn(table, name) ? table[name] : undefined),
  },
)))
