import type { AppDesign, AppField, AppStep, Comparison, CompanyObject } from "./blueprint.ts"
import { checkModel, datesIn, isRecordDate, isRecordInteger, recordTextFits, comparisonHolds, displayValue, enforcedRules, fieldValue, formatNumber, localInstant, plainComparison, progressForRecord, recordDisplayFields, recordHighlights, recordTitle, newRecordLabel, stageLabel, storedValue } from "./record-model.ts"
import { modelNamespace, modelRole, recordTargets } from "./blueprint.ts"
import { emptyList, type Command, type Fact, type Offer, type WorkAdapter, type WorkContext, type WorkItem } from "./work-items.ts"
import type { WorkBinding, WorkPage } from "./work-pages.ts"
import { pageWord, personWord } from "./work-words.ts"
import type { FoundLimit } from "./rule-limits.ts"

const actor = (value: unknown, context: WorkContext) => typeof value === "string" && value.startsWith("user:") ? personWord(value, context.names, context.locale) : pageWord(context.locale ?? "en", "Unknown")
const rawText = (value: unknown) => typeof value === "string" ? value : ""

function blankValue(field: AppField) {
  return field.kind === "bool" ? "false" : field.kind === "int" ? "0" : ""
}

function typedValue(field: AppField, value: unknown): string | number | boolean | undefined {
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
  if (field.kind === "date" && !value.trim()) return undefined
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

function fieldInputs(fields: AppField[], values: Record<string, unknown> = {}) {
  return fields.map(field => ({ key: field.key, label: field.label, kind: field.kind, required: field.required,
    value: Object.hasOwn(values, field.key) ? fieldValue(field, storedValue(field, values[field.key])) : blankValue(field) }))
}

function inputRecord(fields: AppField[], answers: Record<string, string>) {
  const known = new Set(fields.map(field => field.key))
  if (Object.keys(answers).some(key => !known.has(key))) throw Error("Unknown record field")
  return Object.fromEntries(fields.map(field => [field.key, typedValue(field,
    Object.hasOwn(answers, field.key) ? answers[field.key] : blankValue(field))]).filter(([, value]) => value !== undefined)) as Record<string, string | number | boolean>
}

function command(app: AppDesign, action: string, record: string, input: Record<string, string | number | boolean> = {}): Command {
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

function brokenRule(app: AppDesign, code: string, input: Command["input"]): FoundLimit | undefined {
  const rule = enforcedRules(app.model).find(item => code === modelNamespace(app) + "." + item.key)
  const field = rule && app.model.fields.find(item => item.key === rule.field), edge = rule && edges[rule.operator]
  if (!rule || !edge || field?.kind !== "int" || rule.other || rule.conditions?.length || (rule.kind && rule.kind !== "condition")) return undefined
  const value = input[field.key], bound = Number(rule.value) + edge.shift
  if (typeof value !== "number" || (edge.kind === "most" ? value <= bound : value >= bound)) return undefined
  return { kind: edge.kind, name: field.label, value: formatNumber(value), bound: formatNumber(bound), field: "", pass: "", own: false, written: true }
}

function ruleFields(app: AppDesign, code: string): string[] {
  const rule = enforcedRules(app.model).find(item => code === modelNamespace(app) + "." + item.key)
  if (!rule || (rule.kind && rule.kind !== "condition")) return []
  const keys = new Set([rule, ...rule.conditions ?? []].flatMap(test => test.other ? [test.field, test.value] : [test.field]))
  return [...new Set(app.model.fields.filter(field => keys.has(field.key)).map(field => field.label))]
}

function initialRecord(app: AppDesign, fields: AppField[], locale?: string): Offer | undefined {
  const createRoles = app.model.roles.filter(role => role.create)
  if (!createRoles.length) return undefined
  const action = modelNamespace(app) + ".create"
  return {
    action, id: "create-record", label: newRecordLabel(app, locale),
    consequence: "The new record starts in " + stageLabel(app.model.initial) + ".",
    fields: [{ key: "reference", label: "Reference", kind: "text", required: true, value: "" }, ...fieldInputs(fields)],
    command: () => { throw Error("Enter the record fields") },
    limit: (code, _values, input) => brokenRule(app, code, input),
    fixes: code => ruleFields(app, code),
    typedKeys: (_answers, { reference }) => typeof reference === "string" ? [{ type: modelNamespace(app) + ".Record", field: "reference", where: [{ property: "reference", value: reference, anyCase: true }] }] : [],
    commandFields: ({reference: raw, ...values}) => {
      const reference = raw?.trim() ?? ""
      if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(reference)) throw Error("Enter a reference using letters, numbers, dashes or underscores")
      return command(app, "create", reference, { reference, ...inputRecord(fields, values) })
    },
  }
}

function editOffer(app: AppDesign, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext): Offer | undefined {
  if (!app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app, role.key)))) return undefined
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1) return undefined
  const action = modelNamespace(app) + ".edit"
  return {
    action, id: "edit-record", label: "Edit record", consequence: "Update the record fields and record who made this change.",
    optional:true,
    fields: fieldInputs(app.model.fields, row.values), command: () => { throw Error("Enter the record fields") },
    limit: (code, _values, input) => brokenRule(app, code, input),
    fixes: code => ruleFields(app, code),
    changes: input => ({ calculated: [], changes: app.model.fields.map(field => ({ key: field.key, label: field.label,
      before: displayValue(field, row.values[field.key]), after: displayValue(field, input[field.key]) })).filter(item => item.before !== item.after) }),
    commandFields: values => command(app, "edit", row.id, { previous: revision, ...inputRecord(app.model.fields, values) }),
  }
}

