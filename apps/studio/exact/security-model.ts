import * as Schema from "effect/Schema"
import type { Blueprint, CompanyObject, DraftDeclaration, DraftDomain } from "./studio-schema.ts"
import { decodeStrict } from "./studio-schema.ts"
import { modelNamespace } from "./blueprint.ts"
import { recordAccess } from "./records.ts"
import { recordTextBytes } from "./record-model.ts"
import { claimText, primaryBinding as relationPrimary, sealedBy, viewMarking, type AccessRelation, type Condition as RelationCondition, type Grant } from "./access-relation.ts"

export const securityKinds = ["policy", "separation", "marking"] as const
export type SecurityKind = typeof securityKinds[number]

const local = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,47}$/))
const qualified = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$/))
export const memberId = /^[a-z][a-z0-9_]{0,63}$/
const role = Schema.String.check(Schema.isPattern(memberId))
const property = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/))
const label = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const literal = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const many = <S extends Schema.Top>(item: S, max = 256) => Schema.Array(item).check(Schema.isMaxLength(max))

export const ConditionSchema = Schema.Struct({ field: property, equals: literal })
export type Condition = typeof ConditionSchema.Type
export const GrantSchema = Schema.Struct({ role, action: qualified, when: Schema.optional(many(ConditionSchema, 8)) })
export const PolicySpecSchema = Schema.Struct({
  label,
  readers: many(role, 64),
  grants: many(GrantSchema),
  reveal: many(Schema.Struct({ role, marking: local }), 128),
  declassify: many(Schema.Struct({ role, marking: local }), 128),
})
export type PolicySpec = typeof PolicySpecSchema.Type

export const SeparationSpecSchema = Schema.Union([
  Schema.Struct({ rule: Schema.Literal("makerChecker"), requesterField: property }),
  Schema.Struct({ rule: Schema.Literal("independentActor"), binding: Schema.optional(property), actorFields: many(property, 8).check(Schema.isMinLength(1)) }),
  Schema.Struct({ rule: Schema.Literal("priorApproval"), approvalActions: many(qualified, 8).check(Schema.isMinLength(1)) }),
  Schema.Struct({ rule: Schema.Literal("emergencyStop") }),
])
export type SeparationSpec = typeof SeparationSpecSchema.Type
export type SeparationRule = SeparationSpec["rule"]

export const severities = ["low", "moderate", "high", "critical"] as const
export const maskKinds = ["redacted", "null", "refuse", "lastN", "pseudonym"] as const
export const MaskSchema = Schema.Union([
  Schema.Struct({ kind: Schema.Literals(["redacted", "null", "refuse"]) }),
  Schema.Struct({ kind: Schema.Literal("lastN"), count: Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 1, maximum: 16 })) }),
  Schema.Struct({ kind: Schema.Literal("pseudonym"), subject: label }),
])
export type Mask = typeof MaskSchema.Type
export const MarkingSpecSchema = Schema.Struct({
  label,
  severity: Schema.Literals(severities),
  mask: MaskSchema,
  fields: many(Schema.Struct({ object: Schema.String, field: property }), 64),
  confidentialOutcomes: many(qualified, 64),
})
export type MarkingSpec = typeof MarkingSpecSchema.Type

export const engineMarking = { severity: "high", mask: "redacted" } as const
export const markingGap = "This Norn release publishes every marking as high severity with a full mask. Severity, last-n and pseudonym masks are stored only after the engine can enforce them."

export type Policy = { namespace: string; id: string; spec: PolicySpec }
export type Separation = { namespace: string; id: string; action: string; spec: SeparationSpec }
export type Marking = { namespace: string; id: string; marking: string; spec: MarkingSpec }
export type Security = { policies: Policy[]; separations: Separation[]; markings: Marking[] }

export type CatalogField = { name: string; label: string; kind: string; actor: boolean; maxBytes?: number; values?: readonly string[] }
export type CatalogObject = { name: string; label: string; fields: CatalogField[] }
export type CatalogBinding = { name: string; mode: "pin" | "consume" | "produce"; object: string }
export type CatalogAction = { id: string; label: string; object: string; roles: string[]; bindings: CatalogBinding[]; actorWrites: string[] }
export type SecurityCatalog = { namespace: string; label: string; generated: boolean; readers: string[]; access: string; objects: CatalogObject[]; actions: CatalogAction[]; lifecycle: string }

