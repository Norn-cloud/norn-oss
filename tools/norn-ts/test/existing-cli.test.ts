import { currentProcess } from "../src/runtime-process.ts"
import { Effect } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { resolve } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import pins from "./existing-cli-pins.json"

test("existing_cli_output_unchanged", () => Effect.runPromise(Effect.gen(function* () {
    for (const pin of pins) {
      const child = Bun.spawn([currentProcess().execPath, "tools/norn-ts/src/cli.ts", pin.command, pin.input, "--org", "org_demo", "--env", "dev"], {
        cwd: resolve(TOOL_ROOT, "../.."), stdout: "pipe", stderr: "pipe",
      })
      const [stdout, stderr, status] = (yield* Effect.promise(() => Promise.all([new Response(child.stdout).arrayBuffer(), new Response(child.stderr).text(), child.exited])))
      assert.equal(status, pin.status, `${pin.command} ${pin.input}: ${stderr}`)
      assert.equal(createHash("sha256").update(new Uint8Array(stdout)).digest("hex"), pin.sha256)
    }
  })), 120000)
