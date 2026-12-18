import type { AppDesign, AppField, AppStep, Comparison } from "./blueprint.ts"
import { checkModel, conditionMatches, recordDisplayFields } from "./record-model.ts"
import { modelNamespace, modelRole, recordTargets } from "./blueprint.ts"
import type { Command, Fact, Offer, WorkAdapter, WorkContext, WorkItem, WorkList } from "./work-items.ts"
import type { WorkBinding, WorkPage } from "./work-pages.ts"

const actor = (value: unknown) => typeof value === "string" && value.startsWith("user:") ? value.slice(5) : ""
const rawText = (value: unknown) => typeof value === "string" ? value : ""

function fieldValue(field: AppField, value: unknown): string {
  if (field.kind === "bool") return value === true ? "true" : "false"
  if (field.kind === "int") return typeof value === "number" && Number.isSafeInteger(value) ? String(value) : ""
  return typeof value === "string" ? value : ""
}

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
    if (!/^-?(0|[1-9]\d*)$/.test(value)) throw Error("Enter a whole number for " + field.label)
    const parsed = Number(value)
    if (!Number.isSafeInteger(parsed) || Math.abs(parsed) > 1_000_000_000) throw Error("Enter a whole number between −1,000,000,000 and 1,000,000,000 for " + field.label)
    return parsed
  }
  if (!value.trim() && field.required) throw Error("Enter a value for " + field.label)
  if (field.kind === "date" && value && (!/^\d{4}-\d\d-\d\d$/.test(value) || !Number.isFinite(Date.parse(value)) ||
      new Date(value).toISOString().slice(0, 10) !== value)) throw Error("Choose a valid date for " + field.label)
  if (new TextEncoder().encode(value).length > 120) throw Error("Shorten " + field.label)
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
    value: Object.hasOwn(values, field.key) ? fieldValue(field, values[field.key]) : blankValue(field) }))
}

function inputRecord(fields: AppField[], answers: Record<string, string>) {
  const known = new Set(fields.map(field => field.key))
  if (Object.keys(answers).some(key => !known.has(key))) throw Error("Unknown record field")
  return Object.fromEntries(fields.map(field => [field.key, typedValue(field,
    Object.hasOwn(answers, field.key) ? answers[field.key] : blankValue(field))])) as Record<string, string | number | boolean>
}

function command(app: AppDesign, action: string, record: string, input: Record<string, string | number | boolean> = {}): Command {
  return { action: modelNamespace(app.id) + "." + action, ids: recordTargets(app,record,Number(input.previous ?? 0)), input }
}

function initialRecord(app: AppDesign, fields: AppField[]): Offer | undefined {
  const createRoles = app.model.roles.filter(role => role.create)
  if (!createRoles.length) return undefined
  const action = modelNamespace(app.id) + ".create"
  return {
    action, id: "create-record", label: "Create " + app.title.replace(/s$/, ""),
    consequence: "Create a record in " + app.model.initial + ".",
    fields: [{ key: "reference", label: "Reference", kind: "text", required: true, value: "" }, ...fieldInputs(fields)],
    command: () => { throw Error("Enter the record fields") },
    commandFields: ({reference: raw, ...values}) => {
      const reference = raw?.trim() ?? ""
      if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(reference)) throw Error("Enter a reference using letters, numbers, dashes or underscores")
      return command(app, "create", reference, { reference, ...inputRecord(fields, values) })
    },
  }
}

function editOffer(app: AppDesign, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext): Offer | undefined {
  if (!app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app.id, role.key)))) return undefined
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1) return undefined
  const action = modelNamespace(app.id) + ".edit"
  return {
    action, id: "edit-record", label: "Edit record", consequence: "Update the record fields and record who made this change.",
    ...(app.model.steps.length ? {optional:true} : {}),
    fields: fieldInputs(app.model.fields, row.values), command: () => { throw Error("Enter the record fields") },
    commandFields: values => command(app, "edit", row.id, { previous: revision, ...inputRecord(app.model.fields, values) }),
  }
}

export function matchesRecord(fields: AppField[], values: Record<string,unknown>, test: Comparison) {
  const field = fields.find(f => f.key === test.field)
  return !!field && conditionMatches(values[test.field],field,test)
}

