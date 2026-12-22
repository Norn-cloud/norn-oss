import type { AppDesign, AppField, AppStep, Comparison, CompanyObject } from "./blueprint.ts"
import { checkModel, isRecordDate, isRecordInteger, recordTextFits, displayValue, enforcedRules, fieldValue, formatInstant, formatNumber, matchesRecord, namesPerson, progressForRecord, recordDisplayFields, recordHighlights, recordTitle, recordTypeLabel, stageLabel } from "./record-model.ts"
import { appIcon, modelNamespace, modelRole, recordTargets } from "./blueprint.ts"
import { amountEntry, amountOf, currencies, currencyKey, fieldEntry, fieldGap, fieldParts, isTyped, linkKey, moneyLimit, splitAmount, storedValue, type FieldInput, type FieldNames } from "./record-fields.ts"
import { fieldError, numeral } from "./work-form.ts"
import { currencyDigits, emptyList, minorUnits, money, type CellRow, type Command, type Fact, type Offer, type WorkAdapter, type WorkContext, type WorkFieldOption, type WorkFormField, type WorkItem } from "./work-items.ts"
import type { WorkBinding, WorkPage } from "./work-pages.ts"
import type { LimitText } from "./rule-limits.ts"
import type { GeneratedField, MemberModel } from "./generated-model.ts"

const actor = (value: unknown) => typeof value === "string" && value.startsWith("user:") ? value.slice(5) : ""
const rawText = (value: unknown) => typeof value === "string" ? value : ""

function blankValue(field: AppField) {
  return field.kind === "bool" ? "false" : field.kind === "int" ? "0" : ""
}

function typedValue(field: AppField, value: unknown): string | number | boolean {
  if (typeof value !== "string") throw Error("Enter a value for " + field.label)
  if (field.kind === "bool") {
    if (value !== "true" && value !== "false") throw Error("Choose a value for " + field.label)
    return value === "true"
  }
  if (field.kind === "int") {
    if (!isRecordInteger(value)) throw Error("Enter a whole number between −1,000,000,000 and 1,000,000,000 for " + field.label)
    return Number(value)
  }
  if (!value.trim() && field.required) throw Error("Enter a value for " + field.label)
  if (field.kind === "date" && !isRecordDate(value)) throw Error("Choose a valid date for " + field.label)
  if (!recordTextFits(value)) throw Error("Shorten " + field.label)
  return value
}

function modelFields(app: AppDesign) {
  if (!app || app.kind !== "records") throw Error("Invalid record app")
  checkModel(app)
  const keys = new Set(app.model.fields.map(field => field.key))
  if ((app.titleField && !keys.has(app.titleField)) || (app.summaryField && !keys.has(app.summaryField)))
    throw Error("Choose queue title and summary fields from this record model")
  return app.model.fields
}

type Choices = { people: readonly WorkFieldOption[]; records: ReadonlyMap<string, readonly WorkFieldOption[]>; currencies: WorkFieldOption[]; names: FieldNames }

const withCurrent = (options: readonly WorkFieldOption[], ids: readonly string[], name: (id: string) => string) =>
  [...options, ...ids.filter(id => id && !options.some(option => option.id === id)).map(id => ({ id, label: name(id) }))]

function typedInputs(field: AppField, values: Record<string, unknown>, choices: Choices): WorkFormField[] {
  const { key, label, required } = field, stored = storedValue(field, values), value = typeof stored === "string" ? stored : ""
  if (field.kind === "money") {
    const { amount, currency } = amountEntry(field, value)
    if (field.currency) return [{ key, label, kind: "money", required, value: amount, unit: field.currency }]
    return [{ key, label, kind: "money", required, value: amount, unitFrom: currencyKey(field) },
      { key: currencyKey(field), label: label + " · currency", kind: "reference", code: "currency", required, value: currency, options: withCurrent(choices.currencies, [currency], id => id) }]
  }
  if (field.kind === "person") return [{ key, label, kind: "reference", code: "member", required, value, options: withCurrent(choices.people, [value], id => displayValue(field, id, choices.names)) }]
  const name = (id: string) => choices.names.link?.(field.target!, id) || id
  return [{ key: linkKey(field), label, kind: field.many ? "references" : "reference", code: "linked", required, value,
    options: withCurrent(choices.records.get(field.target!) ?? [], value.split(","), name) }]
}

