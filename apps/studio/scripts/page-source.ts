import ts from "typescript"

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

export function memberCall(x:ts.Expression, owner:string) {
  if (!ts.isCallExpression(x) || x.typeArguments || x.questionDotToken || !ts.isPropertyAccessExpression(x.expression) ||
    x.expression.questionDotToken || !ts.isIdentifier(x.expression.expression) || x.expression.expression.text !== owner ||
    !ts.isIdentifier(x.expression.name)) throw Error("Expected a direct " + owner + " call")
  return { name:x.expression.name.text, args:[...x.arguments] }
}

export function pageInput(source:ts.SourceFile, sourceType:readonly [string,string] = pageImports[1], ui:string = pageImports[2][1]) {
  const imports = new Map<string,string>([pageImports[0],sourceType,["UI",ui]])
  for (const statement of source.statements.slice(0,-1)) {
    if (!ts.isImportDeclaration(statement) || !ts.isStringLiteral(statement.moduleSpecifier) ||
      statement.attributes || statement.importClause?.name || statement.importClause?.isTypeOnly)
      throw Error("Invalid page import")
    const named = statement.importClause?.namedBindings
    const item = named && ts.isNamedImports(named) && named.elements.length === 1 && named.elements[0]
    if (!item || item.propertyName || item.isTypeOnly || imports.get(item.name.text) !== statement.moduleSpecifier.text)
      throw Error("Unregistered page import")
    imports.delete(item.name.text)
  }
  const last = source.statements.at(-1)
  if (imports.size || !last || !ts.isExportAssignment(last) || last.isExportEquals) throw Error("Expected a page declaration")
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
  const target = fields.get("source"), view = fields.get("view")
  if (fields.size !== 5 || !target || !ts.isIdentifier(target) || target.text !== sourceType[0] ||
    !view || !ts.isArrayLiteralExpression(view)) throw Error("Expected the registered source and a literal page view")
  const id = fields.get("id"), title = fields.get("title"), accent = fields.get("accent")
  if (!id || !title || !accent) throw Error("Missing page field")
  return [id,title,accent,...view.elements] as const
}
