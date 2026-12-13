import { readFileSync } from "./src/file-system.ts"
import { currentProcess, execFileSync } from "./src/runtime-process.ts"
import { Data, Effect } from "effect"
import { environment } from "./src/environment.ts"
/** Compare test declarations without loading or running either revision's code. */
import { resolve } from "node:path"
import { API } from "tsrs/async"
import * as ts from "tsrs/ast"

const api = new API()
const snapshots = new Set(["toMatchSnapshot", "toMatchInlineSnapshot", "toThrowErrorMatchingSnapshot", "toThrowErrorMatchingInlineSnapshot"])

function walk(node: ts.Node, visit: (node: ts.Node) => void) {
  visit(node)
  node.forEachChild(child => { walk(child, visit) })
}

function table(node: ts.Expression, arrays: Set<string>): boolean {
  while (ts.isAsExpression(node) || ts.isParenthesizedExpression(node) || ts.isSatisfiesExpression(node)) node = node.expression
  return ts.isArrayLiteralExpression(node) ? node.elements.length >= 2 : ts.isIdentifier(node) && arrays.has(node.text)
}

function usesRow(binding: ts.Node, body: ts.Node) {
  const names = new Set<string>()
  walk(binding, node => { if (ts.isIdentifier(node)) names.add(node.text) })
  let used = false
  walk(body, node => {
    if (ts.isIdentifier(node) && names.has(node.text) &&
        !(ts.isPropertyAccessExpression(node.parent) && node.parent.name === node)) used = true
  })
  return used
}

function structured(body: ts.Node, arrays: Set<string>): boolean {
  let found = false
  walk(body, node => {
    if (ts.isForOfStatement(node) && table(node.expression, arrays) && usesRow(node.initializer, node.statement)) {
      walk(node.statement, inner => {
        if (ts.isCallExpression(inner) && ["expect", "assert"].includes(inner.expression.getText())) found = true
      })
    }
    if (ts.isCallExpression(node) && ["fc.assert", "FastCheck.assert"].includes(node.expression.getText())) {
      walk(node, inner => {
        if (ts.isCallExpression(inner) && /^(fc|FastCheck)\.(asyncProperty|property)$/.test(inner.expression.getText())) found = true
      })
    }
  })
  return found
}

class AuditError extends Data.TaggedError("AuditError")<{ message: string }> {
  constructor(message: string) { super({ message }) }
}

const audit = (file: string, text: string) => Effect.scoped(Effect.gen(function* () {
    const lease = yield* Effect.acquireRelease(
      Effect.promise(() => api.createSourceFile(resolve(file), text)),
      resource => Effect.promise(() => resource.dispose()),
    )
    const source = lease.sourceFile
    if (source.flags & ts.NodeFlags.ThisNodeOrAnySubNodesHasError) return yield* new AuditError(`Cannot audit invalid syntax in ${file}`)
    const names = new Set(["it", "test"])
    const namespaces = new Set<string>()
    const arrays = new Set<string>()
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
      if (ts.isVariableDeclaration(node) && node.initializer && ts.isIdentifier(node.name)) {
        if (table(node.initializer, arrays)) arrays.add(node.name.text)
        if (ts.isIdentifier(node.initializer) && names.has(node.initializer.text)) names.add(node.name.text)
      }
      if (!ts.isCallExpression(node)) return
      let callee = node.expression
      let each = false
      while (ts.isPropertyAccessExpression(callee) || ts.isCallExpression(callee) || ts.isElementAccessExpression(callee)) {
        if (ts.isCallExpression(callee)) {
          if (ts.isPropertyAccessExpression(callee.expression) && callee.expression.name.text === "each" &&
              callee.arguments[0] && table(callee.arguments[0], arrays)) each = true
        } else {
          const key = ts.isPropertyAccessExpression(callee) ? callee.name.text : callee.argumentExpression.getText().slice(1, -1)
          if (snapshots.has(key)) forbidden.push(key)
          if (ts.isIdentifier(callee.expression) && namespaces.has(callee.expression.text) && !names.has(key)) return
        }
        callee = callee.expression
      }
      if (!ts.isIdentifier(callee) || !(names.has(callee.text) || namespaces.has(callee.text))) return
      const [title, body] = node.arguments
      if (!title || !body) return
      if (each && (ts.isArrowFunction(body) || ts.isFunctionExpression(body)) &&
          body.parameters.some(param => usesRow(param.name, body.body))) return
      for (let parent = node.parent; parent; parent = parent.parent) {
        if (ts.isForOfStatement(parent) && table(parent.expression, arrays) && usesRow(parent.initializer, body)) return
      }
      if (!structured(body, arrays)) plain.push(ts.isStringLiteral(title) ? title.text : title.getText())
    })
    return { plain, forbidden }
}))

