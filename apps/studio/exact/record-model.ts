import type { AppDesign, AppField, AppRule, AppRole, AppStep, Comparison, RecordModel } from "./blueprint.ts"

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
const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)
const exact = (value: Record<string, unknown>, path: string, keys: readonly string[]) => {
  const allowed = new Set(keys)
  const missing = keys.filter(key => !Object.hasOwn(value, key))
  const extra = Object.keys(value).filter(key => !allowed.has(key))
  if (missing.length || extra.length)
    fail(path, `expected exactly ${keys.join(", ")}${missing.length ? `; missing ${missing.join(", ")}` : ""}${extra.length ? `; remove ${extra.join(", ")}` : ""}`)
}
const controls = /[\x00-\x1f\x7f\u2028\u2029\u202a-\u202e\u2066-\u2069]/
const bytes = (value: string) => new TextEncoder().encode(value).length
const keyPattern = /^[a-z][a-z0-9_]{0,23}$/
const stagePattern = /^[a-z][a-z0-9_]{0,23}$/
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

function name(value: unknown, path: string, pattern = keyPattern) {
  if (typeof value !== "string" || !pattern.test(value)) fail(path, "use a lowercase identifier with letters, digits and underscores, up to 24 characters")
  if (reserved.has(value)) fail(path, "this identifier is reserved")
  return value
}

function label(value: unknown, path: string, max = 120) {
  if (typeof value !== "string" || !value.trim() || bytes(value) > max || controls.test(value))
    fail(path, `use readable text up to ${max} bytes`)
}

function date(value: string) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value) || !Number.isFinite(Date.parse(value)) ||
      new Date(value).toISOString().slice(0, 10) !== value) return false
  return true
}

function appField(value: unknown, path: string): AppField {
  if (!record(value)) fail(path, "expected a field object")
  exact(value, path, ["key", "label", "kind", "required"])
  const key = name(value.key, `${path}.key`)
  if (fixedFields.has(key)) fail(`${path}.key`, "this field is provided by the record lifecycle")
  label(value.label, `${path}.label`)
  if (!["text", "int", "bool", "date"].includes(String(value.kind))) fail(`${path}.kind`, "choose text, int, bool or date")
  if (typeof value.required !== "boolean") fail(`${path}.required`, "choose true or false")
  if (value.kind === "date" && value.required !== true) fail(`${path}.required`, "date fields must be required")
  return value as unknown as AppField
}

function appRole(value: unknown, path: string): AppRole {
  if (!record(value)) fail(path, "expected a role object")
  exact(value, path, ["key", "label", "create", "edit"])
  const key = name(value.key, `${path}.key`)
  label(value.label, `${path}.label`)
  if (typeof value.create !== "boolean" || typeof value.edit !== "boolean")
    fail(path, "create and edit must be true or false")
  return value as unknown as AppRole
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
    if (!date(value)) fail(`${path}.value`, "use a real ISO date in YYYY-MM-DD format")
    return
  }
  if (field.kind === "bool") {
    if (value !== "true" && value !== "false") fail(`${path}.value`, "use true or false for a boolean field")
    return
  }
  if (!/^-?(0|[1-9]\d*)$/.test(value) || !Number.isSafeInteger(Number(value)) ||
      Number(value) < -1000000000 || Number(value) > 1000000000)
    fail(`${path}.value`, "use an integer from -1000000000 through 1000000000")
}

export function appComparison(value: unknown, path: string, fields: Map<string, AppField>) {
  if (!record(value)) fail(path, "expected a comparison")
  exact(value, path, ["field", "operator", "value"])
  if (typeof value.field !== "string" || !fields.has(value.field)) fail(`${path}.field`, "choose a field from this model")
  if (!["eq", "ne", "gt", "ge", "lt", "le", "present"].includes(String(value.operator))) fail(`${path}.operator`, "choose eq, ne, gt, ge, lt, le or present")
  if (typeof value.value !== "string") fail(`${path}.value`, "enter a text value")
  if (controls.test(value.value) || bytes(value.value) > 120) fail(`${path}.value`, "remove control characters and use at most 120 bytes")
  ruleValue(value as unknown as AppRule, fields.get(value.field)!, path)
}

