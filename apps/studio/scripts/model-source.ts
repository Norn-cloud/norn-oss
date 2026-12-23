import type { AppField, AppRule, AppStep, Comparison, CompanyObject, RecordModel } from "../exact/blueprint.ts"
import { modelRole, modelNamespace } from "../exact/blueprint.ts"
import { recordAccess } from "../exact/records.ts"
import { checkModel, datesIn, enforcedRules, plainComparison, recordIntLimit, recordTextBytes } from "../exact/record-model.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { conditionSource } from "./source-rules.ts"
export { domainProgram, typeSource } from "./domain-source.ts"
export { checkModel } from "../exact/record-model.ts"

const quote = (value: string) => JSON.stringify(value)
const nativeType = {
  text:`T.text({ maxBytes: ${recordTextBytes} })`,
  int:`T.int({ lo: -${recordIntLimit}, hi: ${recordIntLimit} })`,
  bool:"T.bool()",
  date:"T.date()",
} satisfies Record<AppField["kind"],string>
export const modelFieldType = (field: AppField) => field.kind === "date" && field.nullable ? `T.option(${nativeType.date})` : nativeType[field.kind]
const storedType = (field: AppField) => field.nullable ? `T.option(${nativeType[field.kind]})` : nativeType[field.kind]
const properties = (fields: AppField[]) => [
  `id: T.text({ maxBytes: 120 })`,
  `code: T.text({ maxBytes: 120 })`,
  `label: T.text({ maxBytes: 120 })`,
  `reference: T.text({ maxBytes: 120 })`,
  ...fields.map(field => `${field.key}: ${storedType(field)}`),
  `stage: T.text({ maxBytes: 24 })`,
  `revision: T.int({ lo: 1, hi: 2000000000 })`,
  `created_by: T.text({ maxBytes: 256 })`,
  `updated_by: T.text({ maxBytes: 256 })`,
  `updated_at: T.instant()`,
].join(",\n    ")

const blankStored = { text: quote(""), int: "E.int(0)", bool: "E.bool(false)", date: "E.date(\"1970-01-01\")" } satisfies Record<AppField["kind"], string>
function value(field: AppField, source: string) {
  const read = `${source}.${field.key}`
  return field.nullable && (source !== "ctx.input" || field.kind === "date") ? `E.orElse(${read}, ${blankStored[field.kind]})` : read
}

function present(field: AppField, source: string) {
  if (field.kind !== "text") throw Error("Only text fields can be blank.")
  return `E.gt(E.len(E.trim(${value(field,source)})), 0)`
}

function checkedComparison(comparison: Comparison, fields: AppField[], source: string, undated = false) {
  const holds = datedComparison(comparison, fields, source), dates = datesIn(comparison, fields).map(field => `E.isSome(${source}.${field.key})`)
  return !dates.length ? holds : undated ? `!(${all(dates)}) || (${holds})` : all([...dates, holds])
}

function datedComparison(comparison: Comparison, fields: AppField[], source: string) {
  const field = plainComparison(comparison, fields)
  if (!field) return conditionSource({ conditions: [comparison] }, fieldMeasures(fields), key => { const own = fields.find(item => item.key === key); return own ? value(own, source) : `${source}.${key}` })
  const selected = value(field, source)
  if (comparison.operator === "present") return present(field, source)
  const literal = field.kind === "date" && field.nullable ? `E.date(${quote(comparison.value)})` : field.kind === "text" || field.kind === "date" ? quote(comparison.value)
    : field.kind === "bool" ? comparison.value : String(Number(comparison.value))
  const operator = ({ eq: "===", ne: "!==", gt: ">", ge: ">=", lt: "<", le: "<=" } as const)[comparison.operator]
  return `${selected} ${operator} ${literal}`
}