function fieldInputs(fields: AppField[], choices: Choices, values: Record<string, unknown> = {}): WorkFormField[] {
  return fields.flatMap((field): WorkFormField[] => isTyped(field) ? typedInputs(field, values, choices)
    : [{ key: field.key, label: field.label, kind: field.kind as "text" | "int" | "bool" | "date", required: field.required,
      value: Object.hasOwn(values, field.key) ? fieldValue(field, values[field.key]) : blankValue(field) }])
}

function answered(field: AppField, answers: Record<string, string>) {
  const answer = (key: string) => answers[key]?.trim() ?? ""
  if (field.kind !== "money") return answer(field.kind === "link" ? linkKey(field) : field.key)
  const amount = numeral(answer(field.key)), currency = answer(currencyKey(field))
  return amount && !field.currency && currency ? amount + " " + currency : amount
}

function typedEntry(field: AppField, text: string): Record<string, FieldInput> {
  if (!fieldGap(field, text)) return fieldEntry(field, text)
  if (field.kind !== "money") throw fieldError("choose", field.label)
  const parts = splitAmount(text), currency = field.currency || parts?.currency
  if (!parts) throw fieldError("enter", field.label, text.trim() ? "number" : "")
  if (!currency) throw fieldError("choose", field.label + " · currency")
  const digits = currencyDigits(currency), limit = formatNumber(moneyLimit)
  if (minorUnits(parts.amount, currency) !== undefined) throw fieldError("enter", field.label, "between", "−" + limit, limit)
  throw digits ? fieldError("enter", field.label, "decimals", String(digits)) : fieldError("enter", field.label, "whole")
}

function inputRecord(fields: AppField[], answers: Record<string, string>): Record<string, FieldInput> {
  const known = new Set(fields.flatMap(field => fieldParts(field).map(part => part.name)))
  if (Object.keys(answers).some(key => !known.has(key))) throw Error("Unknown record field")
  return Object.assign({}, ...fields.map(field => isTyped(field) ? typedEntry(field, answered(field, answers))
    : { [field.key]: typedValue(field, Object.hasOwn(answers, field.key) ? answers[field.key] : blankValue(field)) }))
}

function reviewed(fields: AppField[], choices: Choices): NonNullable<Offer["review"]> {
  return answers => ({ filled: [], checked: fields.filter(field => field.kind === "money" || field.kind === "date").flatMap(field => {
    const value = displayValue(field, isTyped(field) ? answered(field, answers) : answers[field.key] ?? "", choices.names)
    return value ? [{ key: field.key, value }] : []
  }) })
}

function command(app: AppDesign, action: string, record: string, input: Record<string, FieldInput> = {}): Command {
  return { action: modelNamespace(app) + "." + action, ids: recordTargets(app,record,Number(input.previous ?? 0)), input }
}

export type RecordAccess = {
  read: { id: string; objectType: string; roles: string[] }
  actions: { key: string; id: string; roles: string[] }[]
}

export function recordAccess(object: Pick<CompanyObject,"source"|"model"|"bindings">): RecordAccess {
  const namespace = modelNamespace(object)
  const roles = object.model.roles.map(role => modelRole(object,role.key))
  return {
    read: { id: namespace + ".reader", objectType: namespace + ".Record", roles },
    actions: [
      ...["create","edit"].map(action => ({
        key: action,
        id: namespace + "." + action,
        roles: object.model.roles.filter(role => action === "create" ? role.create : role.edit)
          .map(role => modelRole(object,role.key)),
      })).filter(action => action.roles.length),
      ...object.model.steps.map(step => ({
        key: step.key,
        id: namespace + "." + step.key,
        roles: [modelRole(object,step.role)],
      })),
    ],
  }
}

const edges: Partial<Record<Comparison["operator"], { kind: "most" | "least"; shift: number }>> =
  { le: { kind: "most", shift: 0 }, lt: { kind: "most", shift: -1 }, ge: { kind: "least", shift: 0 }, gt: { kind: "least", shift: 1 } }

