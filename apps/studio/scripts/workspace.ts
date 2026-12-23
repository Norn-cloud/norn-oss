import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { openPerson } from "./workspace-person.ts"
import { openWorkspace, readWorkspace, type WorkspaceFolder } from "./workspace-folder.ts"

const usage = `Usage:
  bun scripts/workspace.ts serve <company folder> <built Studio> <data folder> <port> [browser address ...]
  bun scripts/workspace.ts run <company folder> <command> <workspace address> [name=value ...]`
type Program = { seedRoles?: Record<string, string[]>; seed?: (as: (person: string) => ReturnType<typeof openPerson>, now: Date) => Promise<string>; run?: (as: (person: string) => ReturnType<typeof openPerson>, given: Record<string, string>) => Promise<void> }
const people = ({ id: workspace }: WorkspaceFolder, url: string) => (person: string) => openPerson(url, person, workspace)

async function run(folder: WorkspaceFolder, command: string, url: string, args: string[]) {
  const file = join(folder.root, "commands", command + ".ts")
  if (!/^[a-z][a-z-]*$/.test(command) || !existsSync(file)) throw Error(`${folder.name} has no command named ${command}`)
  const given = Object.fromEntries(args.map(part => {
    const at = part.indexOf("=")
    if (at < 1) throw Error(usage)
    return [part.slice(0, at), part.slice(at + 1)]
  }))
  const program = await import(file) as Program
  if (!program.run) throw Error(file + " must export run")
  await program.run(people(folder, url), given)
}

async function serve(folder: WorkspaceFolder, assets: string, data: string, port: number, origins: string[]) {
  const { base } = JSON.parse(readFileSync(join(assets, "routes.json"), "utf8")) as { base?: string }
  const wait = process.env.NORN_PUBLISH_WAIT_SECONDS, publish = wait === undefined ? {} : { publishWaitSeconds: Number(wait) }
  mkdirSync(data, { recursive: true, mode: 0o700 })
  const home = join(realpathSync(data), "company"), seeded = join(realpathSync(data), "seeded"), sample = join(folder.root, "sample/seed.ts")
  let host: Awaited<ReturnType<typeof openWorkspace>> | undefined, stopping = false
  async function stop(code: number) {
    if (stopping) return
    stopping = true
    await host?.close()
    process.exit(code)
  }
  for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => { void stop(0) })
  for (const problem of ["uncaughtException", "unhandledRejection"] as const) process.once(problem, error => { console.error(error); void stop(1) })
  if (folder.membership && !existsSync(seeded) && !existsSync(sample)) throw Error(folder.name + " follows its own role records, so it needs sample/seed.ts to give the first role")
  if (!existsSync(seeded) && existsSync(sample)) {
    rmSync(home, { recursive: true, force: true })
    const { seed, seedRoles } = await import(sample) as Program
    if (!seed) throw Error(sample + " must export seed")
    const { membership: _, ...filling } = folder
    host = await openWorkspace(filling, { home, assets, port, ...publish, ...seedRoles ? { seedRoles } : {} })
    const summary = await seed(people(folder, host.url), new Date())
    await host.close()
    host = undefined
    writeFileSync(seeded, `${new Date().toISOString()} ${summary}\n`, { flag: "wx" })
  }
  host = await openWorkspace(folder, { home, assets, port, ...publish, ...origins.length ? { origins } : {}, ...base ? { root: base } : {} })
  console.log(folder.membership ? `Access follows ${folder.membership.record}` : "Access follows workspace.json")
  console.log("ready", host.url + (base ?? "/"))
  void host.ended.then(() => { if (!stopping) { console.error("The engine stopped"); void stop(1) } })
  setInterval(() => {}, 1e6)
}

const [mode, path, first, second, ...rest] = process.argv.slice(2)
if (!path || !first || !second) throw Error(usage)
if (mode === "run") await run(readWorkspace(path), first, second, rest).catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error))
  process.exitCode = 1
})
else if (mode === "serve" && /^[1-9]\d{1,4}$/.test(rest[0] ?? "")) await serve(readWorkspace(path), first, second, Number(rest[0]), rest.slice(1))
else throw Error(usage)