export function matchesRecord(fields: AppField[], values: Record<string,unknown>, test: Comparison, undated = false) {
  return comparisonHolds(values,fields,test,undated)
}

function separationReason(app: AppDesign, action: string, values: Record<string, unknown>, context: WorkContext, independent = false) {
  const creator = values.created_by === context.actor
  const updater = values.updated_by === context.actor
  if (independent && (creator || updater)) return "A different person must take this step."
  for (const rule of enforcedRules(app.model)) {
    if (rule.on !== action || !rule.kind || rule.kind === "condition") continue
    if (rule.when?.length && (action === "edit" || !rule.when.every(test => matchesRecord(app.model.fields,values,test)))) continue
    if ((creator && rule.kind !== "different_updater") || (updater && rule.kind !== "different_creator")) return rule.label
  }
  return ""
}

const unseen = "Not available right now."

function barrier(app: AppDesign, step: AppStep, values: Record<string, unknown>): string {
  const test = step.when?.find(test => !matchesRecord(app.model.fields,values,test,true))
  if (!test) return ""
  const field = plainComparison(test,app.model.fields)
  if (!field || values[field.key] === undefined) return unseen
  const value = displayValue(field, storedValue(field,values[field.key]))
  if (!value.trim()) return "Not possible while “" + field.label + "” is empty."
  if (field.kind !== "text") return "Not possible while “" + field.label + "” is " + value + "."
  return value.length > 60 || /[“”\n]/.test(value) ? "Not possible with the current “" + field.label + "”." : "Not possible while “" + field.label + "” is “" + value + "”."
}

const emptyDate = (app: AppDesign, step: AppStep, values: Record<string, unknown>) =>
  step.when?.flatMap(test => datesIn(test,app.model.fields)).find(field => storedValue(field,values[field.key]) === null)

const dateNeeded = (app: AppDesign, step: AppStep, field: AppField, values: Record<string, unknown>) => values.stage === app.model.initial
  ? "Enter “" + field.label + "” first." : "“" + step.label + "” needs “" + field.label + "”, and this record can no longer be edited."

function stepOffer(app: AppDesign, step: AppStep, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext): Offer | string | undefined {
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1 ||
      row.values.stage !== step.from || !context.roles.includes(modelRole(app, step.role))) return undefined
  if (step.when?.some(test => !matchesRecord(app.model.fields,row.values,test,true))) return undefined
  const undated = emptyDate(app,step,row.values)
  if (undated) return dateNeeded(app,step,undated,row.values)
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

