type Row = Record<string, unknown>

export type Capability = "run" | "read" | "reveal" | "declassify" | "view" | "unmask"
export type Condition = { field: string; op: string; value: string; principal: boolean; binding?: string } | { raw: string } | { marking: string; field: string; sealed: boolean; binding?: string }
export type Grant = {
  role: string; capability: Capability; target: string; namespace: string; policy: string
  conditions: Condition[]; member: boolean
}
export type Constraint = { kind: "guard" | "confidential" | "marking" | "separation"; target: string; detail: string; label: string }
export const claimLabels = { priorApproval: "Prior approval", emergencyStop: "Emergency stop" } as const
export const claimWording = "Declared claim, not enforced when the action runs"
export type ClaimKind = keyof typeof claimLabels
export type Claim = { id: string; kind: ClaimKind; action: string; object: string; approvals: string[] }
export type DeclaredClaim = { id: string; label: string; kind: ClaimKind; approvals: string }
export type RelationAction = {
  id: string; namespace: string; access: string
  bindings: { name: string; mode: string; object: string }[]; confidential: string[]
}
export type RelationPolicy = { id: string; namespace: string; members: string[]; admits: string[] }
export type RelationMarking = { id: string; label: string; severity: string; mask: string }
export type RelationView = { id: string; namespace: string; source: string; access: string; markings: string[] }
export type RelationObject = { id: string; namespace: string; markings: string[]; fields: { id: string; markings: string[] }[] }
export type AccessRelation = {
  grants: Grant[]; constraints: Constraint[]; claims: Claim[]; actions: RelationAction[]
  policies: RelationPolicy[]; markings: RelationMarking[]; objects: RelationObject[]; views: RelationView[]
}
export type Principal = { id: string; roles: readonly string[] }
export type Tuple = { principal: string; capability: Capability; target: string; conditions: Condition[] }
export type RelationChange = { kind: "gain" | "lose" | "loosen" | "tighten"; tuple: Tuple; before: Condition[][]; after: Condition[][] }
export type ConstraintChange = { kind: "drop" | "add"; constraint: Constraint }

const dict = (value: unknown): value is Row => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0
const texts = (value: unknown) => Array.isArray(value) ? value.filter(text) : []
const rows = (value: unknown) => Array.isArray(value) ? value.filter(dict) : []
const v2 = (payload: Row) => dict(payload.extensions) && dict(payload.extensions["norn.v2/1.0.0"]) ? payload.extensions["norn.v2/1.0.0"] as Row : {}
const namespaceOf = (id: string) => id.slice(0, Math.max(0, id.lastIndexOf(".")))
const viewMark = (view: string, marking: string) => view + "#" + marking
export const viewMarking = (target: string) => { const at = target.indexOf("#"); return { view: target.slice(0, at), marking: target.slice(at + 1) } }
const canonical = (value: unknown): string => Array.isArray(value) ? "[" + value.map(canonical).join(",") + "]"
  : dict(value) ? "{" + Object.keys(value).sort().map(key => JSON.stringify(key) + ":" + canonical(value[key])).join(",") + "}" : JSON.stringify(value)

function envelopes(artifacts: readonly unknown[]) {
  return artifacts.flatMap(raw => {
    if (!dict(raw)) return []
    const artifact = dict(raw.artifact) ? raw.artifact : raw
    return dict(artifact.payload) && text(artifact.kind) && text(artifact.artifactId)
      ? [{ kind: artifact.kind, id: artifact.artifactId, payload: artifact.payload }] : []
  })
}

type Marked = { markings: string[]; fields: Map<string, string[]>; links: Map<string, string> }

