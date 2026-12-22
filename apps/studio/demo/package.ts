import { chmodSync, cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join, resolve } from "node:path"

const [address, ...paths] = process.argv.slice(2), [target, studio, norn, runtime, first] = paths.map(path => resolve(path))
if (!address?.startsWith("https://") || !URL.canParse(address) || new URL(address).origin !== address || !target || !studio || !norn || !runtime) throw Error("Usage: bun demo/package.ts <https address> <new directory> <built Studio> <Norn CLI> <Bun> [first step folder]")
if (existsSync(target)) throw Error("Choose a new directory")
if (!existsSync(join(studio, "web/index.html"))) throw Error("Build Studio first: web/index.html is missing")
const root = join(import.meta.dir, "../../..")
const { base = "/" } = JSON.parse(readFileSync(join(studio, "web/routes.json"), "utf8")) as { base?: string }
const built = "demo.example.invalid"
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
let placed = 0
for (const name of new Bun.Glob("**/*.{js,json,html}").scanSync(join(target, "studio/web"))) {
  const path = join(target, "studio/web", name), text = readFileSync(path, "utf8")
  if (!text.includes(built)) continue
  writeFileSync(path, text.replaceAll(built, new URL(address).host))
  placed += 1
}
if (!placed) throw Error("Build Studio with EXACT_STUDIO_ORIGIN=https://" + built)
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
  start: enter + `export DEMO_STUDIO="$root/studio/web"
exec "$root/runtime/bun" "$root/apps/studio/demo/serve.ts"
`,
  demo: enter + `case "\${1:-}" in
  order) shift; exec "$root/runtime/bun" "$root/apps/studio/demo/order.ts" "url=\${DEMO_URL:-http://127.0.0.1:4420${base.slice(0, -1)}}" "$@" ;;
  import) shift
    [ -d "$root/first-step" ] || { echo "This build has no import step" >&2; exit 2; }
    work=$(mktemp -d "$PWD/import-XXXXXX")
    cp -R "$root/first-step/." "$work/"
    chmod -R u+w "$work"
    cd "$work"
    exec python3 step1.py --norn "$root/runtime/norn" "$@" ;;
  *) echo "Usage: demo import [--pause] | demo order cost=43680 [units=8000] [number=PO-900] [url=http://127.0.0.1:4420${base.slice(0, -1)}]" >&2; exit 2 ;;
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
console.log(target)