const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase() + part.slice(1)).join(" ")
const recordSystem: CatalogField[] = [
  { name: "reference", label: "Reference", kind: "text", actor: false, maxBytes: 120 },
  { name: "stage", label: "Stage", kind: "text", actor: false, maxBytes: 24 },
  { name: "created_by", label: "Created by", kind: "text", actor: true, maxBytes: 256 },
  { name: "updated_by", label: "Last edited by", kind: "text", actor: true, maxBytes: 256 },
]

export function recordCatalog(object: CompanyObject): SecurityCatalog {
  const namespace = modelNamespace(object)
  const access = recordAccess(object)
  const fields = [...object.model.fields.map(field => ({ name: field.key, label: field.label, kind: field.kind, actor: false, ...(field.kind === "text" ? { maxBytes: recordTextBytes } : {}) })), ...recordSystem]
  const steps = new Map(object.model.steps.map(step => [step.key, step.label]))
  return {
    namespace, label: object.name, generated: true, readers: access.read.roles, access: namespace + ".permissions", lifecycle: "stage",
    objects: [{ name: "Record", label: object.name, fields }],
    actions: access.actions.map(action => ({ id: action.id, label: steps.get(action.key) ?? humanize(action.key), object: "Record", roles: action.roles,
      bindings: [{ name: "record", mode: action.key === "create" ? "produce" : "pin", object: "Record" }],
      actorWrites: action.key === "create" ? recordSystem.filter(field => field.actor).map(field => field.name) : [] })),
  }
}

export function domainCatalog(domain: DraftDomain): SecurityCatalog {
  const objects = domain.objects.map(object => ({
    name: object.name, label: object.title ?? humanize(object.name),
    fields: object.fields.map(field => ({ name: field.name, label: object.presentation?.[field.name]?.label ?? humanize(field.name), kind: field.type.kind, actor: false,
      ...(field.type.kind === "text" ? { maxBytes: field.type.maxBytes } : field.type.kind === "enum" ? { values: field.type.values } : {}) })),
  }))
  const actions = domain.declarations.filter(item => item.kind === "action").map(item => {
    const spec = item.spec as { label?: unknown; bindings?: unknown; writes?: unknown }
    const bindings = (Array.isArray(spec.bindings) ? spec.bindings as Partial<CatalogBinding>[] : []).filter((binding): binding is CatalogBinding =>
      typeof binding.name === "string" && typeof binding.object === "string" && ["pin", "consume", "produce"].includes(binding.mode as string))
    const produced = bindings.find(binding => binding.mode === "produce")?.name
    const actorWrites = (Array.isArray(spec.writes) ? spec.writes as { binding?: unknown; property?: unknown; expression?: { op?: unknown; args?: unknown } }[] : [])
      .filter(write => write.binding === produced && write.expression?.op === "ref" && JSON.stringify(write.expression.args) === '["actor"]')
      .flatMap(write => typeof write.property === "string" ? [write.property] : [])
    return { id: domain.namespace + "." + item.id, label: typeof spec.label === "string" ? spec.label : humanize(item.id),
      object: primaryBinding(bindings, true)?.object ?? "", roles: [], bindings, actorWrites }
  })
  return { namespace: domain.namespace, label: humanize(domain.namespace), generated: false, readers: domain.readerRoles ?? [], access: domain.access, objects, actions, lifecycle: "status" }
}

const primaryBinding = (bindings: readonly CatalogBinding[], produced = false) =>
  (["consume", "pin", ...(produced ? ["produce"] as const : [])] as const).map(mode => bindings.find(binding => binding.mode === mode)).find(Boolean)

export function separationObject(action: CatalogAction, spec: SeparationSpec) {
  if (spec.rule === "makerChecker") return primaryBinding(action.bindings, true)?.object
  const chosen = spec.rule === "independentActor" && spec.binding !== undefined
    ? action.bindings.find(binding => binding.name === spec.binding && binding.mode !== "produce") : primaryBinding(action.bindings)
  return chosen?.object
}

