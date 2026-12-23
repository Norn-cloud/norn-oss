import type { AppDesign, AppField, AppRule, AppRole, AppStep, Comparison, RecordModel, CompanyObject } from "./blueprint.ts"
import { isArabic, listed } from "./area-text.ts"
import { calculate, comparableMeasures, compared, compareExact, exactValue, fieldMeasures, measureOf, parseFormula } from "./formula.ts"

const titleKeys = ["display_name", "name", "title", "label", "customer", "reference", "code"]
const opaqueId = /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|(?:sha256:)?[0-9a-f]{32,}|[0-9A-HJKMNP-TV-Z]{26})$/i
const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
const grouped = (digits: string) => digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",")

export function formatNumber(value: string | number): string {
  const text = typeof value === "number" ? (Number.isSafeInteger(value) ? String(value) : "") : value.trim()
  const match = /^([-−]?)(0|[1-9]\d*)(\.\d+)?$/.exec(text)
  if (!match) return typeof value === "number" ? "" : value
  return (match[1] ? "−" : "") + grouped(match[2]!) + (match[3] ?? "")
}

export function formatMoney(value: string, currency: string): string {
  const numeric = /^[-−]?(0|[1-9]\d*)(\.\d+)?$/.test(value.trim())
  return numeric && /^[A-Z]{3}$/.test(currency) ? formatNumber(value) + " " + currency : formatNumber(value)
}

const shownItems = 4


export const shortList = (items: readonly string[]) => listed(items.length > shownItems ? [...items.slice(0, shownItems), "+" + formatNumber(items.length - shownItems)] : items)

export const namedPart = (key: string, part: unknown, text: string) =>
  text && (typeof part === "number" || typeof part === "boolean") ? humanize(key) + " " + text : text

export const spread = (value: unknown): unknown => {
  if (typeof value !== "string" || !/^[[{]/.test(value)) return value
  try { return JSON.parse(value) } catch { return value }
}

export function plainText(raw: unknown, locale = "en"): string {
  const value = spread(raw)
  if (value === undefined || value === null) return ""
  if (Array.isArray(value)) return shortList(value.map(part => plainText(part, locale)).filter(Boolean))
  if (typeof value === "object") return Object.entries(value).map(([key, part]) => namedPart(key, part, plainText(part, locale))).filter(Boolean).join(" · ")
  if (typeof value === "boolean") return formatBoolean(value, locale)
  if (typeof value === "number") return formatNumber(value)
  const text = String(value)
  return /^\d{4}-\d\d-\d\d$/.test(text) ? localDate(text, locale) : /^\d{4}-\d\d-\d\dT[\d:.]+Z$/.test(text) ? localInstant(text, locale) : text
}

export const formatBoolean = (value: boolean, locale = "en") => isArabic(locale) ? (value ? "نعم" : "لا") : value ? "Yes" : "No"

const english = (locale: string) => /^en(-|$)/i.test(locale)
const turned = (text: string, locale: string) => readsRight(locale) ? "\u2067" + text + "\u2069" : text
export const signedText = (text: string, locale: string) => readsRight(locale) ? text.replace(/^[+\u2212](?:\$|[A-Z]{3}\u00a0)?\d[\d,.]*%?/, "\u2066$&\u2069") : text

function localDay(value: string, locale: string): string {
  if (english(locale)) return formatDate(value)
  const day = new Date(value + "T00:00:00Z")
  return formatDate(value) === value || !Number.isFinite(day.getTime()) ? value
    : new Intl.DateTimeFormat(locale + "-u-ca-gregory-nu-latn", { timeZone: "UTC", day: "numeric", month: "short", year: "numeric" }).format(day)
}

export const localDate = (value: string, locale = "en") => {
  const text = localDay(value, locale)
  return text === value ? value : turned(text, locale)
}

export const localShortDate = (value: string, locale = "en") =>
  english(locale) ? formatDate(value).replace(/ \d{4}$/, "")
    : turned(new Intl.DateTimeFormat(locale + "-u-ca-gregory-nu-latn", { timeZone: "UTC", day: "numeric", month: "short" }).format(new Date(value + "T00:00:00Z")), locale)

const two = (part: number) => String(part).padStart(2, "0")

export function wallTime(value: string): string {
  const at = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|\+00:00)$/.test(value) ? new Date(value) : null
  return !at || !Number.isFinite(at.getTime()) || at.getTimezoneOffset() === 0 ? value
    : at.getFullYear() + "-" + two(at.getMonth() + 1) + "-" + two(at.getDate()) + "T" + two(at.getHours()) + ":" + two(at.getMinutes())
}

export const localDayOf = (value: string) => wallTime(value).slice(0, 10)

export function localInstant(value: string, locale = "en") {
  const text = formatInstant(value)
  if (english(locale) || text === value) return text
  const day = localDay(localDayOf(value), locale)
  return turned(day + " · " + text.slice(text.indexOf(", ") + 2), locale)
}

export const clockTime = (iso: string, locale = "en") => localInstant(wallTime(iso).replace(/(?:Z|\+00:00)$/, ""), locale)

export function formatDate(value: string): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value)
  const month = match ? months[Number(match[2]) - 1] : undefined
  return match && month ? Number(match[3]) + " " + month + " " + match[1] : value
}

