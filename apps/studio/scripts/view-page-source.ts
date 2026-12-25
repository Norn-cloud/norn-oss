import type { BindingPattern, CallExpression, Expression, ModuleExportName, Node, PropertyKey } from "oxc-parser"
import { directImport, explicitProperty, forEachChild, parseSource, stringLiteral, variables } from "./source-ast.ts"
import { memberCall } from "./page-source.ts"
import { isWidgetKind, widgetDefinition, type ViewWidget } from "../exact/view-widgets.ts"

const segmentPattern = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/
const sourceNamePattern = /^[A-Z][A-Za-z0-9_]{0,63}$/
const maxViewIdLength = 128
const nornModule = "@norn/authoring/v2"
const requiredKeys = {
  domain: new Set(["namespace","scope"]),
  object: new Set(["name","scope"]),
  action: new Set(["id","scope"]),
  view: new Set(["id","from"]),
}

function bump(counts: Map<string, number>, name: string) {
  counts.set(name, (counts.get(name) ?? 0) + 1)
}

function unwrapParens(expr: Expression): Expression {
  let current = expr
  while (current.type === "ParenthesizedExpression" || current.type === "ChainExpression") current = current.expression
  return current
}

function literalPropertyName(key: PropertyKey): string {
  const name = key.type === "Identifier" ? key.name : stringLiteral(key) ? key.value : undefined
  if (name === undefined) throw Error("Expected a literal property name")
  if (name === "__proto__") throw Error("Forbidden property name")
  return name
}

function requireStringLiteral(expr: Expression | undefined, label: string): string {
  if (!stringLiteral(expr)) throw Error("Expected a string literal for " + label)
  return expr.value
}

function readSpec(expr: Expression | undefined, structural: ReadonlySet<string>, explicit: boolean) {
  if (expr?.type !== "ObjectExpression") throw Error("Expected an object literal specification")
  const seen = new Set<string>()
  const values = new Map<string, Expression>()
  for (const prop of expr.properties) {
    if (explicit && !explicitProperty(prop)) throw Error("Expected explicit literal properties in typed Norn source.")
    if (prop.type === "SpreadElement") throw Error("Spread properties are not allowed")
    if (prop.computed) throw Error("Computed property names are not allowed")
    if (prop.kind !== "init") throw Error("Accessor properties are not allowed")
    const key = literalPropertyName(prop.key)
    if (seen.has(key)) throw Error("Duplicate property: " + key)
    seen.add(key)
    if (prop.shorthand || prop.method) {
      if (structural.has(key)) throw Error("Expected an explicit property for " + key)
    } else {
      values.set(key, prop.value)
    }
  }
  return values
}

function collectBindingNames(name: BindingPattern, out: string[]) {
  if (name.type === "Identifier") out.push(name.name)
  else if (name.type === "AssignmentPattern") collectBindingNames(name.left, out)
  else if (name.type === "ObjectPattern") {
    for (const item of name.properties) collectBindingNames(item.type === "RestElement" ? item.argument : item.value, out)
  } else {
    for (const item of name.elements) if (item) collectBindingNames(item.type === "RestElement" ? item.argument : item, out)
  }
}

function collectHoistedVars(node: Node, out: string[]) {
  switch (node.type) {
    case "FunctionExpression":
    case "FunctionDeclaration":
    case "ArrowFunctionExpression":
    case "ClassExpression":
    case "ClassDeclaration":
    case "TSModuleDeclaration":
      return
    case "VariableDeclaration":
      if (node.kind === "var") for (const decl of node.declarations) collectBindingNames(decl.id, out)
  }
  forEachChild(node, child => collectHoistedVars(child, out))
}

function nornCallKind(expr: CallExpression) {
  const callee = unwrapParens(expr.callee)
  if (callee.type !== "MemberExpression") return
  const owner = unwrapParens(callee.object)
  if (owner.type !== "Identifier" || owner.name !== "Norn" || callee.property.type === "PrivateIdentifier") return
  const name = unwrapParens(callee.property)
  const kind = name.type === "Identifier" ? name.name : stringLiteral(name) ? name.value : undefined
  if (kind==="domain" || kind==="object" || kind==="action" || kind==="view") return kind
}

