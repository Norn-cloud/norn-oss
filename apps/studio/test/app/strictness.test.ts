import { expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join, relative } from "node:path"
import ts from "typescript"

const root = new URL("../..", import.meta.url).pathname
const DIRECTORIES = ["src/app", "src/ui", "test/app"]

const sources = (directory: string): readonly string[] =>
  readdirSync(join(root, directory), { recursive: true, encoding: "utf8" })
    .filter((name) => name.endsWith(".ts"))
    .map((name) => join(root, directory, name))

const isConstAssertion = (node: ts.AsExpression): boolean => ts.isTypeReferenceNode(node.type) && node.type.typeName.getText() === "const"

const findings = (path: string): readonly string[] => {
  const text = readFileSync(path, "utf8")
  const file = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS)
  const found: string[] = []
  const at = (node: ts.Node, what: string) => {
    const { line } = file.getLineAndCharacterOfPosition(node.getStart(file))
    found.push(`${relative(root, path)}:${line + 1} ${what}`)
  }
  const visit = (node: ts.Node): void => {
    if (ts.isAsExpression(node) && !isConstAssertion(node)) at(node, "type assertion")
    if (ts.isTypeAssertionExpression(node)) at(node, "type assertion")
    if (ts.isNonNullExpression(node)) at(node, "non-null assertion")
    if (node.kind === ts.SyntaxKind.AnyKeyword) at(node, "any")
    ts.forEachChild(node, visit)
  }
  visit(file)
  const scanner = ts.createScanner(ts.ScriptTarget.Latest, false, ts.LanguageVariant.Standard, text)
  for (let token = scanner.scan(); token !== ts.SyntaxKind.EndOfFileToken; token = scanner.scan()) {
    if (token === ts.SyntaxKind.SingleLineCommentTrivia || token === ts.SyntaxKind.MultiLineCommentTrivia) {
      const { line } = file.getLineAndCharacterOfPosition(scanner.getTokenStart())
      found.push(`${relative(root, path)}:${line + 1} comment`)
    }
  }
  return found
}

test("the Effect UI code has no casts, non-null assertions, any or comments", () => {
  const files = DIRECTORIES.flatMap(sources)
  expect(files.length).toBeGreaterThan(20)
  expect(files.flatMap(findings)).toEqual([])
})
