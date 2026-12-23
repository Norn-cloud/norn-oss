import ts from "typescript"
import type { SourceRule, SourceTest } from "../exact/studio-schema.ts"
import { isCurrency } from "../exact/work-items.ts"
import { formatNumber } from "../exact/record-model.ts"
import { amountText, formulaKeys, formulaText, formulaWords, measureOf, comparableMeasures, numeric, parseFormula, recordCurrency, sameFormula, type Formula, type FormulaOp, type Measure } from "../exact/formula.ts"
import { checkedPart, type CellOperator, type RuleRow } from "../exact/rule-table.ts"
import type { SourceModule } from "./source-modules.ts"
import { ours, told } from "./studio-told.ts"

export type SourceAction = { id: string; label: string; creates: boolean }
export type SourceRow = RuleRow & { source: SourceTest | null; sourceLabel?: string | undefined; sourceArabic?: string | undefined; edited: boolean; clash: boolean }
export type SourceObject = {
  id: string; label: string; path: string; actions: SourceAction[]; fields: Measure[]
  rows: SourceRow[]; locked: { key: string; label: string; actions: string[] }[]; unruled: string[]
}

type Condition = SourceRule["conditions"][number]
type Test = { either?: boolean | undefined; conditions: Condition[] }
type Place = { node: ts.CallExpression; condition: ts.Expression; code: string; list: ts.ArrayLiteralExpression }
type Action = { name: string; id: string; spec: ts.ObjectLiteralExpression; ctx: string; bindings: Map<string, { object: string; mode: string }>; inputs: Map<string, ts.Expression>; own: string; refusal: ts.ArrayLiteralExpression | undefined; list: ts.ArrayLiteralExpression | undefined; places: Place[]; names: Map<string, string>; statement: ts.Statement; record: ts.ObjectLiteralExpression; locals: ReadonlySet<string>; worked: ReadonlySet<string>; besides: string[]; fixed: Fixed[] }
type Fixed = { key: string; label: string; brought?: { file: string; name: string } | undefined }
type Closed = { id: string; object: string; fixed: Fixed[] }
type Refusal = { name: string; code: string; label: string; status: string; message: ts.Expression | undefined }
type Reading = { module: SourceModule; file: ts.SourceFile; namespace: string; domain: string; constants: Map<string, ts.Expression>; helpers: Map<string, ts.FunctionDeclaration>; brought: Map<string, { file: string; name: string }>; touched: Set<string>; refusals: Map<string, Refusal>; objects: Map<string, { name: string; spec: ts.ObjectLiteralExpression }>; actions: Action[]; closed: Closed[]; words: Map<string, string>; arabic: Map<string, string>; said: { type: string; texts: string[]; arabic: string }[]; lexicon: Lexicon | undefined }
type Lexicon = { entries: ts.ArrayLiteralExpression; locales: string[]; refusals: Map<string, ts.Expression> }

const comparing = { gt: "gt", ge: "ge", lt: "lt", le: "le", eq: "eq", ne: "ne" } as const
const flipped = { gt: "lt", ge: "le", lt: "gt", le: "ge", eq: "eq", ne: "ne" } as const
const native = new Map<ts.SyntaxKind, string>([
  [ts.SyntaxKind.GreaterThanToken, "gt"], [ts.SyntaxKind.GreaterThanEqualsToken, "ge"], [ts.SyntaxKind.LessThanToken, "lt"], [ts.SyntaxKind.LessThanEqualsToken, "le"],
  [ts.SyntaxKind.EqualsEqualsEqualsToken, "eq"], [ts.SyntaxKind.ExclamationEqualsEqualsToken, "ne"], [ts.SyntaxKind.AmpersandAmpersandToken, "and"], [ts.SyntaxKind.BarBarToken, "or"],
  [ts.SyntaxKind.PlusToken, "add"], [ts.SyntaxKind.MinusToken, "sub"], [ts.SyntaxKind.AsteriskToken, "mul"],
])
const quote = JSON.stringify
const words = (key: string) => key.replace(/[_-]+/g, " ").replace(/([a-z0-9])([A-Z])/g, "$1 $2").toLowerCase().replace(/^./, letter => letter.toUpperCase())

const bare = (node: ts.Expression): ts.Expression => ts.isParenthesizedExpression(node) || ts.isAsExpression(node) || ts.isSatisfiesExpression(node) ? bare(node.expression) : node
const nameOf = (name: ts.PropertyName | undefined) => name && (ts.isIdentifier(name) || ts.isStringLiteral(name)) ? name.text : undefined
const text = (node: ts.Expression | undefined) => node && ts.isStringLiteralLike(node) ? node.text : undefined

function member(spec: ts.ObjectLiteralExpression, key: string): ts.Expression | undefined {
  const found = spec.properties.filter(item => nameOf(item.name) === key)
  if (found.length > 1) throw Error("This source declares “" + key + "” twice.")
  const item = found[0]
  return item && ts.isPropertyAssignment(item) ? bare(item.initializer) : item && ts.isShorthandPropertyAssignment(item) ? item.name : undefined
}

function entries(spec: ts.Expression | undefined): [string, ts.Expression][] {
  return spec && ts.isObjectLiteralExpression(spec) ? spec.properties.flatMap((item): [string, ts.Expression][] => {
    const key = nameOf(item.name)
    return key === undefined ? [] : ts.isPropertyAssignment(item) ? [[key, bare(item.initializer)]] : ts.isShorthandPropertyAssignment(item) ? [[key, item.name]] : []
  }) : []
}

function called(node: ts.Expression | undefined, owner: string): { name: string; args: ts.Expression[] } | undefined {
  if (!node || !ts.isCallExpression(node) || !ts.isPropertyAccessExpression(node.expression) || !ts.isIdentifier(node.expression.expression) || node.expression.expression.text !== owner) return undefined
  return { name: node.expression.name.text, args: node.arguments.map(bare) }
}

function path(node: ts.Expression): string[] | undefined {
  if (ts.isIdentifier(node)) return [node.text]
  const before = ts.isPropertyAccessExpression(node) ? path(bare(node.expression)) : undefined
  return before && ts.isPropertyAccessExpression(node) ? [...before, node.name.text] : undefined
}

const fileName = (path: string) => path.split("/").at(-1)!.replace(/^source_|(\.norn)?\.ts$/g, "")

