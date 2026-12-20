import type { AppDesign, AppField, AppRule, AppRole, AppStep, Comparison, RecordModel, CompanyObject } from "./blueprint.ts"

export function recordDisplayFields(app: AppDesign, fields = app.model.fields) {
  const titleField = fields.find(field => field.key === app.titleField) ??
    fields.find(field => field.kind === "text") ?? fields[0]!
  const summaryField = fields.find(field => field.key === app.summaryField) ?? fields.find(f => f.kind === "int" && f.key !== titleField.key)
  return { titleField, summaryField: summaryField?.key === titleField.key ? undefined : summaryField }
}

export function fieldValue(field: AppField, value: unknown): string {
  if (field.kind === "bool") return value === true ? "true" : "false"
  if (field.kind === "int") return typeof value === "number" && Number.isSafeInteger(value) ? String(value) : ""
  return typeof value === "string" ? value : ""
}

export function stageLabel(key:string) {
  return key.replaceAll("_"," ").replace(/^./, c => c.toUpperCase())
}

export function recordHighlights(app:AppDesign, values:Record<string,unknown>, stage:string) {
  const {titleField,summaryField}=recordDisplayFields(app)
  const featured=app.blocks?.filter(block=>block.kind==="field") ?? []
  const highlight=(field:AppField,label:string)=>({id:field.key,label,value:fieldValue(field,values[field.key]) || "—"})
  if (featured.length) return featured.map(block=>highlight(app.model.fields.find(field=>field.key===block.field)!,block.label))
  const field=summaryField ?? app.model.fields.find(field=>field.key!==titleField.key)
  return [
    ...(field ? [highlight(field,field.label)] : []),
    ...(app.model.steps.length ? [{id:"stage",label:"Stage",value:stageLabel(stage)}] : []),
  ].filter(item=>item.value!=="—")
}

export function progressForRecord(app: AppDesign, stage: string) {
  const stages = new Set([app.model.initial, ...app.model.steps.flatMap(step => [step.from, step.to])])
  if (stages.size < 2 || stages.size > 5) return []
  const outgoing = new Map<string,string>()
  const incoming = new Set<string>()
  for (const step of app.model.steps) {
    if (step.when?.length) return []
    if (outgoing.has(step.from) || incoming.has(step.to)) return []
    outgoing.set(step.from,step.to)
    incoming.add(step.to)
  }
  const path: string[] = []
  const visited = new Set<string>()
  let current = app.model.initial
  while (!visited.has(current)) {
    visited.add(current)
    path.push(current)
    const next = outgoing.get(current)
    if (!next) break
    current = next
  }
  if ((visited.has(current) && outgoing.has(current)) || path.length !== stages.size || !stages.has(stage)) return []
  const currentIndex = path.indexOf(stage)
  if (currentIndex < 0) return []
  return path.map((key,index) => ({
    id:key,
    label:stageLabel(key),
    state:index < currentIndex ? "done" as const : index === currentIndex ? "current" as const : "upcoming" as const,
  }))
}

function fail(path: string, message: string): never {
  throw Error(`${path}: ${message}`)
}
const controls = /[\x00-\x1f\x7f\u2028\u2029\u202a-\u202e\u2066-\u2069]/
export const recordTextBytes = 120
export const recordIntLimit = 1_000_000_000
export const recordKeyPattern = /^[a-z][a-z0-9_]{0,23}$/
export const recordTextFits = (value:string) => new TextEncoder().encode(value).length <= recordTextBytes
export const isRecordInteger = (value:string) => /^-?(0|[1-9]\d*)$/.test(value) && Math.abs(Number(value)) <= recordIntLimit
export const isRecordDate = (value:string) => /^\d{4}-\d{2}-\d{2}$/.test(value) &&
  Number.isFinite(Date.parse(value)) && new Date(value).toISOString().slice(0,10)===value
const reserved = new Set([
  "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete",
  "do", "else", "enum", "export", "extends", "false", "finally", "for", "function", "if", "import",
  "in", "instanceof", "new", "null", "return", "super", "switch", "this", "throw", "true", "try",
  "typeof", "var", "void", "while", "with", "yield", "implements", "interface", "let", "package",
  "private", "protected", "public", "static", "as", "asserts", "any", "boolean", "constructor", "declare",
  "infer", "is", "keyof", "module", "namespace", "never", "number", "object", "readonly", "require",
  "string", "symbol", "type", "unique", "unknown", "from", "global", "of", "then", "toJSON", "__proto__",
])
const fixedFields = new Set(["id", "code", "label", "reference", "stage", "revision", "created_by", "updated_by", "updated_at"])
const fixedActions = new Set(["create", "edit", "domain", "reader", "permissions", "all"])
const fixedRefusals = new Set(["stale_revision", "wrong_stage", "edit_locked", "revision_exhausted", "independent_step", "missing_field", "route_condition"])