function markedObject(payload: Row): Marked {
  const effective = dict(v2(payload).object) ? v2(payload).object as Row : {}
  const own = dict(payload.objectType) ? payload.objectType : {}
  const fields = new Map(rows(own.properties).filter(item => text(item.id)).map(item => [item.id as string, texts(item.markings)]))
  for (const [id, field] of Object.entries(dict(effective.properties) ? effective.properties : {})) if (dict(field))
    fields.set(id, [...new Set([...fields.get(id) ?? [], ...texts(field.markings)])])
  const links = Object.entries(dict(effective.links) ? effective.links : {}).flatMap(([name, link]) => dict(link) && text(link.target) ? [[name, link.target] as const] : [])
  return { markings: [...new Set([...texts(own.markings), ...texts(effective.markings)])], fields, links: new Map(links) }
}

function viewMarkings(view: Row, source: string, objects: ReadonlyMap<string, Marked>) {
  const found = new Set(objects.get(source)?.markings ?? [])
  const reach = (path: Row) => {
    let type: string | undefined = source
    for (const hop of texts(path.hops)) {
      type = type && objects.get(type)?.links.get(hop)
      for (const marking of type ? objects.get(type)?.markings ?? [] : []) found.add(marking)
    }
    if (type && text(path.property)) for (const marking of objects.get(type)?.fields.get(path.property) ?? []) found.add(marking)
  }
  const visit = (node: unknown) => {
    if (Array.isArray(node)) return node.forEach(visit)
    if (!dict(node)) return
    if (dict(node.path)) reach(node.path)
    Object.values(node).forEach(visit)
  }
  for (const property of texts(view.groupBy)) reach({ property })
  visit(view.select)
  visit(view.filter)
  return [...found].sort()
}

function condition(entry: Row): Condition {
  const resource = entry.resource
  if (dict(resource) && text(resource.name) && text(resource.op)) {
    const value = resource.value
    if (dict(value) && text(value.principalAttribute)) return { field: resource.name, op: resource.op, value: value.principalAttribute, principal: true }
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean")
      return { field: resource.name, op: resource.op, value: String(value), principal: false }
  }
  return { raw: canonical(entry) }
}

export const isClaim = (kind: unknown): kind is ClaimKind => typeof kind === "string" && Object.hasOwn(claimLabels, kind)

export const claimText = (label: string, kind: ClaimKind, approvals: readonly string[]) =>
  label + " · " + claimLabels[kind] + (approvals.length ? " by " + approvals.join(", ") : "") + ". " + claimWording + "."

export function declaredClaims(relation: AccessRelation, keep: (claim: Claim) => boolean, label: (action: string) => string): DeclaredClaim[] {
  return relation.claims.filter(keep).map(claim => ({ id: claim.id, label: label(claim.action), kind: claim.kind, approvals: claim.approvals.map(label).join(", ") }))
}

export const conditionKey = (conditions: readonly Condition[]) => conditions.map(item => canonical(item)).sort().join("&")