function read(module: SourceModule): Reading | undefined {
  const file = ts.createSourceFile(module.path, module.source, ts.ScriptTarget.Latest, true)
  const constants = new Map<string, ts.Expression>(), statements = new Map<string, ts.Statement>()
  for (const statement of file.statements) if (ts.isVariableStatement(statement)) for (const item of statement.declarationList.declarations)
    if (ts.isIdentifier(item.name) && item.initializer) { constants.set(item.name.text, bare(item.initializer)); statements.set(item.name.text, statement) }
  const helpers = new Map(file.statements.flatMap(item => ts.isFunctionDeclaration(item) && item.name ? [[item.name.text, item] as const] : []))
  const brought = new Map(file.statements.flatMap(item => {
    if (!ts.isImportDeclaration(item) || !ts.isStringLiteral(item.moduleSpecifier) || item.moduleSpecifier.text.startsWith("@norn/authoring")) return []
    const named = item.importClause?.namedBindings, from = fileName(item.moduleSpecifier.text)
    const bring = (local: ts.Identifier, name: string) => [local.text, { file: from, name }] as const
    return [...item.importClause?.name ? [bring(item.importClause.name, "default")] : [], ...!named ? [] : ts.isNamespaceImport(named) ? [bring(named.name, "*")] : named.elements.map(entry => bring(entry.name, (entry.propertyName ?? entry.name).text))]
  }))
  const domains = [...constants].flatMap(([name, node]) => {
    const call = called(node, "Norn"), spec = call?.args[0]
    const namespace = call?.name === "domain" && spec && ts.isObjectLiteralExpression(spec) ? text(member(spec, "namespace")) : undefined
    return namespace ? [{ name, namespace }] : []
  })
  if (domains.length !== 1) return undefined
  const { name: domain, namespace } = domains[0]!
  const reading: Reading = { module, file, namespace, domain, constants, helpers, brought, touched: new Set(), refusals: new Map(), objects: new Map(), actions: [], closed: [], words: new Map(), arabic: new Map(), said: [], lexicon: undefined }
  for (const [name, node] of constants) {
    const call = called(node, "Norn"), alone = call?.name === "lexicon" && call.args.length === 1, spec = call?.args[alone ? 0 : 1]
    if (!call || !spec || !ts.isObjectLiteralExpression(spec) || (!alone && path(call.args[0]!)?.join(".") !== domain)) continue
    if (call.name === "refusal") {
      const code = text(member(spec, "code"))
      if (code) reading.refusals.set(name, { name, code, label: text(member(spec, "message")) ?? "", status: text(member(spec, "status")) ?? "precondition", message: member(spec, "message") })
    }
    if (call.name === "object") {
      const type = text(member(spec, "name"))
      if (type) reading.objects.set(name, { name: type, spec })
    }
    const listed = call.name === "lexicon" ? member(spec, "entries") : undefined, locales = member(spec, "requiredLocales")
    if (!listed || !ts.isArrayLiteralExpression(listed)) continue
    const lexicon: Lexicon = { entries: listed, refusals: new Map(), locales: locales && ts.isArrayLiteralExpression(locales) ? locales.elements.flatMap(item => text(bare(item)) ?? []) : [] }
    reading.lexicon ??= lexicon
    for (const entry of listed.elements) {
      const item = bare(entry)
      if (!ts.isObjectLiteralExpression(item)) continue
      const target = new Map(entries(member(item, "target")).map(([key, value]) => [key, text(value) ?? ""])), labels = entries(member(item, "label")), label = text(labels.find(([key]) => key === "en")?.[1]), arabic = text(labels.find(([key]) => key === "ar")?.[1])
      if (target.get("kind") === "refusal") lexicon.refusals.set(target.get("code") ?? "", entry)
      const type = target.get("objectType") ?? "", named = target.get("property") ?? (type || target.get("actionId"))?.split(".").at(-1)
      if (arabic) reading.said.push({ type, texts: [...label ? [label] : [], ...named && target.get("kind") !== "enumValue" ? [words(named)] : []], arabic })
      const place = [target.get("kind"), target.get("objectType") ?? target.get("actionId") ?? target.get("code"), target.get("property"), target.get("value")].filter(Boolean).join("/")
      if (label) reading.words.set(place, label)
      if (arabic) reading.arabic.set(place, arabic)
      const several = (locale: string) => text(entries(entries(member(item, "plural")).find(([key]) => key === locale)?.[1]).find(([key]) => key === "other")?.[1]), many = several("en"), arabicMany = several("ar")
      if (many && arabicMany) reading.said.push({ type, texts: [many], arabic: arabicMany })
    }
  }
  for (const [name, node] of constants) {
    const call = called(node, "Norn"), spec = call?.args[1]
    if (call ? call.name !== "action" : !ts.isCallExpression(node)) continue
    const literal = call && spec && ts.isObjectLiteralExpression(spec) ? spec : undefined, action = literal && readAction(reading, name, literal, statements.get(name)!)
    if (action) reading.actions.push(action)
    else if (literal) reading.closed.push(...closedAction(reading, literal))
    for (const type of action?.besides ?? [...mentioned(reading, node)].flatMap(item => reading.objects.get(item)?.name ?? [])) reading.touched.add(type)
  }
  return reading
}

function readAction(reading: Reading, name: string, spec: ts.ObjectLiteralExpression, statement: ts.Statement): Action | undefined {
  const id = text(member(spec, "id")), decide = member(spec, "decide"), decision = decide && ts.isArrowFunction(decide) ? decisionOf(decide) : undefined
  const parameter = decide && ts.isArrowFunction(decide) ? decide.parameters[0]?.name : undefined
  if (!id || !decision || !parameter || !ts.isIdentifier(parameter)) return undefined
  const { result: body, locals } = decision, writes = member(body, "write"), refuse = member(body, "refuse")
  if (!plain(body) || (writes && !plain(writes)) || (refuse && !ts.isArrayLiteralExpression(refuse)) || [parameter.text, "E", "Norn", "T", ...reading.constants.keys()].some(taken => locals.has(taken))) return undefined
  const bindings = bindingsOf(reading, spec)
  const written = new Set(entries(writes).map(([key]) => key))
  const own = [...bindings].find(([key, binding]) => binding.mode === "produces" && written.has(key) && !/event/i.test(binding.object)) ?? [...bindings].find(([key, binding]) => binding.mode !== "produces" && written.has(key))
  const record = entries(writes).find(([key]) => key === own?.[0])?.[1]
  if (!own || !record || !plain(record)) return undefined
  const names = new Map<string, string>()
  const asked = (value: ts.Expression) => {
    const at = path(value)
    return at?.length === 3 && at[0] === parameter.text && at[1] === "input" ? at[2]! : ""
  }
  for (const [property, value] of entries(record)) {
    const at = asked(value)
    if (at && (!names.has(at) || property === at)) names.set(at, property)
  }
  const worked = new Set(entries(record).filter(([property, value]) => asked(value) ? names.get(asked(value)) !== property : literalText(value) === undefined).map(([property]) => property))
  const inputs = new Map(entries(member(spec, "input"))), refusal = member(spec, "refusal"), array = refuse && ts.isArrayLiteralExpression(refuse) ? refuse : undefined
  const places = (array?.elements ?? []).flatMap((element): Place[] => {
    const item = bare(element), call = called(item, "Norn"), target = call?.args[1]
    const code = call?.name === "refuseIf" && target && ts.isIdentifier(target) ? reading.refusals.get(target.text)?.code : undefined
    return code && array ? [{ node: item as ts.CallExpression, condition: (item as ts.CallExpression).arguments[0]!, code, list: array }] : []
  })
  const fixed = (array?.elements ?? []).filter(element => !places.some(place => place.node === bare(element))).map(element => fixedCheck(reading, bare(element)))
  return { name, id, spec, record, locals, worked, fixed, besides: [...written].filter(key => key !== own[0]).flatMap(key => bindings.get(key)?.object ?? []), ctx: parameter.text, bindings, inputs, own: own[0], refusal: refusal && ts.isArrayLiteralExpression(refusal) ? refusal : undefined, list: array, places, names, statement }
}

