import type { AppDesign, AppField, AppRule, AppStep, Comparison, RecordModel } from "../exact/blueprint.ts"
import { modelNamespace, modelRole } from "../exact/blueprint.ts"
import { checkModel } from "../exact/record-model.ts"
export { checkModel } from "../exact/record-model.ts"

const quote = (value: string) => JSON.stringify(value)
const fieldType = (field: AppField) => {
  return field.kind === "text" ? "T.text({ maxBytes: 120 })"
    : field.kind === "int" ? "T.int({ lo: -1000000000, hi: 1000000000 })"
      : field.kind === "bool" ? "T.bool()" : "T.date()"
}
const properties = (fields: AppField[]) => [
  `id: T.text({ maxBytes: 120 })`,
  `code: T.text({ maxBytes: 120 })`,
  `label: T.text({ maxBytes: 120 })`,
  `reference: T.text({ maxBytes: 120 })`,
  ...fields.map(field => `${field.key}: ${fieldType(field)}`),
  `stage: T.text({ maxBytes: 24 })`,
  `revision: T.int({ lo: 1, hi: 2000000000 })`,
  `created_by: T.text({ maxBytes: 256 })`,
  `updated_by: T.text({ maxBytes: 256 })`,
  `updated_at: T.instant()`,
].join(",\n    ")

function value(field: AppField, source: string) {
  return `${source}.${field.key}`
}

function present(field: AppField, source: string) {
  if (field.kind !== "text") throw Error("Only text fields can be blank.")
  return `E.gt(E.len(E.trim(${value(field,source)})), 0)`
}

function checkedComparison(comparison: Comparison, fields: AppField[], source: string) {
  const field = fields.find(item => item.key === comparison.field)!
  const selected = value(field, source)
  if (comparison.operator === "present") return present(field, source)
  const literal = field.kind === "text" || field.kind === "date" ? quote(comparison.value)
    : field.kind === "bool" ? comparison.value : String(Number(comparison.value))
  const operator = ({ eq: "===", ne: "!==", gt: ">", ge: ">=", lt: "<", le: "<=" } as const)[comparison.operator]
  return `${selected} ${operator} ${literal}`
}

function all(expressions: string[]) { return expressions.length ? expressions.map(expression => `(${expression})`).join(" && ") : "true" }
function any(expressions: string[]) { return expressions.length ? expressions.map(expression => `(${expression})`).join(" || ") : "false" }
function conditionRule(rule: AppRule, fields: AppField[], source: string) {
  const comparisons: Comparison[] = [{ field: rule.field, operator: rule.operator, value: rule.value }, ...(rule.conditions ?? [])]
  const expressions = comparisons.map(comparison => checkedComparison(comparison, fields, source))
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

function grants(prefix: string, app: AppDesign) {
  const model = app.model
  const entries = model.roles.flatMap(role => {
    const actions = [
      ...(role.create ? ["create"] : []),
      ...(role.edit ? ["edit"] : []),
      ...model.steps.filter(step => step.role === role.key).map(step => step.key),
    ]
    return actions.length ? `${quote(modelRole(app.id, role.key))}: [${actions.map(key => prefix + key).join(", ")}]` : null
  })
  const roles = model.roles.map(role => quote(modelRole(app.id, role.key)))
  return { entries: entries.filter((entry): entry is string => entry !== null), roles }
}

const eventDefinition = (prefix: string) => `export const ${prefix}StepEvent = Norn.object(${prefix}domain, {
  name: "StepEvent",
  implements: ["work.StepExecution"],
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

export function modelSource(app: AppDesign): string {
  return modelProgram([app])
}

export function modelProgram(apps: AppDesign[]): string {
  return `import { E, Norn, T } from "@norn/authoring/v2"

${[...apps].sort((a,b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0).map(modelDeclarations).join("\n")}`
}

function modelDeclarations(app: AppDesign) {
  checkModel(app)
  const { id, model } = app
  const namespace = modelNamespace(id)
  const prefix = namespace + "__"
  const titleField = model.fields.find(field => field.key === app.titleField && field.kind === "text") ??
    model.fields.find(field => field.kind === "text")
  const catalogLabel = (source: string) => titleField ? `${source}.${titleField.key}` : `${source}.reference`
  const stages = [...new Set([model.initial,...model.steps.map(step => step.to)])]
  const invariants = [
    `known_stage: row => ${any(stages.map(stage => `row.stage === ${quote(stage)}`))}`,
    ...model.fields.filter(field => field.required && field.kind === "text")
      .map(field => `require_${field.key}: row => ${present(field,"row")}`),
  ]
  const { entries, roles } = grants(prefix, app)
  const log = (key:string,label:string,to:string) => {
    if (!app.history) return ""
    const creating = key === "create"
    const reference = creating ? "ctx.input.reference" : "ctx.record.reference"
    return `, event: {
      record: ${creating ? reference : "ctx.record"}, record_ref: ${reference},
      revision: ${creating ? "1" : "ctx.record.revision + 1"}, step_key: ${quote(key)}, step_label: ${quote(label)},
      from_stage: ${creating ? '""' : "ctx.record.stage"}, to_stage: ${quote(to)}, actor_id: ctx.actor.id, occurred_at: ctx.now,
    }`
  }
  const events = app.history ? `\n  produces: { event: ${prefix}StepEvent },` : ""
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
  name: "Record",
  implements: ["canon.Catalog"],
  properties: {
    ${properties(model.fields)},
  },
  unique: [["reference"]],
  invariants: { ${invariants.join(", ")} },
})

${app.history ? eventDefinition(prefix) : ""}export const ${prefix}create = Norn.action(${prefix}domain, {
  id: "create",
  access: ${quote(namespace + ".permissions")},
  produces: { record: ${prefix}Record${app.history ? `, event: ${prefix}StepEvent` : ""} },
  input: { reference: T.text({ maxBytes: 120 }), ${model.fields.map(field => `${field.key}: ${fieldType(field)}`).join(", ")} },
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
  input: { previous: T.int({ lo: 1, hi: 2000000000 }), ${model.fields.map(field => `${field.key}: ${fieldType(field)}`).join(", ")} },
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
      { key: "submit", label: "Submit for review", from: "draft", to: "pending", role: "editor", independent: false, after: "record" },
      { key: "approve", label: "Approve", from: "pending", to: "approved", role: "reviewer", independent: true, after: "queue" },
    ] : [],
  }
}