export function accessRelation(artifacts: readonly unknown[]): AccessRelation {
  const all = envelopes(artifacts)
  const actions: RelationAction[] = []
  const constraints: Constraint[] = []
  const claims = new Map<string, Claim>()
  const markings: RelationMarking[] = []
  const objects: RelationObject[] = []
  const marked = new Map(all.flatMap(({ kind, payload }) => kind === "entity" && dict(payload.objectType) && text(payload.objectType.name)
    ? [[payload.objectType.name, markedObject(payload)] as const] : []))
  const markingsOn = (object: string, field: string) => [...new Set([...marked.get(object)?.markings ?? [], ...marked.get(object)?.fields.get(field) ?? []])]
  const views: RelationView[] = all.flatMap(({ kind, payload }) => kind === "entity" ? rows(v2(payload).views) : []).flatMap(view => text(view.viewId) && text(view.from)
    ? [{ id: view.viewId, namespace: namespaceOf(view.viewId), source: view.from, access: text(view.access) ? view.access : "", markings: viewMarkings(view, view.from, marked) }] : [])
  const makers = new Map<string, Condition[]>()
  for (const { kind, payload } of all) {
    if (kind === "action" && text(payload.actionId)) {
      const declared = dict(v2(payload).action) ? v2(payload).action as Row : {}
      const contract = dict(declared.contract) ? declared.contract : {}
      const access = dict(payload.access) && text(payload.access.artifactId) ? payload.access.artifactId : ""
      const confidential = texts(declared.confidentialOutcome)
      const bindings = rows(contract.bindings).filter(item => text(item.name) && text(item.mode) && text(item.objectType))
        .map(item => ({ name: item.name as string, mode: item.mode as string, object: item.objectType as string }))
      actions.push({ id: payload.actionId, namespace: namespaceOf(payload.actionId), access, confidential, bindings })
      const primary = primaryBinding(bindings)?.name
      makers.set(payload.actionId, rows(v2(payload).makerChecker).filter(item => text(item.binding) && text(item.requesterField)).flatMap((item): Condition[] => {
        const field = item.requesterField as string, at = item.binding === primary ? {} : { binding: item.binding as string }
        const carried = markingsOn(bindings.find(binding => binding.name === item.binding)?.object ?? "", field)
        return [{ field, op: "ne", value: "subject_id", principal: true, ...at }, ...carried.flatMap((marking): Condition[] => {
          const sealed = rows(declared.writes).some(write => text(write.objectType) && text(write.property) && !markingsOn(write.objectType, write.property).includes(marking))
          return sealed || !confidential.includes(marking) ? [{ marking, field, sealed, ...at }] : []
        })]
      }))
      for (const guard of rows(declared.preconditions)) constraints.push({ kind: "guard", target: payload.actionId, detail: canonical(guard), label: text(guard.refusal) ? guard.refusal : "" })
      for (const marking of confidential) constraints.push({ kind: "confidential", target: payload.actionId, detail: marking, label: marking })
    }
    if (kind === "entity") {
      for (const marking of rows(payload.markings)) if (text(marking.id))
        markings.push({ id: marking.id, label: text(marking.label) ? marking.label : marking.id, severity: text(marking.severity) ? marking.severity : "",
          mask: dict(marking.mask) && text(marking.mask.kind) ? marking.mask.kind : "" })
      const type = dict(payload.objectType) ? payload.objectType : undefined
      if (type && text(type.name)) {
        const known = marked.get(type.name)!
        const fields = [...known.fields].map(([id, markings]) => ({ id, markings }))
        objects.push({ id: type.name, namespace: namespaceOf(type.name), markings: known.markings, fields })
        for (const marking of known.markings) constraints.push({ kind: "marking", target: type.name, detail: marking, label: marking })
        for (const field of fields) for (const marking of field.markings) constraints.push({ kind: "marking", target: type.name + "." + field.id, detail: marking, label: marking })
      }
    }
  }
  const admitted = new Map(actions.map(action => [action.id, action.access]))
  const policies: RelationPolicy[] = []
  const grants: Grant[] = []
  for (const { kind, id, payload } of all) {
    if (kind !== "policy") continue
    const policyId = text(payload.policyId) ? payload.policyId : id.replace(/\.policy$/, "")
    const access = dict(v2(payload).access) ? v2(payload).access as Row : {}
    const members = texts(access.roles)
    const admits = actions.filter(action => action.access === id).map(action => action.id)
    policies.push({ id: policyId, namespace: namespaceOf(policyId), members, admits })
    for (const separation of rows(access.separationOfDuties)) {
      if (!text(separation.action) || admitted.get(separation.action) !== id) continue
      if (isClaim(separation.kind)) {
        const claim = [separation.kind, separation.action, ...(text(separation.binding) ? [separation.binding] : [])].join(":")
        claims.set(claim, { id: claim, kind: separation.kind, action: separation.action,
          object: text(separation.resourceType) ? separation.resourceType : "", approvals: texts(separation.approvalActions) })
      } else constraints.push({ kind: "separation", target: separation.action, detail: canonical(separation), label: text(separation.kind) ? separation.kind : "" })
    }
    for (const rule of rows(payload.rules)) {
      const entries = rows(rule.allOf)
      const roles = entries.flatMap(entry => dict(entry.role) ? texts(entry.role.anyOf) : []).filter(role => !role.startsWith("norn."))
      const covered = entries.flatMap(entry => dict(entry.marking) ? texts(entry.marking.anyOf) : [])
      const conditions = entries.filter(entry => !dict(entry.role) && !dict(entry.marking)).map(condition)
      const resource = text(rule.resourceType) ? rule.resourceType : ""
      for (const action of texts(rule.actions)) {
        const add = (capability: Capability, target: string) => {
          const extra = capability === "run" ? (makers.get(target) ?? []).filter(item => !conditions.some(held => canonical(held) === canonical(item))) : []
          for (const role of roles) grants.push({ role, capability, target, namespace: namespaceOf(target), policy: policyId, conditions: [...conditions, ...extra],
            member: capability === "run" && members.includes(role) })
        }
        if (action === "norn.read" && resource) {
          add("read", resource)
          for (const view of views) if (view.source === resource && (view.access === policyId || !view.access)) add("view", view.id)
        } else if (action === "norn.reveal") for (const marking of covered) {
          add("reveal", marking)
          for (const view of views) if (view.markings.includes(marking) && (view.access === policyId || !view.access)) add("unmask", viewMark(view.id, marking))
        }
        else if (action === "norn.declassify") for (const marking of covered) add("declassify", marking)
        else if (!action.startsWith("norn.") && admitted.get(action) === id) add("run", action)
      }
    }
  }
  return { grants, constraints, claims: [...claims.values()], actions, policies, markings, objects, views }
}