function appRule(value: unknown, path: string, fields: Map<string, AppField>): AppRule {
  if (!record(value)) fail(path, "expected a rule object")
  const required = ["key", "label", "on", "field", "operator", "value"]
  const allowed = [...required, "kind", "combine", "conditions", "when"]
  const missing = required.filter(key => !Object.hasOwn(value, key))
  const extra = Object.keys(value).filter(key => !allowed.includes(key))
  if (missing.length || extra.length) fail(path, `expected ${required.join(", ")}${missing.length ? `; missing ${missing.join(", ")}` : ""}${extra.length ? `; remove ${extra.join(", ")}` : ""}`)
  const key = name(value.key, `${path}.key`)
  if (fixedRefusals.has(key)) fail(`${path}.key`, "this refusal name is reserved by the model runtime")
  label(value.label, `${path}.label`)
  if (value.kind !== undefined && !["condition", "different_creator", "different_updater", "different_both"].includes(String(value.kind))) fail(`${path}.kind`, "choose condition, different_creator, different_updater or different_both")
  if (value.combine !== undefined && value.combine !== "all" && value.combine !== "any") fail(`${path}.combine`, "choose all or any")
  if (value.kind !== undefined && value.kind !== "condition" && (value.field !== "" || value.operator !== "present" || value.value !== "")) fail(path, "independent review rules use an empty primary comparison")
  if ((value.kind === undefined || value.kind === "condition") && (typeof value.field !== "string" || !fields.has(value.field))) fail(`${path}.field`, "choose a field from this model")
  if (!["eq", "ne", "gt", "ge", "lt", "le", "present"].includes(String(value.operator))) fail(`${path}.operator`, "choose eq, ne, gt, ge, lt, le or present")
  if (typeof value.value !== "string") fail(`${path}.value`, "enter a text value")
  if (controls.test(value.value) || bytes(value.value) > 120) fail(`${path}.value`, "remove control characters and use at most 120 bytes")
  const rule = value as unknown as AppRule
  if (rule.kind === undefined || rule.kind === "condition") ruleValue(rule, fields.get(rule.field)!, path)
  if (rule.kind && rule.kind !== "condition" && (rule.conditions?.length || rule.combine !== undefined)) fail(path, "independent review rules cannot have a primary condition or combine mode")
  if (rule.conditions !== undefined) {
    if (!Array.isArray(rule.conditions) || rule.conditions.length > 7) fail(`${path}.conditions`, "add no more than 7 additional conditions")
    rule.conditions.forEach((condition, index) => appComparison(condition, `${path}.conditions[${index}]`, fields))
  }
  if (rule.when !== undefined) {
    if (!Array.isArray(rule.when) || rule.when.length > 6) fail(`${path}.when`, "add no more than 6 prerequisite conditions")
    rule.when.forEach((condition, index) => appComparison(condition, `${path}.when[${index}]`, fields))
  }
  return rule
}

function appStep(value: unknown, path: string, roleKeys: Set<string>, fields: Map<string, AppField>): AppStep {
  if (!record(value)) fail(path, "expected a workflow step")
  const required = ["key", "label", "from", "to", "role", "independent", "after"]
  const missing = required.filter(key => !Object.hasOwn(value, key))
  const extra = Object.keys(value).filter(key => ![...required, "when", "task"].includes(key))
  if (missing.length || extra.length) fail(path, `expected ${required.join(", ")}${missing.length ? `; missing ${missing.join(", ")}` : ""}${extra.length ? `; remove ${extra.join(", ")}` : ""}`)
  const key = name(value.key, `${path}.key`)
  if (fixedActions.has(key)) fail(`${path}.key`, "this action name is reserved by the model runtime or all-changes policy target")
  label(value.label, `${path}.label`)
  const from = name(value.from, `${path}.from`, stagePattern)
  const to = name(value.to, `${path}.to`, stagePattern)
  if (from === to) fail(path, "a workflow step must change the stage")
  if (typeof value.role !== "string" || !roleKeys.has(value.role)) fail(`${path}.role`, "choose a role from this model")
  if (Object.hasOwn(value, "task") && typeof value.task !== "boolean") fail(`${path}.task`, "choose true or false")
  if (typeof value.independent !== "boolean") fail(`${path}.independent`, "choose true or false")
  if (value.after !== "record" && value.after !== "queue") fail(`${path}.after`, "choose record or queue")
  if (value.when !== undefined) {
    if (!Array.isArray(value.when) || value.when.length > 6) fail(`${path}.when`, "add no more than 6 routing conditions")
    value.when.forEach((condition, index) => appComparison(condition, `${path}.when[${index}]`, fields))
  }
  return value as unknown as AppStep
}

export function checkModel(app: AppDesign): void {
  if (!record(app)) fail("app", "expected an app design")
  if (typeof app.id !== "string" || !/^[a-z][a-z0-9-]{0,23}$/.test(app.id))
    fail("app.id", "use a lowercase app id with hyphens, up to 24 characters")
  if (app.history !== undefined && typeof app.history !== "boolean") fail("app.history","choose whether to record step history")
  const modelValue: unknown = app.model
  if (!record(modelValue)) fail("model", "expected a record model")
  exact(modelValue, "model", ["fields", "roles", "rules", "initial", "steps"])
  if (!Array.isArray(modelValue.fields) || modelValue.fields.length < 1 || modelValue.fields.length > 16)
    fail("model.fields", "add between 1 and 16 fields")
  const fields = modelValue.fields.map((field, index) => appField(field, `model.fields[${index}]`))
  const fieldKeys = new Set<string>()
  for (const field of fields) {
    if (fieldKeys.has(field.key)) fail("model.fields", `field ${field.key} appears more than once`)
    fieldKeys.add(field.key)
  }
  if (!Array.isArray(modelValue.roles) || modelValue.roles.length < 1 || modelValue.roles.length > 12)
    fail("model.roles", "add between 1 and 12 roles")
  const roles = modelValue.roles.map((role, index) => appRole(role, `model.roles[${index}]`))
  const roleKeys = new Set<string>()
  for (const role of roles) {
    if (roleKeys.has(role.key)) fail("model.roles", `role ${role.key} appears more than once`)
    roleKeys.add(role.key)
  }
  if (!roles.some(role => role.create)) fail("model.roles", "assign create access to at least one role")
  if (!roles.some(role => role.edit)) fail("model.roles", "assign edit access to at least one role")
  const initial = name(modelValue.initial, "model.initial", stagePattern)
  if (!Array.isArray(modelValue.steps) || modelValue.steps.length > 20)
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
  if (!Array.isArray(modelValue.rules) || modelValue.rules.length > 24)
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
