import ts from "typescript"

function describe(node) {
  if (ts.isInterfaceDeclaration(node)) {
    const required = []
    const optional = []
    for (const member of node.members) {
      if (!ts.isPropertySignature(member) || !ts.isIdentifier(member.name)) continue
      const names = member.questionToken ? optional : required
      names.push("`" + member.name.text + "`")
    }
    return [
      required.length && "Required fields: " + required.join(", ") + ".",
      optional.length && "Optional fields: " + optional.join(", ") + ".",
    ].filter(Boolean).join(" ")
  }
  if (ts.isTypeAliasDeclaration(node)) {
    const schemas = new Set()
    function visit(type) {
      if (ts.isIndexedAccessTypeNode(type) && ts.isTypeReferenceNode(type.objectType)
        && ts.isIdentifier(type.objectType.typeName) && type.objectType.typeName.text === "Wire"
        && ts.isLiteralTypeNode(type.indexType) && ts.isStringLiteral(type.indexType.literal)
        && /^[A-Za-z0-9_]+$/.test(type.indexType.literal.text)) {
        schemas.add("`" + type.indexType.literal.text + "`")
      }
      ts.forEachChild(type, visit)
    }
    visit(node.type)
    if (schemas.size) return "Uses " + [...schemas].join(", ") + " from `Wire`."
  }
  return ""
}

export function hints(file) {
  const result = []
  for (const node of file.statements) {
    if (!node.modifiers?.some(mod => mod.kind === ts.SyntaxKind.ExportKeyword)) continue
    const text = describe(node)
    if (text) result.push({ node, text, comment: "/** " + text + " */" })
  }
  return result
}

export function derivedComments(path, source) {
  const allowed = new Map()
  if (!/\/(?:packages\/norn-(?:sdk|reconcile)|tools\/norn-ts)\/src\/.*\.ts$/.test(path) || !source.includes("/**")) return allowed
  const file = ts.createSourceFile(path, source, ts.ScriptTarget.Latest, false, ts.ScriptKind.TS)
  for (const { node, comment } of hints(file)) {
    const start = node.getStart(file) - comment.length - 1
    if (source.slice(start, node.getStart(file)) === comment + "\n") allowed.set(start, comment)
  }
  return allowed
}
