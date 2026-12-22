import ts from "typescript"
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

function hasModifier(node: ts.HasModifiers, kind: ts.SyntaxKind) {
  return Boolean(ts.getModifiers(node)?.some(modifier => modifier.kind === kind))
}

function unwrapParens(expr: ts.Expression): ts.Expression {
  let current = expr
  while (ts.isParenthesizedExpression(current)) current = current.expression
  return current
}

function literalPropertyName(name: ts.PropertyName): string {
  if (ts.isComputedPropertyName(name)) throw Error("Computed property names are not allowed")
  if (!ts.isIdentifier(name) && !ts.isStringLiteral(name)) throw Error("Expected a literal property name")
  if (name.text === "__proto__") throw Error("Forbidden property name")
  return name.text
}

function requireStringLiteral(expr: ts.Expression | undefined, label: string): string {
  if (!expr || !ts.isStringLiteral(expr)) throw Error("Expected a string literal for " + label)
  return expr.text
}

function readSpec(expr: ts.Expression | undefined, structural: ReadonlySet<string>, explicit: boolean): Map<string, ts.Expression> {
  if (!expr || !ts.isObjectLiteralExpression(expr)) throw Error("Expected an object literal specification")
  const seen = new Set<string>()
  const values = new Map<string, ts.Expression>()
  for (const prop of expr.properties) {
    if (explicit && !ts.isPropertyAssignment(prop)) throw Error("Expected explicit literal properties in typed Norn source.")
    if (ts.isSpreadAssignment(prop)) throw Error("Spread properties are not allowed")
    if (ts.isGetAccessorDeclaration(prop) || ts.isSetAccessorDeclaration(prop)) {
      throw Error("Accessor properties are not allowed")
    }
    if (ts.isShorthandPropertyAssignment(prop)) {
      const key = prop.name.text
      if (key === "__proto__") throw Error("Forbidden property name")
      if (seen.has(key)) throw Error("Duplicate property: " + key)
      if (structural.has(key)) throw Error("Property shorthand is not allowed for " + key)
      seen.add(key)
      continue
    }
    if (ts.isMethodDeclaration(prop)) {
      const key = literalPropertyName(prop.name)
      if (seen.has(key)) throw Error("Duplicate property: " + key)
      if (structural.has(key)) throw Error("Method property is not allowed for " + key)
      seen.add(key)
      continue
    }
    if (!ts.isPropertyAssignment(prop) || ("questionToken" in prop && prop.questionToken) ||
        ("exclamationToken" in prop && prop.exclamationToken)) {
      throw Error("Unsupported property declaration")
    }
    const key = literalPropertyName(prop.name)
    if (seen.has(key)) throw Error("Duplicate property: " + key)
    seen.add(key)
    values.set(key, prop.initializer)
  }
  return values
}

function collectBindingNames(name: ts.BindingName, out: string[]) {
  if (ts.isIdentifier(name)) {
    out.push(name.text)
    return
  }
  for (const element of name.elements) {
    if (ts.isOmittedExpression(element)) continue
    collectBindingNames(element.name, out)
  }
}

function collectHoistedVars(node: ts.Node, out: string[]) {
  if (ts.isFunctionLike(node) || ts.isClassLike(node) || ts.isModuleDeclaration(node)) return
  if (ts.isVariableDeclarationList(node) && (node.flags & ts.NodeFlags.BlockScoped) === 0) {
    for (const decl of node.declarations) collectBindingNames(decl.name, out)
  }
  ts.forEachChild(node, child => collectHoistedVars(child, out))
}

function nornCallKind(expr: ts.CallExpression) {
  const callee = unwrapParens(expr.expression)
  if (!ts.isPropertyAccessExpression(callee) && !ts.isElementAccessExpression(callee)) return
  const owner = unwrapParens(callee.expression)
  if (!ts.isIdentifier(owner) || owner.text !== "Norn") return
  const name = ts.isPropertyAccessExpression(callee) ? callee.name : unwrapParens(callee.argumentExpression)
  if (!ts.isStringLiteral(name) && !ts.isIdentifier(name)) return
  const kind=name.text
  if (kind==="domain" || kind==="object" || kind==="action" || kind==="view") return kind
}

function checkScope(scope: ts.Expression|undefined, owner:string, required=false) {
  if (!scope && !required) return
  if (!scope || !ts.isArrayLiteralExpression(scope) || scope.elements.length!==2 ||
      !scope.elements.every((item,i)=>ts.isStringLiteral(item) && item.text===(i===0 ? "org" : "environment")))
    throw Error(owner+" scope must be org and environment.")
}

