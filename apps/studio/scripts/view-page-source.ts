import ts from "typescript"
import { memberCall } from "./page-source.ts"
import { viewWidget, type ViewWidget } from "../exact/view-widgets.ts"

const segmentPattern = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/
const sourceNamePattern = /^[A-Z][A-Za-z0-9_]{0,63}$/
const maxViewIdLength = 128
const nornModule = "@norn/authoring/v2"
const domainStructural = new Set(["namespace"])
const objectStructural = new Set(["name"])
const viewStructural = new Set(["id", "from"])

type WidgetKind = ViewWidget["kind"]

const widgetOptionKeys: ReadonlyMap<WidgetKind, ReadonlySet<string>> = new Map([
  ["metrics", new Set(["columns"])],
  ["chart", new Set(["label", "value", "kind"])],
  ["calendar", new Set(["title", "start", "end", "group"])],
  ["roster", new Set(["title", "start", "end", "group"])],
  ["timeline", new Set(["title", "start", "end", "group"])],
  ["gallery", new Set(["title", "image", "subtitle"])],
])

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

function readSpec(expr: ts.Expression | undefined, structural: ReadonlySet<string>): Map<string, ts.Expression> {
  if (!expr || !ts.isObjectLiteralExpression(expr)) throw Error("Expected an object literal specification")
  const seen = new Set<string>()
  const values = new Map<string, ts.Expression>()
  for (const prop of expr.properties) {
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

function nornCallKind(expr: ts.Expression): "domain" | "object" | "view" | undefined {
  if (!ts.isCallExpression(expr)) return undefined
  const callee = unwrapParens(expr.expression)
  if (ts.isPropertyAccessExpression(callee)) {
    const owner = unwrapParens(callee.expression)
    if (ts.isIdentifier(owner) && owner.text === "Norn" && ts.isIdentifier(callee.name)) {
      const name = callee.name.text
      if (name === "domain" || name === "object" || name === "view") return name
    }
  }
  if (ts.isElementAccessExpression(callee)) {
    const owner = unwrapParens(callee.expression)
    if (ts.isIdentifier(owner) && owner.text === "Norn") {
      const arg = callee.argumentExpression ? unwrapParens(callee.argumentExpression) : undefined
      if (arg && ts.isStringLiteral(arg)) {
        const name = arg.text
        if (name === "domain" || name === "object" || name === "view") return name
      }
    }
  }
  return undefined
}

export function viewExports(code: string, namespace: string, source: string): ReadonlyMap<string, string> {
  if (typeof code !== "string" || code.startsWith("#!")) throw Error("Invalid typed Norn source")
  if (!segmentPattern.test(namespace)) throw Error("Invalid domain namespace")
  if (!sourceNamePattern.test(source)) throw Error("Invalid source object name")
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
    if (ts.isFunctionDeclaration(statement)) {
      if (statement.name) {
        if (statement.name.text === "Norn") throw Error("Shadowed Norn binding")
        if (statement.body || hasModifier(statement, ts.SyntaxKind.DeclareKeyword)) {
          bump(bindings, statement.name.text)
          if (hasModifier(statement, ts.SyntaxKind.ExportKeyword) && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword)) {
            bump(exports, statement.name.text)
          }
        }
      }
      continue
    }
    if (ts.isClassDeclaration(statement)) {
      if (statement.name) {
        if (statement.name.text === "Norn") throw Error("Shadowed Norn binding")
        bump(bindings, statement.name.text)
        if (hasModifier(statement, ts.SyntaxKind.ExportKeyword) && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword)) {
          bump(exports, statement.name.text)
        }
      }
      continue
    }
    if (ts.isEnumDeclaration(statement)) {
      if (statement.name.text === "Norn") throw Error("Shadowed Norn binding")
      bump(bindings, statement.name.text)
      if (hasModifier(statement, ts.SyntaxKind.ExportKeyword) && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword)) {
        bump(exports, statement.name.text)
      }
      continue
    }
    if (ts.isModuleDeclaration(statement)) {
      if (ts.isIdentifier(statement.name)) {
        if (statement.name.text === "Norn") throw Error("Shadowed Norn binding")
        bump(bindings, statement.name.text)
        if (hasModifier(statement, ts.SyntaxKind.ExportKeyword) && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword)) {
          bump(exports, statement.name.text)
        }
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
  const domains = new Map<string, string>()
  const domainsByNamespace = new Map<string, string>()
  const objects = new Map<string, { readonly domainSymbol: string; readonly name: string; readonly exported: boolean }>()
  const objectNamesByDomain = new Map<string, Set<string>>()
  const viewsByDomain = new Map<string, Set<string>>()
  const resolved = new Map<string, string>()

  for (const statement of file.statements) {
    if (!ts.isVariableStatement(statement)) continue
    const isConst = (statement.declarationList.flags & ts.NodeFlags.Const) !== 0
    const isExported = hasModifier(statement, ts.SyntaxKind.ExportKeyword) && !hasModifier(statement, ts.SyntaxKind.DefaultKeyword)
    for (const decl of statement.declarationList.declarations) {
      if (!decl.initializer) continue
      const kind = nornCallKind(decl.initializer)
      if (!kind) continue
      if (!ts.isIdentifier(decl.name)) continue
      const ident = decl.name.text
      if (ident === "__proto__") throw Error("Forbidden declaration identifier")
      if (!isConst) throw Error("Norn." + kind + " declaration must use const")
      if ((bindings.get(ident) ?? 0) !== 1) throw Error("Duplicate or shadowed binding: " + ident)
      if (isExported && (exports.get(ident) ?? 0) !== 1) throw Error("Duplicate export: " + ident)
      const call = memberCall(decl.initializer, "Norn")

      if (kind === "domain") {
        if (call.args.length !== 1) throw Error("Expected Norn.domain({...})")
        const spec = readSpec(call.args[0], domainStructural)
        const ns = requireStringLiteral(spec.get("namespace"), "Norn.domain namespace")
        if (!segmentPattern.test(ns)) throw Error("Invalid domain namespace: " + ns)
        if (domainsByNamespace.has(ns)) throw Error("Duplicate Norn.domain for namespace: " + ns)
        domains.set(ident, ns)
        domainsByNamespace.set(ns, ident)
      } else if (kind === "object") {
        if (call.args.length !== 2) throw Error("Expected Norn.object(domain, {...})")
        const domainArg = call.args[0]
        if (!domainArg || !ts.isIdentifier(domainArg) || !domains.has(domainArg.text)) {
          throw Error("Norn.object must reference a declared Norn.domain const")
        }
        const domainSymbol = domainArg.text
        const spec = readSpec(call.args[1], objectStructural)
        const objName = requireStringLiteral(spec.get("name"), "Norn.object name")
        if (!sourceNamePattern.test(objName)) throw Error("Invalid Norn.object name: " + objName)
        let domainObjects = objectNamesByDomain.get(domainSymbol)
        if (!domainObjects) {
          domainObjects = new Set()
          objectNamesByDomain.set(domainSymbol, domainObjects)
        }
        if (domainObjects.has(objName)) throw Error("Duplicate Norn.object name: " + objName)
        domainObjects.add(objName)
        objects.set(ident, { domainSymbol, name: objName, exported: isExported })
      } else {
        if (call.args.length !== 2) throw Error("Expected Norn.view(domain, {...})")
        const domainArg = call.args[0]
        if (!domainArg || !ts.isIdentifier(domainArg) || !domains.has(domainArg.text)) {
          throw Error("Norn.view must reference a declared Norn.domain const")
        }
        const domainSymbol = domainArg.text
        const domainNs = domains.get(domainSymbol)!
        const spec = readSpec(call.args[1], viewStructural)
        const id = requireStringLiteral(spec.get("id"), "Norn.view id")
        if (!segmentPattern.test(id)) throw Error("Invalid Norn.view id: " + id)
        const qualifiedId = domainNs + "." + id
        if (qualifiedId.length > maxViewIdLength) throw Error("View id exceeds maximum length: " + qualifiedId)
        const fromExpr = spec.get("from")
        if (!fromExpr || !ts.isIdentifier(fromExpr)) {
          throw Error("Norn.view from must reference a declared Norn.object const")
        }
        const fromObject = objects.get(fromExpr.text)
        if (!fromObject) throw Error("Norn.view references undeclared or aliased object: " + fromExpr.text)
        let domainViews = viewsByDomain.get(domainSymbol)
        if (!domainViews) {
          domainViews = new Set()
          viewsByDomain.set(domainSymbol, domainViews)
        }
        if (domainViews.has(id)) throw Error("Duplicate Norn.view id: " + qualifiedId)
        domainViews.add(id)
        if (isExported && domainNs === namespace && fromObject.domainSymbol === domainSymbol &&
            fromExpr.text === source && fromObject.name === source && fromObject.exported) {
          resolved.set(ident, qualifiedId)
        }
      }
    }
  }

  const targetDomain = domainsByNamespace.get(namespace)
  if (!targetDomain) throw Error("Missing Norn.domain for namespace: " + namespace)
  const targetObject = objects.get(source)
  if (!targetObject || !targetObject.exported || targetObject.domainSymbol !== targetDomain || targetObject.name !== source) {
    throw Error("Missing directly exported Norn.object for source: " + source)
  }
  return resolved
}

export function widgetCall(node: ts.Expression, imports: ReadonlyMap<string, string>): ViewWidget {
  const { name, args } = memberCall(node, "UI")
  const allowedKeys = widgetOptionKeys.get(name as WidgetKind)
  if (!allowedKeys) throw Error("Unsupported view widget: " + name)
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
  raw.kind = name
  raw.view = viewId
  const seen = new Set<string>()

  for (const prop of optionsArg.properties) {
    if (!ts.isPropertyAssignment(prop) || ("questionToken" in prop && prop.questionToken) ||
        ("exclamationToken" in prop && prop.exclamationToken)) {
      throw Error("Expected explicit literal widget options")
    }
    const key = literalPropertyName(prop.name)
    if ((key === "kind" && name !== "chart") || key === "view") throw Error("Cannot override widget " + key)
    if (!allowedKeys.has(key)) throw Error("Unexpected view widget option: " + key)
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
      raw[key === "kind" ? "chartKind" : key] = prop.initializer.text
    }
  }

  return viewWidget(raw)
}
