import { readFileSync, readdirSync, writeFileSync } from "node:fs"
import { extname, join, resolve } from "node:path"
import { colorKeys, isFixedColor } from "./studio-ui-colors.ts"

const sources = ["host/web", "host/web-js", "kernel/src/style", "kernel/tables/schema.json"]
const styles = new Set(["host/web/neutral.css", "host/web/index.html", "host/web/look.mjs"])
const readable = new Set([".css", ".html", ".js", ".mjs", ".ts", ".rs", ".json"])
const skipped = /(?:^|\/)(?:node_modules|target|tests?|dist|fixtures|bench)(?:\/|$)|\.test\.|_tests?\.rs$/

function files(root: string, path: string): string[] {
  if (extname(path)) return [path]
  return readdirSync(join(root, path), { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile() && readable.has(extname(entry.name)))
    .map(entry => join(entry.parentPath, entry.name).slice(root.length + 1))
    .filter(name => !skipped.test(name))
}

export function readRuntime(checkout: string) {
  const root = resolve(checkout)
  const git = Bun.spawnSync(["git", "-C", root, "rev-parse", "HEAD"])
  if (git.exitCode !== 0) throw Error("Pass an Exact checkout")
  const colors = new Set<string>(), variables = new Set<string>()
  for (const name of sources.flatMap(path => files(root, path))) {
    const text = readFileSync(join(root, name), "utf8")
    for (const match of text.matchAll(/--exact-[a-z0-9]+(?:-[a-z0-9]+)*(?![\w-])/g)) variables.add(match[0])
    if (!name.endsWith(".rs")) for (const use of colorKeys(text)) if (isFixedColor(use) || styles.has(name)) colors.add(use.key)
  }
  const schema = JSON.parse(readFileSync(join(root, "kernel/tables/schema.json"), "utf8")) as { colors: [string, ...unknown[]][] }
  for (const [role] of schema.colors)
    if (/^[a-z][a-z-]*$/.test(role)) variables.add("--exact-" + role).add("--exact-apple-" + role)
  return { revision: git.stdout.toString().trim(), colors: [...colors].sort(), variables: [...variables].sort() }
}

if (import.meta.main) {
  const [checkout, extra] = process.argv.slice(2)
  if (!checkout || extra) throw Error("Usage: bun scripts/studio-ui-runtime.ts EXACT_CHECKOUT")
  const runtime = readRuntime(checkout)
  writeFileSync(join(import.meta.dir, "../ui-runtime.json"), JSON.stringify(runtime, null, 1) + "\n")
  console.log(`Exact ${runtime.revision.slice(0, 12)}: ${runtime.colors.length} colours and ${runtime.variables.length} variables`)
}