function bindingsOf(reading: Reading, spec: ts.ObjectLiteralExpression) {
  return new Map(["pins", "produces", "consumes"].flatMap(mode => entries(member(spec, mode)).flatMap(([key, value]) => {
    const object = ts.isIdentifier(value) ? reading.objects.get(value.text)?.name : undefined
    return object ? [[key, { object, mode }] as const] : []
  })))
}

function decisionOf(decide: ts.ArrowFunction): { result: ts.ObjectLiteralExpression; locals: Set<string> } | undefined {
  if (!ts.isBlock(decide.body)) {
    const result = bare(decide.body)
    return ts.isObjectLiteralExpression(result) ? { result, locals: new Set() } : undefined
  }
  const lines = decide.body.statements, last = lines.at(-1), result = last && ts.isReturnStatement(last) && last.expression ? bare(last.expression) : undefined
  const locals = lines.slice(0, -1).flatMap(line => ts.isVariableStatement(line) && line.declarationList.flags & ts.NodeFlags.Const ? line.declarationList.declarations.map(item => ts.isIdentifier(item.name) && item.initializer ? item.name.text : "") : [""])
  return result && ts.isObjectLiteralExpression(result) && locals.every(Boolean) ? { result, locals: new Set(locals) } : undefined
}

const plain = (node: ts.Expression): node is ts.ObjectLiteralExpression => ts.isObjectLiteralExpression(node) && node.properties.every(item => (ts.isPropertyAssignment(item) || ts.isShorthandPropertyAssignment(item)) && nameOf(item.name) !== undefined)

function mentioned(reading: Reading, node: ts.Node | undefined, found = new Set<string>()) {
  if (node && ts.isIdentifier(node) && !found.has(node.text)) {
    found.add(node.text)
    mentioned(reading, reading.constants.get(node.text) ?? reading.helpers.get(node.text), found)
  }
  if (node) ts.forEachChild(node, child => { mentioned(reading, child, found) })
  return found
}

const refusalLabel = (reading: Reading, { code, label }: Refusal) => label || reading.words.get("refusal/" + reading.namespace + "." + code) || words(code)

function fixedCheck(reading: Reading, node: ts.Expression) {
  const call = called(ts.isIdentifier(node) ? reading.constants.get(node.text) : node, "Norn"), target = call?.name === "refuseIf" ? call.args[1] : ts.isIdentifier(node) ? node : undefined
  const refusal = target && ts.isIdentifier(target) ? reading.refusals.get(target.text) : undefined
  return refusal ? { key: refusal.code, label: refusalLabel(reading, refusal) } : { key: target?.getText(reading.file) ?? "", label: target && ts.isIdentifier(target) ? words(target.text) : told("Another check in the source", {}), brought: target && ts.isIdentifier(target) ? reading.brought.get(target.text) : undefined }
}

const explained = (readings: readonly Reading[]) => (check: Fixed): Fixed => {
  const { brought } = check, source = brought && readings.find(item => fileName(item.module.path) === brought.file), node = source?.constants.get(brought!.name)
  const call = node && called(node, "Norn"), target = call?.name === "refuseIf" ? call.args[1] : undefined
  const refusal = source?.refusals.get(target && ts.isIdentifier(target) ? target.text : brought!.name)
  return source && refusal ? { key: source.namespace + "." + refusal.code, label: refusalLabel(source, refusal) } : check
}

function closedAction(reading: Reading, spec: ts.ObjectLiteralExpression): Closed[] {
  const id = text(member(spec, "id")), bound = [...bindingsOf(reading, spec).values()], own = bound.find(item => item.mode === "produces" && !/event/i.test(item.object)) ?? bound[0]
  const refusal = member(spec, "refusal"), decide = member(spec, "decide"), known = mentioned(reading, decide), whole = !decide || [...known].some(name => reading.brought.has(name)) || (ts.isIdentifier(decide) && !reading.constants.has(decide.text) && !reading.helpers.has(decide.text))
  const listed = refusal && ts.isArrayLiteralExpression(refusal) ? refusal.elements.filter(item => whole || !ts.isIdentifier(item) || known.has(item.text)).map(item => fixedCheck(reading, bare(item))) : []
  return id && own ? [{ id, object: own.object, fixed: listed }] : []
}

type Typed = Pick<Measure, "kind" | "scale" | "currency" | "lo" | "hi"> & { choices?: string[] }