export function separationProblem(catalog: SecurityCatalog, action: CatalogAction, spec: SeparationSpec) {
  const object = separationObject(action, spec)
  if (object === undefined) return spec.rule === "independentActor" && spec.binding !== undefined
    ? action.label + " has no existing binding named " + spec.binding + "." : "Bind an existing object to " + action.label + " before you separate it."
  const fields = catalog.objects.find(item => item.name === object)?.fields ?? []
  const text = (name: string) => fields.some(field => field.name === name && field.kind === "text")
  if (spec.rule === "makerChecker" && !text(spec.requesterField)) return "Choose a text field of " + object + " that records who asked."
  if (spec.rule === "makerChecker" && !primaryBinding(action.bindings) && action.actorWrites.includes(spec.requesterField))
    return action.label + " records the person running it in " + spec.requesterField + ", so this maker-checker rule would refuse everyone. Separate a later action instead."
  if (spec.rule === "independentActor" && !spec.actorFields.every(text)) return "Choose text fields of " + object + " that record earlier actors."
  if (spec.rule === "independentActor" && new Set(spec.actorFields).size !== spec.actorFields.length) return "Choose each person field once."
}

export const accessPolicyId = (catalog: Pick<SecurityCatalog, "namespace" | "access">) =>
  catalog.access.startsWith(catalog.namespace + ".") ? catalog.access.slice(catalog.namespace.length + 1) : ""

function domainMembers(project: Blueprint, catalog: SecurityCatalog) {
  if (catalog.generated) return []
  const access = accessPolicyId(catalog)
  const declared = readSecurity(project).policies.find(policy => policy.namespace === catalog.namespace && policy.id === access)
  return [...new Set([...catalog.readers, ...declared?.spec.readers ?? []])]
}

export function literalFits(field: CatalogField | undefined, value: string) {
  if (field?.kind === "enum") return !!field.values?.includes(value)
  return field?.kind === "text" && new TextEncoder().encode(value).length <= (field.maxBytes ?? 0)
}

export function securityCatalogs(project: Blueprint): SecurityCatalog[] {
  const records = project.objects.filter(object => object.kind === "records").map(recordCatalog)
  const owned = new Set(records.map(item => item.namespace))
  const typed = (project.domains ?? []).filter(domain => !owned.has(domain.namespace)).map(domainCatalog)
  return [...records, ...typed]
}

export const isOverlay = (project: Pick<Blueprint, "objects">, domain: Pick<DraftDomain, "namespace" | "objects">) =>
  !domain.objects.length && project.objects.some(object => object.kind === "records" && modelNamespace(object) === domain.namespace)

export function securityDomain(project: Blueprint, namespace: string): DraftDomain {
  project.domains ??= []
  const existing = project.domains.find(domain => domain.namespace === namespace)
  if (existing) return existing
  if (!securityCatalogs(project).some(catalog => catalog.namespace === namespace)) throw Error("Choose an object that Studio can govern.")
  const created: DraftDomain = { namespace, version: "1.0.0", scope: ["org", "environment"], access: namespace + ".reader",
    objects: [], interfaces: [], settings: [], declarations: [] }
  project.domains.push(created)
  return created
}

export function pruneSecurityDomain(project: Blueprint, namespace: string) {
  project.domains = (project.domains ?? []).filter(domain => !(domain.namespace === namespace && isOverlay(project, domain) && !domain.declarations.length))
}

const isSecurity = (item: DraftDeclaration) => (securityKinds as readonly string[]).includes(item.kind)

export function readSecurity(project: Blueprint): Security {
  const security: Security = { policies: [], separations: [], markings: [] }
  for (const domain of project.domains ?? []) for (const item of domain.declarations) {
    if (!isSecurity(item)) continue
    if (!/^[a-z][a-z0-9_]{0,47}$/.test(item.id)) throw Error("Use a lowercase key for " + item.kind + " " + item.id + ".")
    const namespace = domain.namespace
    if (item.kind === "policy") security.policies.push({ namespace, id: item.id, spec: decodeStrict(PolicySpecSchema, item.spec) })
    else if (item.kind === "separation") {
      if (!item.owner) throw Error("Attach separation rule " + item.id + " to an action.")
      security.separations.push({ namespace, id: item.id, action: item.owner, spec: decodeStrict(SeparationSpecSchema, item.spec) })
    } else security.markings.push({ namespace, id: item.id, marking: namespace + "." + item.id, spec: decodeStrict(MarkingSpecSchema, item.spec) })
  }
  return security
}