export function formatInstant(value: string): string {
  const match = /^(\d{4}-\d{2}-\d{2})T(\d{2}):(\d{2})(?::\d{2}(?:\.\d+)?)?(Z|[+-]\d{2}:\d{2})?$/.exec(wallTime(value))
  if (!match) return value
  const day = formatDate(match[1]!)
  if (day === match[1]) return value
  const zone = match[4] === "Z" || match[4] === "+00:00" ? " UTC" : match[4] ? " " + match[4].replace("-", "−") : ""
  return day + ", " + match[2] + ":" + match[3] + zone
}

export function humanize(value: string): string {
  return /^[A-Za-z][A-Za-z0-9]*(?:[_-][A-Za-z0-9]+)+$|^[a-z][a-z0-9]*$/.test(value)
    ? value.replace(/[_-]+/g, " ").replace(/^./, c => c.toUpperCase()) : value
}

export function stageLabel(key:string) {
  return key.replaceAll("_"," ").replace(/^./, c => c.toUpperCase())
}

export function isTitleText(value: unknown): value is string {
  if (typeof value !== "string") return false
  const text = value.trim()
  return text !== "" && /[\p{L}\p{N}]/u.test(text) && !opaqueId.test(text) && !/^(?:true|false|null|undefined)$/i.test(text) &&
    !/^[-+−]?\d[\d.,]*$/.test(text) && !/^\d{4}-\d{2}-\d{2}(?:[T ].*)?$/.test(text) && !/^[a-z][a-z0-9]*(?:_[a-z0-9]+)+$/.test(text)
}

export function singular(title: string): string {
  const word = title.trim()
  if (/(?:ss|us|is)$/i.test(word)) return word
  if (/ies$/i.test(word)) return word.slice(0, -3) + "y"
  if (/(?:ss|ch|sh|x|z)es$/i.test(word)) return word.slice(0, -2)
  return /s$/i.test(word) ? word.slice(0, -1) : word
}

export function recordTypeLabel(app: Pick<AppDesign, "title"> & { name?: unknown }): string {
  return typeof app.name === "string" && app.name.trim() ? app.name.trim() : singular(app.title) || "Record"
}

export function newRecordLabel(app: Pick<AppDesign, "title"> & { name?: unknown }, locale = "en"): string {
  const title = app.title.trim(), named = typeof app.name === "string" ? app.name.trim() : ""
  const many = named || title, one = /(?:news|series|species)$/i.test(many) ? many : singular(many)
  if (!/^en\b/i.test(locale) || !/^[a-z]/i.test(one) || (one === many && (!named || named === title))) return "New record"
  return "New " + (/^[A-Z][a-z]/.test(one) ? one[0]!.toLowerCase() + one.slice(1) : one)
}

export function recordDisplayFields(app: AppDesign, fields = app.model.fields) {
  const text = fields.filter(field => field.kind === "text")
  const titleField = fields.find(field => field.key === app.titleField) ??
    titleKeys.map(key => text.find(field => field.key === key)).find(field => field !== undefined) ?? text[0] ?? fields[0]!
  const summaryField = fields.find(field => field.key === app.summaryField) ?? fields.find(f => f.kind === "int" && f.key !== titleField.key)
  return { titleField, summaryField: summaryField?.key === titleField.key ? undefined : summaryField }
}

const blanks = { text: "", int: 0, bool: false, date: null }
export const storedValue = (field: AppField, value: unknown) => field.nullable && (value === null || (field.kind === "date" && value === "")) ? blanks[field.kind] : value

export function fieldValue(field: AppField, value: unknown): string {
  if (field.kind === "bool") return value === true ? "true" : "false"
  if (field.kind === "int") return typeof value === "number" && Number.isSafeInteger(value) ? String(value) : ""
  return typeof value === "string" ? value : ""
}