function recordItem(app: AppDesign, fields: AppField[], row: { id: string; version: number; values: Record<string, unknown>; state: string }, context: WorkContext, position: number): WorkItem {
  const stage = rawText(row.values.stage) || app.model.initial
  const { titleField, summaryField } = recordDisplayFields(app,fields)
  const detailFields = [titleField, ...(summaryField ? [summaryField] : []),
    ...fields.filter(field => field.key !== titleField.key && field.key !== summaryField?.key)]
  const facts: Fact[] = detailFields.map(field => ({ label: field.label, value: displayValue(field, row.values[field.key]) || "—", from: { how: "same", fields: [field.key] } }))
  facts.push({ label: "Created by", value: actor(row.values.created_by, context), from: { how: "same", fields: ["created_by"] } },
    { label: "Last updated by", value: actor(row.values.updated_by, context), from: { how: "same", fields: ["updated_by"] } },
    { label: "Revision", value: typeof row.values.revision === "number" ? formatNumber(row.values.revision) : "—", from: { how: "same", fields: ["revision"] } })
  const offers: Offer[] = []
  const editing = app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app, role.key)))
  const edit = editing && stage === app.model.initial ? editOffer(app, row, context) : undefined
  const waiting: string[] = [], closed: string[] = [], undated = app.model.steps.filter(step => emptyDate(app,step,row.values))
  if (edit) {
    const reason = separationReason(app,"edit",row.values,context)
    if (!reason) offers.push(edit)
  }
  for (const step of app.model.steps) {
    const offer = stepOffer(app, step, row, context)
    if (typeof offer === "string") {
      if (step.task !== false || undated.includes(step)) waiting.push(offer)
      if (undated.includes(step)) closed.push(offer)
    } else if (offer) offers.push(offer)
  }
  const title = recordTitle(app, row.values, row.id, position, fields)
  const amount = summaryField ? displayValue(summaryField, row.values[summaryField.key]) : ""
  const highlights=recordHighlights(app,row.values,stage).map(item=>({
    ...item,id:item.id==="stage" ? item.id : String(detailFields.findIndex(field=>field.key===item.id)),
  }))
  const stageSteps = app.model.steps.filter(step => step.from === stage)
  const taskSteps = stageSteps.filter(step => step.task !== false)
  const taskOffers = offers.filter(offer => !offer.optional)
  const optionalOffers = offers.filter(offer => offer.optional)
  const barriers = stageSteps.map(step => barrier(app,step,row.values)), own = stageSteps.findIndex(step => context.roles.includes(modelRole(app, step.role)))
  const barred = own >= 0 && barriers.every(Boolean) ? stageSteps[own] : undefined
  const undatedToo = barred && barriers[own] !== unseen ? emptyDate(app,barred,row.values) : undefined
  const taskLabels = taskOffers.map(offer => offer.label)
  const taskAvailable = taskOffers.length > 0
  const owner = taskAvailable ? app.model.roles.filter(role => context.roles.includes(modelRole(app, role.key)) &&
    taskSteps.some(step => step.role === role.key && taskOffers.some(offer => offer.id === step.key))).map(role => role.label).join(" / ") : ""
  const reason = !app.model.steps.length ? "" : taskAvailable ? [...taskLabels, ...new Set(closed)].join(" · ") : waiting[0] ??
    (barred ? [barriers[own], ...(undatedToo ? [dateNeeded(app,barred,undatedToo,row.values)] : [])].join(" ") : optionalOffers.length ? "Optional actions are available." : taskSteps.length ? "Waiting for the next person." :
      stageSteps.length ? "Optional actions may be available to another person." : "Workflow complete.")
  return {
    id: row.id, version: row.version, title, amount, amountLabel: amount && summaryField ? summaryField.label : "", ...amount && summaryField ? { amountField: summaryField.key } : {}, stateField: "stage", status: stageLabel(stage),
    tone: taskAvailable ? "amber" : app.model.steps.length && !stageSteps.length ? "emerald" : "indigo",
    owner,
    reason,
    attention: taskAvailable, contributions: { ["stage:" + stage]: "" }, facts,
    highlights,
    progress:progressForRecord(app,stage),
    history: [
      { label: "Created", value: actor(row.values.created_by, context) },
      { label: "Last updated", value: actor(row.values.updated_by, context) +
        (typeof row.values.updated_at === "string" ? " · " + localInstant(row.values.updated_at, context.locale) : "") },
    ], offers,
  }
}

export function recordsAdapter(app: AppDesign): WorkAdapter {
  const fields = modelFields(app)
  const namespace = modelNamespace(app)
  const roles = app.model.roles.map(role => modelRole(app, role.key))
  const actions = [namespace + ".create", namespace + ".edit", ...app.model.steps.map(step => namespace + "." + step.key)]
  return {
    id: app.id, namespace, roles, actions, detailed: true,
    refusalMessage: (code, language) => {
      if (code === namespace + ".route_condition") return "This action no longer matches the record. Refresh to see the available steps."
      const rule = app.model.rules.find(item => code === namespace + "." + item.key)
      return language?.startsWith("ar") && rule?.arabic || rule?.label
    },
    async load(context) {
      const [rows] = await Promise.all([context.read(namespace + ".Record")])
      const items = rows.map((row, index) => recordItem(app, fields, row, context, index + 1))
        .sort((a, b) => Number(b.attention) - Number(a.attention) || a.id.localeCompare(b.id))
      const offers = []
      const create = context.roles.some(role => app.model.roles.some(item => item.create && role === modelRole(app, item.key)))
        ? initialRecord(app, fields, context.locale) : undefined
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
  const args = (field: AppField) => ({ name: field.key, kind: field.kind === "int" ? "int" as const : field.kind === "bool" ? "bool" as const : field.kind, ...(field.kind === "date" && field.nullable ? { optional: true as const } : {}) })
  const form = [{ name: "reference", kind: "text" as const }, ...fields.map(args)]
  const ids = Object.keys(recordTargets(app,"record"))
  const bindings: WorkBinding[] = []
  if (createRoles.length) {
    bindings.push(binding(namespace + ".create", "setup", "queue", createRoles, ids, form))
  }
  if (editRoles.length) bindings.push(binding(namespace + ".edit", "record", "record", editRoles, ids,
    [{ name: "previous", kind: "int" }, ...fields.map(args)]))
  for (const step of app.model.steps) bindings.push(binding(namespace + "." + step.key, "record", app.destinations[namespace+"."+step.key] ?? "record",
    [modelRole(app, step.role)], ids, [{ name: "previous", kind: "int" }]))
  return { id: app.id, title: app.title, accent: app.accent, source: namespace + ".Record", size: app.size,
    definition, bindings }
}
