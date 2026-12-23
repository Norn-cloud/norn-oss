import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join, relative, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { hints, parse } from "./plugins/hints.js"

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..")
const write = process.argv.includes("--write")

function sync(path, output) {
  if (existsSync(path) && readFileSync(path, "utf8") === output) return
  if (write) writeFileSync(path, output)
  else {
    console.error(`${relative(root, path)} is stale. Run bun tools/lint/api.mjs --write`)
    process.exitCode = 1
  }
}

function updateHints(file) {
  let source = file.text
  for (const { start: end, comment } of file.hints.toReversed()) {
    const previous = file.comments.findLast(item => item.end <= end)
    const start = previous?.type === "Block" && previous.value.startsWith("*") &&
      !source.slice(previous.end, end).trim() ? previous.start : end
    source = source.slice(0, start) + comment + "\n" + source.slice(end)
  }
  sync(file.fileName, source)
  return source !== file.text
}

function indexModule(file, load) {
  const locals = new Map()
  const named = []
  for (const statement of file.program.body) {
    const specifier = statement.source?.value
    const dependency = specifier?.startsWith(".") && specifier.endsWith(".ts")
      ? load(resolve(dirname(file.fileName), specifier)) : undefined
    if (statement.type === "ImportDeclaration") {
      for (const item of statement.specifiers) {
        if (item.type === "ImportSpecifier" && dependency)
          locals.set(item.local.name, dependency.exports.get(item.imported.name))
      }
      continue
    }
    if (statement.type === "ExportAllDeclaration") {
      if (!dependency || statement.exported) throw new Error("Unsupported re-export in " + file.fileName)
      for (const [name, target] of dependency.exports) {
        if (name !== "default" && !file.exports.has(name)) file.exports.set(name, target)
      }
      continue
    }
    if (statement.type === "ExportDefaultDeclaration") {
      file.exports.set("default", { file, declaration: statement.declaration, start: statement.start })
      continue
    }
    const exported = statement.type === "ExportNamedDeclaration"
    if (exported) {
      for (const item of statement.specifiers) named.push({ item, from: statement.source ? dependency?.exports : locals })
    }
    const node = exported ? statement.declaration : statement
    if (!node) continue
    for (const declaration of node.type === "VariableDeclaration" ? node.declarations : [node]) {
      const name = declaration.id?.name
      if (!name && exported) throw new Error("Unsupported export in " + file.fileName)
      if (!name) continue
      if (!locals.has(name)) locals.set(name, { file, declaration, start: statement.start })
      if (exported) file.exports.set(name, locals.get(name))
    }
  }
  for (const { item, from } of named) file.exports.set(item.exported.name, from?.get(item.local.name))
}

function render(dir, refresh = write) {
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"))
  const entries = Object.entries(pkg.exports).map(([name, value]) => [
    pkg.name + name.slice(1), resolve(dir, typeof value === "string" ? value : value.types),
  ]).filter(([, path]) => path.endsWith(".ts"))
  const files = new Map()
  const inside = path => relative(dir, path).replaceAll("\\", "/").startsWith("src/")
  function load(fileName) {
    if (files.has(fileName)) return files.get(fileName)
    if (!inside(fileName) && !(pkg.name === "@norn/sdk" &&
      relative(root, fileName).replaceAll("\\", "/").startsWith("tools/norn-ts/src/"))) {
      throw new Error("Unexpected module " + fileName)
    }
    const text = readFileSync(fileName, "utf8")
    const file = { fileName, text, ...parse(fileName, text), exports: new Map() }
    files.set(fileName, file)
    file.hints = fileName.replaceAll("\\", "/").includes("/generated/") ? [] : hints(file)
    indexModule(file, load)
    return file
  }
  for (const [, path] of entries) load(path)
  let changed = false
  for (const file of files.values()) {
    if (inside(file.fileName) && file.hints.length && updateHints(file)) changed = true
  }
  if (refresh && changed) return render(dir, false)
  const lines = [`# ${pkg.name} API`, "", "Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.", ""]
  for (const [name, path] of entries) {
    const source = files.get(path)
    lines.push(`## \`${name}\``, "", "| Export | Declaration | Contract |", "| --- | --- | --- |")
    for (const symbol of [...source.exports.keys()].sort()) {
      const target = source.exports.get(symbol)
      if (!target) throw new Error(`Missing declaration for ${name}.${symbol}`)
      const { file, declaration, start } = target
      const line = file.text.slice(0, start).split("\n").length
      const link = relative(dir, file.fileName).replaceAll("\\", "/") + "#L" + line
      const kind = declaration.type.replace(/^TS(?:Declare)?/, "").replace(/Declarat(?:ion|or)$/, "")
      const fields = file.hints.find(hint => hint.node === declaration)?.text
      const annotation = declaration.typeAnnotation ?? declaration.returnType?.typeAnnotation ?? declaration.id?.typeAnnotation?.typeAnnotation
      const signature = annotation && file.text.slice(annotation.start, annotation.end).replace(/\s+/g, " ")
      const contract = fields ?? (signature && signature.length < 140
        ? "`` " + signature.replaceAll("|", "\\|") + " ``"
        : "—")
      lines.push(`| [\`${symbol}\`](${link}) | ${kind} | ${contract} |`)
    }
    lines.push("")
  }
  sync(join(dir, "API.md"), lines.join("\n"))
}

for (const dir of ["tools/norn-ts", "packages/norn-sdk", "packages/norn-reconcile"]) render(join(root, dir))
