import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"

const studio = resolve(import.meta.dir, "..")
const modules = join(studio, "node_modules")

function compile(cwd: string, ...args: string[]) {
  const result = Bun.spawnSync([process.execPath, join(modules, "typescript/bin/tsc"), "--pretty", "false", ...args], { cwd })
  assert.equal(result.exitCode, 0, result.stdout.toString() + result.stderr.toString())
}

test("Studio resolves the typed client from staged declarations alone", () => {
  const stage = mkdtempSync(join(tmpdir(), "studio-client-"))
  try {
    const client = join(stage, "node_modules/@norn/authoring")
    mkdirSync(client, { recursive: true })
    compile(studio, "-p", "tsconfig.client.json", "--outDir", join(client, "src"))
    const sdk = JSON.parse(readFileSync(join(modules, "@norn/authoring/package.json"), "utf8"))
    sdk.exports["./client"].types = "./src/client/index.d.ts"
    writeFileSync(join(client, "package.json"), JSON.stringify(sdk))
    symlinkSync(join(modules, "effect"), join(stage, "node_modules/effect"), "dir")
    writeFileSync(join(stage, "consumer.ts"), `
      import { compareImpact, validImpactProjection, decodeEnvelope, hostedTransport } from "@norn/authoring/client"
      import type { Consumption, ImpactEvidence, ImpactInput, ImpactProjection } from "@norn/authoring/client"
      type Equal<A, B> = (<T>() => T extends A ? 1 : 2) extends (<T>() => T extends B ? 1 : 2) ? true : false
      type Check<T extends true> = T
      type Typed<T> = 0 extends 1 & T ? false : true
      export type Contract = [
        Check<Equal<ImpactProjection["fields"][number]["property"], string>>,
        Check<Equal<ImpactInput["origin"], "declared" | "authenticated" | "unavailable">>,
        Check<Equal<ImpactEvidence["coverage"], "complete" | "partial" | "unavailable">>,
        Check<Equal<typeof validImpactProjection, (projection: ImpactProjection) => boolean>>,
        Check<Equal<typeof compareImpact, (input: ImpactInput) => ImpactEvidence>>,
        Check<Equal<Consumption, "unrestricted" | "affine" | "linear">>,
        Check<Typed<ReturnType<typeof hostedTransport>>>,
        Check<Typed<typeof decodeEnvelope>>
      ]
    `)
    compile(stage, "--strict", "--skipLibCheck", "--noEmit", "--module", "ESNext", "--moduleResolution", "bundler", "consumer.ts")
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}, 30_000)
