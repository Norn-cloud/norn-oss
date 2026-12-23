import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import { dirname, join, relative, resolve } from "node:path"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { loadQueue } from "../exact/work-actions.ts"
import { readWorkspace } from "./workspace-folder.ts"
import { signIn } from "./workspace-person.ts"

const [target, studio, norn, runtime, company, first] = process.argv.slice(2).map(path => resolve(path))
if (!target || !studio || !norn || !runtime || !company) throw Error("Usage: bun scripts/package-workspace.ts <new directory> <built Studio> <Norn CLI> <Bun> <company folder> [first step folder]")
if (existsSync(target)) throw Error("Choose a new directory")
if (!existsSync(join(studio, "web/index.html"))) throw Error("Build Studio first: web/index.html is missing")
const root = join(import.meta.dir, "../../..")
const { base = "/" } = JSON.parse(readFileSync(join(studio, "web/routes.json"), "utf8")) as { base?: string }
const workspace = readWorkspace(company)
let shared = workspace.root
while (workspace.folders.some(folder => folder !== shared && !folder.startsWith(shared + "/"))) shared = dirname(shared)
const placedCompany = "source/" + relative(shared, workspace.root)
const git = (...args: string[]) => {
  const result = Bun.spawnSync(["git", "-C", root, ...args])
  if (!result.success) throw Error(result.stderr.toString())
  return result.stdout.toString().trim()
}
if (git("status", "--porcelain", "--untracked-files=no")) throw Error("Commit the changes first")
mkdirSync(target, { recursive: true })
for (const path of git("ls-files", "apps/studio", ":!apps/studio/test", "tools/norn-ts", "packs", "registry", "norn.json").split("\n")) {
  mkdirSync(dirname(join(target, path)), { recursive: true })
  cpSync(join(root, path), join(target, path))
}
for (const path of ["apps/studio/node_modules", "tools/norn-ts/node_modules"]) cpSync(join(root, path), join(target, path), { recursive: true, dereference: true })
cpSync(studio, join(target, "studio"), { recursive: true })
for (const folder of workspace.folders) cpSync(folder, join(target, "source", relative(shared, folder)), { recursive: true })
cpSync(runtime, join(target, "runtime/bun"))
cpSync(norn, join(target, "runtime/norn"))
cpSync(join(dirname(norn), "registry"), join(target, "runtime/registry"), { recursive: true })
if (first) cpSync(first, join(target, "first-step"), { recursive: true })
const enter = `#!/bin/sh
set -eu
root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
export PATH="$root/runtime:/usr/bin:/bin"
`
const scripts = {
  start: enter + `exec "$root/runtime/bun" "$root/apps/studio/scripts/workspace.ts" serve "$root/${placedCompany}" "$root/studio/web" "$DEMO_DATA" "$DEMO_PORT" $(printf %s "\${DEMO_ORIGINS:-}" | tr , ' ')
`,
  reset: enter + `exec "$root/runtime/bun" "$root/apps/studio/scripts/workspace.ts" reset "$root/${placedCompany}" "$DEMO_DATA"
`,
  demo: enter + `case "\${1:-}" in
  import) shift
    [ -d "$root/first-step" ] || { echo "This build has no import step" >&2; exit 2; }
    work=$(mktemp -d "$PWD/import-XXXXXX")
    cp -R "$root/first-step/." "$work/"
    chmod -R u+w "$work"
    cd "$work"
    exec python3 step1.py --norn "$root/runtime/norn" "$@" ;;
  [a-z]*) command=$1; shift; exec "$root/runtime/bun" "$root/apps/studio/scripts/workspace.ts" run "$root/${placedCompany}" "$command" "\${DEMO_URL:-http://127.0.0.1:4420${base.slice(0, -1)}}" "$@" ;;
  *) echo "Usage: demo import [--pause] | demo <company command> [name=value ...]" >&2; exit 2 ;;
esac
`,
}
mkdirSync(join(target, "bin"))
for (const [name, text] of Object.entries(scripts)) {
  writeFileSync(join(target, "bin", name), text)
  chmodSync(join(target, "bin", name), 0o755)
}
const engine = join(dirname(norn), "commit.txt")
writeFileSync(join(target, "version.json"), JSON.stringify({ commit: git("rev-parse", "HEAD"), base, built: new Date().toISOString(),
  engine: existsSync(engine) ? readFileSync(engine, "utf8").trim() : "", bun: Bun.version }, null, 2) + "\n")

const freePort = () => new Promise<number>((done, fail) => {
  const probe = createServer().once("error", fail).listen(0, "127.0.0.1", () => {
    const place = probe.address()
    probe.close(() => typeof place === "object" && place ? done(place.port) : fail(Error("No free port")))
  })
})

function refuseOtherData(data: string, env: Record<string, string>) {
  const filledBy = join(data, "folder")
  if (!existsSync(filledBy)) return
  const call = (name: string) => Bun.spawnSync([join(target!, "bin", name)], { env, timeout: 60_000 })
  writeFileSync(filledBy, "0".repeat(64) + "\n")
  if (call("start").exitCode !== 1 || !existsSync(join(data, "company"))) throw Error("The package starts on data of another version")
  if (!call("reset").success || existsSync(join(data, "company"))) throw Error("The package does not empty its data")
}

async function openAsEveryone(data: string) {
  const port = await freePort(), env = { HOME: process.env.HOME ?? data, DEMO_DATA: data, DEMO_PORT: String(port) }
  const server = Bun.spawn([join(target!, "bin/start")], { env, stdout: "pipe", stderr: "pipe" })
  const late = setTimeout(() => server.kill(), 300_000), complaints = new Response(server.stderr).text()
  try {
    let said = ""
    for await (const part of server.stdout.pipeThrough(new TextDecoderStream())) if ((said += part).includes("ready ")) break
    if (!said.includes("ready ")) throw Error("The package does not start: " + (await complaints).trim())
    const colours = new Map<string, string>()
    for (const { id, name } of workspace.people) {
      const send = await signIn(`http://127.0.0.1:${port}${base.slice(0, -1)}`, id, workspace.id)
      const { workPin, workApps, workspaces } = await studioIdentity(send), pages = workApps.filter(app => !app.view)
      if (!workPin || !pages.length) throw Error(`${name} cannot open ${workspace.name}`)
      for (const { id: space, title, pins } of workspaces) {
        const colour = pins[0]?.tone ?? "", known = colours.get(title)
        if (space !== "inbox" && known !== undefined && known !== colour) throw Error(`${title} is ${known} for others and ${colour} for ${name}`)
        colours.set(title, colour)
      }
      for (const page of pages) await loadQueue(send, adapters, page.id, workPin, "", "", 0, "all")
        .catch(cause => { throw Error(`${name} cannot open ${page.title}`, { cause }) })
    }
  } finally {
    clearTimeout(late)
    server.kill()
    await server.exited
  }
  refuseOtherData(data, env)
  const complaint = (await complaints).trim()
  if (complaint) throw Error("The package starts with a problem: " + complaint)
}

const data = mkdtempSync(join(tmpdir(), "package-check-"))
try { await openAsEveryone(data) }
catch (problem) {
  rmSync(target, { recursive: true, force: true })
  throw problem
} finally { rmSync(data, { recursive: true, force: true }) }
console.log(target)
