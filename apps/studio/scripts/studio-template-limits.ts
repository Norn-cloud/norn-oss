import type { Expression, ObjectExpression, ObjectProperty } from "oxc-parser"
import { explicitProperty, parseSource, stringLiteral, variables } from "./source-ast.ts"
import { amountInMinorUnits, maximumInMinorUnits, type CompanyObject, type AppRule } from "../exact/blueprint.ts"

const amounts = [
  { id: "open_receivable", label: "Open receivable", input: "amount_minor" },
  { id: "record_report", label: "Record buyer report", input: "reported_minor" },
  { id: "record_credit", label: "Record statement entry", input: "amount_minor" },
  { id: "correct_credit", label: "Correct statement entry", input: "amount_minor" },
  { id: "propose_allocation", label: "Request approval", input: "amount_minor" },
]
const shifts = [{ id: "open_shift", label: "Open shift", input: "expected_balance" }]
const inverse = { eq: "ne", ne: "eq", le: "gt", lt: "ge", ge: "lt", gt: "le" } as const
const labels = { eq: "equal to", ne: "different from", le: "at most", lt: "less than", ge: "at least", gt: "more than" }

export const amountOperators = Object.entries(labels).map(([id,label]) => ({ id, label: label[0]!.toUpperCase() + label.slice(1) }))
export const amountActions = (app: CompanyObject) => app.kind === "receivables" ? amounts : app.kind === "cash-count" ? shifts : []

export function templateCondition(app: CompanyObject, rule: AppRule) {
  const name = amountActions(app).find(action => action.id === rule.on)?.label
  if (!name || rule.operator === "present") throw Error("Select an action with an amount.")
  return name + " · amount " + labels[rule.operator] + " " + rule.value + (app.kind === "cash-count" ? " in the till currency" : " in the transaction currency")
}

export function minor(value: string) {
  const result = amountInMinorUnits(value)
  if (result === undefined)
    throw Error("Use an amount with at most two decimal places. Omit the currency sign, leading zeros and thousands separators.")
  return result
}

export const moneyLimit = (app: CompanyObject) => maximumInMinorUnits(app.kind === "cash-count")

export function checkTemplateRules(app: CompanyObject) {
  const { rules } = app.model
  if (!Array.isArray(rules) || rules.length > 24) throw Error("Use at most 24 amount rules per app.")
  const max = moneyLimit(app)
  const keys = new Set<string>()
  for (const rule of rules) {
    if (!rule || Object.keys(rule).sort().join() !== "field,key,label,on,operator,value" ||
      !amountActions(app).some(action => action.id === rule.on) || rule.field !== "amount" ||
      typeof rule.operator !== "string" || !Object.hasOwn(inverse, rule.operator))
      throw Error("Choose a supported action and amount comparison.")
    if (typeof rule.key !== "string" || !/^[a-z][a-z0-9_]{0,23}$/.test(rule.key) || keys.has(rule.key))
      throw Error("Use a unique key of up to 24 lowercase letters, digits and underscores, starting with a letter.")
    if (typeof rule.label !== "string" || !rule.label.trim() || rule.label.length > 120 || /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(rule.label))
      throw Error("Give each rule a refusal message of up to 120 characters.")
    if (minor(rule.value) > max) throw Error("Enter an amount up to " + max / 100 + ".")
    keys.add(rule.key)
  }
  for (const target of amountActions(app)) {
    let low = app.kind === "cash-count" ? 0 : 1, high = max
    const excluded = new Set<number>()
    for (const rule of rules.filter(rule => rule.on === target.id)) {
      const bound = minor(rule.value)
      if (rule.operator === "ne") excluded.add(bound)
      if (["eq","gt","ge"].includes(rule.operator)) low = Math.max(low, bound + (rule.operator === "gt" ? 1 : 0))
      if (["eq","lt","le"].includes(rule.operator)) high = Math.min(high, bound - (rule.operator === "lt" ? 1 : 0))
    }
    while (excluded.has(low)) low++
    if (low > high) throw Error("The rules for “" + target.label + "” leave no possible amount. Change a limit.")
  }
}

function prop(object: ObjectExpression, name: string) {
  const matches = object.properties.filter((p): p is ObjectProperty => explicitProperty(p) &&
    p.key.type === "Identifier" && p.key.name === name)
  if (matches.length !== 1) throw Error("The installed action needs one " + name + " declaration.")
  return matches[0]!.value
}

export function applyTemplateRules(app: CompanyObject, source: string) {
  checkTemplateRules(app)
  if (!app.model.rules.length) return source
  const domain = app.kind === "cash-count" ? "treasury" : "receivables"
  const file = parseSource(source)
  const patches: { at: number; text: string }[] = []
  function append(array: Expression, entries: string[]) {
    if (array.type !== "ArrayExpression" || !array.elements.length || array.elements.some(item => !item || item.type === "SpreadElement"))
      throw Error("The installed action must declare its own refusal list.")
    const comma = file.tokens(array.elements.at(-1)!.end, array.end - 1) === "," ? "" : ","
    patches.push({ at: array.end - 1, text: comma + "\n      " + entries.join(",\n      ") + ",\n    " })
  }
  const symbols = new Set<string>()
  for (const { statement, node } of variables(file)) {
    for (const variable of node.declarations) {
      const call = variable.init
      if (call?.type !== "CallExpression" || file.text(call.callee) !== "Norn.action") continue
      const action = call.arguments[1]
      if (action?.type !== "ObjectExpression") continue
      const id = prop(action,"id")
      const target = amountActions(app).find(t => stringLiteral(id) && t.id === id.value)
      if (!target) continue
      const limits = app.model.rules.filter(rule => rule.on === target.id)
      if (!limits.length) continue
      const decide = prop(action,"decide")
      const inputs = prop(action,"input")
      if (!call.arguments[0] || file.text(call.arguments[0]) !== domain || inputs.type !== "ObjectExpression" ||
        decide.type !== "ArrowFunctionExpression" || decide.params[0]?.type !== "Identifier" || decide.params[0].name !== "ctx" ||
        decide.body.type !== "ParenthesizedExpression" || decide.body.expression.type !== "ObjectExpression")
        throw Error("Review the installed action signature for " + target.label + ".")
      const type = file.text(prop(inputs,target.input))
      if (type !== (app.kind === "cash-count" ? "Amount" : "PositiveMinor"))
        throw Error("The underlying amount type changed. Review the template before publishing.")
      const declarations: string[] = [], checks: string[] = [], names: string[] = []
      for (const rule of limits) {
        const name = "Limit_" + rule.key
        if (symbols.has(name) || rule.operator === "present") throw Error("The amount rule does not have a unique action.")
        symbols.add(name)
        const value = app.kind === "cash-count" ? "E.dec(" + JSON.stringify(rule.value) + ")" : String(minor(rule.value))
        const condition = "E." + inverse[rule.operator] + "(ctx.input." + target.input + ", " + value + ")"
        declarations.push("export const " + name + " = Norn.refusal(" + domain + ", { code: \"limit_" + rule.key + "\", status: \"invalid\" })")
        names.push(name)
        checks.push("Norn.refuseIf(" + condition + ", " + name + ")")
      }
      patches.push({ at: statement.start, text: declarations.join("\n") + "\n\n" })
      append(prop(action,"refusal"), names)
      append(prop(decide.body.expression,"refuse"), checks)
    }
  }
  if (symbols.size !== app.model.rules.length) throw Error("An action required by an amount limit is missing from the installed template.")
  for (const {at,text} of patches.sort((a,b) => b.at - a.at)) source = source.slice(0,at) + text + source.slice(at)
  return source
}