function typeOf(reading: Reading, node: ts.Expression | undefined, depth = 0): Typed | undefined {
  if (!node || depth > 8) return undefined
  if (ts.isIdentifier(node)) return typeOf(reading, reading.constants.get(node.text), depth + 1)
  const call = called(node, "T"), spec = call?.args[0]
  if (!call) return undefined
  const none = { scale: 0, currency: "", lo: "", hi: "" }
  const literal = (key: string) => {
    const value = spec && ts.isObjectLiteralExpression(spec) ? member(spec, key) : undefined
    return value ? text(value) ?? value.getText(reading.file).replaceAll("_", "") : ""
  }
  switch (call.name) {
    case "text": return { kind: "text", ...none }
    case "bool": return { kind: "bool", ...none }
    case "date": return { kind: "date", ...none }
    case "currency": return { kind: "text", ...none, choices: [] }
    case "enum": return { kind: "text", ...none, choices: spec && ts.isArrayLiteralExpression(spec) ? spec.elements.flatMap(item => text(bare(item)) ?? []) : [] }
    case "int": return { kind: "int", scale: 0, currency: "", lo: literal("lo"), hi: literal("hi") }
    case "named": return typeOf(reading, call.args[1], depth + 1)
    case "decimal": {
      const given = spec && ts.isObjectLiteralExpression(spec) ? member(spec, "currencySource") : undefined, source = given && ts.isIdentifier(given) ? reading.constants.get(given.text) ?? given : given
      const property = source && ts.isObjectLiteralExpression(source) && !member(source, "links") ? text(member(source, "property")) : undefined
      return { kind: source ? "money" : "decimal", scale: Number(literal("scale")), currency: property ? "@" + property : source ? "@linked" : "", lo: literal("lo"), hi: literal("hi") }
    }
    default: return undefined
  }
}

const literalText = (node: ts.Expression): string | undefined => {
  if (ts.isStringLiteralLike(node)) return node.text
  if (ts.isNumericLiteral(node)) return node.text.replaceAll("_", "")
  if (node.kind === ts.SyntaxKind.TrueKeyword || node.kind === ts.SyntaxKind.FalseKeyword) return String(node.kind === ts.SyntaxKind.TrueKeyword)
  if (ts.isPrefixUnaryExpression(node) && node.operator === ts.SyntaxKind.MinusToken) {
    const value = literalText(bare(node.operand))
    return value === undefined || !/^\d/.test(value) ? undefined : "-" + value
  }
  const call = called(node, "E")
  return call && ["dec", "int", "text", "date", "bool"].includes(call.name) && call.args.length === 1 ? literalText(call.args[0]!) : undefined
}

function operation(node: ts.Expression): { op: string; args: ts.Expression[] } | undefined {
  if (ts.isBinaryExpression(node)) {
    const op = native.get(node.operatorToken.kind)
    return op ? { op, args: [bare(node.left), bare(node.right)] } : undefined
  }
  const call = called(node, "E")
  return call && { op: call.name, args: call.args }
}

function termOf(action: Action, node: ts.Expression): Formula | undefined {
  const at = path(node)
  if (at) {
    if (at.length !== 3 || at[0] !== action.ctx) return undefined
    if (at[1] === "input") return action.names.get(at[2]!) ?? undefined
    if (at[1] !== action.own || action.bindings.get(action.own)!.mode === "produces") return undefined
    return action.worked.has(at[2]!) || [...action.names.values()].includes(at[2]!) ? undefined : at[2]
  }
  const found = operation(node)
  if (!found || found.args.length !== 2 || !["add", "sub", "mul"].includes(found.op)) return undefined
  const left = termOf(action, found.args[0]!), right = termOf(action, found.args[1]!)
  return left && right ? { op: found.op as FormulaOp, left, right } : undefined
}

function testOf(action: Action, node: ts.Expression): Test | undefined {
  const found = operation(node)
  if (!found) return undefined
  if (found.op === "and" || found.op === "or") {
    const either = found.op === "or", parts = found.args.map(part => testOf(action, part))
    return parts.length && parts.every(part => part && (part.conditions.length === 1 || part.either === either)) ? { either, conditions: parts.flatMap(part => part!.conditions) } : undefined
  }
  if (!Object.hasOwn(comparing, found.op) || found.args.length !== 2) return undefined
  const operator = comparing[found.op as keyof typeof comparing], [left, right] = found.args as [ts.Expression, ts.Expression]
  const blank = blankOf(action, left, right)
  if (blank && (operator === "eq" || operator === "ne" || operator === "gt")) return { either: false, conditions: [{ field: blank, operator: operator === "eq" ? "empty" : "present", value: "" }] }
  const first = termOf(action, left), second = termOf(action, right), one = literalText(left), two = literalText(right)
  if (first && second) return { either: false, conditions: [{ field: formulaText(first), operator, value: formulaText(second), other: true }] }
  if (first && two !== undefined) return { either: false, conditions: [{ field: formulaText(first), operator, value: two }] }
  if (second && one !== undefined) return { either: false, conditions: [{ field: formulaText(second), operator: flipped[operator], value: one }] }
  return undefined
}

function blankOf(action: Action, left: ts.Expression, right: ts.Expression) {
  const length = operation(left), inner = length?.op === "len" ? length.args[0]! : left, trim = operation(inner)
  if (trim?.op !== "trim" || literalText(right) !== (length?.op === "len" ? "0" : "")) return undefined
  const term = termOf(action, trim.args[0]!)
  return typeof term === "string" ? term : undefined
}

const canonical = (test: Test) => (test.either ? "any" : "all") + " " + test.conditions.map(item => [sameFormula(parseFormula(item.field)), item.operator, item.other ? sameFormula(parseFormula(item.value)) : quote(item.value)].join(" ")).join(" ; ")

export const sameTest = (left: SourceTest, right: SourceTest) => canonical(left) === canonical(right) && [...left.on].sort().join() === [...right.on].sort().join() && !left.off === !right.off

const settledWith = (edit: SourceRule, source: SourceTest) => [edit.source, edit.next].some(known => known && sameTest(known, source))