function brokenRule(app: AppDesign, code: string, input: Command["input"]): LimitText | undefined {
  const rule = enforcedRules(app.model).find(item => code === modelNamespace(app) + "." + item.key)
  const field = rule && app.model.fields.find(item => item.key === rule.field), edge = rule && edges[rule.operator]
  if (!rule || !edge || !field || rule.other || rule.conditions?.length || (rule.kind && rule.kind !== "condition")) return undefined
  if (field.kind === "money") {
    const amount = amountOf(field, storedValue(field, input)), limit = amountOf(field, rule.value)
    if (!amount || !limit || amount.currency !== limit.currency) return undefined
    const bound = limit.minor + BigInt(edge.shift)
    if (edge.kind === "most" ? amount.minor <= bound : amount.minor >= bound) return undefined
    return { kind: edge.kind, name: field.label, value: money(amount.minor, amount.currency), bound: money(bound, limit.currency), field: "", pass: "" }
  }
  if (field.kind !== "int") return undefined
  const value = input[field.key], bound = Number(rule.value) + edge.shift
  if (typeof value !== "number" || (edge.kind === "most" ? value <= bound : value >= bound)) return undefined
  return { kind: edge.kind, name: field.label, value: formatNumber(value), bound: formatNumber(bound), field: "", pass: "" }
}

function initialRecord(app: AppDesign, fields: AppField[], choices: Choices): Offer | undefined {
  const createRoles = app.model.roles.filter(role => role.create)
  if (!createRoles.length) return undefined
  const action = modelNamespace(app) + ".create"
  return {
    action, id: "create-record", label: "Create " + recordTypeLabel(app),
    consequence: "The new record starts in " + stageLabel(app.model.initial) + ".",
    fields: [{ key: "reference", label: "Reference", kind: "text", required: true, value: "" }, ...fieldInputs(fields, choices)],
    command: () => { throw Error("Enter the record fields") },
    review: reviewed(fields, choices),
    limit: (code, _values, input) => brokenRule(app, code, input),
    commandFields: ({reference: raw, ...values}) => {
      const reference = raw?.trim() ?? ""
      if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(reference)) throw Error("Enter a reference using letters, numbers, dashes or underscores")
      return command(app, "create", reference, { reference, ...inputRecord(fields, values) })
    },
  }
}

function editOffer(app: AppDesign, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext, choices: Choices): Offer | undefined {
  if (!app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app, role.key)))) return undefined
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1) return undefined
  const action = modelNamespace(app) + ".edit"
  return {
    action, id: "edit-record", label: "Edit record", consequence: "Update the record fields and record who made this change.",
    optional:true,
    fields: fieldInputs(app.model.fields, choices, row.values), command: () => { throw Error("Enter the record fields") },
    review: reviewed(app.model.fields, choices),
    limit: (code, _values, input) => brokenRule(app, code, input),
    changes: input => ({ calculated: [], changes: app.model.fields.map(field => ({ key: field.key, label: field.label,
      before: displayValue(field, storedValue(field, row.values), choices.names), after: displayValue(field, storedValue(field, input), choices.names) })).filter(item => item.before !== item.after) }),
    commandFields: values => command(app, "edit", row.id, { previous: revision, ...inputRecord(app.model.fields, values) }),
  }
}

function separationReason(app: AppDesign, action: string, values: Record<string, unknown>, context: WorkContext, independent = false) {
  const creator = values.created_by === context.actor
  const updater = values.updated_by === context.actor
  if (independent && (creator || updater)) return "A different person must take this step."
  for (const rule of enforcedRules(app.model)) {
    if ((rule.on !== action && !(rule.on === "all" && namesPerson(rule))) || !rule.kind || rule.kind === "condition") continue
    if (rule.when?.length && (action === "edit" || !rule.when.every(test => matchesRecord(app.model.fields,values,test)))) continue
    if (namesPerson(rule)) {
      const named = values[rule.field] === context.actor
      if (named === (rule.kind === "different_person")) return rule.label
      continue
    }
    if ((creator && rule.kind !== "different_updater") || (updater && rule.kind !== "different_creator")) return rule.label
  }
  return ""
}

