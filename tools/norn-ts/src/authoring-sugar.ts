import { Data, Result } from "effect"
/** Expand authoring-only syntax into the closed native profile. Source is never executed. */
import * as ts from "tsrs/ast"
import type { Diagnostic } from "./native-compiler.ts"

const domains = new Set(["domain", "defaults"])
const linkCardinality = {
  belongsTo: { to: "one", from: "many", required: true },
  hasMany: { to: "many", from: "one", required: false },
  hasOne: { to: "one", from: "one", required: false },
} as const
const objectTypes = new Set(["type", "observation", "economicEvent", "commitment", "resource", "agent"])
const domainMethods = new Set([
  ...objectTypes, "extendType", "interfaceType", "action", "access", "upsertAction", "transitionAction",
  "ontologyPack", "sourceSchema", "connector", "mapping",
])
const directMethods = new Set([...objectTypes, "extendType", "action", "upsertAction", "transitionAction", "sourceSchema", "ontologyPack", "metricId", "access", "connector"])
const schemaFieldTypes = new Set(["string", "text", "integer", "decimal", "boolean", "date", "datetime", "time", "duration", "json", "binary", "reference", "unknown"])
const print = JSON.stringify
const asText = (values: Members) => Array.from(values, ([name, value]) => [name, value.getText()] as [string, string])

type Members = Map<string, ts.Expression>
type Definition = { call: ts.CallExpression; method: string; defaults?: Members }
type Edit = { start: number; end: number; text: string }
export type Lowered = { text: string; spans: { start: number; end: number; original: Edit }[] }
export interface ExpandedSource {
  readonly text: string
  originalPosition(position: { line: number; column: number }): { line: number; column: number }
}

export class AuthoringSyntaxError extends Data.TaggedError("AuthoringSyntaxError")<{ message: string }> {
  readonly diagnostic: Diagnostic
  constructor(node: ts.Node, message: string) {
    super({ message })
    const source = node.getSourceFile()
    const position = (offset: number) => {
      const { line, character } = source.getLineAndCharacterOfPosition(offset)
      return { line: line + 1, column: character + 1 }
    }
    this.diagnostic = { code: "NORN-FLOW-LITERAL", start: position(node.getStart()), end: position(node.end), construct: "authoring shorthand", message }
  }
}

function refuse(node: ts.Node, message: string): never {
  return Result.getOrThrowWith(Result.gen(function* () {
    return yield* Result.fail(new AuthoringSyntaxError(node, message))
  }), error => error)
}

function unwrap(node: ts.Expression): ts.Expression {
  while (ts.isParenthesizedExpression(node) || ts.isAsExpression(node) && node.type.getText() === "const") node = node.expression
  return node
}

function key(node: ts.PropertyName): string {
  if (ts.isIdentifier(node) || ts.isStringLiteral(node)) return node.text
  return refuse(node, "Use an identifier or quoted name in this authoring record")
}

function literal(node: ts.Expression): string {
  if (ts.isStringLiteral(node)) return node.text
  return refuse(node, "Use a string literal here")
}

function record(node: ts.Expression): Members {
  node = unwrap(node)
  if (!ts.isObjectLiteralExpression(node)) return refuse(node, "Use a static object literal here")
  const members: Members = new Map()
  for (const property of node.properties) {
    if (!ts.isPropertyAssignment(property) && !ts.isShorthandPropertyAssignment(property)) {
      refuse(property, "Use named properties here. Spreads, methods, and computed names cannot be lowered")
    }
    if (ts.isShorthandPropertyAssignment(property) && property.objectAssignmentInitializer) {
      refuse(property, "Use a plain constant reference here")
    }
    const name = key(property.name)
    if (members.has(name)) refuse(property, `Duplicate authoring property ${print(name)}`)
    members.set(name, ts.isPropertyAssignment(property) ? property.initializer :
      ts.isIdentifier(property.name) ? property.name : refuse(property, "Use a plain constant reference here"))
  }
  return members
}

function array(node: ts.Expression): readonly ts.Expression[] {
  node = unwrap(node)
  if (!ts.isArrayLiteralExpression(node) || node.elements.some((entry) => ts.isSpreadElement(entry) || ts.isOmittedExpression(entry))) {
    return refuse(node, "Use an array of explicit entries here")
  }
  return node.elements
}