function checkScope(scope: Expression|undefined, owner:string, required=false) {
  if (!scope && !required) return
  if (scope?.type !== "ArrayExpression" || scope.elements.length!==2 ||
      !scope.elements.every((item,i)=>stringLiteral(item) && item.value===(i===0 ? "org" : "environment")))
    throw Error(owner+" scope must be org and environment.")
}

function exportName(name: ModuleExportName) {
  return name.type === "Identifier" ? name.name : name.value
}

function parseModule(code:string, work:boolean) {
  if (typeof code !== "string") throw Error("Invalid typed Norn source")
  const file = parseSource(code, "Invalid typed Norn source")
  const bindings = new Map<string, number>()
  const exports = new Map<string, number>()
  let nornImports = 0

  for (const item of file.body) {
    if (item.type === "ImportDeclaration") {
      for (const specifier of item.specifiers) {
        const name = specifier.local.name
        if (name === "Norn") {
          if (!directImport(specifier) || !file.plainImport(item) || item.source.value !== nornModule)
            throw Error("Invalid Norn import")
          if (++nornImports > 1) throw Error("Duplicate Norn import")
        }
        if (item.importKind !== "type" && (specifier.type !== "ImportSpecifier" || specifier.importKind !== "type"))
          bump(bindings, name)
      }
      continue
    }
    const exported = item.type === "ExportNamedDeclaration"
    if (exported && item.exportKind !== "type") {
      for (const entry of item.specifiers) if (entry.exportKind !== "type") bump(exports, exportName(entry.exported))
    }
    if (item.type === "ExportAllDeclaration" && item.exportKind !== "type" && item.exported)
      bump(exports, exportName(item.exported))
    const statement = exported || item.type === "ExportDefaultDeclaration" ? item.declaration : item
    if (!statement) continue
    const names: string[] = []
    if (statement.type === "TSImportEqualsDeclaration") {
      if (statement.id.name === "Norn") throw Error("Invalid Norn import")
      if (statement.importKind !== "type") names.push(statement.id.name)
    } else if (statement.type === "VariableDeclaration") {
      for (const decl of statement.declarations) collectBindingNames(decl.id, names)
    } else if (statement.type === "FunctionDeclaration" || statement.type === "TSDeclareFunction" ||
        statement.type === "ClassDeclaration" || statement.type === "TSEnumDeclaration" ||
        statement.type === "TSModuleDeclaration") {
      if (statement.id?.type === "Identifier") {
        if (statement.id.name === "Norn") throw Error("Shadowed Norn binding")
        if (statement.type !== "TSDeclareFunction" || statement.declare) names.push(statement.id.name)
      }
    } else {
      collectHoistedVars(statement, names)
    }
    for (const name of names) {
      if (name === "Norn") throw Error("Shadowed Norn binding")
      bump(bindings, name)
      if (exported) bump(exports, name)
    }
  }

  if (nornImports !== 1) throw Error("Expected an explicit Norn import")
  const domains = new Map<string,string>()
  const namespaces = new Set<string>()
  const objects = new Map<string,{namespace:string;name:string;exported:boolean}>()
  const names = new Set<string>()
  const views = new Map<string,{id:string;source:string}>()
  const actions = new Set<string>()
  const calls = new Set<CallExpression>()
  for (const { statement, node } of variables(file)) {
    const exported = statement.type === "ExportNamedDeclaration"
    for (const decl of node.declarations) {
      const init = decl.init?.type === "ChainExpression" ? decl.init.expression : decl.init
      if (init?.type !== "CallExpression") continue
      const kind = nornCallKind(init)
      if (!kind || (!work && kind==="action") || decl.id.type !== "Identifier") continue
      if (decl.id.name==="__proto__" || node.kind !== "const")
        throw Error("Expected an explicit constant Norn definition.")
      const ident=decl.id.name
      if (bindings.get(ident)!==1 || (exported && exports.get(ident)!==1))
        throw Error("Duplicate or shadowed declaration: "+ident)
      const {args}=memberCall(init,"Norn")
      calls.add(init)
      if (args.length!==(kind==="domain" ? 1 : 2)) throw Error("Invalid Norn."+kind+" arguments")
      const spec=readSpec(args.at(-1),requiredKeys[kind],work && kind!=="view")
      if (kind==="domain") {
        const namespace=requireStringLiteral(spec.get("namespace"),"Norn.domain namespace")
        if (!segmentPattern.test(namespace) || namespaces.has(namespace)) throw Error("Invalid or duplicate namespace: "+namespace)
        checkScope(spec.get("scope"),"Domain",work)
        domains.set(ident,namespace)
        namespaces.add(namespace)
        continue
      }
      const domain=args[0]
      const namespace=domain?.type==="Identifier" && domains.get(domain.name)
      if (!namespace) throw Error("Norn."+kind+" must reference the declared domain.")
      if (kind==="object") {
        checkScope(spec.get("scope"),"Object")
        const name=requireStringLiteral(spec.get("name"),"Norn.object name")
        const key=namespace+"."+name
        if (!sourceNamePattern.test(name) || names.has(key)) throw Error("Invalid or duplicate object: "+name)
        objects.set(ident,{namespace,name,exported})
        names.add(key)
        continue
      }
      const id=requireStringLiteral(spec.get("id"),"Norn."+kind+" id")
      if (kind==="action") {
        checkScope(spec.get("scope"),"Action")
        if (!/^[a-z][a-z0-9_]{0,63}$/.test(id) || actions.has(id)) throw Error("Invalid or duplicate action: "+id)
        actions.add(id)
        continue
      }
      const key=namespace+"."+id
      const from=spec.get("from")
      if (from?.type!=="Identifier" || !objects.has(from.name)) throw Error("View requires a declared object.")
      if (!segmentPattern.test(id) || key.length>maxViewIdLength || names.has(key))
        throw Error("Invalid or duplicate view: "+key)
      names.add(key)
      if (exported && objects.get(from.name)?.namespace===namespace) views.set(ident,{id:key,source:from.name})
    }
  }
  if (work) {
    function topLevel(node:Node) {
      if (node.type==="CallExpression" && nornCallKind(node) && !calls.has(node))
        throw Error("Norn declarations must be top-level constants.")
      forEachChild(node,topLevel)
    }
    topLevel(file.program)
  }
  return {namespaces,objects,actions,views}
}