function separationReason(app: AppDesign, action: string, values: Record<string, unknown>, context: WorkContext, independent = false) {
  const creator = values.created_by === context.actor
  const updater = values.updated_by === context.actor
  if (independent && (creator || updater)) return "A different person must take this step."
  for (const rule of app.model.rules) {
    if (rule.on !== action || !rule.kind || rule.kind === "condition") continue
    if (rule.when?.length && (action === "edit" || !rule.when.every(test => matchesRecord(app.model.fields,values,test)))) continue
    if ((creator && rule.kind !== "different_updater") || (updater && rule.kind !== "different_creator")) return rule.label
  }
  return ""
}

function stepOffer(app: AppDesign, step: AppStep, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext): Offer | string | undefined {
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1 ||
      row.values.stage !== step.from || !context.roles.includes(modelRole(app.id, step.role))) return undefined
  if (step.when?.some(test => !matchesRecord(app.model.fields,row.values,test))) return undefined
  const separation = separationReason(app,step.key,row.values,context,step.independent)
  if (separation) return separation
  const action = modelNamespace(app.id) + "." + step.key
  const duty = app.model.roles.find(role => role.key === step.role)?.label ?? step.role
  return {
    action, id: step.key, label: step.label, consequence: "Move this record from " + step.from + " to " + step.to + " using the " + duty + " duty.",
    ...(step.task === false ? {optional:true} : {}),
    command: () => command(app, step.key, row.id, { previous: revision }),
  }
}

function status(app: AppDesign, key: unknown) {
  const selected = typeof key === "string" ? key : app.model.initial
  return selected.replaceAll("_"," ").replace(/^./, c => c.toUpperCase())
}

function progressForRecord(app: AppDesign, stage: string) {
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
    label:status(app,key),
    state:index < currentIndex ? "done" as const : index === currentIndex ? "current" as const : "upcoming" as const,
  }))
}

function recordItem(app: AppDesign, fields: AppField[], row: { id: string; version: number; values: Record<string, unknown>; state: string }, context: WorkContext): WorkItem {
  const stage = rawText(row.values.stage) || app.model.initial
  const { titleField, summaryField } = recordDisplayFields(app,fields)
  const detailFields = [titleField, ...(summaryField ? [summaryField] : []),
    ...fields.filter(field => field.key !== titleField.key && field.key !== summaryField?.key)]
  const facts: Fact[] = detailFields.map(field => ({ label: field.label, value: fieldValue(field, row.values[field.key]) || "—" }))
  facts.push({ label: "Created by", value: actor(row.values.created_by) || "Unknown" },
    { label: "Last updated by", value: actor(row.values.updated_by) || "Unknown" },
    { label: "Revision", value: String(row.values.revision ?? "") })
  const offers: Offer[] = []
  const editing = app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app.id, role.key)))
  const edit = editing && stage === app.model.initial ? editOffer(app, row, context) : undefined
  const waiting: string[] = []
  if (edit) {
    const reason = separationReason(app,"edit",row.values,context)
    if (reason) {
      if (!edit.optional) waiting.push(reason)
    } else offers.push(edit)
  }
  for (const step of app.model.steps) {
    const offer = stepOffer(app, step, row, context)
    if (typeof offer === "string") {
      if (step.task !== false) waiting.push(offer)
    } else if (offer) offers.push(offer)
  }
  const title = fieldValue(titleField, row.values[titleField.key]) || row.id
  const amount = summaryField ? fieldValue(summaryField, row.values[summaryField.key]) : ""
  const highlightField = summaryField ?? fields.find(field => field.key !== titleField.key)
  const featured = app.blocks?.filter(b => b.kind === "field") ?? []
  const highlights = featured.length ? featured.map(block => {
    const index = detailFields.findIndex(field => field.key === block.field)
    return { id:String(index), label:block.label, value:facts[index]?.value || "—" }
  }) : [
    ...(highlightField ? [{ id:String(detailFields.findIndex(field => field.key === highlightField.key)), label:highlightField.label, value:fieldValue(highlightField,row.values[highlightField.key]) || "—" }] : []),
    { id:"stage", label:"Stage", value:status(app,stage) },
  ].filter(item => item.value !== "—")
  const stageSteps = app.model.steps.filter(step => step.from === stage)
  const taskSteps = stageSteps.filter(step => step.task !== false)
  const taskOffers = offers.filter(offer => !offer.optional)
  const optionalOffers = offers.filter(offer => offer.optional)
  const taskLabels = taskOffers.map(offer => offer.label)
  const taskAvailable = taskOffers.length > 0
  const owner = taskAvailable ? app.model.roles.filter(role => context.roles.includes(modelRole(app.id, role.key)) &&
    (taskSteps.some(step => step.role === role.key && taskOffers.some(offer => offer.id === step.key)) ||
      (role.edit && taskOffers.some(offer => offer.id === "edit-record")))).map(role => role.label).join(" / ") : ""
  const reason = taskAvailable ? taskLabels.join(" · ") : waiting[0] ??
    (optionalOffers.length ? "Optional actions are available." : taskSteps.length ? "Waiting for the next person." :
      stageSteps.length ? "Optional actions may be available to another person." : "Workflow complete.")
  return {
    id: row.id, version: row.version, title, amount, amountLabel: amount && summaryField ? summaryField.label : "", status: status(app, stage),
    tone: taskAvailable ? "amber" : "indigo",
    owner,
    reason,
    attention: taskAvailable, contributions: { ["stage:" + stage]: "" }, facts,
    highlights,
    progress:progressForRecord(app,stage),
    history: [
      { label: "Created", value: actor(row.values.created_by) || "Unknown" },
      { label: "Last updated", value: (actor(row.values.updated_by) || "Unknown") +
        (typeof row.values.updated_at === "string" ? " · " + row.values.updated_at : "") },
    ], offers,
  }
}