function name(value: unknown, path: string) {
  if (typeof value !== "string" || !recordKeyPattern.test(value)) fail(path, "use a lowercase identifier with letters, digits and underscores, up to 24 characters")
  if (reserved.has(value)) fail(path, "this identifier is reserved")
  return value
}

function label(value: unknown, path: string) {
  if (typeof value !== "string" || !value.trim() || !recordTextFits(value) || controls.test(value))
    fail(path, `use readable text up to ${recordTextBytes} bytes`)
}

function appField(value: AppField, path: string): AppField {
  const key = name(value.key, `${path}.key`)
  if (fixedFields.has(key)) fail(`${path}.key`, "this field is provided by the record lifecycle")
  label(value.label, `${path}.label`)
  if (value.kind === "date" && value.required !== true) fail(`${path}.required`, "date fields must be required")
  return value
}

function appRole(value: AppRole, path: string): AppRole {
  name(value.key, `${path}.key`)
  label(value.label, `${path}.label`)
  return value
}

export function supportsComparison(kind:string,operator:string) {
  if (operator === "present") return kind === "text"
  if (operator === "eq" || operator === "ne") return true
  return kind === "int" && ["gt","ge","lt","le"].includes(operator)
}

export function conditionMatches(value: unknown,field:AppField,condition:Comparison) {
  if (value === undefined || value === null || !supportsComparison(field.kind,condition.operator)) return false
  if (condition.operator === "present") return typeof value === "string" && value.trim() !== ""
  const expected=field.kind === "int" ? Number(condition.value) : field.kind === "bool" ? condition.value === "true" : condition.value
  if (condition.operator === "eq") return value === expected
  if (condition.operator === "ne") return value !== expected
  if (typeof value !== "number" || typeof expected !== "number") return false
  return condition.operator === "gt" ? value > expected : condition.operator === "ge" ? value >= expected : condition.operator === "lt" ? value < expected : condition.operator === "le" && value <= expected
}

function ruleValue(rule: AppRule, field: AppField, path: string) {
  const { operator, value } = rule
  if (!supportsComparison(field.kind,operator)) fail(`${path}.operator`,operator === "present"
    ? "Has a value is for text. Compare numbers, dates and switches with a specific value."
    : "ordered comparisons are supported for integer fields only")
  if (operator === "present") {
    if (value !== "") fail(`${path}.value`, "leave value empty for the present rule")
    return
  }
  if (field.kind === "text") {
    label(value, `${path}.value`)
    return
  }
  if (field.kind === "date") {
    if (!isRecordDate(value)) fail(`${path}.value`, "use a real ISO date in YYYY-MM-DD format")
    return
  }
  if (field.kind === "bool") {
    if (value !== "true" && value !== "false") fail(`${path}.value`, "use true or false for a boolean field")
    return
  }
  if (!isRecordInteger(value))
    fail(`${path}.value`, "use an integer from -1000000000 through 1000000000")
}

export function appComparison(comparison: Comparison, path: string, fields: Map<string, AppField>) {
  if (!fields.has(comparison.field)) fail(`${path}.field`, "choose a field from this model")
  if (controls.test(comparison.value) || !recordTextFits(comparison.value)) fail(`${path}.value`, "remove control characters and use at most 120 bytes")
  ruleValue(comparison as unknown as AppRule, fields.get(comparison.field)!, path)
}

function appRule(value: AppRule, path: string, fields: Map<string, AppField>): AppRule {
  const key = name(value.key, `${path}.key`)
  if (fixedRefusals.has(key)) fail(`${path}.key`, "this refusal name is reserved by the model runtime")
  label(value.label, `${path}.label`)
  if (value.kind !== undefined && value.kind !== "condition" && (value.field !== "" || value.operator !== "present" || value.value !== "")) fail(path, "independent review rules use an empty primary comparison")
  if ((value.kind === undefined || value.kind === "condition") && !fields.has(value.field)) fail(`${path}.field`, "choose a field from this model")
  if (controls.test(value.value) || !recordTextFits(value.value)) fail(`${path}.value`, "remove control characters and use at most 120 bytes")
  if (value.kind === undefined || value.kind === "condition") ruleValue(value, fields.get(value.field)!, path)
  if (value.kind && value.kind !== "condition" && (value.conditions?.length || value.combine !== undefined)) fail(path, "independent review rules cannot have a primary condition or combine mode")
  if (value.conditions !== undefined) {
    if (value.conditions.length > 7) fail(`${path}.conditions`, "add no more than 7 additional conditions")
    value.conditions.forEach((condition, index) => appComparison(condition, `${path}.conditions[${index}]`, fields))
  }
  if (value.when !== undefined) {
    if (value.when.length > 6) fail(`${path}.when`, "add no more than 6 prerequisite conditions")
    value.when.forEach((condition, index) => appComparison(condition, `${path}.when[${index}]`, fields))
  }
  return value
}