export function checkSecurity(project: Blueprint) {
  const security = readSecurity(project)
  const catalogs = new Map(securityCatalogs(project).map(catalog => [catalog.namespace, catalog]))
  const duties = new Set(project.duties.map(duty => duty.id))
  const seen = new Set<string>()
  const need = (ok: unknown, message: string) => { if (!ok) throw Error(message) }
  for (const domain of project.domains ?? []) for (const item of domain.declarations) if (isSecurity(item)) {
    const key = domain.namespace + "/" + item.kind + "/" + item.id
    need(!seen.has(key), "Use a unique key for each " + item.kind + ".")
    seen.add(key)
  }
  const catalogOf = (namespace: string) => {
    const catalog = catalogs.get(namespace)
    need(catalog, "Security rules for " + namespace + " have no object to govern.")
    return catalog!
  }
  const markings = new Set([...security.markings.map(item => item.marking),
    ...(project.domains ?? []).flatMap(domain => nativeMarkings(project, domain.namespace).map(item => domain.namespace + "." + item.id))])
  const roleLabel = (id: string) => dutyName(project, id)
  const declaredRole = (role: string, where: string) =>
    need(duties.has(role) && memberId.test(role), where + " names " + role + ", which is not a declared role. Add the role in Roles and policies or remove it.")
  for (const domain of project.domains ?? []) {
    for (const role of domain.readerRoles ?? []) declaredRole(role, "The domain " + domain.namespace)
    need(!domain.access || (domain.access.startsWith(domain.namespace + ".") && memberId.test(domain.access.slice(domain.namespace.length + 1))),
      "The access policy of " + domain.namespace + " must be one of its own policies, written " + domain.namespace + ".<policy key>. " + domain.access + " is not.")
  }
  for (const policy of security.policies) {
    const catalog = catalogOf(policy.namespace)
    const { spec } = policy
    for (const role of [...spec.readers, ...spec.grants.map(grant => grant.role), ...spec.reveal.map(item => item.role), ...spec.declassify.map(item => item.role)])
      declaredRole(role, "Policy " + spec.label)
    const members = new Set(domainMembers(project, catalog))
    const grants = new Set<string>()
    for (const grant of spec.grants) {
      const action = catalog.actions.find(item => item.id === grant.action)
      need(action, "Policy " + spec.label + " grants an action outside " + catalog.label + ".")
      need(catalog.generated || policy.id === accessPolicyId(catalog), action!.label + " is admitted through " + catalog.access + "; a grant in " + spec.label + " has no effect. Grant it in that policy.")
      need(!grant.when?.length || !members.has(grant.role), roleLabel(grant.role) + " already runs every action admitted through " + catalog.access + "; the condition would not bind.")
      const pair = grant.role + "/" + grant.action + "/" + JSON.stringify(grant.when ?? [])
      need(!grants.has(pair), "Policy " + spec.label + " repeats a grant.")
      grants.add(pair)
      const object = catalog.objects.find(item => item.name === action!.object)
      for (const condition of grant.when ?? []) {
        const field = object?.fields.find(item => item.name === condition.field)
        need(literalFits(field, condition.equals), condition.equals + " is not a value " + (object?.label ?? action!.label) + " " + (field?.label ?? condition.field) + " can hold. Conditions compare a text or choice field of the object the action works on.")
      }
    }
    for (const item of [...spec.reveal, ...spec.declassify])
      need(markings.has(policy.namespace + "." + item.marking), "Policy " + spec.label + " reveals an unknown marking " + item.marking + ".")
  }
  for (const rule of security.separations) {
    const catalog = catalogOf(rule.namespace)
    const action = catalog.actions.find(item => item.id === rule.action)
    need(action, "Separation rule " + rule.id + " is attached to an unknown action.")
    const spec = rule.spec
    const problem = separationProblem(catalog, action!, spec)
    need(!problem, "Separation on " + action!.label + ": " + problem)
    need(catalog.generated || security.policies.some(policy => policy.namespace === catalog.namespace && policy.id === accessPolicyId(catalog)),
      "Separation rules live in " + catalog.access + ", the policy that admits " + action!.label + ". Add that policy first.")
    if (spec.rule === "priorApproval") need(spec.approvalActions.every(id => id !== rule.action && catalog.actions.some(item => item.id === id)), "Choose earlier approval actions on the same object.")
  }
  for (const marking of security.markings) {
    const catalog = catalogOf(marking.namespace)
    const { spec } = marking
    need(spec.severity === engineMarking.severity && spec.mask.kind === engineMarking.mask, markingGap)
    need(spec.fields.length, "Mark at least one field with " + spec.label + ".")
    for (const field of spec.fields) {
      const object = catalog.objects.find(item => item.name === field.object)
      const found = object?.fields.find(item => item.name === field.field)
      need(found && !found.actor && !["reference", "stage"].includes(found.name), "Mark a business field of " + catalog.label + ".")
    }
    for (const id of spec.confidentialOutcomes) need(catalog.actions.some(item => item.id === id), "Confidential outcomes belong to actions of " + catalog.label + ".")
  }
  const marked = new Set<string>()
  for (const marking of security.markings) for (const field of marking.spec.fields) {
    const key = marking.namespace + "/" + field.object + "/" + field.field
    need(!marked.has(key), "Give each field one marking.")
    marked.add(key)
  }
  return security
}