function stepOffer(app: AppDesign, step: AppStep, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext): Offer | string | undefined {
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1 ||
      row.values.stage !== step.from || !context.roles.includes(modelRole(app, step.role))) return undefined
  if (step.when?.some(test => !matchesRecord(app.model.fields,row.values,test))) return undefined
  const separation = separationReason(app,step.key,row.values,context,step.independent)
  if (separation) return separation
  const action = modelNamespace(app) + "." + step.key
  const duty = app.model.roles.find(role => role.key === step.role)?.label ?? step.role
  return {
    action, id: step.key, label: step.label, consequence: "Move this record from " + stageLabel(step.from) + " to " + stageLabel(step.to) + " using the " + duty + " role.",
    ...(step.task === false ? {optional:true} : {}),
    command: () => command(app, step.key, row.id, { previous: revision }),
  }
}

function recordItem(app: AppDesign, fields: AppField[], row: { id: string; version: number; values: Record<string, unknown>; state: string }, context: WorkContext, position: number, choices: Choices): WorkItem {
  const stage = rawText(row.values.stage) || app.model.initial
  const { titleField, summaryField } = recordDisplayFields(app,fields)
  const detailFields = [titleField, ...(summaryField ? [summaryField] : []),
    ...fields.filter(field => field.key !== titleField.key && field.key !== summaryField?.key)]
  const named = (value: unknown) => typeof value === "string" && choices.names.person?.(value) || actor(value) || "Unknown"
  const facts: Fact[] = detailFields.map(field => ({ label: field.label, value: displayValue(field, storedValue(field, row.values), choices.names) || "—" }))
  facts.push({ label: "Created by", value: named(row.values.created_by) },
    { label: "Last updated by", value: named(row.values.updated_by) },
    { label: "Revision", value: typeof row.values.revision === "number" ? formatNumber(row.values.revision) : "—" })
  const offers: Offer[] = []
  const editing = app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app, role.key)))
  const edit = editing && stage === app.model.initial ? editOffer(app, row, context, choices) : undefined
  const waiting: string[] = []
  if (edit) {
    const reason = separationReason(app,"edit",row.values,context)
    if (!reason) offers.push(edit)
  }
  for (const step of app.model.steps) {
    const offer = stepOffer(app, step, row, context)
    if (typeof offer === "string") {
      if (step.task !== false) waiting.push(offer)
    } else if (offer) offers.push(offer)
  }
  const title = recordTitle(app, row.values, row.id, position, fields, choices.names)
  const amount = summaryField ? displayValue(summaryField, storedValue(summaryField, row.values), choices.names) : ""
  const highlights=recordHighlights(app,row.values,stage,choices.names).map(item=>({
    ...item,id:item.id==="stage" ? item.id : String(detailFields.findIndex(field=>field.key===item.id)),
  }))
  const stageSteps = app.model.steps.filter(step => step.from === stage)
  const taskSteps = stageSteps.filter(step => step.task !== false)
  const taskOffers = offers.filter(offer => !offer.optional)
  const optionalOffers = offers.filter(offer => offer.optional)
  const taskLabels = taskOffers.map(offer => offer.label)
  const taskAvailable = taskOffers.length > 0
  const owner = taskAvailable ? app.model.roles.filter(role => context.roles.includes(modelRole(app, role.key)) &&
    taskSteps.some(step => step.role === role.key && taskOffers.some(offer => offer.id === step.key))).map(role => role.label).join(" / ") : ""
  const reason = !app.model.steps.length ? "" : taskAvailable ? taskLabels.join(" · ") : waiting[0] ??
    (optionalOffers.length ? "Optional actions are available." : taskSteps.length ? "Waiting for the next person." :
      stageSteps.length ? "Optional actions may be available to another person." : "Workflow complete.")
  return {
    id: row.id, version: row.version, title, amount, amountLabel: amount && summaryField ? summaryField.label : "", status: stageLabel(stage),
    tone: taskAvailable ? "amber" : app.model.steps.length && !stageSteps.length ? "emerald" : "indigo",
    owner,
    reason,
    attention: taskAvailable, contributions: { ["stage:" + stage]: "" }, facts,
    highlights,
    progress:progressForRecord(app,stage),
    history: [
      { label: "Created", value: named(row.values.created_by) },
      { label: "Last updated", value: named(row.values.updated_by) +
        (typeof row.values.updated_at === "string" ? " · " + formatInstant(row.values.updated_at) : "") },
    ], offers,
  }
}