function needed(members: Members, name: string, node: ts.Node): ts.Expression {
  return members.get(name) ?? refuse(node, `Declare ${name} here`)
}

function render(members: Iterable<[string, string]>): string {
  return `{${Array.from(members, ([name, value]) => `${print(name)}: ${value}`).join(", ")}}`
}

export function lowerAuthoring(source: ts.SourceFile, text: string): Lowered | undefined {
  const intrinsic = new Set<string>()
  const schema = new Set<string>()
  const constants = new Map<string, ts.VariableDeclaration>()
  const scoped = new Map<string, Members>()
  const edits: Edit[] = []

  for (const statement of source.statements) {
    if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)) {
      const imports = statement.importClause?.namedBindings
      if (imports && ts.isNamedImports(imports)) for (const binding of imports.elements) {
        if (binding.isTypeOnly || statement.importClause?.phaseModifier === ts.SyntaxKind.TypeKeyword) continue
        const original = (binding.propertyName ?? binding.name).text
        if (statement.moduleSpecifier.text === "@norn/authoring" && original === "Norn") intrinsic.add(binding.name.text)
        if (statement.moduleSpecifier.text === "effect" && original === "Schema") schema.add(binding.name.text)
      }
      if (imports && ts.isNamespaceImport(imports) && statement.moduleSpecifier.text === "effect/Schema" && statement.importClause?.phaseModifier !== ts.SyntaxKind.TypeKeyword) {
        schema.add(imports.name.text)
      }
    }
    if (ts.isVariableStatement(statement) && statement.declarationList.flags & ts.NodeFlags.Const) {
      for (const declaration of statement.declarationList.declarations) {
        if (ts.isIdentifier(declaration.name) && declaration.initializer) constants.set(declaration.name.text, declaration)
      }
    }
  }

  const replace = (node: ts.Node, replacement: string) => {
    const start = node.getStart()
    const lines = text.slice(start, node.end).match(/\n/g)?.length ?? 0
    edits.push({ start, end: node.end, text: replacement + "\n".repeat(Math.max(0, lines - (replacement.match(/\n/g)?.length ?? 0))) })
  }
  const declaration = (expr: ts.Expression): ts.Expression => {
    const visited = new Set<ts.Node>()
    expr = unwrap(expr)
    while (ts.isIdentifier(expr)) {
      const value = constants.get(expr.text)?.initializer
      if (!value || visited.has(value)) return expr
      visited.add(value)
      expr = unwrap(value)
    }
    return expr
  }
  const callOf = (expr: ts.Expression): Definition | undefined => {
    expr = unwrap(expr)
    if (!ts.isCallExpression(expr) || !ts.isPropertyAccessExpression(expr.expression) || expr.questionDotToken) return
    const { expression: owner, name, questionDotToken } = expr.expression
    if (!ts.isIdentifier(owner) || questionDotToken) return
    const defaults = scoped.get(owner.text)
    if (intrinsic.has(owner.text)) return { call: expr, method: name.text }
    if (defaults && domainMethods.has(name.text)) return { call: expr, method: name.text, defaults }
    return undefined
  }
  const args = (call: ts.CallExpression, min: number, max = min) => {
    if (call.arguments.length < min || call.arguments.length > max || call.arguments.some(ts.isSpreadElement)) {
      refuse(call, "Supply the documented arguments directly")
    }
    return call.arguments
  }
  const accessReference = (value: ts.ArrowFunction): ts.Identifier => {
    const body = unwrap(value.body as ts.Expression)
    if (value.parameters.length || value.typeParameters || value.modifiers?.length || !ts.isIdentifier(body)) {
      return refuse(value, "Use () => PolicyName for a lazy access reference")
    }
    return body
  }

  function accessRef(input: ts.Expression): string {
    const value = unwrap(input)
    if (!ts.isArrowFunction(value)) return input.getText()
    const ref = accessReference(value)
    // An imported policy can use the native direct-reference path. A local
    // policy may mention this action, so emit its pin without a forward use.
    if (!constants.has(ref.text)) return ref.getText()
    const target = callOf(declaration(ref))
    if (target?.method !== "access") return refuse(ref, "Reference a named Norn.access policy")
    const policy = record(declaration(args(target.call, 1)[0]!))
    const id = literal(declaration(needed(policy, "id", ref)))
    const version = literal(declaration(policy.get("version") ?? needed(target.defaults ?? new Map(), "version", ref)))
    return render([["artifactId", print(id + ".policy")], ["version", print(version)]])
  }

  for (const binding of constants.values()) {
    const definition = callOf(binding.initializer!)
    if (!definition || !domains.has(definition.method)) continue
    const defaults = record(args(definition.call, 1)[0]!)
    for (const [name, value] of defaults) {
      if (name === "access") {
        const reference = unwrap(value)
        if (ts.isArrowFunction(reference)) accessReference(reference)
        else if (ts.isObjectLiteralExpression(reference)) {
          for (const [member, expression] of record(reference)) {
            if (member !== "artifactId" && member !== "version") refuse(expression, "A policy pin names artifactId and optionally version")
            literal(declaration(expression))
          }
        } else if (!ts.isIdentifier(reference)) {
          refuse(reference, "Use a policy reference, () => PolicyName, or a pinned policy artifact")
        }
      } else if (name === "version") literal(declaration(value))
      else if (name === "scope") array(declaration(value)).forEach((item) => literal(declaration(item)))
      else refuse(value, `Unknown domain default ${print(name)}`)
    }
    const statement = binding.parent.parent
    if (!ts.isVariableDeclarationList(binding.parent) || !ts.isVariableStatement(statement) || statement.modifiers?.length || binding.parent.declarations.length !== 1 || binding.type) {
      refuse(binding, "Declare a domain as a standalone, module-local const")
    }
    scoped.set(binding.name.getText(), defaults)
    replace(statement, "")
  }

  function struct(properties: ts.Expression): { factory: string; fields: Members } {
    const value = declaration(properties)
    if (!ts.isCallExpression(value) || !ts.isPropertyAccessExpression(value.expression) || value.expression.name.text !== "Struct" ||
      !ts.isIdentifier(value.expression.expression) || !schema.has(value.expression.expression.text)) {
      return refuse(properties, "Inference requires a local Schema.Struct. Supply explicit input, output, and objectIdField for other schemas")
    }
    return { factory: value.expression.getText(), fields: record(declaration(args(value, 1)[0]!)) }
  }

  function authoredLink(expr: ts.Expression): string {
    const definition = callOf(declaration(expr))
    if (!definition || !Object.hasOwn(linkCardinality, definition.method)) return expr.getText()
    const [target, options] = args(definition.call, 1, 2)
    const opts = options ? record(declaration(options)) : new Map()
    const cardinality = linkCardinality[definition.method as keyof typeof linkCardinality]
    const namedTarget = ts.isStringLiteral(target!) ? target.text : target!.getText()
    if (!opts.has("id") && !/^(?:\w+\.)*[a-z]\w*$/i.test(namedTarget)) {
      refuse(target!, "Give the link an explicit id for this target")
    }
    const fallback = namedTarget.split(".").at(-1)!.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase()
    const required = opts.get("required")?.getText() ?? String(cardinality.required)
    const id = opts.get("id")?.getText() ?? print(fallback)
    opts.delete("id")
    opts.delete("required")
    for (const [name, value] of opts) {
      if (!["description", "acyclic", "inverse"].includes(name)) refuse(value, `Unknown link option ${print(name)}`)
    }
    return render([["id", id], ["target", target!.getText()], ["cardinality", `{to: "${cardinality.to}", from: "${cardinality.from}", required: ${required}}`],
      ...Array.from(opts, ([name, value]) => [name, value.getText()] as [string, string])])
  }

  function identity(meta: Members, fields: Members, scoped: boolean): string[] {
    const keys = meta.get("identity")
    if (!keys) return scoped && fields.has("id") ? ["id"] : []
    const entries = array(declaration(keys)).map(declaration)
    if (entries.every(ts.isStringLiteral)) return entries.map(literal)
    const primary = entries.map(record).find((entry) => {
      const name = entry.get("name")
      return name && literal(declaration(name)) === "primary"
    })
    const properties = primary?.get("properties")
    return properties ? array(declaration(properties)).map((item) => literal(declaration(item))) : []
  }

  function transition(target: Members, meta: Members, node: ts.Node): { lifecycle: string; event: string } {
    const property = meta.get("lifecycle")
    const event = meta.get("transition")
    const from = meta.get("from")
    const to = meta.get("to")
    if (Boolean(from) !== Boolean(to)) refuse(node, "Declare both from and to when selecting a transition by states")
    const lifecycle = property && literal(declaration(property))
    const explicit = event && literal(declaration(event))
    if (lifecycle && explicit && !from) return { lifecycle, event: explicit }
    const items = target.get("lifecycles")
    const matches: { lifecycle: string; event: string }[] = []
    const add = (name: string, eventId: string, states: string[], next: string) => {
      if (explicit && explicit !== eventId) return
      if (from && !states.includes(literal(declaration(from)))) return
      if (to && next !== literal(declaration(to))) return
      matches.push({ lifecycle: name, event: eventId })
    }
    for (const entry of items ? array(declaration(items)) : []) {
      const machine = record(declaration(entry))
      const name = literal(declaration(needed(machine, "property", entry)))
      if (lifecycle && name !== lifecycle) continue
      const transitions = machine.get("transitions")
      if (transitions) for (const item of array(declaration(transitions))) {
        const entry = record(declaration(item))
        add(name, literal(declaration(needed(entry, "id", item))),
          array(declaration(needed(entry, "from", item))).map((value) => literal(declaration(value))),
          literal(declaration(needed(entry, "to", item))))
      }
      const states = machine.get("states")
      if (states) for (const [state, body] of record(declaration(states))) {
        const on = record(declaration(body)).get("on")
        if (on) for (const [event, move] of record(declaration(on))) {
          const value = declaration(move)
          add(name, event, [state], ts.isStringLiteral(value) ? value.text : literal(declaration(needed(record(value), "to", value))))
        }
      }
    }
    const distinct = new Map(matches.map((match) => [`${match.lifecycle}: ${match.event}`, match]))
    if (distinct.size !== 1) refuse(node, "Select a unique lifecycle transition with from/to or transition and lifecycle")
    return distinct.values().next().value!
  }

  function accessRule(expr: ts.Expression): string {
    const rule = callOf(declaration(expr))
    if (rule?.method !== "accessRule") return expr.getText()
    const [target, spec] = args(rule.call, 2)
    const members = record(declaration(spec!))
    if (members.has("resourceType")) refuse(spec!, "Pass the resource as the first argument to Norn.accessRule")
    const conditions = members.get("allOf")
    const roles = members.get("roles")
    const where = members.get("where")
    const allOf = conditions ? array(declaration(conditions)).map((item) => item.getText()) : []
    if (roles) allOf.push(`{role: {anyOf: ${roles.getText()}}}`)
    if (where) allOf.push(...accessComparisons(declaration(where)))
    for (const name of ["allOf", "roles", "where"]) members.delete(name)
    return render([...asText(members), ["resourceType", target!.getText()], ["allOf", `[${allOf.join(", ")}]`]])
  }

  function expandFeeds(meta: Members, feeds: ts.Expression, update: (name: string, value: string) => void) {
    if (meta.has("resources") || meta.has("poll")) refuse(feeds, "Declare resources and poll together in feeds")
    const settings = meta.get("pull")
    const pull = settings && record(declaration(settings))
    if (pull?.has("feeds")) refuse(settings!, "Put the pull feed on the corresponding resource")
    const resources: string[] = []
    const polls: string[] = []
    const pulls: string[] = []
    for (const value of array(declaration(feeds))) {
      const feed = record(declaration(value))
      for (const [name, expr] of feed) {
        if (!["resource", "recordKeyPath", "fanout", "pull"].includes(name)) refuse(expr, `Unknown connector feed option ${print(name)}`)
      }
      const resource = needed(feed, "resource", value)
      const config = record(declaration(resource))
      const id = needed(config, "resourceId", resource)
      const keyPath = feed.get("recordKeyPath")
      const fanout = feed.get("fanout")
      resources.push(resource.getText())
      polls.push(render([["resourceId", id.getText()], ...(keyPath ? [["recordKeyPath", keyPath.getText()] as [string, string]] : []),
        ...(fanout ? [["fanout", fanout.getText()] as [string, string]] : [])]))
      const input = feed.get("pull")
      if (!input) continue
      if (!pull) refuse(input, "Declare the connector pull source and pipeline")
      if (!keyPath) refuse(input, "Declare recordKeyPath for this pull feed")
      const options = record(declaration(input))
      const request = options.get("request")
      const requestOptions = request ? record(declaration(request)) : new Map()
      for (const [name, value] of requestOptions) {
        if (name !== "query" && name !== "headers") refuse(value, "A compact pull request accepts query and headers. Its method and path come from the resource")
      }
      if (options.has("itemsPath") || options.has("idPath")) refuse(input, "Use the resource itemsPath and the feed recordKeyPath")
      options.delete("request")
      pulls.push(render([...asText(options),
        ["itemsPath", needed(config, "itemsPath", resource).getText()], ["idPath", keyPath.getText()],
        ["request", render([...asText(requestOptions),
          ["method", config.get("method")?.getText() ?? '"GET"'], ["path", needed(config, "endpoint", resource).getText()]])],
      ]))
    }
    update("resources", `[${resources.join(", ")}]`)
    update("poll", `{feeds: [${polls.join(", ")}]}`)
    if (pull) update("pull", render([...asText(pull), ["feeds", `[${pulls.join(", ")}]`]]))
  }

  function definition(def: Definition): string | undefined {
    const { call, defaults, method } = def
    const action = method === "upsertAction" || method === "transitionAction"
    const isExtend = method === "extendType"
    const isTransition = method === "transitionAction"
    const [first, second] = action || isExtend ? args(call, 2) : [call.arguments[0], undefined]
    if (!first) return
    const original = declaration(action || isExtend ? second! : first)
    if (!ts.isObjectLiteralExpression(original)) {
      if (defaults || action) refuse(original, "Use a static record for builder options")
      return
    }
    // Legacy calls travel unchanged even when their module contains new syntax.
    if (!defaults && !action) {
      const probe = (name: string) => original.properties.find((member): member is ts.PropertyAssignment =>
        ts.isPropertyAssignment(member) && (ts.isIdentifier(member.name) || ts.isStringLiteral(member.name)) && member.name.text === name)?.initializer
      const value = probe(method === "ontologyPack" ? "terms" : method === "sourceSchema" ? "datasets" : method === "action" ? "access" : "links")
      const raw = value && declaration(value)
      if (method === "connector" && !probe("feeds")) return
      if (method === "access") {
        const rules = probe("rules")
        const list = rules && declaration(rules)
        if (!list || !ts.isArrayLiteralExpression(list) || !list.elements.some((entry) => callOf(declaration(entry))?.method === "accessRule")) return
      }
      if (method === "action" && (!raw || !ts.isArrowFunction(raw))) return
      if (method === "sourceSchema" && (!raw || !ts.isObjectLiteralExpression(raw))) return
      if ((objectTypes.has(method) || isExtend) && (!raw || !ts.isArrayLiteralExpression(raw) ||
        !raw.elements.some((entry) => Object.hasOwn(linkCardinality, callOf(declaration(entry))?.method ?? "")))) return
      if (method === "ontologyPack" && (!raw || !ts.isArrayLiteralExpression(raw) || !raw.elements.some((entry) => {
        const term = declaration(entry)
        return ts.isObjectLiteralExpression(term) && !term.properties.some((member) =>
          !ts.isSpreadAssignment(member) && (ts.isIdentifier(member.name) || ts.isStringLiteral(member.name)) && member.name.text === "semanticAuthority")
      }))) return
    }
    const meta = record(original)
    const props = new Map(asText(meta))
    let changed = !!defaults || action
    const update = (name: string, text: string) => { props.set(name, text); changed = true }
    if (defaults?.has("version") && !props.has("version")) update("version", defaults.get("version")!.getText())
    if (method === "action" || action) {
      if (!props.has("scopeRequired") && defaults?.has("scope")) update("scopeRequired", defaults.get("scope")!.getText())
      const access = meta.get("access") ?? defaults?.get("access")
      if (access) {
        const reference = accessRef(access)
        if (!meta.has("access") || reference !== access.getText()) update("access", reference)
      }
    }
    if (objectTypes.has(method) || isExtend) {
      const links = meta.get("links")
      if (links && /\b(?:belongsTo|hasMany|hasOne)\b/.test(text)) {
        const raw = declaration(links)
        if (ts.isArrayLiteralExpression(raw) && raw.elements.some((entry) => Object.hasOwn(linkCardinality, callOf(declaration(entry))?.method ?? ""))) {
          update("links", `[${array(raw).map(authoredLink).join(", ")}]`)
        }
      }
      if (objectTypes.has(method) && defaults && !meta.has("identity")) {
        const properties = meta.get("properties")
        const value = properties && declaration(properties)
        if (value && ts.isCallExpression(value) && ts.isPropertyAccessExpression(value.expression) && value.expression.name.text === "Struct" &&
          struct(properties!).fields.has("id")) update("identity", '["id"]')
      }
    }
    if (action) {
      const target = callOf(declaration(first))
      const targetMeta = target && objectTypes.has(target.method) ? record(declaration(args(target.call, 1)[0]!)) : new Map()
      const targetProperties = targetMeta.get("properties")
      const field = meta.get("objectIdField")
      let inferred: ReturnType<typeof struct> | undefined
      const shape = () => inferred ??= struct(targetProperties ?? refuse(first, "Use a local Norn type, or supply explicit action schemas and objectIdField"))
      const ids = field ? [literal(declaration(field))] : identity(targetMeta, shape().fields, !!target?.defaults)
      if (ids.length !== 1) refuse(first, "Use a single primary identity or supply objectIdField explicitly")
      const id = ids[0]!
      const project = (fields: Iterable<[string, ts.Expression]>) => `${shape().factory}(${render(Array.from(fields, ([name, value]) => [name, value.getText()]))})`
      const keySchema = () => project([[id, needed(shape().fields, id, first)]])
      const pick = meta.get("pick")
      const omit = meta.get("omit")
      if ((pick && omit) || ((pick || omit) && meta.has("input"))) refuse(call, "Choose one input override: input, pick, or omit")
      if (!meta.has("input")) {
        const selection = pick ?? omit
        if (selection) {
          const keys = array(declaration(selection)).map((item) => literal(declaration(item)))
          if (new Set(keys).size !== keys.length) refuse(selection, "List each selected field once")
          for (const name of keys) needed(shape().fields, name, selection)
          if (pick && !keys.includes(id) || omit && keys.includes(id)) refuse(selection, `Include identity field ${print(id)} in the action input`)
          update("input", project([...shape().fields].filter(([name]) => keys.includes(name) === !!pick)))
        } else update("input", isTransition ? keySchema() : (targetProperties ?? refuse(first, "Supply an input schema")).getText())
      }
      if (!meta.has("output")) update("output", keySchema())
      if (meta.has("effect")) refuse(call, "Use Norn.action to declare a separate effect")
      const effect = new Map([["type", first.getText()], ["objectIdField", print(id)]])
      if (isTransition) {
        const selected = transition(targetMeta, meta, call)
        effect.set("kind", '"fire_transition"')
        effect.set("lifecycle", print(selected.lifecycle))
        effect.set("transition", print(selected.event))
        for (const name of ["acceptReceipt", "setFields"]) {
          if (props.has(name)) effect.set(name, props.get(name)!)
          props.delete(name)
        }
        const read = meta.get("read")
        if (read && ![ts.SyntaxKind.TrueKeyword, ts.SyntaxKind.FalseKeyword].includes(declaration(read).kind)) {
          refuse(read, "Use a boolean literal for read")
        }
        if (!props.has("slice") && (!read || declaration(read).kind === ts.SyntaxKind.TrueKeyword)) {
          update("slice", `[{name: "target", type: ${first.getText()}, key: {input: ${print(id)}}}]`)
        }
        for (const name of ["from", "to", "lifecycle", "transition", "read"]) props.delete(name)
      } else {
        effect.set("kind", '"upsert_input_object"')
        if (props.has("writeMode")) effect.set("writeMode", props.get("writeMode")!)
        props.delete("writeMode")
      }
      for (const name of ["objectIdField", "pick", "omit"]) props.delete(name)
      update("effect", render(effect))
    }
    const terms = meta.get("terms")
    if (method === "ontologyPack" && terms) {
      const raw = declaration(terms)
      if (ts.isArrayLiteralExpression(raw)) {
        const entries = raw.elements.map((entry) => {
          const term = record(declaration(entry))
          if (term.has("semanticAuthority")) return entry.getText()
          changed = true
          return render([...asText(term),
            ["semanticAuthority", '"semantic_only"']])
        })
        if (changed) update("terms", `[${entries.join(", ")}]`)
      }
    }
    const datasets = meta.get("datasets")
    if (method === "sourceSchema" && datasets && ts.isObjectLiteralExpression(declaration(datasets))) {
      if (meta.has("fields")) refuse(datasets, "Put fields in each compact dataset")
      const declared: string[] = []
      const fields: object[] = []
      for (const [id, dataset] of record(declaration(datasets))) {
        const data = record(declaration(dataset))
        const names = record(declaration(needed(data, "fields", dataset)))
        data.delete("fields")
        if (data.has("id")) refuse(dataset, "The dataset name is its id")
        const metadata = new Map([["id", print(id)], ["nativeName", print(id)], ["kind", '"table"']])
        for (const [name, value] of asText(data)) metadata.set(name, value)
        declared.push(render(metadata))
        let ordinal = 0
        for (const [name, input] of names) {
          const field = literal(declaration(input))
          const required = !field.endsWith("?")
          const type = required ? field : field.slice(0, -1)
          if (!schemaFieldTypes.has(type)) refuse(input, `Unknown source field type ${print(type)}`)
          fields.push({ dataset: id, name, ordinal: ordinal++, nativeType: type, typeCandidate: { type, origin: "declared" }, required })
        }
      }
      update("datasets", `[${declared.join(", ")}]`)
      update("fields", print(fields))
    }
    if (method === "access") {
      const rules = meta.get("rules")
      const raw = rules && declaration(rules)
      if (raw && ts.isArrayLiteralExpression(raw) && raw.elements.some((entry) => callOf(declaration(entry))?.method === "accessRule")) {
        update("rules", `[${array(raw).map(accessRule).join(", ")}]`)
      }
    }
    const feeds = meta.get("feeds")
    if (method === "connector" && feeds) {
      props.delete("feeds")
      expandFeeds(meta, feeds, update)
    }
    if (method === "metricId") for (const name of ["property", "time"]) {
      const value = meta.get(name)
      const lambda = value && unwrap(value)
      if (!lambda || !ts.isArrowFunction(lambda)) continue
      update(name, print(selectProperty(lambda)))
    }
    if (!changed) return
    const owner = defaults ? intrinsic.values().next().value! : (call.expression as ts.PropertyAccessExpression).expression.getText()
    if (isExtend) return `${owner}.extendType(${first.getText()}, ${render(props)})`
    return `${owner}.${action ? "action" : method}(${render(props)})`
  }

  function visitCalls(node: ts.Node) {
    if (ts.isArrowFunction(node) || ts.isFunctionExpression(node) || ts.isFunctionDeclaration(node)) return
    if (ts.isCallExpression(node)) {
      const def = callOf(node)
      if (def?.method === "metricId") {
        const expanded = definition(def)
        if (expanded) replace(node, expanded)
        return
      }
    }
    node.forEachChild(visitCalls)
  }
  for (const binding of constants.values()) {
    const def = callOf(binding.initializer!)
    if (!def || domains.has(def.method)) continue
    if (def.method === "accessRule") {
      replace(def.call, accessRule(def.call))
      continue
    }
    if (Object.hasOwn(linkCardinality, def.method)) {
      replace(def.call, authoredLink(def.call))
      continue
    }
    const expanded = def.defaults || directMethods.has(def.method) ? definition(def) : undefined
    if (expanded) replace(def.call, expanded)
    else visitCalls(binding.initializer!)
  }
  if (!edits.length) return
  edits.sort((a, b) => a.start - b.start)
  let result = ""
  let cursor = 0
  const spans: { start: number; end: number; original: Edit }[] = []
  for (const edit of edits) {
    result += text.slice(cursor, edit.start)
    spans.push({ start: result.length, end: result.length + edit.text.length, original: edit })
    result += edit.text
    cursor = edit.end
  }
  result += text.slice(cursor)
  return { text: result, spans }
}