const series = (items: readonly string[], last: string) => items.length < 2 ? items.join("") : items.slice(0, -1).join(", ") + " " + last + " " + items.at(-1)

export function separationSummary(rule: Separation, catalog: SecurityCatalog | undefined): string {
  const actionLabel = (id: string) => catalog?.actions.find(item => item.id === id)?.label ?? humanize(id.split(".").at(-1) ?? id)
  const action = catalog?.actions.find(item => item.id === rule.action)
  const object = catalog && action ? separationObject(action, rule.spec) ?? action.object : undefined
  const fieldLabel = (name: string) => catalog?.objects.find(item => item.name === object)?.fields.find(item => item.name === name)?.label ?? humanize(name)
  const label = actionLabel(rule.action)
  const spec = rule.spec
  if (spec.rule === "makerChecker") return label + " must be done by someone other than the person in " + fieldLabel(spec.requesterField) + "."
  if (spec.rule === "independentActor") return label + " must be done by someone independent of " + series(spec.actorFields.map(fieldLabel), "and") + "."
  return claimText(label, spec.rule, spec.rule === "priorApproval" ? spec.approvalActions.map(actionLabel) : [])
}

export function conditionSummary(when: readonly Condition[], catalog: SecurityCatalog | undefined, object: string) {
  const fields = catalog?.objects.find(item => item.name === object)?.fields ?? []
  return when.map(condition => (fields.find(field => field.name === condition.field)?.label ?? humanize(condition.field)) + " is " + condition.equals).join(" and ")
}

export function nativeMarkings(project: Blueprint, namespace: string) {
  const domain = (project.domains ?? []).find(item => item.namespace === namespace && !isOverlay(project, item))
  const own = (id: string | undefined) => id?.startsWith(namespace + ".") ? [id.slice(namespace.length + 1)] : []
  const ids = new Set(domain?.objects.flatMap(object => [...object.fields.flatMap(field => own(field.marking)), ...(object.markings ?? []).flatMap(own)]) ?? [])
  return [...ids].sort().map(id => ({ id, label: humanize(id) }))
}

export function maskSummary(mask: Mask) {
  if (mask.kind === "lastN") return "Shows only the last " + mask.count + " characters"
  if (mask.kind === "pseudonym") return "Replaced by a stable pseudonym for " + mask.subject
  if (mask.kind === "null") return "Returned as empty"
  if (mask.kind === "refuse") return "Left out of the record"
  return "Fully masked"
}

export function dutyName(project: Blueprint, id: string) {
  const label = project.duties.find(duty => duty.id === id)?.label
  if (label === undefined) return humanize(id)
  if (!project.duties.some(duty => duty.id !== id && duty.label === label)) return label
  const owner = project.objects.filter(object => id.startsWith(object.source + "_")).sort((a, b) => b.source.length - a.source.length)[0]
  const named = owner && !project.duties.some(duty => duty.id !== id && duty.label === label && duty.id.startsWith(owner.source + "_"))
  return label + " (" + (named ? owner.name : id) + ")"
}

