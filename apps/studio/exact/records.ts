import type { AppDesign, AppField, AppStep, Comparison, CompanyObject } from "./blueprint.ts"
import { checkModel, isRecordDate, isRecordInteger, recordTextFits, conditionMatches, displayValue, fieldValue, formatInstant, formatNumber, progressForRecord, recordDisplayFields, recordHighlights, recordTitle, recordTypeLabel, stageLabel } from "./record-model.ts"
import { modelNamespace, modelRole, recordTargets } from "./blueprint.ts"
import type { CellRow, Command, Fact, Offer, WorkAdapter, WorkContext, WorkItem } from "./work-items.ts"
import type { WorkBinding, WorkPage } from "./work-pages.ts"
import type { WorkAccess } from "./studio-boundary.ts"
import { clearedBy, type AccessRelation, type Condition } from "./access-relation.ts"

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

const requester = (condition: Condition) => !("raw" in condition || "marking" in condition) && condition.binding === undefined && condition.principal && condition.op === "ne" && condition.value === "subject_id" ? condition.field : ""

export function relationAccess(source: string, relation: AccessRelation): WorkAccess | undefined {
  const runs = new Map<string, AccessRelation["grants"]>()
  for (const grant of relation.grants) if (grant.capability === "run" && grant.namespace === source)
    runs.set(grant.target, [...runs.get(grant.target) ?? [], grant])
  const grants = new Map<string, WorkAccess["grants"][number]>()
  const separate: { action: string; fields: string[] }[] = []
  for (const [action, held] of runs) {
    const apart = held[0]!.conditions.map(requester).filter(field => field && held.every(grant => grant.conditions.some(item => requester(item) === field)))
    const independent = relation.constraints.flatMap(constraint => {
      if (constraint.kind !== "separation" || constraint.target !== action) return []
      const rule: unknown = JSON.parse(constraint.detail)
      return typeof rule === "object" && rule !== null && "kind" in rule && rule.kind === "independentActor" && "actorFields" in rule &&
        Array.isArray(rule.actorFields) ? rule.actorFields.filter((field): field is string => typeof field === "string") : []
    })
    const fields = [...new Set([...apart, ...independent])]
    if (fields.length) separate.push({ action, fields })
    for (const grant of held) {
      const rest = grant.conditions.filter(item => !apart.includes(requester(item)))
      const when = rest.flatMap(item => "raw" in item || "marking" in item || item.principal || item.op !== "eq" ? [] : [{ field: item.field, equals: item.value }])
      const cleared = rest.flatMap(item => "marking" in item && !item.sealed ? [clearedBy(relation, item.marking)] : [])
      if (when.length + cleared.length === rest.length) grants.set(JSON.stringify([grant.role, action, when]), { role: grant.role, action, when, ...(cleared.length ? { cleared } : {}) })
    }
  }
  return grants.size || separate.length ? { source, grants: [...grants.values()], separate } : undefined
}

function declared(app: AppDesign, access: WorkAccess | undefined, context: WorkContext, key: string, values?: Record<string, unknown>) {
  return !!access?.grants.some(grant => grant.action === modelNamespace(app) + "." + key && context.roles.includes(grant.role) &&
    (grant.cleared ?? []).every(roles => roles.some(role => context.roles.includes(role))) &&
    (values ? grant.when.every(test => values[test.field] === test.equals) : !grant.when.length))
}

function declaredSeparation(app: AppDesign, access: WorkAccess | undefined, key: string, values: Record<string, unknown>, context: WorkContext) {
  return access?.separate.some(rule => rule.action === modelNamespace(app) + "." + key && rule.fields.some(field => values[field] === context.actor))
    ? "A different person must take this step." : ""
}

function initialRecord(app: AppDesign, fields: AppField[]): Offer {
  const action = modelNamespace(app) + ".create"
  return {
    action, id: "create-record", label: "Create " + recordTypeLabel(app),
    consequence: "The new record starts in " + stageLabel(app.model.initial) + ".",
    fields: [{ key: "reference", label: "Reference", kind: "text", required: true, value: "" }, ...fieldInputs(fields)],
    command: () => { throw Error("Enter the record fields") },
    commandFields: ({reference: raw, ...values}) => {
      const reference = raw?.trim() ?? ""
      if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(reference)) throw Error("Enter a reference using letters, numbers, dashes or underscores")
      return command(app, "create", reference, { reference, ...inputRecord(fields, values) })
    },
  }
}

