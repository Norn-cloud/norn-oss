import { readFileSync } from "./src/file-system.ts"
import { currentProcess, execFileSync } from "./src/runtime-process.ts"
import { checkBaseline, tally } from "../../scripts/ci/lib/shrinking.ts"
import { Console, Data, Effect } from "effect"
import { resolve } from "node:path"
import { API } from "tsrs/async"
import * as ts from "tsrs/ast"

const LIST = "scripts/ci/test-policy.json"
const api = new API()
const PILLARS = new Set(["checkProperty", "checkOracle", "checkContract"])
const SNAPSHOTS = new Set(["toMatchSnapshot", "toMatchInlineSnapshot", "toThrowErrorMatchingSnapshot", "toThrowErrorMatchingInlineSnapshot"])

function walk(node: ts.Node, visit: (node: ts.Node) => void) {
  visit(node)
  node.forEachChild(child => { walk(child, visit) })
}

function pillar(body: ts.Node): boolean {
  let found = false
  walk(body, node => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && PILLARS.has(node.expression.text)) found = true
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
  const findings: string[] = []
  walk(source, node => {
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) && node.moduleSpecifier.text === "bun:test") {
      const bindings = node.importClause?.namedBindings
      if (bindings && ts.isNamespaceImport(bindings)) namespaces.add(bindings.name.text)
      if (bindings && ts.isNamedImports(bindings)) for (const spec of bindings.elements) {
        if (names.has((spec.propertyName ?? spec.name).text)) names.add(spec.name.text)
      }
    }
    if (ts.isVariableDeclaration(node) && node.initializer && ts.isIdentifier(node.name) && ts.isIdentifier(node.initializer) && names.has(node.initializer.text)) {
      names.add(node.name.text)
    }
    if (!ts.isCallExpression(node)) return
    let callee = node.expression
    let table = false
    while (ts.isPropertyAccessExpression(callee) || ts.isCallExpression(callee) || ts.isElementAccessExpression(callee)) {
      if (!ts.isCallExpression(callee)) {
        const key = ts.isPropertyAccessExpression(callee) ? callee.name.text : callee.argumentExpression.getText().slice(1, -1)
        if (SNAPSHOTS.has(key)) findings.push(`replace ${key} with a property or oracle`)
        if (key === "each") table = true
        if (ts.isIdentifier(callee.expression) && namespaces.has(callee.expression.text) && !names.has(key)) return
      }
      callee = callee.expression
    }
    if (!ts.isIdentifier(callee) || !(names.has(callee.text) || namespaces.has(callee.text))) return
    const [title, body] = node.arguments
    if (!title || !body) return
    const name = ts.isStringLiteral(title) ? title.text : title.getText()
    if (table) findings.push(`${name}: replace the case table with a generated property`)
    else if (!pillar(body)) findings.push(`${name}: call checkProperty, checkOracle or checkContract`)
  })
  return findings
}))

const checkDetector = Effect.gen(function* () {
  const findings = yield* audit("test-policy-probe.ts", `
    import { test as spec } from "bun:test"
    spec("plain", () => expect(1).toBe(1))
    it.skipIf(false)("skipped", () => expect("checkProperty").toBeDefined())
    test.each([1, 2])("rows", n => checkProperty("law", [n], () => true))
    test("corpus", () => { for (const n of [1, 2]) expect(n).toBeGreaterThan(0) })
    test("fast", () => fc.assert(fc.property(fc.integer(), n => n === n)))
    test("property", () => checkProperty("law", values, value => value))
    test("oracle", () => Effect.runPromise(checkOracle("law", values, sides)))
    spec.skipIf(true)("contract", () => checkContract("law", values, compile, contract))
    test("snapshot", () => checkProperty("law", [1], n => expect(n).toMatchInlineSnapshot()))
  `)
  const expected = [
    "plain: call checkProperty, checkOracle or checkContract",
    "skipped: call checkProperty, checkOracle or checkContract",
    "rows: replace the case table with a generated property",
    "corpus: call checkProperty, checkOracle or checkContract",
    "fast: call checkProperty, checkOracle or checkContract",
    "replace toMatchInlineSnapshot with a property or oracle",
  ]
  if (findings.join("\n") !== expected.join("\n")) return yield* new AuditError("TypeScript test detector drift: " + JSON.stringify(findings))
})

const main = Effect.gen(function* () {
  yield* checkDetector
  const listed = yield* Effect.try(() => execFileSync("git", ["ls-files", "-co", "--exclude-standard", "-z", "--", "tools/norn-ts", "packages"], { encoding: "utf8", maxBuffer: 8 * 1024 * 1024 }))
  const found: (readonly [string, string])[] = []
  for (const file of listed.split("\0").filter(file => /\.[cm]?[jt]sx?$/.test(file) && !file.includes("/node_modules/"))) {
    const text = yield* Effect.try(() => readFileSync(file, "utf8"))
    if (!text.includes("bun:test")) continue
    for (const finding of yield* audit(file, text)) found.push([file, finding])
  }
  if (currentProcess().argv.includes("--print")) return yield* Console.log(JSON.stringify(tally(found), null, 2))
  const problems = yield* checkBaseline(currentProcess().cwd(), LIST, tally(found))
  if (problems.length) return yield* new AuditError(problems.join("\n"))
  yield* Console.log(`test policy: ${found.length} listed findings left, none added`)
})

await Effect.runPromise(Effect.ensuring(main, Effect.promise(() => api.close())))