export function relationText(project: Blueprint, relation: AccessRelation) {
  const catalogs = securityCatalogs(project)
  const marks = readSecurity(project).markings
  const lastOf = (id: string) => id.split(".").at(-1) ?? id
  const namespaceOf = (id: string) => id.slice(0, Math.max(0, id.lastIndexOf(".")))
  const catalogOf = (id: string) => catalogs.find(item => item.namespace === namespaceOf(id))
  const role = (id: string) => dutyName(project, id)
  const action = (id: string) => catalogOf(id)?.actions.find(item => item.id === id)?.label ?? humanize(lastOf(id))
  const objectOf = (type: string) => catalogOf(type)?.objects.find(item => item.name === lastOf(type))
  const object = (type: string) => objectOf(type)?.label ?? humanize(lastOf(type).replace(/([a-z])([A-Z])/g, "$1 $2"))
  const marking = (id: string) => marks.find(item => item.marking === id)?.spec.label ?? humanize(lastOf(id))
  const area = (id: string) => project.objects.find(object => object.source === id)?.name ?? catalogs.find(item => item.namespace === id)?.label ?? humanize(id)
  const subject = (grant: Pick<Grant, "capability" | "target">) => {
    if (grant.capability === "read") return grant.target
    if (grant.capability === "view") return relation.views.find(item => item.id === grant.target)?.source ?? ""
    return grant.capability === "run" ? relationPrimary(relation.actions.find(item => item.id === grant.target)?.bindings ?? [])?.object ?? "" : ""
  }
  const field = (type: string, name: string) => objectOf(type)?.fields.find(item => item.name === name)?.label ?? humanize(name.replace(/_id$/, ""))
  const sealed = (item: { marking: string; field: string; binding?: string }, grant: Pick<Grant, "capability" | "target">) => {
    const object = item.binding === undefined ? subject(grant) : relation.actions.find(action => action.id === grant.target)?.bindings.find(binding => binding.name === item.binding)?.object ?? ""
    return "its separation rule reads " + field(object, item.field) + ", which carries " + marking(item.marking) + ", and it writes fields without that marking, so the cell refuses everyone"
  }
  const blocked = (target: string) => {
    const item = relation.grants.filter(grant => grant.capability === "run" && grant.target === target).map(grant => sealedBy(grant.conditions)).find(Boolean)
    return item ? "Nobody can " + action(target).toLowerCase() + ": " + sealed(item, { capability: "run", target }) + "." : ""
  }
  const condition = (item: RelationCondition, grant: Pick<Grant, "capability" | "target">) => {
    if ("raw" in item) return "a native check holds"
    if ("marking" in item) return "the caller may see " + marking(item.marking)
    const other = item.binding === undefined ? undefined : relation.actions.find(action => action.id === grant.target)?.bindings.find(binding => binding.name === item.binding)
    const name = item.binding === undefined ? field(subject(grant), item.field) : field(other?.object ?? "", item.field) + " on the " + humanize(item.binding).toLowerCase()
    if (item.principal && item.value === "subject_id") return item.op === "ne" ? "the caller is not the person in " + name : "the caller is the person in " + name
    if (item.principal) return name + (item.op === "ne" ? " differs from the caller's " : " matches the caller's ") + humanize(item.value).toLowerCase()
    return name + (item.op === "eq" ? " is " : item.op === "ne" ? " is not " : " " + item.op + " ") + item.value
  }
  const conditions = (list: readonly RelationCondition[], grant: Pick<Grant, "capability" | "target">) => list.map(item => condition(item, grant)).join(" and ")
  const capability = (grant: Pick<Grant, "capability" | "target">) => grant.capability === "run" ? "can " + action(grant.target).toLowerCase() + " in " + area(namespaceOf(grant.target))
    : grant.capability === "read" ? "can read " + object(grant.target) + " records"
    : grant.capability === "view" ? "can open view " + humanize(lastOf(grant.target)) + " in " + area(namespaceOf(grant.target))
    : grant.capability === "unmask" ? "can see " + marking(viewMarking(grant.target).marking) + " unmasked in view " + humanize(lastOf(viewMarking(grant.target).view))
    : grant.capability === "reveal" ? "can see " + marking(grant.target) + " unmasked" : "can share " + marking(grant.target) + " outside its marking"
  const phrase = (grant: Pick<Grant, "capability" | "target" | "conditions"> & { member?: boolean; policy?: string }) => capability(grant) +
    (grant.member && grant.policy ? " as a member of " + grant.policy + ", which runs every action it admits" : "") +
    (grant.conditions.length ? " only when " + conditions(grant.conditions, grant) : "")
  return { role, action, object, marking, area, field, blocked, condition, conditions, capability, phrase, subject }
}