const signs = { gt: "is above", ge: "is at least", lt: "is below", le: "is at most", eq: "is", ne: "is not", present: "has a value", empty: "is empty" } as const
export function testWords(test: SourceTest, fields: readonly Measure[] = []) {
  const known = new Map(fields.map(field => [field.key, field]))
  const measure = (key: string) => formulaKeys(parseFormula(key)).every(field => known.has(field)) ? measureOf(parseFormula(key), known) : undefined
  const named = (key: string) => measure(key)?.label ?? formulaWords(parseFormula(key), words)
  const valued = (key: string, value: string) => {
    const field = measure(key)
    return field ? field.values?.find(item => item.id === value)?.label ?? amountText(field, value) : /^-?\d+(\.\d+)?$/.test(value) ? formatNumber(value) : value
  }
  const sign = (item: SourceTest["conditions"][number]) => signs[item.other || item.value || (item.operator !== "eq" && item.operator !== "ne") ? item.operator : item.operator === "eq" ? "empty" : "present"]
  return test.off ? "off" : test.conditions.map(item => [named(item.field), sign(item), item.operator === "present" || item.operator === "empty" ? "" : item.other ? named(item.value).toLowerCase() : valued(item.field, item.value)].filter(Boolean).join(" ")).join(test.either ? " or " : " and ")
}
type Said = { label: string; arabic: string }
export function sourceRuleChanges(before: readonly SourceRule[], after: readonly SourceRule[], installed: readonly SourceObject[] = []): string[] {
  const objectOf = (rule: SourceRule) => installed.find(object => object.id === rule.object)
  const tested = (rule: SourceRule, test: SourceTest = rule) => ours(testWords(test, objectOf(rule)?.fields))
  const sourceOf = (rule: SourceRule) => objectOf(rule)?.rows.find(row => row.key === rule.key)?.source ?? rule.source
  const same = (rule: SourceRule) => (item: SourceRule) => item.object === rule.object && item.key === rule.key
  const place = (rule: SourceRule) => ({ name: rule.label, object: objectOf(rule)?.label ?? words(rule.object.slice(rule.object.indexOf(".") + 1)) })
  const sourceLabel = (rule: SourceRule) => objectOf(rule)?.rows.find(row => row.key === rule.key)?.sourceLabel ?? rule.label
  const original = (rule: SourceRule) => objectOf(rule)?.rows.find(row => row.key === rule.key)
  const said = (rule: SourceRule) => ({ label: rule.label, arabic: rule.arabic ?? (rule.label === sourceLabel(rule) ? original(rule)?.sourceArabic ?? "" : "") })
  const sourceSaid = (rule: SourceRule) => ({ label: sourceLabel(rule), arabic: original(rule)?.sourceArabic ?? "" })
  const change = (rule: SourceRule, was: Said, now: Said, same: boolean, line: string) => [
    ...was.label === now.label ? [] : [told("Change the refusal message in {object}: “{name}” → “{other}”.", { object: place(rule).object, name: was.label, other: now.label })],
    ...was.arabic === now.arabic ? [] : [!now.arabic ? told("Remove the Arabic refusal message in {object}: “{name}”.", { object: place(rule).object, name: was.arabic })
      : was.arabic ? told("Change the Arabic refusal message in {object}: “{name}” → “{other}”.", { object: place(rule).object, name: was.arabic, other: now.arabic })
      : told("Add the Arabic refusal message in {object}: “{name}”.", { object: place(rule).object, name: now.arabic })],
    ...(was.label !== now.label || was.arabic !== now.arabic) && same ? [] : [line],
  ]
  return [
    ...after.flatMap(rule => {
      const old = before.find(same(rule)), was = old ?? sourceOf(rule)
      if (!was) return [rule.off ? told("Add rule “{name}” in {object}, turned off.", place(rule)) : told("Add rule “{name}” in {object} (refuses when {details}).", { ...place(rule), details: tested(rule) })]
      if (old && sameTest(old, rule) && old.label === rule.label && said(old).arabic === said(rule).arabic) return []
      return change(rule, old ? said(old) : sourceSaid(rule), said(rule), sameTest(was, rule), rule.off ? was.off ? told("Change rule “{name}” in {object}, which stays turned off.", place(rule)) : told("Turn off rule “{name}” in {object}.", place(rule))
        : was.off ? told("Turn on rule “{name}” in {object} (refuses when {details}).", { ...place(rule), details: tested(rule) }) : told("Change rule “{name}” in {object}: refuses when {first} → {second}.", { ...place(rule), first: tested(rule, was), second: tested(rule) }))
    }),
    ...before.filter(rule => !after.some(same(rule))).flatMap(rule => {
      const source = sourceOf(rule)
      return source ? change(rule, said(rule), sourceSaid(rule), sameTest(rule, source), rule.off ? told("Turn on the source’s rule “{name}” in {object} again (refuses when {details}).", { ...place(rule), details: tested(rule, source) }) : told("Use the source again for rule “{name}” in {object}: refuses when {first} → {second}.", { ...place(rule), first: tested(rule), second: tested(rule, source) })) : [rule.off ? told("Remove rule “{name}” in {object}, which is turned off.", place(rule)) : told("Remove rule “{name}” in {object} (refuses when {details}).", { ...place(rule), details: tested(rule) })]
    }),
  ]
}

export function mergeSourceRules(base: readonly SourceRule[], live: readonly SourceRule[], draft: readonly SourceRule[]): { rules: SourceRule[]; conflicts: string[] } {
  const id = (rule: SourceRule) => rule.object + "/" + rule.key, find = (list: readonly SourceRule[], key: string) => list.find(rule => id(rule) === key)
  const same = (left: SourceRule | undefined, right: SourceRule | undefined) => !left || !right ? left === right : sameTest(left, right) && left.label === right.label && (left.arabic ?? "") === (right.arabic ?? "") && JSON.stringify([left.source, left.next]) === JSON.stringify([right.source, right.next])
  const conflicts: string[] = []
  const rules = [...new Set([...live, ...draft, ...base].map(id))].flatMap(key => {
    const before = find(base, key), current = find(live, key), proposal = find(draft, key)
    if (same(current, before)) return proposal ?? []
    if (!same(proposal, before) && !same(current, proposal)) conflicts.push("The rule “" + (proposal ?? current ?? before)!.label + "” changed differently in the published release and this draft")
    return current ?? []
  })
  return { rules, conflicts }
}

type Found = { was: string; row: SourceRow; places: { action: Action; place: Place }[]; refusal: Refusal }