export function displayValue(field: AppField, value: unknown): string {
  if (field.kind === "bool") return typeof value === "boolean" ? formatBoolean(value) : ""
  if (field.kind === "int") return typeof value === "number" ? formatNumber(value) : ""
  if (typeof value !== "string") return ""
  return field.kind === "date" ? formatDate(value) : value
}

export function recordTitle(app: AppDesign, values: Record<string, unknown>, id: string, position: number, fields = app.model.fields): string {
  const { titleField } = recordDisplayFields(app, fields)
  if (titleField.key === app.titleField && titleField.kind !== "text") {
    const chosen = displayValue(titleField, values[titleField.key])
    if (chosen) return chosen
  }
  const text = fields.filter(field => field.kind === "text")
  const ordered = [titleField, ...titleKeys.flatMap(key => text.filter(field => field.key === key)), ...text]
  for (const field of ordered) {
    const value = field.kind === "text" ? values[field.key] : undefined
    if (isTitleText(value)) return value.trim()
  }
  for (const value of [values.reference, id]) if (isTitleText(value)) return value.trim()
  return recordTypeLabel(app) + " · Row " + position
}

export function recordHighlights(app:AppDesign, values:Record<string,unknown>, stage:string) {
  const {titleField,summaryField}=recordDisplayFields(app)
  const featured=app.blocks?.filter(block=>block.kind==="field") ?? []
  const highlight=(field:AppField,label:string)=>({id:field.key,label,value:displayValue(field,values[field.key]) || "—"})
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
  if (value.kind === "date" && value.required === !!value.nullable) throw Error(`${path}.required: an optional date is saved as no value`)
  return value
}

function appRole(value: AppRole, path: string): AppRole {
  name(value.key, `${path}.key`)
  label(value.label, `${path}.label`)
  return value
}

export const enforcedRules = (model: Pick<RecordModel,"rules">) => model.rules.filter(rule => !rule.off)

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

export const plainComparison = (condition: Pick<Comparison, "field" | "operator" | "other">, fields: readonly AppField[]) => {
  const field = fields.find(item => item.key === condition.field)
  return field && !condition.other && supportsComparison(field.kind, condition.operator) ? field : undefined
}

export const datesIn = (condition: Comparison, fields: readonly AppField[]) => fields.filter(field => field.kind === "date" && field.nullable && compared(condition).includes(field.key))

export function comparisonHolds(values: Readonly<Record<string, unknown>>, fields: readonly AppField[], condition: Comparison, undated = false) {
  if (datesIn(condition, fields).some(field => storedValue(field, values[field.key]) === null)) return undated
  const field = plainComparison(condition, fields)
  if (field) return conditionMatches(storedValue(field, values[field.key]), field, condition)
  const own = (key: string) => { const field = fields.find(item => item.key === key); return field ? storedValue(field, values[key]) : values[key] }
  const read = (text: string) => {
    const tree = parseFormula(text)
    return typeof tree === "string" ? own(tree) : calculate(tree, own)
  }
  const found = read(condition.field), against = condition.other ? read(condition.value) : condition.value
  if (found === undefined || found === null || against === undefined || against === null) return false
  const left = fields.find(item => item.key === condition.field)?.kind === "date" ? undefined : exactValue(found), right = left && exactValue(against)
  const order = left && right ? compareExact(left, right) : String(found) === String(against) ? 0 : String(found) < String(against) ? -1 : 1
  return { eq: order === 0, ne: order !== 0, gt: order > 0, ge: order >= 0, lt: order < 0, le: order <= 0, present: false }[condition.operator]
}

