import { readFileSync } from "node:fs"
import { dirname, join, relative, resolve } from "node:path"
import { parseSync } from "oxc-parser"
import pkg from "../package.json"

export function checkHygiene() {
  const root = resolve(import.meta.dir, "..")
  const entry = "exact/app.ts"
  const exposed = new Set([entry, ...Object.values(pkg.exports).map(file => relative(root, resolve(root, file)))])
  const unused = new Set(Object.keys(pkg.dependencies))
  const imports = new Map<string, Set<string>>()
  const edges = new Map<string, Set<string>>()
  const exports = new Map<string, string[]>()

  for (const file of new Bun.Glob("{exact,scripts,worker,src,test}/**/*.ts").scanSync({cwd:root})) {
    const source = readFileSync(join(root, file), "utf8")
    const { module, errors } = parseSync(file, source)
    if (errors.length) throw Error(file + ": " + errors[0]!.message)
    const eager = new Set<string>()
    edges.set(file, eager)
    function use(specifier: string, names: string[], runtime: boolean) {
      if (!specifier.startsWith(".")) {
        if (!file.endsWith(".test.ts")) unused.delete(specifier.split("/").slice(0, specifier.startsWith("@") ? 2 : 1).join("/"))
        return
      }
      const target = join(dirname(file), specifier)
      const used = imports.get(target) ?? new Set<string>()
      imports.set(target, used)
      for (const name of names) used.add(name)
      if (runtime) eager.add(target)
    }
    for (const { moduleRequest, entries } of module.staticImports) {
      use(moduleRequest.value, entries.map(item => item.importName.name ?? "*"), !entries.length || entries.some(item => !item.isType))
    }
    for (const { moduleRequest } of module.dynamicImports) {
      const literal = source.slice(moduleRequest.start, moduleRequest.end)
      if (/^["']/.test(literal)) use(literal.slice(1,-1), ["*"], false)
    }
    const names: string[] = []
    for (const group of module.staticExports) for (const item of group.entries) {
      if (item.moduleRequest) use(item.moduleRequest.value, [item.importName.name ?? "*"], !item.isType)
      if (!item.isType && item.exportName.name) names.push(item.exportName.name)
    }
    exports.set(file, names)
  }

  const staging = readFileSync(join(root, "scripts/stage-review.sh"), "utf8")
  const families = staging.match(/for family in ([^;]+);/)?.[1]?.split(/\s+/) ?? []
  for (const family of families) unused.delete("@fontsource-variable/" + family)
  const failures = [...unused].map(name => "Unused dependency " + name)
  const reachable = new Set([entry])
  for (const file of reachable) {
    for (const next of edges.get(file) ?? []) if (exports.has(next)) reachable.add(next)
    const used = imports.get(file)
    if (exposed.has(file) || used?.has("*")) continue
    for (const name of exports.get(file) ?? []) if (!used?.has(name)) failures.push(file + ": unused export " + name)
  }
  console.log("Studio eager modules:", reachable.size)
  if (failures.length) throw Error(failures.sort().join("\n"))
}

if (import.meta.main) checkHygiene()