export const primaryBinding = (bindings: RelationAction["bindings"]) =>
  ["consume", "pin", "produce"].map(mode => bindings.find(binding => binding.mode === mode)).find(Boolean)

export function holds(relation: AccessRelation, role: string, capability: Capability, target: string) {
  return relation.grants.filter(grant => grant.role === role && grant.capability === capability && grant.target === target)
}

export function unconditional(relation: AccessRelation, role: string, capability: Capability, target: string) {
  return holds(relation, role, capability, target).some(grant => !grant.conditions.length)
}

export const clearedBy = (relation: AccessRelation, marking: string) =>
  [...new Set(relation.grants.filter(grant => grant.capability === "reveal" && grant.target === marking && !grant.conditions.length).map(grant => grant.role))]

export const sealedBy = (conditions: readonly Condition[]) => conditions.flatMap(item => "marking" in item && item.sealed ? [item] : [])[0]

export function settled(relation: AccessRelation, roles?: readonly string[]): Grant[] {
  const clearing = new Map(relation.markings.map(marking => [marking.id, new Set(clearedBy(relation, marking.id))]))
  const held = roles && new Set(roles)
  return relation.grants.filter(grant => (!held || held.has(grant.role)) && !sealedBy(grant.conditions)).map(grant => !grant.conditions.some(item => "marking" in item) ? grant
    : { ...grant, conditions: grant.conditions.filter(item => !("marking" in item) || !(roles ?? [grant.role]).some(role => clearing.get(item.marking)?.has(role))) })
}

export function tuples(relation: AccessRelation, principals: readonly Principal[]): Tuple[] {
  const out = new Map<string, Tuple>()
  const add = (principal: string, grant: Grant) => {
    const key = [principal, grant.capability, grant.target, conditionKey(grant.conditions)].join("|")
    if (!out.has(key)) out.set(key, { principal, capability: grant.capability, target: grant.target, conditions: grant.conditions })
  }
  for (const grant of settled(relation)) add("role:" + grant.role, grant)
  for (const person of principals) for (const grant of settled(relation, person.roles)) add("person:" + person.id, grant)
  return [...out.values()]
}