function objectRules(reading: Reading, type: string, explain: (check: Fixed) => Fixed = check => check) {
  const actions = reading.actions.filter(action => action.bindings.get(action.own)!.object === type)
  const spec = [...reading.objects.values()].find(object => object.name === type)!.spec
  const properties = entries(member(spec, "properties")), id = reading.namespace + "." + type
  const used = new Set(actions.flatMap(action => [...action.names.values()]))
  const refusals = new Map([...reading.refusals.values()].map(item => [item.code, item]))
  const known = new Map<string, Measure>()
  const types = properties.map(([key, node]) => ({ key, typed: typeOf(reading, node) }))
  const only = new Map(types.flatMap(({ key, typed }) => typed?.choices?.length === 1 && isCurrency(typed.choices[0]!) ? [["@" + key, typed.choices[0]!] as const] : []))
  for (const { key, typed } of types) {
    if (typed) known.set(key, { key, label: reading.words.get("property/" + id + "/" + key) ?? words(key), required: typed.kind !== "text" || !!typed.choices, formula: "", kind: typed.kind, scale: typed.scale, currency: only.get(typed.currency) ?? typed.currency, lo: typed.lo, hi: typed.hi,
      ...(typed.choices?.length ? { values: typed.choices.map(value => {
        const place = "enumValue/" + id + "/" + key + "/" + value
        return { id: value, label: reading.words.get(place) ?? (/^[a-z][a-z0-9_]*$/.test(value) ? words(value) : value), arabic: reading.arabic.get(place) ?? "" }
      }) } : {}) })
  }
  const found: Found[] = [], locked = new Map<string, { key: string; label: string; actions: string[] }>()
  const lock = (action: { id: string }, { key, label }: { key: string; label: string }) => {
    const item = locked.get(key) ?? { key, label, actions: [] }
    locked.set(key, { ...item, actions: [...new Set([...item.actions, actionLabel(reading, action.id)])] })
  }
  for (const action of actions) for (const place of action.places) {
    const refusal = refusals.get(place.code)!, test = testOf(action, place.condition)
    const readable = test && test.conditions.every(item => [...formulaKeys(parseFormula(item.field)), ...(item.other ? formulaKeys(parseFormula(item.value)) : [])].every(key => known.has(key) && used.has(key)))
    const label = refusalLabel(reading, refusal), arabic = reading.arabic.get("refusal/" + reading.namespace + "." + place.code) ?? ""
    if (!readable) {
      lock(action, { key: place.code, label })
      continue
    }
    const was = canonical(test), same = found.find(item => item.refusal.code === place.code && item.was === was && !item.places.some(at => at.action === action))
    if (same) {
      same.places.push({ action, place })
      same.row.on = same.places.map(at => at.action.id).join("+")
      same.row.source!.on.push(action.id)
      continue
    }
    const twins = found.filter(item => item.refusal.code === place.code).length
    found.push({ was, refusal, places: [{ action, place }], row: { key: place.code + (twins ? "#" + (twins + 1) : ""), label, arabic, on: action.id, person: "", either: !!test.either && test.conditions.length > 1, off: false,
      parts: test.conditions.map((item, at) => ({ id: "need" + at, field: item.field, operator: item.operator, value: item.value, other: !!item.other, need: true })), edited: false, clash: false, sourceLabel: label, sourceArabic: arabic,
      source: { on: [action.id], conditions: test.conditions, ...(test.either && test.conditions.length > 1 ? { either: true } : {}) } } })
  }
  for (const action of [...actions, ...reading.closed.filter(item => item.object === type)]) for (const check of action.fixed) lock(action, explain(check))
  return { id, type, actions, found, locked: [...locked.values()], unruled: [...actions.filter(action => !takesRule(action)), ...reading.closed.filter(item => item.object === type)].map(action => actionLabel(reading, action.id)), fields: named(actions, known, used, reading.touched.has(type)) }
}

const takesRule = (action: Action) => action.places.length > 0 || !!action.list && !!action.refusal

function named(actions: Action[], known: Map<string, Measure>, used: Set<string>, touched: boolean) {
  const fields = new Map([...known].filter(([key]) => used.has(key))), worked = new Map<string, Set<string>>()
  if (touched) return [...fields.values()]
  const writes = actions.map(action => new Set(entries(action.record).map(([property]) => property)))
  for (const action of actions) for (const [property, node] of entries(action.record)) {
    const tree = termOf(action, node)
    worked.set(property, (worked.get(property) ?? new Set()).add(tree && typeof tree !== "string" ? formulaText(tree) : ""))
  }
  for (const [property, formulas] of worked) {
    const [formula] = formulas
    if (formula && formulas.size === 1 && known.has(property) && !used.has(property) && writes.every(own => own.has(property) || !formulaKeys(parseFormula(formula)).some(key => own.has(key)))) fields.set(property, { ...known.get(property)!, formula })
  }
  return [...fields.values()]
}

function settled(fields: Measure[], rows: readonly RuleRow[], creating: readonly string[]) {
  const fixed = new Map<string, string>()
  for (const row of rows) if (!row.off && creating.length && creating.every(id => row.on.split("+").includes(id)) && row.parts.length === 1 && !row.parts[0]!.other && row.parts[0]!.operator === "ne" && isCurrency(row.parts[0]!.value)) fixed.set("@" + row.parts[0]!.field, row.parts[0]!.value)
  return fields.map(field => field.kind === "money" ? { ...field, currency: fixed.get(field.currency) ?? (isCurrency(field.currency) ? field.currency : recordCurrency) } : field)
}

const actionLabel = (reading: Reading, id: string) => reading.words.get("action/" + reading.namespace + "." + id) ?? words(id)
const creatingOf = (actions: readonly Action[]) => actions.filter(action => action.bindings.get(action.own)!.mode === "produces").map(action => action.id)
const editable = (reading: Reading, type: string) => reading.closed.some(action => action.object === type) || reading.actions.some(action => action.bindings.get(action.own)!.object === type)

const spoken = new Map<string, { source: string; said: Reading["said"] }>()
export function sourceLabels(modules: readonly SourceModule[], object = ""): Record<string, string> {
  const said = modules.flatMap(module => {
    const known = spoken.get(module.path)
    if (known?.source === module.source) return known.said
    const found = read(module)?.said ?? []
    spoken.set(module.path, { source: module.source, said: found })
    return found
  })
  return Object.fromEntries([...said.filter(item => item.type !== object), ...said.filter(item => item.type === object)].flatMap(({ texts, arabic }) => texts.map(text => [text, arabic])))
}

export function readSourceRules(modules: readonly SourceModule[], edits: readonly SourceRule[] = []): SourceObject[] {
  const readings = modules.flatMap(module => read(module) ?? []), explain = explained(readings)
  return readings.flatMap(reading => {
    const { module } = reading
    return [...reading.objects.values()].filter(object => editable(reading, object.name)).map((object): SourceObject => {
      const { id, actions, found, locked, unruled, fields } = objectRules(reading, object.name, explain)
      const own = edits.filter(edit => edit.object === id), rows = found.map(({ row }) => {
        const edit = own.find(item => item.key === row.key)
        return edit ? { ...editedRow(edit), arabic: edit.arabic ?? (edit.label === row.label ? row.arabic ?? "" : ""), source: row.source, sourceLabel: row.sourceLabel, sourceArabic: row.sourceArabic, clash: !settledWith(edit, row.source!) } : row
      })
      const all = [...rows, ...own.filter(edit => !found.some(({ row }) => row.key === edit.key)).map(edit => ({ ...editedRow(edit), source: null, clash: !!edit.source }))]
      return { id, label: reading.words.get("objectType/" + id) ?? words(object.name), path: module.path, fields: settled(fields, all, creatingOf(actions)), rows: all, locked, unruled,
        actions: actions.filter(takesRule).map(action => ({ id: action.id, label: actionLabel(reading, action.id), creates: action.bindings.get(action.own)!.mode === "produces" })) }
    })
  })
}

