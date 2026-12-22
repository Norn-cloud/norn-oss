import { mkdtempSync, rmSync } from "node:fs"
import { join, resolve } from "node:path"
import { openCompany, seedCompany } from "./company.ts"
import { answers } from "./story.ts"

const [scratch, assets, port = "8791", roster] = process.argv.slice(2)
if (!scratch || !assets) throw Error("Usage: bun demo/run.ts <scratch directory> <built Studio> [port] [shift schedule pack]")
const home = mkdtempSync(join(resolve(scratch), "demo-story-"))
const host = await openCompany(home, assets, Number(port), { roster })
async function stop(code: number) {
  await host.close()
  rmSync(home, { recursive: true, force: true })
  process.exit(code)
}
for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => { void stop(0) })
for (const problem of ["uncaughtException", "unhandledRejection"] as const) process.once(problem, error => { console.error(error); void stop(1) })
const count = await seedCompany(host.url, { roster })
console.log("ready", host.url, `${count} orders`, JSON.stringify(answers))
setInterval(() => {}, 1e6)
