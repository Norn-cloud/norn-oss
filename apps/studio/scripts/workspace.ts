import { createHash } from "node:crypto"
import { existsSync, mkdirSync, readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { openPerson } from "./workspace-person.ts"
import { openWorkspace, readWorkspace, roleRecords, type WorkspaceFolder } from "./workspace-folder.ts"

const usage = `Usage:
  bun scripts/workspace.ts serve <company folder> <built Studio> <data folder> <port> [browser address ...]
  bun scripts/workspace.ts check <company folder>
  bun scripts/workspace.ts reset <company folder> <data folder>
  bun scripts/workspace.ts check <company folder>
  bun scripts/workspace.ts run <company folder> <command> <workspace address> [name=value ...]`
type Program = { seedRoles?: Record<string, string[]>; seed?: (as: (person: string) => ReturnType<typeof openPerson>, now: Date) => Promise<string>; run?: (as: (person: string) => ReturnType<typeof openPerson>, given: Record<string, string>) => Promise<void> }
const people = ({ id: workspace }: WorkspaceFolder, url: string) => (person: string) => openPerson(url, person, workspace)

function access(folder: WorkspaceFolder) {
  if (folder.membership) return { named: true, said: `Access follows ${folder.membership.record}` }
  const held = roleRecords(folder)
  return { named: !held.length, said: "No access record named: everyone who signs in gets in" + (held.length ? `. ${folder.name} stores roles in ${held.join(" and ")}, so workspace.json must name it as membership` : "") }
}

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

const kept = (data: string) => ({ home: join(data, "company"), seeded: join(data, "seeded"), filledBy: join(data, "folder") })

function versionOf({ folders }: WorkspaceFolder) {
  const digest = createHash("sha256")
  for (const [at, folder] of folders.entries()) {
    const files = readdirSync(folder, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile())
      .map(entry => join(entry.parentPath, entry.name)).filter(file => !/(^|\/)(\.|node_modules\/)/.test(relative(folder, file))).sort()
    for (const file of files) digest.update(`${at} ${relative(folder, file)} ${createHash("sha256").update(readFileSync(file)).digest("hex")}\n`)
  }
  return digest.digest("hex")
}

function inUse(data: string, home: string) {
  return readdirSync("/proc").filter(id => /^\d+$/.test(id) && Number(id) !== process.pid).some(id => {
    try {
      const given = readFileSync(`/proc/${id}/cmdline`, "utf8").split("\0"), cwd = readlinkSync(`/proc/${id}/cwd`)
      const served = given.indexOf("serve"), cells = given.indexOf("--data-dir")
      const same = (path: string | undefined) => { try { return !!path && realpathSync(resolve(cwd, path)) === data } catch { return false } }
      return cells > 0 && !!given[cells + 1]?.startsWith(home + "/") || served > 0 && !!given[served - 1]?.endsWith("workspace.ts") && same(given[served + 3])
    } catch { return false }
  })
}

const ownMark = (file: string, mark: RegExp) => existsSync(file) && mark.test(readFileSync(file, "utf8"))

function reset(folder: WorkspaceFolder, given: string) {
  const refuse = (reason: string) => { console.error(reason + " Nothing was emptied."); process.exitCode = 1 }
  if (!existsSync(given)) return refuse(`${given} does not exist.`)
  const data = realpathSync(given), { home, seeded, filledBy } = kept(data)
  if (!ownMark(filledBy, /^[0-9a-f]{64}\n$/) && !ownMark(seeded, /^\d{4}-\d\d-\d\dT[\d:.]+Z /)) return refuse(`${given} was not filled by this package.`)
  if (inUse(data, home)) return refuse(`${folder.name} is still running on ${given}. Stop it first.`)
  for (const path of [home, seeded, filledBy]) rmSync(path, { recursive: true, force: true })
  console.log(`${folder.name} is empty. The next start fills it again.`)
}

async function serve(folder: WorkspaceFolder, assets: string, data: string, port: number, origins: string[]) {
  const { base } = JSON.parse(readFileSync(join(assets, "routes.json"), "utf8")) as { base?: string }
  const signOut = process.env.NORN_SIGN_OUT
  const wait = process.env.NORN_PUBLISH_WAIT_SECONDS, publish = wait === undefined ? {} : { publishWaitSeconds: Number(wait) }
  mkdirSync(data, { recursive: true, mode: 0o700 })
  const { home, seeded, filledBy } = kept(realpathSync(data)), sample = join(folder.root, "sample/seed.ts"), version = versionOf(folder)
  const filled = existsSync(sample) ? existsSync(seeded) : existsSync(home)
  if (filled && (!existsSync(filledBy) || readFileSync(filledBy, "utf8").trim() !== version)) {
    console.error(`The data in ${data} was filled by another version of ${folder.name}. Nothing was started or changed. Run bin/reset to empty it and fill it again, or start the version that filled it.`)
    process.exitCode = 1
    return
  }
  if (!filled) writeFileSync(filledBy, version + "\n")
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
  host = await openWorkspace(folder, { home, assets, port, ...publish, ...origins.length ? { origins } : {}, ...signOut ? { signOut } : {}, ...base ? { root: base } : {} })
  console.log(access(folder).said)
  console.log("ready", host.url + (base ?? "/"))
  void host.ended.then(() => { if (!stopping) { console.error("The engine stopped"); void stop(1) } })
  setInterval(() => {}, 1e6)
}

const [mode, path, first, second, ...rest] = process.argv.slice(2)
if (mode === "check" && path && !first) {
  const { named, said } = access(readWorkspace(path))
  if (named) console.log(said)
  else {
    console.error(said)
    process.exitCode = 1
  }
} else if (mode === "reset" && path && first && !second) reset(readWorkspace(path), first)
else if (mode === "check" && path && !first) {
  const { named, said } = access(readWorkspace(path))
  if (named) console.log(said)
  else {
    console.error(said)
    process.exitCode = 1
  }
} else if (!path || !first || !second) throw Error(usage)
else if (mode === "run") await run(readWorkspace(path), first, second, rest).catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error))
  process.exitCode = 1
})
else if (mode === "serve" && /^[1-9]\d{1,4}$/.test(rest[0] ?? "")) await serve(readWorkspace(path), first, second, Number(rest[0]), rest.slice(1))
else throw Error(usage)