function parseModule(code:string, work:boolean) {
  if (typeof code !== "string" || code.startsWith("#!")) throw Error("Invalid typed Norn source")
  const file = ts.createSourceFile("domain.norn.ts", code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS)
  const diagnostics = (file as ts.SourceFile & { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics
  if (diagnostics?.length) throw Error("Invalid typed Norn source")

  const bindings = new Map<string, number>()
  const exports = new Map<string, number>()
  let nornImports = 0

  for (const statement of file.statements) {
    if (ts.isImportDeclaration(statement)) {
      const mod = ts.isStringLiteral(statement.moduleSpecifier) ? statement.moduleSpecifier.text : undefined
      const clause = statement.importClause
      if (!clause) continue
      if (clause.name) {
        if (clause.name.text === "Norn") throw Error("Invalid Norn import")
        if (!clause.isTypeOnly) bump(bindings, clause.name.text)
      }
      const named = clause.namedBindings
      if (named && ts.isNamespaceImport(named)) {
        if (named.name.text === "Norn") throw Error("Invalid Norn import")
        if (!clause.isTypeOnly) bump(bindings, named.name.text)
      } else if (named && ts.isNamedImports(named)) {
        for (const element of named.elements) {
          if (element.name.text === "Norn") {
            if (clause.isTypeOnly || element.isTypeOnly || element.propertyName || statement.attributes || mod !== nornModule) {
              throw Error("Invalid Norn import")
            }
            nornImports++
            if (nornImports > 1) throw Error("Duplicate Norn import")
            bump(bindings, "Norn")
          } else if (!clause.isTypeOnly && !element.isTypeOnly) {
            bump(bindings, element.name.text)
          }
        }
      }
      continue
    }
    if (ts.isImportEqualsDeclaration(statement)) {
      if (statement.name.text === "Norn") throw Error("Invalid Norn import")
      if (!statement.isTypeOnly) bump(bindings, statement.name.text)
      continue
    }
    if (ts.isVariableStatement(statement)) {
      const exported = hasModifier(statement, ts.SyntaxKind.ExportKeyword) && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword)
      for (const decl of statement.declarationList.declarations) {
        const names: string[] = []
        collectBindingNames(decl.name, names)
        for (const name of names) {
          if (name === "Norn") throw Error("Shadowed Norn binding")
          bump(bindings, name)
          if (exported) bump(exports, name)
        }
      }
      continue
    }
    if (ts.isFunctionDeclaration(statement) || ts.isClassDeclaration(statement) ||
        ts.isEnumDeclaration(statement) || ts.isModuleDeclaration(statement)) {
      if (statement.name && ts.isIdentifier(statement.name)) {
        const name = statement.name.text
        if (name === "Norn") throw Error("Shadowed Norn binding")
        if (ts.isFunctionDeclaration(statement) && !statement.body && !hasModifier(statement, ts.SyntaxKind.DeclareKeyword)) continue
        bump(bindings,name)
        if (hasModifier(statement,ts.SyntaxKind.ExportKeyword) && !hasModifier(statement,ts.SyntaxKind.DefaultKeyword))
          bump(exports,name)
      }
      continue
    }
    if (ts.isExportDeclaration(statement)) {
      if (!statement.isTypeOnly && statement.exportClause) {
        if (ts.isNamedExports(statement.exportClause)) {
          for (const element of statement.exportClause.elements) {
            if (!element.isTypeOnly) bump(exports, element.name.text)
          }
        } else if (ts.isNamespaceExport(statement.exportClause)) {
          bump(exports, statement.exportClause.name.text)
        }
      }
      continue
    }
    const hoisted: string[] = []
    collectHoistedVars(statement, hoisted)
    for (const name of hoisted) {
      if (name === "Norn") throw Error("Shadowed Norn binding")
      bump(bindings, name)
    }
  }

  if (nornImports !== 1) throw Error("Expected an explicit Norn import")
  const domains = new Map<string,string>()
  const namespaces = new Set<string>()
  const objects = new Map<string,{namespace:string;name:string;exported:boolean}>()
  const names = new Set<string>()
  const views = new Map<string,{id:string;source:string}>()
  const actions = new Set<string>()
  const calls = new Set<ts.CallExpression>()
  for (const statement of file.statements) {
    if (!ts.isVariableStatement(statement)) continue
    const exported = hasModifier(statement,ts.SyntaxKind.ExportKeyword) && !hasModifier(statement,ts.SyntaxKind.DefaultKeyword)
    for (const decl of statement.declarationList.declarations) {
      if (!decl.initializer || !ts.isCallExpression(decl.initializer)) continue
      const kind = nornCallKind(decl.initializer)
      if (!kind || (!work && kind==="action") || !ts.isIdentifier(decl.name)) continue
      if (decl.name.text==="__proto__" || !(statement.declarationList.flags & ts.NodeFlags.Const))
        throw Error("Expected an explicit constant Norn definition.")
      const ident=decl.name.text
      if (bindings.get(ident)!==1 || (exported && exports.get(ident)!==1))
        throw Error("Duplicate or shadowed declaration: "+ident)
      const {args}=memberCall(decl.initializer,"Norn")
      calls.add(decl.initializer)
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
      const namespace=domain && ts.isIdentifier(domain) && domains.get(domain.text)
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
      if (!from || !ts.isIdentifier(from) || !objects.has(from.text)) throw Error("View requires a declared object.")
      if (!segmentPattern.test(id) || key.length>maxViewIdLength || names.has(key))
        throw Error("Invalid or duplicate view: "+key)
      names.add(key)
      if (exported && objects.get(from.text)?.namespace===namespace) views.set(ident,{id:key,source:from.text})
    }
  }
  if (work) {
    function topLevel(node:ts.Node) {
      if (ts.isCallExpression(node) && nornCallKind(node) && !calls.has(node))
        throw Error("Norn declarations must be top-level constants.")
      ts.forEachChild(node,topLevel)
    }
    topLevel(file)
  }
  return {namespaces,objects,actions,views}
}

export function workDeclarations(code:string) {
  const {namespaces,objects,actions}=parseModule(code,true)
  const [namespace]=namespaces
  if (!namespace || namespaces.size!==1) throw Error("Expected a single Norn.domain namespace.")
  return {namespace,objects,actions}
}

export function exportedObjects(code:string):ReadonlyMap<string,string> {
  const found=new Map<string,string>()
  for (const statement of ts.createSourceFile("source.ts",code,ts.ScriptTarget.Latest,true).statements) {
    if (!ts.isVariableStatement(statement) || !hasModifier(statement,ts.SyntaxKind.ExportKeyword)) continue
    for (const {name,initializer} of statement.declarationList.declarations) {
      if (!ts.isIdentifier(name) || !initializer || !ts.isCallExpression(initializer) || nornCallKind(initializer)!=="object") continue
      const spec=initializer.arguments[1]
      if (!spec || !ts.isObjectLiteralExpression(spec)) continue
      const id=spec.properties.find(item=>ts.isPropertyAssignment(item) && item.name.getText()==="name")
      if (id && ts.isPropertyAssignment(id) && ts.isStringLiteral(id.initializer)) found.set(id.initializer.text,name.text)
    }
  }
  return found
}

export function viewExports(code:string, namespace:string, source:string):ReadonlyMap<string,string> {
  const {objects,views}=parseModule(code,false)
  const target=objects.get(source)
  if (!target?.exported || target.namespace!==namespace || target.name!==source)
    throw Error("Missing directly exported Norn.object for source: "+source)
  return new Map([...views].filter(([,v])=>v.source===source).map(([name,v])=>[name,v.id]))
}

export function widgetCall(node: ts.Expression, imports: ReadonlyMap<string, string>): ViewWidget {
  const { name, args } = memberCall(node, "UI")
  if (!isWidgetKind(name)) throw Error("Unsupported view widget: " + name)
  if (args.length !== 2) throw Error("Expected a view reference and literal options")
  const viewArg = args[0]
  const optionsArg = args[1]
  if (!viewArg || !ts.isIdentifier(viewArg) || viewArg.text === "__proto__") {
    throw Error("Expected an imported view identifier")
  }
  const viewId = imports.get(viewArg.text)
  if (typeof viewId !== "string") throw Error("Unknown view import: " + viewArg.text)
  if (!optionsArg || !ts.isObjectLiteralExpression(optionsArg)) {
    throw Error("Expected literal view widget options")
  }

  const raw: Record<string, unknown> = Object.create(null)
  const seen = new Set<string>()

  for (const prop of optionsArg.properties) {
    if (!ts.isPropertyAssignment(prop) || ("questionToken" in prop && prop.questionToken) ||
        ("exclamationToken" in prop && prop.exclamationToken)) {
      throw Error("Expected explicit literal widget options")
    }
    const key = literalPropertyName(prop.name)
    if (seen.has(key)) throw Error("Duplicate view widget option: " + key)
    seen.add(key)

    if (name === "metrics" && key === "columns") {
      if (!ts.isArrayLiteralExpression(prop.initializer)) throw Error("Expected literal metrics columns array")
      const columns: string[] = []
      for (const element of prop.initializer.elements) {
        if (!ts.isStringLiteral(element)) throw Error("Expected string literal column name")
        columns.push(element.text)
      }
      raw[key] = columns
    } else {
      if (!ts.isStringLiteral(prop.initializer)) throw Error("Expected string literal for widget option: " + key)
      raw[key] = prop.initializer.text
    }
  }

  return widgetDefinition(name,viewId,raw)
}