export function mapExpansion(text: string, { text: result, spans }: Lowered): ExpandedSource {
  const output = ts.computeLineStarts(result)
  const input = ts.computeLineStarts(text)
  return {
    text: result,
    originalPosition({ line, column }) {
      const lineStart = output[line - 1]
      if (lineStart === undefined) return { line, column }
      const generated = lineStart + column - 1
      let original = generated
      for (const span of spans) {
        if (generated < span.start) break
        if (generated < span.end) { original = span.original.start; break }
        original = generated + span.original.end - span.end
      }
      original = Math.min(original, text.length)
      let low = 0, high = input.length
      while (low + 1 < high) {
        const middle = (low + high) >>> 1
        if (input[middle]! <= original) low = middle
        else high = middle
      }
      return { line: low + 1, column: original - input[low]! + 1 }
    },
  }
}

function accessComparisons(value: ts.Expression): string[] {
  if (!ts.isArrowFunction(value) || value.modifiers?.length || value.typeParameters || value.parameters.length !== 2 ||
      value.parameters.some((param) => !ts.isIdentifier(param.name) || param.initializer || param.dotDotDotToken) || ts.isBlock(value.body)) {
    return refuse(value, "Use (resource, principal) => resource.field === principal.id in an access rule")
  }
  const [resource, principal] = value.parameters.map((param) => param.name.getText())
  const path = (expr: ts.Expression, param: string | undefined) =>
    ts.isPropertyAccessExpression(expr) && !expr.questionDotToken && ts.isIdentifier(expr.expression) &&
    expr.expression.text === param ? expr.name.text : undefined
  function conjuncts(expr: ts.Expression): string[] {
    const test = unwrap(expr)
    if (!ts.isBinaryExpression(test)) return refuse(expr, "Use a property comparison in the access rule")
    const operator = test.operatorToken.kind
    if (operator === ts.SyntaxKind.AmpersandAmpersandToken) return [...conjuncts(test.left), ...conjuncts(test.right)]
    const property = path(unwrap(test.left), resource)
    const right = unwrap(test.right)
    const op = operator === ts.SyntaxKind.EqualsEqualsEqualsToken ? "eq" : operator === ts.SyntaxKind.ExclamationEqualsEqualsToken ? "ne" : undefined
    if (!property || !op) return refuse(test, "Compare resource.field with === or !== and join conditions with &&")
    const attribute = path(right, principal)
    if (!attribute && !ts.isStringLiteral(right) && !ts.isNumericLiteral(right) &&
        right.kind !== ts.SyntaxKind.TrueKeyword && right.kind !== ts.SyntaxKind.FalseKeyword) {
      return refuse(right, "Use a literal or principal attribute in an access comparison. Calls and side effects are unsupported")
    }
    const operand = attribute ? `{principalAttribute: ${print(attribute)}}` : right.getText()
    return [`{resource: {name: ${print(property)}, op: ${print(op)}, value: ${operand}}}`]
  }
  return conjuncts(value.body)
}

function selectProperty(lambda: ts.ArrowFunction): string {
  const parameter = lambda.parameters[0]
  const body = unwrap(lambda.body as ts.Expression)
  if (lambda.modifiers?.length || lambda.typeParameters || lambda.parameters.length !== 1 || !parameter ||
    !ts.isIdentifier(parameter.name) || parameter.initializer || parameter.dotDotDotToken ||
    !ts.isPropertyAccessExpression(body) || body.questionDotToken || !ts.isIdentifier(body.expression) || body.expression.text !== parameter.name.text) {
    return refuse(lambda, "Use a property selector such as (self) => self.amount. Calls, side effects, and other expressions are unsupported here")
  }
  return body.name.text
}
