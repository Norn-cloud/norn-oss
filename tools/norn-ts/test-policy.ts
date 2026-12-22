import { readFileSync } from "./src/file-system.ts"
import { execFileSync } from "./src/runtime-process.ts"
import { Data, Effect } from "effect"
import { API } from "tsrs/async"
import * as ts from "tsrs/ast"

const BUDGET = "tools/norn-ts/test-budget.ts"
const PILLARS = new Set(["checkProperty", "checkOracle", "checkContract"])
const SNAPSHOTS = new Set(["toMatchSnapshot", "toMatchInlineSnapshot", "toThrowErrorMatchingSnapshot", "toThrowErrorMatchingInlineSnapshot"])
const RUNNERS = new Set(["bun:test", "node:test", "vitest", "@jest/globals"])
const ASSERTS = /(?:^|[/:])assert(?:\/strict)?$/
const CANDIDATE = /bun:test|node:test|vitest|@jest\/globals|\bassert\b|\bexpect\b|\b(?:it|test)(?:\.\w+)*\(/

function walk(node: ts.Node, visit: (node: ts.Node) => void) {
  visit(node)
  node.forEachChild(child => { walk(child, visit) })
}

const unwrap = (node: ts.Node | undefined): ts.Node | undefined => {
  let inner = node
  while (inner && (ts.isParenthesizedExpression(inner) || ts.isAsExpression(inner) || ts.isSatisfiesExpression(inner))) inner = inner.expression
  return inner
}

function handwritten(inputs: ts.Node | undefined, tables: ReadonlyMap<string, ts.Node>): boolean {
  const value = unwrap(inputs)
  if (!value) return true
  if (ts.isIdentifier(value)) return tables.has(value.text)
  return ts.isArrayLiteralExpression(value) && !value.elements.some(element => ts.isSpreadElement(element))
}

function pillar(body: ts.Node, tables: ReadonlyMap<string, ts.Node>): "none" | "table" | "law" {
  let found: "none" | "table" | "law" = "none"
  walk(body, node => {
    if (!ts.isCallExpression(node) || !ts.isIdentifier(node.expression) || !PILLARS.has(node.expression.text)) return
    if (handwritten(node.arguments[1], tables)) found = "table"
    else if (found === "none") found = "law"
  })
  return found
}

class AuditError extends Data.TaggedError("AuditError")<{ message: string }> {
  constructor(message: string) { super({ message }) }
}

const program = (api: API, drivers: readonly string[]) => (file: string, text: string) => Effect.scoped(Effect.gen(function* () {
  const lease = yield* Effect.acquireRelease(
    Effect.promise(() => api.createSourceFile("/" + file, text)),
    resource => Effect.promise(() => resource.dispose()),
  )
  const source = lease.sourceFile
  const globals = /\.(?:test|spec)\.[cm]?[jt]sx?$/.test(file)
  const names = new Set(globals ? ["it", "test"] : [])
  const namespaces = new Set<string>()
  const tables = new Map<string, ts.Node>()
  const findings: string[] = []
  let asserts = false
  let laws = false
  walk(source, node => {
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) && ASSERTS.test(node.moduleSpecifier.text)) asserts = true
    if (ts.isFunctionDeclaration(node) && node.name?.text === "assert") asserts = true
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && PILLARS.has(node.expression.text)) laws = true
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) && RUNNERS.has(node.moduleSpecifier.text)) {
      const bindings = node.importClause?.namedBindings
      if (bindings && ts.isNamespaceImport(bindings)) namespaces.add(bindings.name.text)
      if (bindings && ts.isNamedImports(bindings)) for (const spec of bindings.elements) {
        const imported = (spec.propertyName ?? spec.name).text
        if (imported === "it" || imported === "test") names.add(spec.name.text)
        if (imported === "expect") findings.push("import of expect: state a law and check it for every input")
      }
    }
    if (!ts.isVariableDeclaration(node) || !node.initializer || !ts.isIdentifier(node.name)) return
    const value = unwrap(node.initializer)
    if (value && ts.isIdentifier(value) && names.has(value.text)) names.add(node.name.text)
    if (value && ts.isArrayLiteralExpression(value) && handwritten(value, tables)) tables.set(node.name.text, value)
  })
  walk(source, node => {
    if (!ts.isCallExpression(node)) return
    let callee: ts.Node = node.expression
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
    if (!title || !body || !(ts.isArrowFunction(body) || ts.isFunctionExpression(body) || ts.isIdentifier(body))) return
    const name = ts.isStringLiteral(title) ? title.text : title.getText()
    const kind = pillar(body, tables)
    if (table || kind === "table") findings.push(`${name}: replace the hand-written cases with generated inputs or the declared set`)
    else if (kind === "none") findings.push(`${name}: call checkProperty, checkOracle or checkContract`)
  })
  const runner = names.size > 0 || namespaces.size > 0
  if (asserts && !laws && !runner && !drivers.includes(file)) findings.push("script asserts on its own examples: move the rule to a law, a lint or a property")
  return findings
}))

