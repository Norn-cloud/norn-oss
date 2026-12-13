/** Compare test declarations without loading or running either revision's code. */
import { execFileSync } from "node:child_process"
import { resolve } from "node:path"
import { API } from "tsrs/async"
import * as ts from "tsrs/ast"

const api = new API()
const snapshots = new Set(["toMatchSnapshot", "toMatchInlineSnapshot", "toThrowErrorMatchingSnapshot", "toThrowErrorMatchingInlineSnapshot"])

function walk(node: ts.Node, visit: (node: ts.Node) => void) {
  visit(node)
  node.forEachChild(child => { walk(child, visit) })
}

const oracles = /^(hegel|assertOracle|checkOracle|assertDifferential|checkDifferential)$/

function structured(body: ts.Node): boolean {
  let found = false
  walk(body, node => {
    if (!ts.isCallExpression(node)) return
    const callee = node.expression.getText()
    if (oracles.test(callee)) found = true
    if (["fc.assert", "FastCheck.assert"].includes(callee)) {
      walk(node, inner => {
        if (ts.isCallExpression(inner) && /^(fc|FastCheck)\.(asyncProperty|property)$/.test(inner.expression.getText())) found = true
      })
    }
  })
  return found
}

async function audit(file: string, text: string) {
  const lease = await api.createSourceFile(resolve(file), text)
  try {
    const source = lease.sourceFile
    if (source.flags & ts.NodeFlags.ThisNodeOrAnySubNodesHasError) throw new Error(`Cannot audit invalid syntax in ${file}`)
    const names = new Set(["it", "test"])
    const namespaces = new Set<string>()
    const plain: string[] = []
    const forbidden: string[] = []
    walk(source, node => {
      if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) && node.moduleSpecifier.text === "bun:test") {
        const bindings = node.importClause?.namedBindings
        if (bindings && ts.isNamespaceImport(bindings)) namespaces.add(bindings.name.text)
        if (bindings && ts.isNamedImports(bindings)) for (const spec of bindings.elements) {
          if (names.has((spec.propertyName ?? spec.name).text)) names.add(spec.name.text)
        }
      }
      if (ts.isVariableDeclaration(node) && node.initializer && ts.isIdentifier(node.name) &&
          ts.isIdentifier(node.initializer) && names.has(node.initializer.text)) names.add(node.name.text)
      if (!ts.isCallExpression(node)) return
      let callee = node.expression
      while (ts.isPropertyAccessExpression(callee) || ts.isCallExpression(callee) || ts.isElementAccessExpression(callee)) {
        if (!ts.isCallExpression(callee)) {
          const key = ts.isPropertyAccessExpression(callee) ? callee.name.text : callee.argumentExpression.getText().slice(1, -1)
          if (snapshots.has(key)) forbidden.push(key)
          if (ts.isIdentifier(callee.expression) && namespaces.has(callee.expression.text) && !names.has(key)) return
        }
        callee = callee.expression
      }
      if (!ts.isIdentifier(callee) || !(names.has(callee.text) || namespaces.has(callee.text))) return
      const [title, body] = node.arguments
      if (!title || !body) return
      if (!structured(body)) plain.push(ts.isStringLiteral(title) ? title.text : title.getText())
    })
    return { plain, forbidden }
  } finally {
    await lease.dispose()
  }
}

const git = (...args: string[]) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 8 * 1024 * 1024 })
const paths = ["tools/norn-ts", "packages/norn-sdk"]
const scripts = (output: string) => output.split("\0").filter(file => /\.[cm]?[jt]sx?$/.test(file))
async function checkDetector() {
  const result = await audit("test-policy-probe.ts", `
    import { test as spec } from "bun:test"
    spec("plain", () => expect(1).toBe(1))
    it.skipIf(false)("skipped", () => expect("fc.assert").toBeDefined())
    test.each([1])("single", n => expect(n).toBe(1))
    test.each([1, 2])("ignored", () => expect(1).toBe(1))
    test.each([1, 2])("rows", n => expect(n).toBeGreaterThan(0))
    test("corpus", () => { for (const n of [1, 2]) expect(n).toBeGreaterThan(0) })
    test("property", () => fc.assert(fc.property(fc.integer(), n => n === n)))
    test("oracle", () => assertOracle(n => n + 1, n => 1 + n))
    for (const n of [1, 2]) spec("snapshot", () => expect(n).toMatchInlineSnapshot())
  `)
  if (result.plain.join(",") !== "plain,skipped,single,ignored,rows,corpus,snapshot" || result.forbidden.join(",") !== "toMatchInlineSnapshot") {
    throw new Error("TypeScript test detector drift: " + JSON.stringify(result))
  }
}

async function main() {
  await checkDetector()
  if (process.env.CI && !process.env.NORN_CI_BASE) throw new Error("CI requires NORN_CI_BASE")
  const base = git("rev-parse", "--verify", "--end-of-options", (process.argv[2] ?? process.env.NORN_CI_BASE ?? "oss/main") + "^{commit}").trim()
  if (process.env.CI && base === git("rev-parse", "HEAD").trim()) throw new Error("Cannot compare CI against itself")
  const tracked = new Set(scripts(git("ls-tree", "-rz", "--name-only", base, "--", ...paths)))
  const changed = new Set(scripts(git("diff", "--no-renames", "--diff-filter=AMT", "--name-only", "-z", base, "--", ...paths) +
    git("ls-files", "-oz", "--exclude-standard", "--", ...paths)))
  const errors: string[] = []
  for (const file of changed) {
    const text = await Bun.file(file).text()
    if (!/\b(?:test|it|spec|e2e|tests|__tests__)\b/.test(file) && !text.includes("bun:test")) continue
    const { plain, forbidden } = await audit(file, text)
    const previous = tracked.has(file) ? (await audit(file, git("show", base + ":" + file))).plain : []
    for (const title of plain) {
      const index = previous.indexOf(title)
      if (index < 0) errors.push(`${file}: ${title}: use a generated property or oracle`)
      else previous.splice(index, 1)
    }
    for (const matcher of forbidden) errors.push(`${file}: replace ${matcher} with an invariant`)
  }
  if (errors.length) throw new Error(errors.join("\n"))
}

try {
  await main()
} finally {
  await api.close()
}