function ruleComparison(comparison: Comparison, path: string, fields: Map<string, AppField>) {
  if (plainComparison(comparison, [...fields.values()])) return appComparison(comparison, path, fields)
  if (comparison.operator === "present") throw Error(`${path}.operator: only a text field can be checked for having a value`)
  const measures = new Map(fieldMeasures([...fields.values()]).map(field => [field.key, field]))
  const measure = (text: string, at: string) => {
    try { return measureOf(parseFormula(text), measures) } catch (error) { return fail(at, (error as Error).message) }
  }
  const left = measure(comparison.field, `${path}.field`)
  if ((left.kind === "text" || left.kind === "bool") && comparison.operator !== "eq" && comparison.operator !== "ne") throw Error(`${path}.operator: text and switches can only be the same or different`)
  if (comparison.other) {
    const right = measure(comparison.value, `${path}.value`)
    try { comparableMeasures(left, right) } catch (error) { fail(`${path}.value`, (error as Error).message) }
  } else if (left.kind === "date" ? !isRecordDate(comparison.value) : !/^-?\d{1,18}$/.test(comparison.value)) throw Error(`${path}.value: ` + (left.kind === "date" ? "use a real date" : "use a whole number of up to 18 digits"))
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

function comparable(comparison: Pick<Comparison, "field" | "value">, path: string, fields: Map<string, AppField>) {
  if (!fields.has(comparison.field)) fail(`${path}.field`, "choose a field from this model")
  if (controls.test(comparison.value) || !recordTextFits(comparison.value)) fail(`${path}.value`, "remove control characters and use at most 120 bytes")
}

export function appComparison(comparison: Comparison, path: string, fields: Map<string, AppField>) {
  comparable(comparison, path, fields)
  ruleValue(comparison as unknown as AppRule, fields.get(comparison.field)!, path)
}

function appRule(value: AppRule, path: string, fields: Map<string, AppField>): AppRule {
  const key = name(value.key, `${path}.key`)
  if (fixedRefusals.has(key)) fail(`${path}.key`, "this refusal name is reserved by the model runtime")
  label(value.label, `${path}.label`)
  if (value.kind !== undefined && value.kind !== "condition" && (value.field !== "" || value.operator !== "present" || value.value !== "")) fail(path, "independent review rules use an empty primary comparison")
  if (value.kind === undefined || value.kind === "condition") ruleComparison(value, path, fields)
  if (value.kind && value.kind !== "condition" && (value.conditions?.length || value.combine !== undefined)) fail(path, "independent review rules cannot have a primary condition or combine mode")
  if (value.conditions !== undefined) {
    if (value.conditions.length > 7) fail(`${path}.conditions`, "add no more than 7 additional conditions")
    value.conditions.forEach((condition, index) => ruleComparison(condition, `${path}.conditions[${index}]`, fields))
  }
  if (value.when !== undefined) {
    if (value.when.length > 6) fail(`${path}.when`, "add no more than 6 prerequisite conditions")
    value.when.forEach((condition, index) => ruleComparison(condition, `${path}.when[${index}]`, fields))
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
  if (modelValue.fields.length < 1)
    fail("model.fields", "add at least one field")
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

export const readsRight = (locale: string) => /^(ar|fa|he|ur)(-|$)/i.test(locale)
export const apart = (text: string, locale: string) => text && readsRight(locale) ? "\u2066" + text + "\u2069" : text

const past: Record<string, string> = { accept: "accepted", add: "added", allocate: "allocated", apply: "applied", approve: "approved", archive: "archived", ask: "asked", assign: "assigned", book: "booked", bring: "brought", cancel: "cancelled",
  change: "changed", check: "checked", close: "closed", complete: "completed", confirm: "confirmed", correct: "corrected", create: "created", decide: "decided", decline: "declined", deliver: "delivered", edit: "edited", finish: "finished",
  issue: "issued", mark: "marked", match: "matched", move: "moved", open: "opened", pay: "paid", place: "placed", post: "posted", propose: "proposed", publish: "published", receive: "received", record: "recorded", refund: "refunded",
  reject: "rejected", release: "released", remove: "removed", reopen: "reopened", report: "reported", request: "requested", resolve: "resolved", restore: "restored", retire: "retired", return: "returned", reverse: "reversed", review: "reviewed", send: "sent", settle: "settled",
  ship: "shipped", sign: "signed", start: "started", submit: "submitted", suspend: "suspended", terminate: "terminated", transfer: "transferred", update: "updated", verify: "verified", void: "voided", withdraw: "withdrawn" }
export function happened(label: string): string {
  const [first = "", ...rest] = label.split(" "), done = past[first.toLowerCase()]
  if (done) return [done[0]!.toUpperCase() + done.slice(1), ...rest].join(" ")
  if (first !== "New" || !rest.length) return label
  const name = rest.join(" ")
  return name[0]!.toUpperCase() + name.slice(1) + " created"
}
export function took(label: string, by: string): string {
  const [first = "", ...rest] = label.split(" "), done = past[first.toLowerCase()]
  if (first === "New" && rest.length) return by + " created the " + rest.join(" ").toLowerCase()
  const named = ["back", "in", "on"].includes(rest[0] ?? "") && ["a", "an", "the"].includes(rest[1] ?? "")
  return done ? [by, done, ...!named && done !== "asked" && ["for", "to", "back", "in", "on"].includes(rest[0] ?? "") ? ["it"] : [], ...rest].join(" ") : ""
}