export function workDeclarations(code:string) {
  const {namespaces,objects,actions}=parseModule(code,true)
  const [namespace]=namespaces
  if (!namespace || namespaces.size!==1) throw Error("Expected a single Norn.domain namespace.")
  return {namespace,objects,actions}
}

export function viewExports(code:string, namespace:string, source:string):ReadonlyMap<string,string> {
  const {objects,views}=parseModule(code,false)
  const target=objects.get(source)
  if (!target?.exported || target.namespace!==namespace || target.name!==source)
    throw Error("Missing directly exported Norn.object for source: "+source)
  return new Map([...views].filter(([,v])=>v.source===source).map(([name,v])=>[name,v.id]))
}

export function widgetCall(node: Expression, imports: ReadonlyMap<string, string>): ViewWidget {
  const { name, args } = memberCall(node, "UI")
  if (!isWidgetKind(name)) throw Error("Unsupported view widget: " + name)
  if (args.length !== 2) throw Error("Expected a view reference and literal options")
  const viewArg = args[0]
  const optionsArg = args[1]
  if (viewArg?.type !== "Identifier" || viewArg.name === "__proto__") {
    throw Error("Expected an imported view identifier")
  }
  const viewId = imports.get(viewArg.name)
  if (typeof viewId !== "string") throw Error("Unknown view import: " + viewArg.name)
  if (optionsArg?.type !== "ObjectExpression") {
    throw Error("Expected literal view widget options")
  }

  const raw: Record<string, unknown> = Object.create(null)
  const seen = new Set<string>()

  for (const prop of optionsArg.properties) {
    if (!explicitProperty(prop)) throw Error("Expected explicit literal widget options")
    const key = literalPropertyName(prop.key)
    if (seen.has(key)) throw Error("Duplicate view widget option: " + key)
    seen.add(key)

    if (name === "metrics" && key === "columns") {
      if (prop.value.type !== "ArrayExpression") throw Error("Expected literal metrics columns array")
      const columns: string[] = []
      for (const element of prop.value.elements) {
        if (!stringLiteral(element)) throw Error("Expected string literal column name")
        columns.push(element.value)
      }
      raw[key] = columns
    } else {
      if (!stringLiteral(prop.value)) throw Error("Expected string literal for widget option: " + key)
      raw[key] = prop.value.value
    }
  }

  return widgetDefinition(name,viewId,raw)
}