const currencyNames = new Map<string, WorkFieldOption[]>()
function currencyChoices(locale: string) {
  const known = currencyNames.get(locale)
  if (known) return known
  const names = new Intl.DisplayNames([locale, "en"], { type: "currency" })
  const options = currencies.map(id => ({ id, label: id + " · " + (names.of(id) ?? id), unit: id }))
  currencyNames.set(locale, options)
  return options
}

async function linkedRecords(fields: readonly AppField[], context: Pick<WorkContext, "read">) {
  const targets = [...new Set(fields.flatMap(field => field.kind === "link" ? [field.target!] : []))]
  const linked = await Promise.all(targets.map(async target => [target, await context.read(target + ".Record").catch((): CellRow[] => [])] as const))
  return new Map(linked.map(([target, rows]) => [target, rows.map(row => ({ id: row.id, label: rawText(row.values.label).trim() || row.id }))
    .sort((left, right) => left.label.localeCompare(right.label))]))
}

const linkNames = (records: ReadonlyMap<string, readonly WorkFieldOption[]>): NonNullable<FieldNames["link"]> => {
  const labels = new Map([...records].map(([target, options]) => [target, new Map(options.map(option => [option.id, option.label]))]))
  return (target, id) => labels.get(target)?.get(id) ?? ""
}

export const linkedNames = async (fields: readonly AppField[], context: Pick<WorkContext, "read">) => linkNames(await linkedRecords(fields, context))

async function choicesFor(app: AppDesign, context: WorkContext): Promise<Choices> {
  const { fields } = app.model, persons = fields.filter(field => field.kind === "person")
  const asking = recordAccess(app).actions.find(item => (item.key === "create" || item.key === "edit") && item.roles.some(role => context.roles.includes(role)))
  const [members, records] = await Promise.all([
    persons.length && asking ? context.people?.(asking.id).catch(() => null) : null,
    linkedRecords(fields, context),
  ])
  const people = members?.[persons[0]!.key] ?? []
  return {
    people: people.map(({ id, name }) => ({ id, label: name })), records, currencies: fields.some(field => field.kind === "money" && !field.currency) ? currencyChoices(context.locale ?? "en") : [],
    names: { locale: context.locale ?? "en", person: id => people.find(person => person.id === id)?.name ?? context.names?.get(id) ?? "", link: linkNames(records) },
  }
}

const kept: Readonly<Record<string, string>> = { created_by: "Created by", updated_by: "Last updated by", updated_at: "Last updated", stage: "Stage", reference: "Reference", revision: "Revision" }

export function recordModel(model: MemberModel, designs: readonly AppDesign[], say: (text: string) => string = text => text): MemberModel {
  const apps = new Map(designs.filter(app => app.kind === "records").map(app => [modelNamespace(app) + ".Record", app]))
  const own = new Map([...apps.values()].flatMap(app => [[modelNamespace(app) + ".create", say("Create")], [modelNamespace(app) + ".edit", say("Edit")]] as const))
  return { ...model, actions: model.actions.map(action => own.has(action.id) ? { ...action, label: own.get(action.id)! } : action), objects: model.objects.map(object => {
    const app = apps.get(object.type)
    if (!app) return object
    const fields = modelFields(app), { titleField, summaryField } = recordDisplayFields(app, fields)
    const words = new Map<string, Partial<GeneratedField>>(Object.entries(kept).map(([key, label]) => [key, { label: say(label),
      ...["reference", "revision", ...app.model.steps.length ? [] : ["stage"]].includes(key) && !object.key.includes(key) ? { technical: true } : {} }]))
    const spare = new Set(["label", "code", ...fields.flatMap(field => field.kind === "money" && field.currency ? [currencyKey(field)] : [])])
    for (const field of fields) {
      spare.delete(field.key)
      words.set(field.kind === "link" ? linkKey(field) : field.key, { label: field.label, technical: false, ...field.kind === "person" ? { person: true } : {} })
      if (field.kind === "money") words.set(currencyKey(field), { label: say(field.label + " · currency"), technical: true })
    }
    const order = new Map(fields.flatMap((field, at) => [field.key, ...fieldParts(field).map(part => part.name)].map(key => [key, at] as const)))
    const placed = <T>(items: readonly T[], key: (item: T) => string) => [...items].sort((a, b) => (order.get(key(a)) ?? fields.length) - (order.get(key(b)) ?? fields.length))
    return { ...object, traces: object.traces.map(trace => own.has(trace.action) ? { ...trace, label: own.get(trace.action)! } : trace), plural: app.title, icon: appIcon(app), title: object.fields.some(field => field.key === titleField.key) ? titleField.key : object.title,
      fields: placed(object.fields, field => field.key).filter(field => !spare.has(field.key) || object.key.includes(field.key)).map(field => ({ ...field, ...words.get(field.key) })),
      links: placed(object.links, link => link.name).map(link => ({ ...link, label: fields.find(field => field.key === link.name)?.label ?? link.label })),
      detail: { ...object.detail, lead: summaryField?.kind === "money" ? summaryField.key : object.detail.lead } }
  }) }
}

