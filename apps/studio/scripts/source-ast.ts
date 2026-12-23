import { parseSync, visitorKeys, type ArrayExpressionElement, type Expression, type ImportDeclaration,
  type ImportDeclarationSpecifier, type ImportSpecifier, type Node, type ObjectProperty, type Span,
  type StringLiteral } from "oxc-parser"

export function parseSource(code: string, message = "Invalid TypeScript") {
  const { program, errors, comments } = parseSync("source.ts", code, { preserveParens: true, showSemanticErrors: true })
  if (errors.length || program.hashbang) throw Error(message)
  function tokens(start: number, end: number) {
    let text = ""
    for (const comment of comments) {
      if (comment.start < start || comment.end > end) continue
      text += code.slice(start, comment.start)
      start = comment.end
    }
    return (text + code.slice(start, end)).trim()
  }
  function plainImport(node: ImportDeclaration) {
    return node.importKind === "value" && !node.phase && !node.attributes.length &&
      ["", ";"].includes(tokens(node.source.end, node.end))
  }
  return { program, body: program.body, tokens, plainImport, text: (node: Span) => code.slice(node.start, node.end) }
}

export type Source = ReturnType<typeof parseSource>

export function directImport(item: ImportDeclarationSpecifier): item is ImportSpecifier {
  return item.type === "ImportSpecifier" && item.importKind === "value" && item.imported.start === item.local.start
}

export function stringLiteral(node: Node | null | undefined): node is StringLiteral {
  return node?.type === "Literal" && typeof node.value === "string"
}

export function explicitProperty(node: Node): node is ObjectProperty {
  return node.type === "Property" && node.kind === "init" && !node.method && !node.shorthand && !node.computed && !node.optional
}

export function expression(node: ArrayExpressionElement): Expression {
  if (!node || node.type === "SpreadElement") throw Error("Expected an explicit expression")
  return node
}

export function variables(source: Source) {
  return source.body.flatMap(statement => {
    const node = statement.type === "ExportNamedDeclaration" ? statement.declaration : statement
    return node?.type === "VariableDeclaration" ? [{ statement, node }] : []
  })
}

export function forEachChild(node: Node, visit: (child: Node) => void) {
  for (const key of visitorKeys[node.type]!) {
    const value = Reflect.get(node, key)
    if (Array.isArray(value)) {
      for (const child of value) if (child) visit(child)
    } else if (value) visit(value)
  }
}
