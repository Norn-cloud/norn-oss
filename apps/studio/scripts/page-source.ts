import type { Expression, Node } from "oxc-parser"
import { directImport, explicitProperty, expression, type Source } from "./source-ast.ts"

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

export function memberCall(x:Node, owner:string) {
  if (x.type !== "CallExpression" || x.typeArguments || x.optional || x.callee.type !== "MemberExpression" ||
    x.callee.computed || x.callee.optional || x.callee.object.type !== "Identifier" || x.callee.object.name !== owner ||
    x.callee.property.type !== "Identifier") throw Error("Expected a direct " + owner + " call")
  return { name:x.callee.property.name, args:x.arguments.map(expression) }
}

export function pageFields(source:Source) {
  const last = source.body.at(-1)
  if (last?.type !== "ExportDefaultDeclaration") throw Error("Expected a page declaration")
  const {name,args} = memberCall(last.declaration,"Norn")
  const object = args[0]
  if (name !== "page" || args.length !== 1 || object?.type !== "ObjectExpression")
    throw Error("Expected Norn.page({...})")
  const fields = new Map<string,Expression>()
  for (const field of object.properties) {
    if (!explicitProperty(field) || field.key.type !== "Identifier" || fields.has(field.key.name))
      throw Error("Expected unique page fields")
    fields.set(field.key.name,field.value)
  }
  const target = fields.get("source"), view = fields.get("view")
  if (fields.size !== 5 || target?.type !== "Identifier" ||
    view?.type !== "ArrayExpression") throw Error("Expected the registered source and a literal page view")
  const id = fields.get("id"), title = fields.get("title"), accent = fields.get("accent")
  if (!id || !title || !accent) throw Error("Missing page field")
  return { source: target.name, fields: [id,title,accent,...view.elements.map(expression)] as const }
}

export function pageDeclaration(source:Source, sourceType:readonly [string,string], ui:string,
  views: ReadonlyMap<string,string> = new Map()) {
  const page = pageFields(source)
  if (page.source !== sourceType[0]) throw Error("Expected the registered source")
  const required = new Map<string,string>([pageImports[0],sourceType,["UI",ui]])
  if (required.size !== 3) throw Error("Ambiguous page symbols")
  const imports = new Map<string,string>()
  const seen = new Set<string>()
  for (const statement of source.body.slice(0,-1)) {
    if (statement.type !== "ImportDeclaration" || !source.plainImport(statement)) throw Error("Invalid page import")
    if (!statement.specifiers.length) throw Error("Unregistered page import")
    const path = statement.source.value
    for (const item of statement.specifiers) {
      const symbol = item.local.name
      if (!directImport(item) || seen.has(symbol)) throw Error("Unregistered page import")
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

export function pageInput(source:Source, sourceType:readonly [string,string] = pageImports[1], ui:string = pageImports[2][1]) {
  return pageDeclaration(source,sourceType,ui).fields
}