export function recordsAdapter(app: AppDesign): WorkAdapter {
  const fields = modelFields(app)
  const namespace = modelNamespace(app.id)
  const roles = app.model.roles.map(role => modelRole(app.id, role.key))
  const actions = [namespace + ".create", namespace + ".edit", ...app.model.steps.map(step => namespace + "." + step.key)]
  return {
    id: app.id, namespace, roles, actions,
    refusalMessage: code => {
      if (code === namespace + ".route_condition") return "This action no longer matches the record. Refresh to see the available steps."
      const rule = app.model.rules.find(item => code === namespace + "." + item.key)
      return rule?.label
    },
    async load(context) {
      const [rows] = await Promise.all([context.read(namespace + ".Record")])
      const items = rows.map(row => recordItem(app, fields, row, context))
        .sort((a, b) => Number(b.attention) - Number(a.attention) || a.id.localeCompare(b.id))
      const offers = []
      const create = context.roles.some(role => app.model.roles.some(item => item.create && role === modelRole(app.id, item.key)))
        ? initialRecord(app, fields) : undefined
      if (create) offers.push(create)
      const stages = new Set([app.model.initial, ...app.model.steps.map(step => step.to)])
      const metrics = [...stages].map(stage => ({ id: "stage:" + stage,
        label: status(app, stage), value: String(items.filter(item => item.contributions["stage:" + stage] !== undefined).length) }))
      return { rows: items, records:rows, metrics, offers,
        empty: rows.length ? "No records need attention." : "Create the first record to start this app.",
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
  const namespace = modelNamespace(app.id)
  const createRoles = app.model.roles.filter(role => role.create).map(role => modelRole(app.id, role.key))
  const editRoles = app.model.roles.filter(role => role.edit).map(role => modelRole(app.id, role.key))
  const args = (field: AppField) => ({ name: field.key, kind: field.kind === "int" ? "int" as const : field.kind === "bool" ? "bool" as const : field.kind })
  const form = [{ name: "reference", kind: "text" as const }, ...fields.map(args)]
  const ids = Object.keys(recordTargets(app,"record"))
  const bindings: WorkBinding[] = []
  if (createRoles.length) {
    bindings.push(binding(namespace + ".create", "setup", "queue", createRoles, ids, form))
  }
  if (editRoles.length) bindings.push(binding(namespace + ".edit", "record", "record", editRoles, ids,
    [{ name: "previous", kind: "int" }, ...fields.map(args)]))
  for (const step of app.model.steps) bindings.push(binding(namespace + "." + step.key, "record", step.after,
    [modelRole(app.id, step.role)], ids, [{ name: "previous", kind: "int" }]))
  return { id: app.id, title: app.title, accent: app.accent, source: namespace + ".Record", size: app.size,
    definition, bindings }
}
