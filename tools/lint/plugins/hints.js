import { parseSync, visitorKeys } from "oxc-parser"

export function parse(path, source) {
  const { program, comments, errors } = parseSync(path, source)
  if (errors.length) throw new Error(path + ": " + errors[0].message)
  return { program, comments }
}

function describe(node) {
  if (node.type === "TSInterfaceDeclaration") {
    const required = []
    const optional = []
    for (const member of node.body.body) {
      if (member.type !== "TSPropertySignature" || member.computed || member.key.type !== "Identifier") continue
      const names = member.optional ? optional : required
      names.push("`" + member.key.name + "`")
    }
    return [
      required.length && "Required fields: " + required.join(", ") + ".",
      optional.length && "Optional fields: " + optional.join(", ") + ".",
    ].filter(Boolean).join(" ")
  }
  if (node.type === "TSTypeAliasDeclaration") {
    const schemas = new Set()
    function visit(type) {
      if (!type) return
      if (type.type === "TSIndexedAccessType" && type.objectType.type === "TSTypeReference"
        && type.objectType.typeName.type === "Identifier" && type.objectType.typeName.name === "Wire"
        && type.indexType.type === "TSLiteralType" && typeof type.indexType.literal.value === "string"
        && /^[A-Za-z0-9_]+$/.test(type.indexType.literal.value)) {
        schemas.add("`" + type.indexType.literal.value + "`")
      }
      for (const key of visitorKeys[type.type]) {
        const child = type[key]
        if (Array.isArray(child)) child.forEach(visit)
        else visit(child)
      }
    }
    visit(node.typeAnnotation)
    if (schemas.size) return "Uses " + [...schemas].join(", ") + " from `Wire`."
  }
  return ""
}

export function hints(file) {
  const result = []
  for (const statement of file.program.body) {
    if (statement.type !== "ExportNamedDeclaration" || !statement.declaration) continue
    const node = statement.declaration
    const text = describe(node)
    if (text) result.push({ node, start: statement.start, text, comment: "/** " + text + " */" })
  }
  return result
}

export function derivedComments(path, source) {
  const allowed = new Map()
  if (!/\/(?:packages\/norn-(?:sdk|reconcile)|tools\/norn-ts)\/src\/.*\.ts$/.test(path) || !source.includes("/**")) return allowed
  for (const { start: end, comment } of hints(parse(path, source))) {
    const start = end - comment.length - 1
    if (source.slice(start, end) === comment + "\n") allowed.set(start, comment)
  }
  return allowed
}