function all(expressions: string[]) { return expressions.length ? expressions.map(expression => `(${expression})`).join(" && ") : "true" }
function any(expressions: string[]) { return expressions.length ? expressions.map(expression => `(${expression})`).join(" || ") : "false" }
function conditionRule(rule: AppRule, fields: AppField[], source: string) {
  const comparisons: Comparison[] = [{ field: rule.field, operator: rule.operator, value: rule.value, ...(rule.other ? { other: true } : {}) }, ...(rule.conditions ?? [])]
  const expressions = comparisons.map(comparison => checkedComparison(comparison, fields, source, true))
  return rule.combine === "any" ? any(expressions) : all(expressions)
}
function ruleViolation(prefix: string, rule: AppRule, fields: AppField[], record: boolean) {
  const source = record ? "ctx.record" : "ctx.input"
  const enabled = all((rule.when ?? []).map(comparison => checkedComparison(comparison, fields, source)))
  let violated: string
  if (!rule.kind || rule.kind === "condition") violated = `!(${conditionRule(rule, fields, source)})`
  else {
    const checks = [
      ...(rule.kind === "different_creator" || rule.kind === "different_both" ? ["ctx.record.created_by"] : []),
      ...(rule.kind === "different_updater" || rule.kind === "different_both" ? ["ctx.record.updated_by"] : []),
    ].map(person => `ctx.actor.id === ${person}`)
    violated = any(checks)
  }
  return `Norn.refuseIf((${enabled}) && (${violated}), ${prefix}${rule.key[0]!.toUpperCase() + rule.key.slice(1)}Rule)`
}

function actionRules(prefix: string, model: RecordModel, action: "create" | "edit" | AppStep["key"], record: boolean) {
  const applicable = model.rules.filter(rule => rule.on === "all" || rule.on === action)
  return applicable.map(rule => ruleViolation(prefix, rule, model.fields, record))
}

function requiredChecks(prefix: string, fields: AppField[]) {
  return fields.filter(field => field.required && field.kind === "text")
    .map(field => `Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.${field.key})), 0), ${prefix}MissingField)`)
}

function grants(prefix: string, object: CompanyObject) {
  const model = object.model
  const access = recordAccess(object)
  const actions = new Map(access.actions.map(action => [action.key,action.roles]))
  const entries = model.roles.flatMap(role => {
    const duty = modelRole(object,role.key)
    const granted = [...actions].filter(([,roles]) => roles.includes(duty)).map(([key]) => prefix + key)
    return granted.length ? `${quote(duty)}: [${granted.join(", ")}]` : null
  })
  const roles = access.read.roles.map(quote)
  return { entries: entries.filter((entry): entry is string => entry !== null), roles }
}

const eventDefinition = (prefix: string) => `export const ${prefix}StepEvent = Norn.object(${prefix}domain, {
  name: "StepEvent",
  implements: ["core.Process"],
  properties: {
    record_ref: T.text({ maxBytes: 120 }),
    revision: T.int({ lo: 1, hi: 2000000000 }),
    step_key: T.text({ maxBytes: 24 }),
    step_label: T.text({ maxBytes: 120 }),
    from_stage: T.text({ maxBytes: 24 }),
    to_stage: T.text({ maxBytes: 24 }),
    actor_id: T.text({ maxBytes: 256 }),
    occurred_at: T.instant(),
  },
  links: { record: T.link(${prefix}Record, "one") },
  unique: [["record_ref", "revision"]],
})

`

export function modelSource(object: CompanyObject): string {
  return modelProgram([object])
}

export function modelProgram(objects: CompanyObject[]): string {
  if (new Set(objects.map(object => object.source)).size !== objects.length)
    throw Error("Compile each company object once.")
  return `import { E, Norn, T } from "@norn/authoring/v2"

${[...objects].sort((a,b) => a.source < b.source ? -1 : a.source > b.source ? 1 : 0).map(modelDeclarations).join("\n")}`
}