export function recordsAdapter(app: AppDesign): WorkAdapter {
  const fields = modelFields(app)
  const namespace = modelNamespace(app)
  const roles = app.model.roles.map(role => modelRole(app, role.key))
  const actions = [namespace + ".create", namespace + ".edit", ...app.model.steps.map(step => namespace + "." + step.key)]
  return {
    id: app.id, namespace, roles, actions, detailed: true, reads: [...new Set(fields.flatMap(field => field.kind === "link" ? [field.target + ".Record"] : []))],
    refusalMessage: code => {
      if (code === namespace + ".route_condition") return "This action no longer matches the record. Refresh to see the available steps."
      const rule = app.model.rules.find(item => code === namespace + "." + item.key)
      return rule?.label
    },
    async load(context) {
      const [rows, choices] = await Promise.all([context.read(namespace + ".Record"), choicesFor(app, context)])
      const items = rows.map((row, index) => recordItem(app, fields, row, context, index + 1, choices))
        .sort((a, b) => Number(b.attention) - Number(a.attention) || a.id.localeCompare(b.id))
      const offers = []
      const create = context.roles.some(role => app.model.roles.some(item => item.create && role === modelRole(app, item.key)))
        ? initialRecord(app, fields, choices) : undefined
      if (create) offers.push(create)
      const stages = new Set([app.model.initial, ...app.model.steps.map(step => step.to)])
      const metrics = stages.size < 2 ? [] : [...stages].map(stage => ({ id: "stage:" + stage,
        label: stageLabel(stage), value: formatNumber(items.filter(item => item.contributions["stage:" + stage] !== undefined).length) }))
      return { rows: items, records:rows, metrics, offers,
        ...emptyList(rows.length > 0, !!create),
        importHint: app.pipeline ? app.pipeline.name + " · Expected columns · " + [...new Set([app.pipeline.keyColumn,
          ...app.pipeline.fields.filter(m => m.transform !== "constant").map(m => m.column)])].join(", ") : "" }
    },
  }
}

function binding(action: string, scope: WorkBinding["scope"], after: WorkBinding["after"], roles: string[],
  ids: string[], inputs: WorkBinding["inputs"]): WorkBinding {
  return { action, scope, after, roles, ids, inputs }
}

export function recordPage(app: AppDesign, definition: string): WorkPage {
  const fields = modelFields(app)
  const namespace = modelNamespace(app)
  const createRoles = app.model.roles.filter(role => role.create).map(role => modelRole(app, role.key))
  const editRoles = app.model.roles.filter(role => role.edit).map(role => modelRole(app, role.key))
  const args = fields.flatMap(fieldParts).map(({ name, kind, optional }) => ({ name, kind, ...(optional ? { optional } : {}) }))
  const form = [{ name: "reference", kind: "text" as const }, ...args]
  const ids = Object.keys(recordTargets(app,"record"))
  const bindings: WorkBinding[] = []
  if (createRoles.length) {
    bindings.push(binding(namespace + ".create", "setup", "queue", createRoles, ids, form))
  }
  if (editRoles.length) bindings.push(binding(namespace + ".edit", "record", "record", editRoles, ids,
    [{ name: "previous", kind: "int" }, ...args]))
  for (const step of app.model.steps) bindings.push(binding(namespace + "." + step.key, "record", app.destinations[namespace+"."+step.key] ?? "record",
    [modelRole(app, step.role)], ids, [{ name: "previous", kind: "int" }]))
  return { id: app.id, title: app.title, accent: app.accent, source: namespace + ".Record", size: app.size,
    definition, bindings }
}
