import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { openCompany, seedCompany } from "./company.ts"

const { DEMO_DATA: data, DEMO_PORT: port, DEMO_ORIGINS: listed, DEMO_STUDIO: assets, DEMO_ROSTER: roster } = process.env
if (!data || !port || !assets || !/^[1-9]\d{1,4}$/.test(port)) throw Error("Set DEMO_DATA, DEMO_PORT and DEMO_STUDIO")
const { base } = JSON.parse(readFileSync(join(assets, "routes.json"), "utf8")) as { base?: string }
mkdirSync(data, { recursive: true, mode: 0o700 })
const home = join(realpathSync(data), "company"), seeded = join(realpathSync(data), "seeded")
let host: Awaited<ReturnType<typeof openCompany>> | undefined, stopping = false
async function stop(code: number) {
  if (stopping) return
  stopping = true
  await host?.close()
  process.exit(code)
}
for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => { void stop(0) })
for (const problem of ["uncaughtException", "unhandledRejection"] as const) process.once(problem, error => { console.error(error); void stop(1) })
if (!existsSync(seeded)) {
  rmSync(home, { recursive: true, force: true })
  host = await openCompany(home, assets, Number(port), { roster })
  const count = await seedCompany(host.url, { roster })
  await host.close()
  host = undefined
  writeFileSync(seeded, `${new Date().toISOString()} ${count} orders\n`, { flag: "wx" })
}
host = await openCompany(home, assets, Number(port), { roster, origins: listed?.split(","), root: base })
console.log("ready", host.url + (base ?? "/"))
void host.ended.then(() => { if (!stopping) { console.error("The engine stopped"); void stop(1) } })
setInterval(() => {}, 1e6)
