import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "../src/file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import { pinnedBase, untrustedBase } from "../src/worker.ts"

const REGISTRY = join(TOOL_ROOT, "..", "..", "registry", "core", "artifacts")
const envelope = (artifactId: string, dependencies: ReadonlyArray<readonly [string, string?]> = []) => ({
  irVersion: "0.1", artifactId, kind: "entity",
  dependencies: dependencies.map(([id, version]) => ({ artifactId: id, kind: "entity", version: version ?? null, required: true })),
})
const ids = (artifacts: ReadonlyArray<unknown>) => artifacts.map((artifact) => (artifact as { artifactId: string }).artifactId)
const registryCopy = (id: string) => {
  const dir = id === "core.AgentRole.interface" ? join(REGISTRY, "../../packs/rea/artifacts") : REGISTRY
  return JSON.parse(readFileSync(join(dir, `${id}.json`), "utf8"))
}


test("only exact unshadowed pins resolve and every changed trusted field fails closed", () => {
  for (const id of ["core.units", "core.Entitlement.entity", "core.AgentRole.interface"]) {
    const copy = registryCopy(id)
    assert(untrustedBase([copy]) === undefined)
    for (const key of Object.keys(copy)) {
      if (key !== "artifactId") assert(untrustedBase([{ ...copy, [key]: "tampered" }]), key)
    }
    for (const version of [copy.version, undefined, "9.9.9", "1.0"]) {
      const project = envelope("demo.A.entity", [[id, version], [id, version]])
      assert.equal(ids(pinnedBase([project])).filter(value => value === id).length, Number(version === copy.version))
      assert(!ids(pinnedBase([project, copy])).includes(id))
    }
    assert(untrustedBase([envelope(id + ".unknown")]))
    if (id === "core.AgentRole.interface") {
      assert.deepEqual(ids(pinnedBase([envelope("demo.A.entity", [[id, copy.version]])])), [id, "core.value_types.entity", "std.value_types.entity"])
    }
  }
})