const git = (...args: string[]) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 8 * 1024 * 1024 })
const paths = ["tools/norn-ts", "packages/norn-sdk"]
const scripts = (output: string) => output.split("\0").filter(file => /\.[cm]?[jt]sx?$/.test(file))
const checkDetector = Effect.gen(function* () {
  const result = yield* audit("test-policy-probe.ts", `
    import { test as spec } from "bun:test"
    spec("plain", () => expect(1).toBe(1))
    it.skipIf(false)("skipped", () => expect("fc.assert").toBeDefined())
    test.each([1])("single", n => expect(n).toBe(1))
    test.each([1, 2])("ignored", () => expect(1).toBe(1))
    test.each([1, 2])("rows", n => expect(n).toBeGreaterThan(0))
    test("corpus", () => { for (const n of [1, 2]) expect(n).toBeGreaterThan(0) })
    test("property", () => fc.assert(fc.property(fc.integer(), n => n === n)))
    for (const n of [1, 2]) spec("snapshot", () => expect(n).toMatchInlineSnapshot())
  `)
  if (result.plain.join(",") !== "plain,skipped,single,ignored" || result.forbidden.join(",") !== "toMatchInlineSnapshot") {
    return yield* new AuditError("TypeScript test detector drift: " + JSON.stringify(result))
  }
})

const main = Effect.gen(function* () {
  yield* checkDetector
  const env = environment("CI", "NORN_CI_BASE")
  if (env.CI && !env.NORN_CI_BASE) return yield* new AuditError("CI requires NORN_CI_BASE")
  const base = git("rev-parse", "--verify", "--end-of-options", (currentProcess().argv[2] ?? env.NORN_CI_BASE ?? "oss/main") + "^{commit}").trim()
  if (env.CI && base === git("rev-parse", "HEAD").trim()) return yield* new AuditError("Cannot compare CI against itself")
  const tracked = new Set(scripts(git("ls-tree", "-rz", "--name-only", base, "--", ...paths)))
  const changed = new Set(scripts(git("diff", "--no-renames", "--diff-filter=AMT", "--name-only", "-z", base, "--", ...paths) +
    git("ls-files", "-oz", "--exclude-standard", "--", ...paths)))
  const errors: string[] = []
  for (const file of changed) {
    const text = yield* Effect.try(() => readFileSync(file, "utf8"))
    if (!/\b(?:test|it|spec|e2e|tests|__tests__)\b/.test(file) && !text.includes("bun:test")) continue
    const { plain, forbidden } = yield* audit(file, text)
    const previous = tracked.has(file) ? (yield* audit(file, git("show", base + ":" + file))).plain : []
    for (const title of plain) {
      const index = previous.indexOf(title)
      if (index < 0) errors.push(`${file}: ${title}: use a case table or generated property`)
      else previous.splice(index, 1)
    }
    for (const matcher of forbidden) errors.push(`${file}: replace ${matcher} with an invariant`)
  }
  if (errors.length) return yield* new AuditError(errors.join("\n"))
})

await Effect.runPromise(Effect.ensuring(main, Effect.promise(() => api.close())))