function editOffer(app: AppDesign, row: { id: string; version: number; values: Record<string, unknown> }): Offer | undefined {
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1) return undefined
  const action = modelNamespace(app) + ".edit"
  return {
    action, id: "edit-record", label: "Edit record", consequence: "Update the record fields and record who made this change.",
    optional:true,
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

function stepOffer(app: AppDesign, access: WorkAccess | undefined, step: AppStep, row: { id: string; version: number; values: Record<string, unknown> }, context: WorkContext): Offer | string | undefined {
  const revision = row.values.revision
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 1 || row.values.stage !== step.from ||
      !(context.roles.includes(modelRole(app, step.role)) || declared(app,access,context,step.key,row.values))) return undefined
  if (step.when?.some(test => !matchesRecord(app.model.fields,row.values,test))) return undefined
  const separation = separationReason(app,step.key,row.values,context,step.independent) || declaredSeparation(app,access,step.key,row.values,context)
  if (separation) return separation
  const action = modelNamespace(app) + "." + step.key
  const duty = app.model.roles.find(role => role.key === step.role)?.label ?? step.role
  return {
    action, id: step.key, label: step.label, consequence: "Move this record from " + stageLabel(step.from) + " to " + stageLabel(step.to) + " using the " + duty + " duty.",
    ...(step.task === false ? {optional:true} : {}),
    command: () => command(app, step.key, row.id, { previous: revision }),
  }
}

function recordItem(app: AppDesign, access: WorkAccess | undefined, fields: AppField[], row: CellRow, context: WorkContext, position: number): WorkItem {
  const masked = new Set(row.masked)
  const stage = rawText(row.values.stage) || app.model.initial
  const { titleField, summaryField } = recordDisplayFields(app,fields)
  const detailFields = [titleField, ...(summaryField ? [summaryField] : []),
    ...fields.filter(field => field.key !== titleField.key && field.key !== summaryField?.key)]
  const facts: Fact[] = detailFields.map(field => ({ label: field.label, value: masked.has(field.key) ? "Private" : displayValue(field, row.values[field.key]) || "—" }))
  facts.push({ label: "Created by", value: actor(row.values.created_by) || "Unknown" },
    { label: "Last updated by", value: actor(row.values.updated_by) || "Unknown" },
    { label: "Revision", value: typeof row.values.revision === "number" ? formatNumber(row.values.revision) : "—" })
  const offers: Offer[] = []
  const editing = app.model.roles.some(role => role.edit && context.roles.includes(modelRole(app, role.key))) || declared(app,access,context,"edit",row.values)
  const edit = editing && stage === app.model.initial && !app.model.fields.some(field => masked.has(field.key)) ? editOffer(app, row) : undefined
  const waiting: string[] = []
  if (edit) {
    const reason = separationReason(app,"edit",row.values,context) || declaredSeparation(app,access,"edit",row.values,context)
    if (!reason) offers.push(edit)
  }
  for (const step of app.model.steps) {
    const offer = stepOffer(app, access, step, row, context)
    if (typeof offer === "string") {
      if (step.task !== false) waiting.push(offer)
    } else if (offer) offers.push(offer)
  }
  const reveals = fields.filter(field => row.revealable?.includes(field.key)).map(field => ({ label: "Reveal " + field.label,
    objectType: modelNamespace(app) + ".Record", id: row.id, version: row.version, property: field.key, purpose: "Review " + field.label }))
  const title = recordTitle(app, row.values, row.id, position, fields)
  const amount = summaryField ? displayValue(summaryField, row.values[summaryField.key]) : ""
  const highlights=recordHighlights(app,row.values,stage).map(item=>({
    ...item,...(masked.has(item.id) ? {value:"Private"} : {}),id:item.id==="stage" ? item.id : String(detailFields.findIndex(field=>field.key===item.id)),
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
    ...(reveals.length ? {reveals} : {}),
    progress:progressForRecord(app,stage),
    history: [
      { label: "Created", value: actor(row.values.created_by) || "Unknown" },
      { label: "Last updated", value: (actor(row.values.updated_by) || "Unknown") +
        (typeof row.values.updated_at === "string" ? " · " + formatInstant(row.values.updated_at) : "") },
    ], offers,
  }
}

export function recordsAdapter(app: AppDesign, access?: WorkAccess): WorkAdapter {
  const fields = modelFields(app)
  const namespace = modelNamespace(app)
  const roles = [...new Set([...app.model.roles.map(role => modelRole(app, role.key)), ...access?.grants.map(grant => grant.role) ?? []])]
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
      const items = rows.map((row, index) => recordItem(app, access, fields, row, context, index + 1))
        .sort((a, b) => Number(b.attention) - Number(a.attention) || a.id.localeCompare(b.id))
      const offers = []
      const create = context.roles.some(role => app.model.roles.some(item => item.create && role === modelRole(app, item.key))) ||
        declared(app,access,context,"create") ? initialRecord(app, fields) : undefined
      if (create) offers.push(create)
      const stages = new Set([app.model.initial, ...app.model.steps.map(step => step.to)])
      const metrics = stages.size < 2 ? [] : [...stages].map(stage => ({ id: "stage:" + stage,
        label: stageLabel(stage), value: formatNumber(items.filter(item => item.contributions["stage:" + stage] !== undefined).length) }))
      return { rows: items, records:rows, metrics, offers,
        empty: rows.length ? "No records need attention." : create ? "Create the first record to start this app." : "No records yet.",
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
  const args = (field: AppField) => ({ name: field.key, kind: field.kind === "int" ? "int" as const : field.kind === "bool" ? "bool" as const : field.kind })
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
