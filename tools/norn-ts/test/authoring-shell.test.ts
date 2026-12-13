import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "../src/file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import { REGISTRY_VALUE_TYPES } from "../src/compiler/value-types.ts"

const REPO = join(TOOL_ROOT, "../..")

test("the registry value-type table equals the committed core and std value types", () => {
  const committed: Record<string, unknown> = {}
  for (const file of ["core.value_types.entity.json", "std.value_types.entity.json"]) {
    const artifact = JSON.parse(readFileSync(join(REPO, "registry/core/artifacts", file), "utf8"))
    for (const def of artifact.payload.propertyTypes as { name: string; type: { kind: string; format?: string } }[]) {
      if (!["decimal", "integer", "text", "boolean", "timestamp", "date"].includes(def.type.kind)) continue
      const { format: _format, ...type } = def.type
      committed[def.name] = type
    }
  }
  assert.deepEqual(REGISTRY_VALUE_TYPES, committed)
})