function modelDeclarations(object: CompanyObject) {
  if (!/^[a-z][a-z0-9_]{0,63}$/.test(object.source)) throw Error("Use a stable lowercase company object key.")
  checkModel(object)
  const namespace = modelNamespace(object)
  const { independentOf } = object, model = { ...object.model, rules: enforcedRules(object.model) }
  const separation = independentOf
    ? `\n  distinctFrom: [{ target: ${quote(independentOf.source+".Record")}, reason: ${quote(independentOf.reason)} }],`
    : ""
  const prefix = namespace + "__"
  const titleField = object.nativeLabel
    ? model.fields.find(field => field.key === object.nativeLabel && field.kind === "text")
    : model.fields.find(field => field.kind === "text")
  const catalogLabel = (source: string) => titleField ? `${source}.${titleField.key}` : `${source}.reference`
  const stages = [...new Set([model.initial,...model.steps.map(step => step.to)])]
  const invariants = [
    `known_stage: row => ${any(stages.map(stage => `row.stage === ${quote(stage)}`))}`,
    ...model.fields.filter(field => field.required && field.kind === "text")
      .map(field => `require_${field.key}: row => ${present(field,"row")}`),
  ]
  const { entries, roles } = grants(prefix, object)
  const log = (key:string,label:string,to:string) => {
    if (!object.history) return ""
    const creating = key === "create"
    const reference = creating ? "ctx.input.reference" : "ctx.record.reference"
    return `, event: {
      record: ${creating ? reference : "ctx.record"}, record_ref: ${reference},
      revision: ${creating ? "1" : "ctx.record.revision + 1"}, step_key: ${quote(key)}, step_label: ${quote(label)},
      from_stage: ${creating ? '""' : "ctx.record.stage"}, to_stage: ${quote(to)}, actor_id: ctx.actor.id, occurred_at: ctx.now,
    }`
  }
  const events = object.history ? `\n  produces: { event: ${prefix}StepEvent },` : ""
  const writes = (selected: AppField[]) => selected.map(field => `${field.key}: ctx.input.${field.key}`)
  const declarations = model.rules.map(rule => `export const ${prefix}${rule.key[0]!.toUpperCase() + rule.key.slice(1)}Rule = Norn.refusal(${prefix}domain, { code: ${quote(rule.key)}, status: "precondition" })`)
  const createRefusals = actionRules(prefix,model, "create", false)
  const editRefusals = [
    `Norn.refuseIf(ctx.record.revision !== ctx.input.previous, ${prefix}StaleRevision)`,
    `Norn.refuseIf(ctx.record.stage !== ${quote(model.initial)}, ${prefix}EditLocked)`,
    `Norn.refuseIf(ctx.record.revision >= 2000000000, ${prefix}RevisionExhausted)`,
    ...requiredChecks(prefix,model.fields),
    ...actionRules(prefix,model, "edit", false),
  ]
  const createDecisions = [
    `Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reference)), 0), ${prefix}MissingField)`,
    ...requiredChecks(prefix,model.fields),
    ...createRefusals,
  ]
  const stepActions = model.steps.map(step => {
    const refusals = [
      `Norn.refuseIf(ctx.record.revision !== ctx.input.previous, ${prefix}StaleRevision)`,
      `Norn.refuseIf(ctx.record.stage !== ${quote(step.from)}, ${prefix}WrongStage)`,
      `Norn.refuseIf(ctx.record.revision >= 2000000000, ${prefix}RevisionExhausted)`,
      ...(step.independent ? [`Norn.refuseIf(E.or(ctx.actor.id === ctx.record.created_by, ctx.actor.id === ctx.record.updated_by), ${prefix}IndependentStep)`] : []),
      ...(step.when?.length ? [`Norn.refuseIf(!(${all(step.when.map(comparison => checkedComparison(comparison, model.fields, "ctx.record")))}), ${prefix}RouteCondition)`] : []),
      ...actionRules(prefix,model, step.key, true),
    ]
    return `export const ${prefix}${step.key} = Norn.action(${prefix}domain, {
  id: ${quote(step.key)},
  access: ${quote(namespace + ".permissions")},
  pins: { record: ${prefix}Record },${events}
  input: { previous: T.int({ lo: 1, hi: 2000000000 }) },
  refusal: [${prefix}StaleRevision, ${prefix}WrongStage, ${prefix}RevisionExhausted${step.independent ? `, ${prefix}IndependentStep` : ""}${step.when?.length ? `, ${prefix}RouteCondition` : ""}${model.rules.filter(rule => rule.on === "all" || rule.on === step.key).map(rule => `, ${prefix}${rule.key[0]!.toUpperCase() + rule.key.slice(1)}Rule`).join("")}],
  decide: ctx => ({
    refuse: [${refusals.join(",\n      ")}],
    write: { record: { stage: ${quote(step.to)}, revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }${log(step.key,step.label,step.to)} },
  }),
})`
  })
  const ruleDecls = declarations.length ? declarations.join("\n") + "\n" : ""
  return `export const ${prefix}domain = Norn.domain({
  namespace: ${quote(namespace)},
  version: "1.0.0",
  scope: ["org", "environment"],
  access: ${quote(namespace + ".reader")},
})

export const ${prefix}reader = Norn.access(${prefix}domain, { id: "reader", roles: [${roles.join(", ")}] })
${ruleDecls}export const ${prefix}StaleRevision = Norn.refusal(${prefix}domain, { code: "stale_revision", status: "conflict" })
export const ${prefix}WrongStage = Norn.refusal(${prefix}domain, { code: "wrong_stage", status: "precondition" })
export const ${prefix}EditLocked = Norn.refusal(${prefix}domain, { code: "edit_locked", status: "precondition" })
export const ${prefix}RevisionExhausted = Norn.refusal(${prefix}domain, { code: "revision_exhausted", status: "conflict" })
export const ${prefix}IndependentStep = Norn.refusal(${prefix}domain, { code: "independent_step", status: "permission" })
export const ${prefix}MissingField = Norn.refusal(${prefix}domain, { code: "missing_field", status: "invalid" })
export const ${prefix}RouteCondition = Norn.refusal(${prefix}domain, { code: "route_condition", status: "precondition" })

export const ${prefix}Record = Norn.object(${prefix}domain, {
  name: "Record",${separation}
  implements: [${quote(model.steps.length ? "core.Process" : "canon.Catalog")}],
  properties: {
    ${properties(model.fields)},
  },
  unique: [["reference"]],
  invariants: { ${invariants.join(", ")} },
})

${object.history ? eventDefinition(prefix) : ""}export const ${prefix}create = Norn.action(${prefix}domain, {
  id: "create",
  access: ${quote(namespace + ".permissions")},
  produces: { record: ${prefix}Record${object.history ? `, event: ${prefix}StepEvent` : ""} },
  input: { reference: T.text({ maxBytes: 120 }), ${model.fields.map(field => `${field.key}: ${modelFieldType(field)}`).join(", ")} },
  refusal: [${prefix}MissingField${model.rules.filter(rule => rule.on === "all" || rule.on === "create").map(rule => `, ${prefix}${rule.key[0]!.toUpperCase() + rule.key.slice(1)}Rule`).join("")}],
  decide: ctx => ({
    refuse: [${createDecisions.join(",\n      ")}],
    write: { record: {
      id: ctx.input.reference, code: ctx.input.reference, label: ${catalogLabel("ctx.input")}, reference: ctx.input.reference,
      ${writes(model.fields).join(",\n      ")},
      stage: ${quote(model.initial)}, revision: 1,
      created_by: ctx.actor.id, updated_by: ctx.actor.id, updated_at: ctx.now,
    }${log("create","Created",model.initial)} },
  }),
})

export const ${prefix}edit = Norn.action(${prefix}domain, {
  id: "edit",
  access: ${quote(namespace + ".permissions")},
  pins: { record: ${prefix}Record },${events}
  input: { previous: T.int({ lo: 1, hi: 2000000000 }), ${model.fields.map(field => `${field.key}: ${modelFieldType(field)}`).join(", ")} },
  refusal: [${prefix}StaleRevision, ${prefix}EditLocked, ${prefix}RevisionExhausted, ${prefix}MissingField${model.rules.filter(rule => rule.on === "all" || rule.on === "edit").map(rule => `, ${prefix}${rule.key[0]!.toUpperCase() + rule.key.slice(1)}Rule`).join("")}],
  decide: ctx => ({
    refuse: [${editRefusals.join(",\n      ")}],
    write: { record: { ${writes(model.fields).join(", ")}, label: ${catalogLabel("ctx.input")}, revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }${log("edit","Edited",model.initial)} },
  }),
})

${stepActions.join("\n\n")}

export const ${prefix}permissions = Norn.access(${prefix}domain, {
  id: "permissions",
  grants: {
    ${entries.join(",\n    ")},
  },
})
`
}

export function starterModel(label="Name",review=true): RecordModel {
  return {
    fields: [{ key: "name", label, kind: "text", required: true }],
    roles: [
      { key: "editor", label: "Editor", create: true, edit: true },
      ...(review ? [{ key: "reviewer", label: "Reviewer", create: false, edit: false }] : []),
    ],
    rules: [],
    initial: review ? "draft" : "active",
    steps: review ? [
      { key: "submit", label: "Submit for review", from: "draft", to: "pending", role: "editor", independent: false },
      { key: "approve", label: "Approve", from: "pending", to: "approved", role: "reviewer", independent: true },
    ] : [],
  }
}
