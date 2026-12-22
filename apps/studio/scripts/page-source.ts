import ts from "typescript"
import { checkReason } from "../exact/screens.ts"

export const pageImports = [
  ["Norn", "@norn/authoring/v2"],
  ["Order", "./purchasing.norn.ts"],
  ["UI", "./screens.ts"],
] as const

export function pageSource(id:string, title:string, accent:string, blocks:string[]) {
  const imports = pageImports.map(([name, path]) => 'import { ' + name + ' } from ' + JSON.stringify(path))
  return imports.join("\n") + "\n\nexport default Norn.page({\n" +
    "  id: " + JSON.stringify(id) + ",\n  title: " + JSON.stringify(title) +
    ",\n  source: Order,\n  accent: " + JSON.stringify(accent) +
    ",\n  view: [\n    " + blocks.join(",\n    ") + ",\n  ],\n})\n"
}

export type Told = { value: ts.Expression; kind: "" | "override" | "custom"; reason: string }

export function unwrapped(node: ts.Expression): Told {
  if (!ts.isCallExpression(node)) return { value: node, kind: "", reason: "" }
  const callee = ts.isPropertyAccessExpression(node.expression) && ts.isIdentifier(node.expression.expression) && node.expression.expression.text === "UI"
    ? node.expression.name.text : ts.isIdentifier(node.expression) ? node.expression.text : ""
  if (callee !== "override" && callee !== "custom") return { value: node, kind: "", reason: "" }
  const [value, reason] = node.arguments
  if (node.arguments.length !== 2 || !value || !reason || !ts.isStringLiteral(reason)) throw Error("Expected a value and a written reason")
  if (unwrapped(value).kind) throw Error("Declare a departure once")
  return { value, kind: callee, reason: checkReason(reason.text) }
}

export function memberCall(x:ts.Expression, owner:string) {
  if (!ts.isCallExpression(x) || x.typeArguments || x.questionDotToken || !ts.isPropertyAccessExpression(x.expression) ||
    x.expression.questionDotToken || !ts.isIdentifier(x.expression.expression) || x.expression.expression.text !== owner ||
    !ts.isIdentifier(x.expression.name)) throw Error("Expected a direct " + owner + " call")
  return { name:x.expression.name.text, args:[...x.arguments] }
}

export function pageFields(source:ts.SourceFile) {
  const last = source.statements.at(-1)
  if (!last || !ts.isExportAssignment(last) || last.isExportEquals) throw Error("Expected a page declaration")
  const {name,args} = memberCall(last.expression,"Norn")
  const object = args[0]
  if (name !== "page" || args.length !== 1 || !object || !ts.isObjectLiteralExpression(object))
    throw Error("Expected Norn.page({...})")
  const fields = new Map<string,ts.Expression>()
  for (const field of object.properties) {
    if (!ts.isPropertyAssignment(field) || ("questionToken" in field && field.questionToken) || ("exclamationToken" in field && field.exclamationToken) || !ts.isIdentifier(field.name) || fields.has(field.name.text))
      throw Error("Expected unique page fields")
    fields.set(field.name.text,field.initializer)
  }
  for (const [name, wanted] of [["accent", "override"], ["view", "custom"]] as const) {
    const told = fields.has(name) ? unwrapped(fields.get(name)!) : undefined
    if (told?.kind && told.kind !== wanted) throw Error("Use " + wanted + " for the page " + name)
    if (told) fields.set(name, told.value)
  }
  const target = fields.get("source"), view = fields.get("view")
  if (fields.size !== 5 || !target || !ts.isIdentifier(target) ||
    !view || !ts.isArrayLiteralExpression(view)) throw Error("Expected the registered source and a literal page view")
  const id = fields.get("id"), title = fields.get("title"), accent = fields.get("accent")
  if (!id || !title || !accent) throw Error("Missing page field")
  return { source: target.text, fields: [id,title,accent,...view.elements.map(block => {
    const told = unwrapped(block)
    if (told.kind === "custom") throw Error("Use override for one block")
    return told.value
  })] as const }
}

export function pageDeclaration(source:ts.SourceFile, sourceType:readonly [string,string], ui:string,
  views: ReadonlyMap<string,string> = new Map()) {
  const page = pageFields(source)
  if (page.source !== sourceType[0]) throw Error("Expected the registered source")
  const required = new Map<string,string>([pageImports[0],sourceType,["UI",ui]])
  if (required.size !== 3) throw Error("Ambiguous page symbols")
  const imports = new Map<string,string>()
  const seen = new Set<string>()
  for (const statement of source.statements.slice(0,-1)) {
    if (!ts.isImportDeclaration(statement) || !ts.isStringLiteral(statement.moduleSpecifier) ||
      statement.attributes || statement.importClause?.name || statement.importClause?.isTypeOnly)
      throw Error("Invalid page import")
    const named = statement.importClause?.namedBindings
    if (!named || !ts.isNamedImports(named) || !named.elements.length) throw Error("Unregistered page import")
    const path = statement.moduleSpecifier.text
    for (const item of named.elements) {
      const symbol = item.name.text
      if (item.propertyName || item.isTypeOnly || seen.has(symbol)) throw Error("Unregistered page import")
      seen.add(symbol)
      if (required.get(symbol) === path) {
        required.delete(symbol)
        continue
      }
      const view = views.get(symbol)
      if (path !== sourceType[1] || !view || required.has(symbol)) throw Error("Unregistered page import")
      imports.set(symbol, view)
    }
  }
  if (required.size) throw Error("Missing required page import")
  return { ...page, imports }
}

export function pageInput(source:ts.SourceFile, sourceType:readonly [string,string] = pageImports[1], ui:string = pageImports[2][1]) {
  return pageDeclaration(source,sourceType,ui).fields
}
