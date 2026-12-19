import { readFileSync, writeFileSync } from "node:fs"
import { dirname, join, relative, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import ts from "typescript"
import { hints } from "./plugins/hints.js"

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..")
const write = process.argv.includes("--write")

function sync(path, output) {
  if (ts.sys.readFile(path) === output) return
  if (write) writeFileSync(path, output)
  else {
    console.error(`${relative(root, path)} is stale. Run bun tools/lint/api.mjs --write`)
    process.exitCode = 1
  }
}

function updateHints(file) {
  let source = file.text
  for (const { node, comment } of hints(file).reverse()) {
    const end = node.getStart(file)
    const previous = node.jsDoc?.at(-1)
    const start = previous?.getStart(file) ?? end
    source = source.slice(0, start) + comment + "\n" + source.slice(end)
  }
  sync(file.fileName, source)
  return source !== file.text
}

function render(dir, refresh = write) {
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"))
  const entries = Object.entries(pkg.exports).map(([name, value]) => [
    pkg.name + name.slice(1), resolve(dir, typeof value === "string" ? value : value.types),
  ]).filter(([, path]) => path.endsWith(".ts"))
  const options = { noLib: true, types: [], moduleResolution: ts.ModuleResolutionKind.Bundler, module: ts.ModuleKind.ESNext }
  const host = ts.createCompilerHost(options)
  const inside = path => relative(dir, path).replaceAll("\\", "/").startsWith("src/")
  const resolves = path => inside(path) ||
    (pkg.name === "@norn/sdk" && relative(root, path).replaceAll("\\", "/").startsWith("tools/norn-ts/src/"))
  host.fileExists = path => resolves(path) && ts.sys.fileExists(path)
  host.readFile = path => resolves(path) ? ts.sys.readFile(path) : undefined
  const program = ts.createProgram(entries.map(([, path]) => path), options, host)
  const checker = program.getTypeChecker()
  const details = new Map()
  let changed = false
  for (const file of program.getSourceFiles()) {
    if (!resolves(file.fileName) || file.fileName.replaceAll("\\", "/").includes("/generated/")) continue
    for (const { node, text } of hints(file)) details.set(node, text)
    if (inside(file.fileName) && updateHints(file)) changed = true
  }
  if (refresh && changed) return render(dir, false)
  const lines = [`# ${pkg.name} API`, "", "Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.", ""]
  for (const [name, path] of entries) {
    const source = program.getSourceFile(path)
    const mod = source && checker.getSymbolAtLocation(source)
    if (!mod) throw new Error(`Missing module ${path}`)
    lines.push(`## \`${name}\``, "", "| Export | Declaration | Contract |", "| --- | --- | --- |")
    const symbols = checker.getExportsOfModule(mod).sort((a, b) => a.name < b.name ? -1 : Number(a.name > b.name))
    for (const symbol of symbols) {
      const target = symbol.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(symbol) : symbol
      const declaration = target.declarations?.[0] ?? symbol.declarations?.[0]
      if (!declaration) throw new Error(`Missing declaration for ${name}.${symbol.name}`)
      const file = declaration.getSourceFile()
      const line = file.getLineAndCharacterOfPosition(declaration.getStart(file)).line + 1
      const link = relative(dir, file.fileName).replaceAll("\\", "/") + "#L" + line
      const kind = ts.SyntaxKind[declaration.kind].replace(/Declaration$/, "")
      const fields = details.get(declaration)
      const signature = declaration.type?.getText(file).replace(/\s+/g, " ")
      const contract = fields ?? (signature && signature.length < 140
        ? "`` " + signature.replaceAll("|", "\\|") + " ``"
        : "—")
      lines.push(`| [\`${symbol.name}\`](${link}) | ${kind} | ${contract} |`)
    }
    lines.push("")
  }
  sync(join(dir, "API.md"), lines.join("\n"))
}

for (const dir of ["tools/norn-ts", "packages/norn-sdk", "packages/norn-reconcile"]) render(join(root, dir))