const covers = (broad: readonly Condition[], narrow: readonly Condition[]) => {
  const keys = new Set(narrow.map(item => canonical(item)))
  return broad.every(item => keys.has(canonical(item)))
}

export function relationChanges(before: readonly Tuple[], after: readonly Tuple[]): RelationChange[] {
  const group = (list: readonly Tuple[]) => {
    const map = new Map<string, Tuple[]>()
    for (const tuple of list) {
      const key = [tuple.principal, tuple.capability, tuple.target].join("|")
      map.set(key, [...map.get(key) ?? [], tuple])
    }
    return map
  }
  const old = group(before), next = group(after)
  const sets = (list: readonly Tuple[]) => list.map(tuple => tuple.conditions)
    .filter((set, index, all) => !all.some((other, position) => position !== index && covers(other, set) && (!covers(set, other) || position < index)))
  const changes: RelationChange[] = []
  for (const [key, now] of next) {
    const was = old.get(key)
    if (!was) {
      for (const tuple of now) changes.push({ kind: "gain", tuple, before: [], after: [tuple.conditions] })
      continue
    }
    const from = sets(was), to = sets(now), tuple = now[0]!
    if (to.some(set => !from.some(prior => covers(prior, set)))) changes.push({ kind: "loosen", tuple, before: from, after: to })
    if (from.some(set => !to.some(held => covers(held, set)))) changes.push({ kind: "tighten", tuple, before: from, after: to })
  }
  for (const [key, was] of old) if (!next.has(key))
    for (const tuple of was) changes.push({ kind: "lose", tuple, before: [tuple.conditions], after: [] })
  return changes
}

export function constraintChanges(before: AccessRelation, after: AccessRelation): ConstraintChange[] {
  const key = (item: Constraint) => [item.kind, item.target, item.detail].join("|")
  const old = new Map(before.constraints.map(item => [key(item), item]))
  const next = new Map(after.constraints.map(item => [key(item), item]))
  const defined = new Set([...after.actions, ...after.objects].map(item => item.id))
  const retained = (item: Constraint) => !defined.has(item.target) && !(item.kind === "marking" && defined.has(namespaceOf(item.target)))
  return [...[...old].filter(([id, item]) => !next.has(id) && !retained(item)).map(([, constraint]) => ({ kind: "drop" as const, constraint })),
    ...[...next].filter(([id]) => !old.has(id)).map(([, constraint]) => ({ kind: "add" as const, constraint }))]
}

export function widens(changes: readonly RelationChange[], constraints: readonly ConstraintChange[]) {
  return changes.some(change => change.kind === "gain" || change.kind === "loosen") || constraints.some(change => change.kind === "drop")
}

type Values = Readonly<Record<string, unknown>>

export function conditionHolds(condition: Condition, row: Values, caller: string, bound: Readonly<Record<string, Values>> = {}) {
  if ("raw" in condition) return undefined
  if ("marking" in condition) return false
  const subject = condition.binding === undefined ? row : bound[condition.binding]
  const expected = condition.principal ? condition.value === "subject_id" ? caller : undefined : condition.value
  if (!subject || expected === undefined) return undefined
  const actual = subject[condition.field]
  if (actual === undefined || actual === null) return false
  if (condition.op === "eq") return String(actual) === expected
  if (condition.op === "ne") return String(actual) !== expected
  return undefined
}

export function admits(relation: AccessRelation, roles: readonly string[], capability: Capability, target: string, row: Values, caller: string,
  bound: Readonly<Record<string, Values>> = {}) {
  let unknown = false
  for (const grant of settled(relation, roles)) {
    if (grant.capability !== capability || grant.target !== target) continue
    const results = grant.conditions.map(condition => conditionHolds(condition, row, caller, bound))
    if (results.every(result => result === true)) return true
    if (!results.includes(false)) unknown = true
  }
  return unknown ? undefined : false
}