export function editedRow(edit: SourceRule): SourceRow {
  return { key: edit.key, label: edit.label, arabic: edit.arabic ?? "", on: edit.on.join("+"), person: "", either: !!edit.either, off: !!edit.off, source: edit.source ?? null, edited: true, clash: false,
    parts: edit.conditions.map((item, at) => ({ id: "need" + at, field: item.field, operator: item.operator, value: item.value, other: !!item.other, need: true })) }
}

export function rowTest(row: RuleRow): SourceTest {
  if (!row.parts.length) throw Error("Add at least one condition so this rule has something to check.")
  return { on: row.on.split("+"), ...(row.either && row.parts.length > 1 ? { either: true } : {}), ...(row.off ? { off: true } : {}),
    conditions: row.parts.map(({ field, operator, value, other }) => ({ field, operator, value: operator === "present" || operator === "empty" ? "" : value, ...(other ? { other: true } : {}) })) }
}

function checkConditions(edit: SourceRule, fields: Measure[]) {
  const known = new Map(fields.map(field => [field.key, field]))
  return edit.conditions.map(item => {
    const left = measureOf(parseFormula(item.field), known), value = !item.other && left.kind !== "text" ? checkedPart(fields, { ...item, other: false }).value : item.value
    if (item.other) comparableMeasures(left, measureOf(parseFormula(item.value), known))
    if (["gt", "ge", "lt", "le"].includes(item.operator) && !numeric(left.kind) && left.kind !== "date") throw Error("“" + left.label + "” has no order, so it can only be equal or different.")
    if ((item.operator === "empty" || item.operator === "present") && left.kind !== "text") throw Error("Only text can be empty. Compare “" + left.label + "” with a value.")
    return { ...item, value }
  })
}

const single = { eq: "eq", ne: "ne", gt: "gt", ge: "ge", lt: "lt", le: "le" } as const satisfies Partial<Record<CellOperator, string>>

export function conditionSource(edit: Pick<SourceRule, "conditions" | "either">, fields: readonly Measure[], place: (key: string) => string): string {
  const known = new Map(fields.map(field => [field.key, field]))
  const term = (tree: Formula): string => {
    if (typeof tree === "string") {
      const formula = known.get(tree)?.formula
      return formula ? term(parseFormula(formula)) : place(tree)
    }
    return "E." + tree.op + "(" + term(tree.left) + ", " + term(tree.right) + ")"
  }
  const parts = edit.conditions.map(item => {
    const tree = parseFormula(item.field), left = term(tree), { kind } = measureOf(tree, known)
    if (item.operator === "empty" || item.operator === "present") return "E." + (item.operator === "empty" ? "eq" : "gt") + "(E.len(E.trim(" + left + ")), E.int(0))"
    const right = item.other ? term(parseFormula(item.value)) : kind === "money" || kind === "decimal" ? "E.dec(" + quote(item.value) + ")" : kind === "int" ? "E.int(" + item.value + ")"
      : kind === "bool" ? "E.bool(" + item.value + ")" : kind === "date" ? "E.date(" + quote(item.value) + ")" : quote(item.value)
    return "E." + single[item.operator] + "(" + left + ", " + right + ")"
  })
  return parts.reduce((left, right) => "E." + (edit.either ? "or" : "and") + "(" + left + ", " + right + ")")
}

function placed(action: Action) {
  const inputs = new Map([...action.names].map(([input, property]) => [property, input]))
  return (key: string) => {
    const input = inputs.get(key)
    if (input) return action.ctx + ".input." + input
    if (action.worked.has(key)) throw Error("“" + words(action.id) + "” works out " + words(key).toLowerCase() + " itself, so a rule cannot check it there.")
    if (action.bindings.get(action.own)!.mode === "produces") throw Error("“" + words(action.id) + "” does not ask for " + words(key).toLowerCase() + ", so it cannot check it.")
    return action.ctx + "." + action.own + "." + key
  }
}

export const ruleLabels = (namespace: string) => namespace + ".rule_labels.labels"
const labelList = ({ domain, namespace }: Reading, entries: string) => "\nexport const Rule_labels_" + namespace + " = Norn.lexicon(" + domain + ", { id: \"rule_labels\", requiredLocales: [\"en\"], reviewStatus: \"needs_review\", entries: [" + entries + "] })\n"

function keepLabels(module: SourceModule, installed: ReadonlySet<string>): SourceModule {
  const reading = read(module)
  return !reading || !installed.has(ruleLabels(reading.namespace)) || reading.constants.has("Rule_labels_" + reading.namespace) ? module
    : { ...module, source: module.source + labelList(reading, "") }
}

export function applySourceRules(modules: readonly SourceModule[], edits: readonly SourceRule[], installed: ReadonlySet<string> = new Set()): SourceModule[] {
  return editedSources(modules, edits).map(module => keepLabels(module, installed))
}

