import * as Schema from "effect/Schema"
import type { Blueprint, CompanyObject, DraftDeclaration, DraftDomain } from "./studio-schema.ts"
import { decodeStrict } from "./studio-schema.ts"
import { modelNamespace, modelRole } from "./blueprint.ts"
import { recordAccess } from "./records.ts"
import { recordTextBytes } from "./record-model.ts"
import type { WorkAccess } from "./studio-boundary.ts"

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
export type CatalogAction = { id: string; label: string; object: string; roles: string[]; bindings: CatalogBinding[] }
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
      bindings: [{ name: "record", mode: action.key === "create" ? "produce" : "pin", object: "Record" }] })),
  }
}

export function domainCatalog(domain: DraftDomain): SecurityCatalog {
  const objects = domain.objects.map(object => ({
    name: object.name, label: object.title ?? humanize(object.name),
    fields: object.fields.map(field => ({ name: field.name, label: object.presentation?.[field.name]?.label ?? humanize(field.name), kind: field.type.kind, actor: false,
      ...(field.type.kind === "text" ? { maxBytes: field.type.maxBytes } : field.type.kind === "enum" ? { values: field.type.values } : {}) })),
  }))
  const actions = domain.declarations.filter(item => item.kind === "action").map(item => {
    const spec = item.spec as { label?: unknown; bindings?: unknown }
    const bindings = (Array.isArray(spec.bindings) ? spec.bindings as Partial<CatalogBinding>[] : []).filter((binding): binding is CatalogBinding =>
      typeof binding.name === "string" && typeof binding.object === "string" && ["pin", "consume", "produce"].includes(binding.mode as string))
    return { id: domain.namespace + "." + item.id, label: typeof spec.label === "string" ? spec.label : humanize(item.id),
      object: primaryBinding(bindings, true)?.object ?? "", roles: [], bindings }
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
  const text = (name: string) => fields.some(field => field.name === name && (catalog.generated || field.kind === "text"))
  if (spec.rule === "makerChecker" && !text(spec.requesterField)) return "Choose a text field of " + object + " that records who asked."
  if (spec.rule === "independentActor" && !spec.actorFields.every(text)) return "Choose text fields of " + object + " that record earlier actors."
  if (spec.rule === "independentActor" && new Set(spec.actorFields).size !== spec.actorFields.length) return "Choose each person field once."
}

export const accessPolicyId = (catalog: Pick<SecurityCatalog, "namespace" | "access">) =>
  catalog.access.startsWith(catalog.namespace + ".") ? catalog.access.slice(catalog.namespace.length + 1) : ""

export function domainMembers(project: Blueprint, catalog: SecurityCatalog) {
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
  const roleLabel = (id: string) => project.duties.find(duty => duty.id === id)?.label ?? id
  const declaredRole = (role: string, where: string) =>
    need(duties.has(role) && memberId.test(role), where + " names " + role + ", which is not a declared role. Add the role in Roles and policies or remove it.")
  for (const domain of project.domains ?? []) {
    for (const role of domain.readerRoles ?? []) declaredRole(role, "The domain " + domain.namespace)
    need(!domain.access || /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$/.test(domain.access), "The access policy " + domain.access + " of " + domain.namespace + " must be lowercase words joined by dots.")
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
    need(!problem, problem!)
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
    need(catalog.generated || !spec.confidentialOutcomes.length, "Studio does not lower confidential outcomes for typed actions yet, so " + catalog.label + " outcomes would stay readable. Clear them from " + spec.label + ".")
  }
  const marked = new Set<string>()
  for (const marking of security.markings) for (const field of marking.spec.fields) {
    const key = marking.namespace + "/" + field.object + "/" + field.field
    need(!marked.has(key), "Give each field one marking.")
    marked.add(key)
  }
  return security
}

export type AbilityKind = "read" | "act" | "reveal" | "declassify"
export type Ability = { namespace: string; role: string; kind: AbilityKind; target: string; label: string; source: string; when: Condition[]; checks: string[]; member?: boolean }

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
  if (spec.rule === "priorApproval") return label + " is only reachable after an independent " + series(spec.approvalActions.map(actionLabel), "or") + " of the same record. Checked when you publish."
  return label + " is an emergency stop. Publishing proves it only removes authority."
}

export function conditionSummary(when: readonly Condition[], catalog: SecurityCatalog | undefined, object: string) {
  const fields = catalog?.objects.find(item => item.name === object)?.fields ?? []
  return when.map(condition => (fields.find(field => field.name === condition.field)?.label ?? humanize(condition.field)) + " is " + condition.equals).join(" and ")
}

export function nativeMarkings(project: Blueprint, namespace: string) {
  const domain = (project.domains ?? []).find(item => item.namespace === namespace && !isOverlay(project, item))
  const ids = new Set(domain?.objects.flatMap(object => object.fields.flatMap(field => field.marking?.startsWith(namespace + ".") ? [field.marking.slice(namespace.length + 1)] : [])) ?? [])
  return [...ids].sort().map(id => ({ id, label: humanize(id) }))
}

export function workAccess(project: Blueprint, sources: ReadonlySet<string>): WorkAccess[] {
  const security = readSecurity(project)
  return project.objects.filter(object => object.kind === "records" && sources.has(object.source)).flatMap(object => {
    const namespace = modelNamespace(object)
    const grants = security.policies.filter(policy => policy.namespace === namespace).flatMap(policy => policy.spec.grants)
      .map(grant => ({ role: grant.role, action: grant.action, when: [...grant.when ?? []] }))
    const separate = security.separations.filter(rule => rule.namespace === namespace).flatMap(rule =>
      rule.spec.rule === "makerChecker" ? [{ action: rule.action, fields: [rule.spec.requesterField] }]
        : rule.spec.rule === "independentActor" ? [{ action: rule.action, fields: [...rule.spec.actorFields] }] : [])
    return grants.length || separate.length ? [{ source: object.source, grants, separate }] : []
  })
}

export function abilities(project: Blueprint): Ability[] {
  const security = readSecurity(project)
  const catalogs = securityCatalogs(project)
  const out: Ability[] = []
  const checksFor = (namespace: string, action: string) => security.separations.filter(rule => rule.namespace === namespace && rule.action === action)
    .map(rule => separationSummary(rule, catalogs.find(item => item.namespace === namespace)))
  for (const catalog of catalogs) {
    const objects = catalog.objects.map(object => object.label).join(", ")
    if (!catalog.generated) {
      for (const role of domainMembers(project, catalog)) {
        out.push({ namespace: catalog.namespace, role, kind: "read", target: catalog.namespace, label: "Read " + objects, source: catalog.access, when: [], checks: [], member: true })
        for (const action of catalog.actions)
          out.push({ namespace: catalog.namespace, role, kind: "act", target: action.id, label: action.label, source: catalog.access, when: [], checks: checksFor(catalog.namespace, action.id), member: true })
      }
      continue
    }
    for (const role of catalog.readers) out.push({ namespace: catalog.namespace, role, kind: "read", target: catalog.namespace, label: "Read " + objects, source: "generated", when: [], checks: [] })
    for (const action of catalog.actions) for (const role of action.roles)
      out.push({ namespace: catalog.namespace, role, kind: "act", target: action.id, label: action.label, source: "generated", when: [], checks: checksFor(catalog.namespace, action.id) })
  }
  for (const policy of security.policies) {
    const catalog = catalogs.find(item => item.namespace === policy.namespace)
    const objects = catalog?.objects.map(object => object.label).join(", ") ?? policy.namespace
    const source = policy.namespace + "." + policy.id
    const membership = !!catalog && !catalog.generated && policy.id === accessPolicyId(catalog)
    if (!membership) for (const role of policy.spec.readers) out.push({ namespace: policy.namespace, role, kind: "read", target: policy.namespace, label: "Read " + objects, source, when: [], checks: [] })
    for (const grant of policy.spec.grants) {
      const action = catalog?.actions.find(item => item.id === grant.action)
      out.push({ namespace: policy.namespace, role: grant.role, kind: "act", target: grant.action, label: action?.label ?? grant.action, source,
        when: [...grant.when ?? []], checks: checksFor(policy.namespace, grant.action) })
      if (action && !grant.when?.length) out.push({ namespace: policy.namespace, role: grant.role, kind: "read", target: policy.namespace, label: "Read " + objects, source, when: [], checks: [] })
    }
    for (const kind of ["reveal", "declassify"] as const) for (const item of policy.spec[kind]) {
      const marking = security.markings.find(entry => entry.namespace === policy.namespace && entry.id === item.marking)
      out.push({ namespace: policy.namespace, role: item.role, kind, target: policy.namespace + "." + item.marking,
        label: (kind === "reveal" ? "See " : "Share ") + (marking?.spec.label ?? humanize(item.marking)), source, when: [], checks: [] })
      if (kind === "reveal") out.push({ namespace: policy.namespace, role: item.role, kind: "read", target: policy.namespace, label: "Read " + objects, source, when: [], checks: [] })
    }
  }
  return out
}

export function abilitySummary(ability: Ability, project: Blueprint) {
  const role = project.duties.find(duty => duty.id === ability.role)?.label ?? ability.role
  const catalog = securityCatalogs(project).find(item => item.namespace === ability.namespace)
  const object = catalog?.actions.find(item => item.id === ability.target)?.object ?? ""
  const when = ability.when.length ? " only when " + conditionSummary(ability.when, catalog, object) : ""
  const verb = ability.kind === "act" ? "can " + ability.label.toLowerCase() : ability.kind === "read" ? "can " + ability.label.toLowerCase()
    : ability.kind === "reveal" ? "can see " + ability.label.slice(4) + " unmasked" : "can share " + ability.label.slice(6) + " outside its marking"
  const member = ability.member && ability.kind === "act" ? " as a member of " + ability.source + ", which runs every action it admits" : ""
  return role + " " + verb + member + when + "." + (ability.checks.length ? " " + ability.checks.join(" ") : "")
}

export function policySummary(policy: Policy, project: Blueprint) {
  const source = policy.namespace + "." + policy.id
  const lines = abilities(project).filter(ability => ability.source === source).map(ability => abilitySummary(ability, project))
  return [...new Set(lines)]
}

export function maskSummary(mask: Mask) {
  if (mask.kind === "lastN") return "Shows only the last " + mask.count + " characters"
  if (mask.kind === "pseudonym") return "Replaced by a stable pseudonym for " + mask.subject
  if (mask.kind === "null") return "Returned as empty"
  if (mask.kind === "refuse") return "Left out of the record"
  return "Fully masked"
}

export function rolesFor(project: Blueprint, user: string) {
  const roles = new Set(project.assignments.filter(item => item.user === user).map(item => item.duty))
  for (const group of project.groups ?? []) if (group.members.includes(user)) for (const duty of group.duties) roles.add(duty)
  return [...roles].sort()
}

export function recordRoles(object: CompanyObject) {
  return object.model.roles.map(item => modelRole(object, item.key))
}
