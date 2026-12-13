import { currentProcess } from "../src/runtime-process.ts"
import { test } from "bun:test"
import { createHash } from "node:crypto"
import { resolve } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import pins from "./existing-cli-pins.json"
import { Effect, checkOracle } from "./property.ts"

test("the CLI reproduces every recorded output digest", () => Effect.runPromise(checkOracle(
  "each pinned command keeps its exit status and stdout bytes",
  pins,
  {
    oracle: pin => Effect.succeed({ status: pin.status, sha256: pin.sha256 }),
    subject: pin => Effect.promise(() => {
      const child = Bun.spawn([currentProcess().execPath, "tools/norn-ts/src/cli.ts", pin.command, pin.input, "--org", "org_demo", "--env", "dev"], {
        cwd: resolve(TOOL_ROOT, "../.."), stdout: "pipe", stderr: "ignore",
      })
      return Promise.all([new Response(child.stdout).arrayBuffer(), child.exited])
    }).pipe(Effect.map(([stdout, status]) => ({ status, sha256: createHash("sha256").update(new Uint8Array(stdout)).digest("hex") }))),
  },
)), 120000)