const probe = `
  import { test as spec, expect } from "bun:test"
  spec("plain", () => expect(1).toBe(1))
  it.skipIf(false)("skipped", () => expect("checkProperty").toBeDefined())
  test.each([1, 2])("rows", n => checkProperty("law", values(), () => true))
  test("corpus", () => { for (const n of [1, 2]) expect(n).toBeGreaterThan(0) })
  const table = [{ input: 1, output: 2 }] as const
  test("disguised", () => checkProperty("law", table, value => value))
  test("inline", () => checkOracle("law", [1], sides))
  test("property", () => checkProperty("law", values(), value => value))
  test("exhaustive", () => checkProperty("law", Object.keys(declared), value => value))
  test("oracle", () => Effect.runPromise(checkOracle("law", generated, sides)))
  spec.skipIf(true)("contract", () => checkContract("law", generated, compile, contract))
  test("snapshot", () => checkProperty("law", values(), n => expect(n).toMatchInlineSnapshot()))
`
const script = `
  import assert from "node:assert/strict"
  assert.equal(add(1, 2), 3)
`
const expected = [
  "import of expect: state a law and check it for every input",
  "plain: call checkProperty, checkOracle or checkContract",
  "skipped: call checkProperty, checkOracle or checkContract",
  "rows: replace the hand-written cases with generated inputs or the declared set",
  "corpus: call checkProperty, checkOracle or checkContract",
  "disguised: replace the hand-written cases with generated inputs or the declared set",
  "inline: replace the hand-written cases with generated inputs or the declared set",
  "replace toMatchInlineSnapshot with a property or oracle",
  "script asserts on its own examples: move the rule to a law, a lint or a property",
]

const git = (args: readonly string[]) => Effect.try({
  try: () => execFileSync("git", [...args], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }),
  catch: () => new AuditError(`git ${args.join(" ")} failed`),
})

const DRIVERS = /^export const RELEASE_DRIVERS: readonly string\[\] = \[([^\]]*)\]$/m

const parseBudget = (text: string, ref: string) => Effect.gen(function* () {
  const value = /^export const EXAMPLE_TESTS: number = (\d+)$/m.exec(text)?.[1]
  const drivers = DRIVERS.exec(text)?.[1]
  if (value === undefined || drivers === undefined) return yield* new AuditError(`${BUDGET} at ${ref} has no EXAMPLE_TESTS count`)
  return { examples: Number(value), drivers: [...drivers.matchAll(/"([^"]+)"/g)].map(match => match[1] ?? "") }
})

const budgetAt = (top: string, ref: string) => Effect.gen(function* () {
  const listed = yield* git(["-C", top, "ls-tree", "--name-only", ref, "--", BUDGET])
  if (!listed.trim()) return undefined
  return yield* parseBudget(yield* git(["-C", top, "show", `${ref}:${BUDGET}`]), ref)
})

const main = (api: API, args: readonly string[]) => Effect.gen(function* () {
  const top = (yield* git(["rev-parse", "--show-toplevel"])).trim()
  const budget = yield* parseBudget(yield* Effect.try({ try: () => readFileSync(`${top}/${BUDGET}`, "utf8"), catch: () => new AuditError(`Cannot read ${BUDGET}`) }), "this commit")
  const audit = program(api, budget.drivers)
  const seen = [...yield* audit("probe.test.ts", probe), ...yield* audit("probe.ts", script)]
  if (seen.join("\n") !== expected.join("\n")) return yield* new AuditError("Example test detector drift: " + JSON.stringify(seen))
  const listed = yield* git(["-C", top, "ls-files", "-co", "--exclude-standard", "-z"])
  const errors: string[] = []
  for (const file of new Set(listed.split("\0"))) {
    if (!/\.[cm]?[jt]sx?$/.test(file) || file.endsWith(".d.ts") || /(?:^|\/)(?:node_modules|vendor|third_party)\//.test(file)) continue
    const text = yield* Effect.try({ try: () => readFileSync(`${top}/${file}`, "utf8"), catch: () => new AuditError(`Cannot read ${file}`) }).pipe(Effect.orElseSucceed(() => ""))
    if (file === "tools/norn-ts/test-policy.ts" || !CANDIDATE.test(text)) continue
    for (const finding of yield* audit(file, text)) errors.push(`${file}: ${finding}`)
  }
  const gone = budget.drivers.filter(file => !listed.split("\0").includes(file))
  if (gone.length) return yield* new AuditError(`${BUDGET} names missing files: ${gone.join(", ")}`)
  if (args.includes("--list")) yield* Effect.sync(() => { process.stdout.write(errors.join("\n") + "\n") })
  const at = args.indexOf("--base")
  const base = at < 0 ? undefined : args[at + 1]
  const allowed = base === undefined ? undefined : yield* budgetAt(top, base)
  const added = allowed === undefined ? [] : budget.drivers.filter(file => !allowed.drivers.includes(file))
  if (added.length) return yield* new AuditError(`${BUDGET} adds release drivers: ${added.join(", ")}. The list can only shrink.`)
  if (allowed !== undefined && budget.examples > allowed.examples)
    return yield* new AuditError(`${BUDGET} rose from ${allowed.examples} to ${budget.examples}. The number of example tests can only go down.`)
  if (errors.length > budget.examples)
    return yield* new AuditError(`${errors.length} example tests, ${budget.examples} allowed. Write a law for norn check, a type, a lint or a property instead.\n${errors.join("\n")}`)
  if (errors.length < budget.examples) return yield* new AuditError(`${errors.length} example tests remain. Lower EXAMPLE_TESTS in ${BUDGET} from ${budget.examples}.`)
  yield* Effect.sync(() => { process.stdout.write(`Example tests: ${errors.length}\n`) })
})

const api = new API()
await Effect.runPromise(Effect.ensuring(main(api, process.argv.slice(2)), Effect.promise(() => api.close()))).catch((error: unknown) => {
  process.stderr.write((error instanceof Error ? error.message : String(error)) + "\n")
  process.exitCode = 1
})