function editedSources(modules: readonly SourceModule[], edits: readonly SourceRule[]): SourceModule[] {
  if (!edits.length) return [...modules]
  const left = new Set(edits)
  const changed = modules.map(module => {
    const reading = read(module)
    const mine = reading ? edits.filter(edit => edit.object.startsWith(reading.namespace + ".")) : []
    if (!reading || !mine.length) return module
    const patches: { from: number; to: number; text: string }[] = []
    const added = new Map<Action, { checks: string[]; names: string[] }>()
    const append = (action: Action, check: string, name: string, listed: boolean) => {
      const own = added.get(action) ?? { checks: [], names: [] }
      own.checks.push(check)
      if (!listed) own.names.push(name)
      added.set(action, own)
    }
    const removed = new Map<ts.ArrayLiteralExpression, ts.Node[]>()
    const declarations: { text: string; at: number }[] = [], named = new Map<string, Sentence>(), messages = new Map<ts.Expression, string>()
    for (const edit of mine) {
      const type = edit.object.slice(reading.namespace.length + 1)
      if (![...reading.objects.values()].some(object => object.name === type)) throw Error("The source no longer has “" + words(type) + "”. Remove its rule “" + edit.label + "”.")
      const { actions, found, fields } = objectRules(reading, type)
      const targets = edit.on.map(id => {
        const action = actions.find(item => item.id === id)
        if (!action) throw Error("The source no longer has the action “" + words(id) + "” used by the rule “" + edit.label + "”.")
        return action
      })
      const measures = settled(fields, [...found.map(item => item.row), ...edits.filter(item => item.object === edit.object).map(editedRow)], creatingOf(actions))
      const settledEdit = { ...edit, conditions: checkConditions(edit, measures) }
      left.delete(edit)
      const source = (action: Action) => conditionSource(settledEdit, fields, placed(action))
      if (edit.source) {
        const match = found.find(item => item.row.key === edit.key)
        if (!match) throw Error("The source no longer has the rule “" + edit.label + "” that was changed here. Remove the change first.")
        if (!settledWith(edit, match.row.source!)) throw Error("The source has changed the rule “" + edit.label + "” since it was edited here. Open Rules and choose which one to keep.")
        if ((edit.label !== match.row.label || (edit.arabic !== undefined && edit.arabic !== match.row.arabic)) && !edit.off) {
          named.set(match.refusal.code, { code: match.refusal.code, label: edit.label, arabic: edit.arabic })
          const { message } = match.refusal
          if (message && edit.arabic !== undefined) messages.set(message, edit.label)
        }
        if (sameTest(edit, match.row.source!)) continue
        for (const { action, place } of match.places) {
          if (edit.off || !targets.includes(action)) removed.set(place.list, [...removed.get(place.list) ?? [], place.node])
          else patches.push({ from: place.condition.getStart(reading.file), to: place.condition.getEnd(), text: source(action) })
        }
        if (!edit.off) for (const action of targets) if (!match.places.some(at => at.action === action))
          append(action, "Norn.refuseIf(" + source(action) + ", " + match.refusal.name + ")", match.refusal.name, !!action.refusal?.elements.some(item => item.getText(reading.file) === match.refusal.name))
        continue
      }
      if (reading.refusals.size && [...reading.refusals.values()].some(item => item.code === edit.key)) throw Error("The source already has a rule named “" + edit.key + "”.")
      if (edit.off) continue
      const name = "Rule_" + reading.namespace + "_" + edit.key
      if (!/^[a-z][a-z0-9_]{0,40}$/.test(edit.key) || reading.constants.has(name) || targets.some(action => action.locals.has(name))) throw Error("Give the rule “" + edit.label + "” a different message.")
      declarations.push({ at: Math.min(...targets.map(action => action.statement.getStart(reading.file))), text: "export const " + name + " = Norn.refusal(" + reading.domain + ", { code: " + quote(edit.key) + ", status: \"precondition\"" + (edit.arabic === undefined ? "" : ", message: " + quote(edit.label)) + " })\n" })
      named.set(edit.key, { code: edit.key, label: edit.label, arabic: edit.arabic })
      for (const action of targets) append(action, "Norn.refuseIf(" + source(action) + ", " + name + ")", name, false)
    }
    if (named.size) patches.push(...relabelled(reading, [...named.values()]))
    for (const [node, label] of messages) patches.push({ from: node.getStart(reading.file), to: node.getEnd(), text: quote(label) })
    for (const { at, text } of declarations) patches.push({ from: at, to: at, text })
    const listed = new Map<ts.ArrayLiteralExpression, string[]>()
    for (const [action, { checks, names }] of added) {
      const { list } = action
      if (!list || !action.refusal) throw Error("“" + words(action.id) + "” has no list of refusals in its source, so a rule cannot be added to it.")
      listed.set(list, [...listed.get(list) ?? [], ...checks])
      if (names.length) patches.push(extended(action.refusal, names))
    }
    for (const list of new Set([...removed.keys(), ...listed.keys()])) patches.push(...relisted(list, removed.get(list) ?? [], listed.get(list) ?? []))
    return { ...module, source: patched(module.source, patches) }
  })
  if (left.size) throw Error("The source for the rule “" + [...left][0]!.label + "” is not installed in this workspace.")
  return changed
}

type Sentence = { code: string; label: string; arabic: string | undefined }
const isArabic = (locale: string) => locale.split("-")[0] === "ar"

function relabelled(reading: Reading, named: readonly Sentence[]) {
  const { lexicon } = reading, required = lexicon?.locales.length ? lexicon.locales : ["en"]
  const localesFor = (arabic: string | undefined) => arabic && !required.some(isArabic) ? [...required, "ar"] : required
  const written = named.map(({ code, label, arabic }) => "{ target: { kind: \"refusal\", code: " + quote(reading.namespace + "." + code) + " }, label: { " + localesFor(arabic).map(locale => quote(locale) + ": " + quote(isArabic(locale) && arabic || label)).join(", ") + " } }")
  if (!lexicon) return [{ from: reading.module.source.length, to: reading.module.source.length, text: labelList(reading, written.join(", ")) }]
  const fresh: string[] = [], patches: { from: number; to: number; text: string }[] = []
  for (const [at, { code }] of named.entries()) {
    const old = lexicon.refusals.get(reading.namespace + "." + code)
    if (old) patches.push({ from: old.getStart(reading.file), to: old.getEnd(), text: written[at]! })
    else fresh.push(written[at]!)
  }
  return fresh.length ? [...patches, extended(lexicon.entries, fresh)] : patches
}

const extended = (list: ts.ArrayLiteralExpression, items: string[]) => {
  const last = list.elements.at(-1)
  return last ? { from: last.getEnd(), to: last.getEnd(), text: ", " + items.join(", ") } : { from: list.getStart() + 1, to: list.getStart() + 1, text: items.join(", ") }
}

function relisted(list: ts.ArrayLiteralExpression, nodes: readonly ts.Node[], items: string[]) {
  const { elements } = list, gone = elements.map(item => nodes.some(node => item.getStart() <= node.getStart() && item.getEnd() >= node.getEnd()))
  if (elements.length && gone.every(Boolean)) return [{ from: elements[0]!.getStart(), to: elements.end, text: items.join(", ") }]
  const kept = gone.indexOf(false)
  return [...elements.flatMap((item, at) => !gone[at] ? [] : at < kept ? [{ from: item.getStart(), to: elements[at + 1]!.getStart(), text: "" }] : [{ from: elements[at - 1]!.getEnd(), to: item.getEnd(), text: "" }]),
    ...items.length ? [extended(list, items)] : []]
}

function patched(source: string, patches: { from: number; to: number; text: string }[]) {
  const ordered = patches.map((patch, at) => ({ ...patch, at })).sort((left, right) => right.from - left.from || right.at - left.at)
  for (const [at, patch] of ordered.entries()) if (at && patch.to > ordered[at - 1]!.from) throw Error("Two rule changes touch the same line of the source. Publish one of them first.")
  return ordered.reduce((text, patch) => text.slice(0, patch.from) + patch.text + text.slice(patch.to), source)
}