export function securityDamage(project: Blueprint) {
  try { checkSecurity(project); return "" }
  catch (error) { return error instanceof Error ? error.message : String(error) }
}

const policyLists = ["readers", "grants", "reveal", "declassify"] as const
const listed = (list: typeof policyLists[number], item: unknown) => {
  if (list === "readers") return "reader " + String(item)
  const { role, action, marking, when } = item as { role?: unknown; action?: unknown; marking?: unknown; when?: unknown }
  const names = [role, action, marking].filter(value => typeof value === "string").join(" ")
  const conditions = Array.isArray(when) ? when.map((entry: { field?: unknown; equals?: unknown }) => String(entry?.field) + " is " + String(entry?.equals)).join(" and ") : ""
  return (list === "grants" ? "grant " : list === "reveal" ? "reveal " : "share ") + names + (conditions ? " when " + conditions : "")
}

export const protectedRules = "Separation rules and markings protect records, so Studio does not remove one to repair a draft."
export function repairable(project: Blueprint) {
  try { repairSecurity(structuredClone(project)); return true } catch { return false }
}

export function repairSecurity(project: Blueprint) {
  const removed: string[] = []
  const next = structuredClone(project)
  const duties = new Set(next.duties.map(duty => duty.id).filter(id => memberId.test(id)))
  for (const domain of next.domains ?? []) {
    const members = (domain.readerRoles ?? []).filter(role => duties.has(role))
    if (members.length !== (domain.readerRoles ?? []).length) {
      removed.push("Members of " + domain.namespace + " that are not declared roles: " + (domain.readerRoles ?? []).filter(role => !duties.has(role)).join(", "))
      domain.readerRoles = members
    }
    if (domain.access && !(domain.access.startsWith(domain.namespace + ".") && memberId.test(domain.access.slice(domain.namespace.length + 1)))) {
      removed.push("The access policy " + domain.access + " of " + domain.namespace)
      domain.access = ""
    }
  }
  const original = (next.domains ?? []).map(domain => domain.declarations)
  const protections = (declarations: DraftDeclaration[]) => declarations.filter(item => item.kind !== "policy" && item.kind !== "separation")
  for (const domain of next.domains ?? []) domain.declarations = protections(domain.declarations)
  const refuse = (damage: string) => {
    throw Error(protectedRules + " " + damage)
  }
  const broken = securityDamage(next)
  if (broken) refuse(broken)
  for (const [index, domain] of (next.domains ?? []).entries()) {
    const kept = new Map<DraftDeclaration, DraftDeclaration>()
    for (const item of original[index]!.filter(item => item.kind === "policy")) {
      const before = domain.declarations
      const admits = (spec: DraftDeclaration["spec"]) => {
        domain.declarations = [...before, { ...item, spec }]
        if (!securityDamage(next)) return true
        domain.declarations = before
        return false
      }
      if (admits(item.spec)) { kept.set(item, item); continue }
      const source = item.spec as Record<string, unknown>
      let spec = { label: source.label, readers: [], grants: [], reveal: [], declassify: [] } as unknown as DraftDeclaration["spec"]
      const name = "Policy " + item.id
      if (!admits(spec)) { removed.push(name); continue }
      for (const list of policyLists) for (const entry of Array.isArray(source[list]) ? source[list] as unknown[] : []) {
        const wider = { ...spec, [list]: [...spec[list] as unknown[], entry] } as DraftDeclaration["spec"]
        if (admits(wider)) spec = wider
        else removed.push(name + " · " + listed(list, entry))
      }
      admits(spec)
      kept.set(item, { ...item, spec })
    }
    domain.declarations = original[index]!.flatMap(item => item.kind === "policy" ? kept.get(item) ?? [] : [item])
  }
  const damage = securityDamage(next)
  if (damage) refuse(damage)
  if (next.domains) project.domains = next.domains
  return removed
}
