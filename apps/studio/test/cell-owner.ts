import { copyFileSync } from "node:fs"
import { join } from "node:path"
import { ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import { start } from "../scripts/local-cell-process.ts"

async function hold() {
  const folder = ownedScratch(join(process.env.OWNER_ROOT!, "cell-owner-"))
  copyFileSync(join(import.meta.dir, "../exact/purchasing.norn.ts"), join(folder, "purchasing.ts"))
  const cell = await start(folder, "purchasing")
  console.log("holding " + JSON.stringify({ folder, base: cell.base, owner: process.pid, supervisor: cell.child.pid }))
  await new Promise(resolve => setTimeout(resolve, 600000))
}

if (process.env.OWNER_RUN === "test") (await import("bun:test")).test("holds a cell until the run ends", hold, 5000)
else await hold()
