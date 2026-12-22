import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"

export type Source = { crate: string; path: string; text: string }
export type EngineModule = { id: string; source: string; reachable: boolean }

const hosts = ["norn-cli", "norn-cell-rivet", "norn-checker-wasm", "norn-cell-wasm"]
const engines = ["norn-api", "norn-cell", "norn-checker", "norn-kernel", "norn-olap-datafusion", "norn-projections"]
const tools = ["norn-skeleton-guard", "norn-testkit"]
const artifact = "crates/norn-api/engine-modules.json"

export function production(text: string) {
  let out = text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "").replace(/#\[doc = "(?:\\.|[^"\\])*"\]/g, "")
  for (;;) {
    const at = /#\[cfg\((?:test|all\(test\b[^\]]*)\)\]\s*(?:#\[[^\]]*\]\s*)*/.exec(out)
    if (!at) return out
    let i = at.index + at[0].length
    let depth = 0
    for (; i < out.length; i++) {
      const c = out[i]
      if (c === "{" || c === "(") depth++
      if (c === "}" || c === ")") { depth--; if (!depth && c === "}") { i++; break } }
      if (c === ";" && !depth) { i++; break }
    }
    out = out.slice(0, at.index) + out.slice(i)
  }
}

function split(body: string) {
  const parts: string[] = []
  let depth = 0, from = 0
  for (let i = 0; i <= body.length; i++) {
    const c = body[i]
    if (c === "{") depth++
    else if (c === "}") depth--
    else if ((c === "," && !depth) || c === undefined) { parts.push(body.slice(from, i).trim()); from = i + 1 }
  }
  return parts.filter(Boolean)
}

function names(tree: string): string[] {
  if (tree.startsWith("{")) return split(tree.slice(1, tree.lastIndexOf("}"))).flatMap(names)
  return [/^(?:r#)?([A-Za-z_]\w*|\*)/.exec(tree)?.[1] ?? ""].filter(Boolean)
}

function group(text: string, at: number) {
  if (text[at] !== "{") return /^[\w:*]+/.exec(text.slice(at))?.[0] ?? ""
  let depth = 0
  for (let i = at; i < text.length; i++) {
    if (text[i] === "{") depth++
    if (text[i] === "}" && --depth === 0) return text.slice(at, i + 1)
  }
  return ""
}

export function engineModules(sources: readonly Source[]): EngineModule[] {
  const files = sources.map(file => ({ ...file, text: production(file.text) }))
  const declared = new Map<string, Map<string, string>>()
  const exported = new Map<string, Map<string, string>>()
  const globs = new Map<string, string[]>()
  for (const file of files) if (file.path.endsWith("/src/lib.rs") && engines.includes(file.crate)) {
    const mods = new Map([...file.text.matchAll(/^pub mod (\w+);/gm)].map(m => [m[1]!, file.path]))
    const all = new Set([...file.text.matchAll(/^(?:pub(?:\([^)]*\))? )?mod (\w+);/gm)].map(m => m[1]!))
    const items = new Map<string, string>()
    const open: string[] = []
    for (const use of file.text.matchAll(/^pub(?:\([^)]*\))? use (?:crate::|self::)?(\w+)::/gm)) {
      if (!all.has(use[1]!)) continue
      const tree = file.text.slice(use.index + use[0].length, file.text.indexOf(";", use.index))
      for (const part of tree.startsWith("{") ? split(tree.slice(1, tree.lastIndexOf("}"))) : [tree]) {
        const name = /(?: as |::|^)(\w+|\*)\s*$/.exec(part)?.[1]
        if (name === "*") open.push(use[1]!)
        else if (name) items.set(name, use[1]!)
        else for (const inner of part.matchAll(/\b(\w+)\s*[,}]/g)) items.set(inner[1]!, use[1]!)
      }
    }
    declared.set(file.crate, mods)
    exported.set(file.crate, items)
    globs.set(file.crate, open)
  }
  const node = (file: { crate: string; path: string }) => {
    const top = file.path.split("/src/")[1]!.split("/")[0]!.replace(/\.rs$/, "")
    return file.crate + "/" + top
  }
  const target = (crate: string, name: string) => {
    const item = exported.get(crate)?.get(name)
    if (item) return [crate + "/" + item]
    if (declared.get(crate)?.has(name)) return [crate + "/" + name]
    return name === "*" ? [] : [crate + "/" + name, crate + "/lib", ...(globs.get(crate) ?? []).map(m => crate + "/" + m)]
  }
  const edges = new Map<string, Set<string>>()
  for (const file of files) {
    const from = node(file)
    const out = edges.get(from) ?? edges.set(from, new Set()).get(from)!
    const text = file.path.endsWith("/src/lib.rs") && !hosts.includes(file.crate)
      ? file.text.replace(/^pub(?:\([^)]*\))? use [\s\S]*?;/gm, "") : file.text
    for (const name of file.path.endsWith("/src/lib.rs") ? text.matchAll(/\b([a-z_]\w*)::/g) : [])
      if (declared.get(file.crate)?.has(name[1]!)) out.add(file.crate + "/" + name[1]!)
    for (const path of text.matchAll(/\b(norn_\w+|crate)::/g)) {
      const crate = path[1] === "crate" ? file.crate : path[1]!.replaceAll("_", "-")
      for (const name of names(group(text, path.index + path[0].length))) for (const to of target(crate, name)) out.add(to)
    }
  }
  const reached = new Set<string>()
  const queue = files.filter(file => hosts.includes(file.crate)).map(node)
  for (let next = queue.pop(); next !== undefined; next = queue.pop()) {
    if (reached.has(next)) continue
    reached.add(next)
    queue.push(...edges.get(next) ?? [])
  }
  return [...declared].flatMap(([crate, mods]) => [...mods].map(([name, source]) =>
    ({ id: crate + "/" + name, source, reachable: reached.has(crate + "/" + name) }))).sort((a, b) => a.id < b.id ? -1 : 1)
}

export function readSources(root: string): Source[] {
  return readdirSync(join(root, "crates")).filter(crate => !tools.includes(crate)).sort().flatMap(crate => {
    const dir = join(root, "crates", crate, "src")
    if (!existsSync(dir)) return []
    return readdirSync(dir, { recursive: true, encoding: "utf8" }).filter(f => f.endsWith(".rs") && !/(?:^|\/)tests?(?:\/|\.rs$)|_tests?\.rs$/.test(f))
      .map(f => ({ crate, path: relative(root, join(dir, f)), text: readFileSync(join(dir, f), "utf8") }))
  })
}

export const render = (modules: readonly EngineModule[]) =>
  JSON.stringify({ format: "norn-engine-modules/1", modules }, null, 2) + "\n"

if (import.meta.main) {
  const root = resolve(import.meta.dir, "../..")
  const path = join(root, artifact)
  const next = render(engineModules(readSources(root)))
  if (process.argv.includes("--check")) {
    if (!existsSync(path) || readFileSync(path, "utf8") !== next) {
      console.error(artifact + " is out of date. Run bun scripts/ci/engine-modules.ts")
      process.exit(1)
    }
  } else writeFileSync(path, next)
}