function appStep(value: AppStep, path: string, roleKeys: Set<string>, fields: Map<string, AppField>): AppStep {
  const key = name(value.key, `${path}.key`)
  if (fixedActions.has(key)) fail(`${path}.key`, "this action name is reserved by the model runtime or all-changes policy target")
  label(value.label, `${path}.label`)
  const from = name(value.from, `${path}.from`)
  const to = name(value.to, `${path}.to`)
  if (from === to) fail(path, "a workflow step must change the stage")
  if (!roleKeys.has(value.role)) fail(`${path}.role`, "choose a role from this model")
  if (value.when !== undefined) {
    if (value.when.length > 6) fail(`${path}.when`, "add no more than 6 routing conditions")
    value.when.forEach((condition, index) => appComparison(condition, `${path}.when[${index}]`, fields))
  }
  return value as unknown as AppStep
}

export function checkModel(app: AppDesign | CompanyObject): void {
  if ("id" in app && (typeof app.id !== "string" || !/^[a-z][a-z0-9-]{0,23}$/.test(app.id)))
    fail("app.id", "use a lowercase app id with hyphens, up to 24 characters")
  const modelValue: RecordModel = app.model
  if (modelValue.fields.length < 1 || modelValue.fields.length > 16)
    fail("model.fields", "add between 1 and 16 fields")
  const fields = modelValue.fields.map((field, index) => appField(field, `model.fields[${index}]`))
  const fieldKeys = new Set<string>()
  for (const field of fields) {
    if (fieldKeys.has(field.key)) fail("model.fields", `field ${field.key} appears more than once`)
    fieldKeys.add(field.key)
  }
  if (modelValue.roles.length < 1 || modelValue.roles.length > 12)
    fail("model.roles", "add between 1 and 12 roles")
  const roles = modelValue.roles.map((role, index) => appRole(role, `model.roles[${index}]`))
  const roleKeys = new Set<string>()
  for (const role of roles) {
    if (roleKeys.has(role.key)) fail("model.roles", `role ${role.key} appears more than once`)
    roleKeys.add(role.key)
  }
  if (!roles.some(role => role.create)) fail("model.roles", "assign create access to at least one role")
  if (!roles.some(role => role.edit)) fail("model.roles", "assign edit access to at least one role")
  const initial = app.kind === "records" || modelValue.initial !== ""
    ? name(modelValue.initial, "model.initial") : ""
  if (modelValue.steps.length > 20)
    fail("model.steps", "add no more than 20 workflow steps")
  const steps = modelValue.steps.map((step, index) => appStep(step, `model.steps[${index}]`, roleKeys, new Map(fields.map(field => [field.key, field]))))
  const stepKeys = new Set<string>()
  for (const step of steps) {
    if (stepKeys.has(step.key)) fail("model.steps", `step ${step.key} appears more than once`)
    stepKeys.add(step.key)
  }
  const stages = new Set([initial, ...steps.map(step => step.to)])
  for (const step of steps) if (!stages.has(step.from)) fail(`model.steps.${step.key}.from`, "the source stage is not reachable in this workflow")
  const reachable = new Set([initial])
  let changed = true
  while (changed) {
    changed = false
    for (const step of steps) if (reachable.has(step.from) && !reachable.has(step.to)) {
      reachable.add(step.to)
      changed = true
    }
  }
  for (const step of steps) if (!reachable.has(step.from))
    fail(`model.steps.${step.key}.from`, "add a path from the initial stage before this transition")
  if (modelValue.rules.length > 24)
    fail("model.rules", "add no more than 24 rules")
  const fieldIndex = new Map(fields.map(field => [field.key, field]))
  const rules = modelValue.rules.map((rule, index) => appRule(rule, `model.rules[${index}]`, fieldIndex))
  const ruleKeys = new Set<string>()
  for (const rule of rules) {
    if (ruleKeys.has(rule.key)) fail("model.rules", `rule ${rule.key} appears more than once`)
    if (fixedRefusals.has(rule.key)) fail(`model.rules.${rule.key}`, "this refusal name is reserved by the model runtime")
    ruleKeys.add(rule.key)
    if (rule.on !== "all" && rule.on !== "create" && rule.on !== "edit" && !stepKeys.has(rule.on))
      fail(`model.rules.${rule.key}.on`, "choose all, create, edit or a workflow step in this model")
    if (rule.kind && rule.kind !== "condition" && (rule.on === "create" || rule.on === "all")) fail(`model.rules.${rule.key}.on`, "independent review applies only to edits or named workflow steps")
  }
}
