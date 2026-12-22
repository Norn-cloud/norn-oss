type Row = Record<string, unknown>

export type Capability = "run" | "read" | "reveal" | "declassify"
export type Condition = { field: string; op: string; value: string; principal: boolean } | { raw: string }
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
export type RelationObject = { id: string; namespace: string; markings: string[]; fields: { id: string; markings: string[] }[] }
export type AccessRelation = {
  grants: Grant[]; constraints: Constraint[]; claims: Claim[]; actions: RelationAction[]
  policies: RelationPolicy[]; markings: RelationMarking[]; objects: RelationObject[]
}
export type Principal = { id: string; roles: readonly string[] }
export type Tuple = { principal: string; capability: Capability; target: string; conditions: Condition[] }
export type RelationChange = { kind: "gain" | "lose" | "loosen" | "tighten"; tuple: Tuple; before: Condition[][] }
export type ConstraintChange = { kind: "drop" | "add"; constraint: Constraint }

const dict = (value: unknown): value is Row => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0
const texts = (value: unknown) => Array.isArray(value) ? value.filter(text) : []
const rows = (value: unknown) => Array.isArray(value) ? value.filter(dict) : []
const v2 = (payload: Row) => dict(payload.extensions) && dict(payload.extensions["norn.v2/1.0.0"]) ? payload.extensions["norn.v2/1.0.0"] as Row : {}
const namespaceOf = (id: string) => id.slice(0, Math.max(0, id.lastIndexOf(".")))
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
  for (const { kind, payload } of all) {
    if (kind === "action" && text(payload.actionId)) {
      const declared = dict(v2(payload).action) ? v2(payload).action as Row : {}
      const contract = dict(declared.contract) ? declared.contract : {}
      const access = dict(payload.access) && text(payload.access.artifactId) ? payload.access.artifactId : ""
      const confidential = texts(declared.confidentialOutcome)
      actions.push({ id: payload.actionId, namespace: namespaceOf(payload.actionId), access, confidential,
        bindings: rows(contract.bindings).filter(item => text(item.name) && text(item.mode) && text(item.objectType))
          .map(item => ({ name: item.name as string, mode: item.mode as string, object: item.objectType as string })) })
      for (const guard of rows(declared.preconditions)) constraints.push({ kind: "guard", target: payload.actionId, detail: canonical(guard), label: text(guard.refusal) ? guard.refusal : "" })
      for (const marking of confidential) constraints.push({ kind: "confidential", target: payload.actionId, detail: marking, label: marking })
    }
    if (kind === "entity") {
      for (const marking of rows(payload.markings)) if (text(marking.id))
        markings.push({ id: marking.id, label: text(marking.label) ? marking.label : marking.id, severity: text(marking.severity) ? marking.severity : "",
          mask: dict(marking.mask) && text(marking.mask.kind) ? marking.mask.kind : "" })
      const type = dict(payload.objectType) ? payload.objectType : undefined
      if (type && text(type.name)) {
        const fields = rows(type.properties).filter(item => text(item.id)).map(item => ({ id: item.id as string, markings: texts(item.markings) }))
        objects.push({ id: type.name, namespace: namespaceOf(type.name), markings: texts(type.markings), fields })
        for (const marking of texts(type.markings)) constraints.push({ kind: "marking", target: type.name, detail: marking, label: marking })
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
          for (const role of roles) grants.push({ role, capability, target, namespace: namespaceOf(target), policy: policyId, conditions,
            member: capability === "run" && members.includes(role) })
        }
        if (action === "norn.read") { if (resource) add("read", resource) }
        else if (action === "norn.reveal") for (const marking of covered) add("reveal", marking)
        else if (action === "norn.declassify") for (const marking of covered) add("declassify", marking)
        else if (!action.startsWith("norn.") && admitted.get(action) === id) add("run", action)
      }
    }
  }
  return { grants, constraints, claims: [...claims.values()], actions, policies, markings, objects }
}

export function holds(relation: AccessRelation, role: string, capability: Capability, target: string) {
  return relation.grants.filter(grant => grant.role === role && grant.capability === capability && grant.target === target)
}

export function unconditional(relation: AccessRelation, role: string, capability: Capability, target: string) {
  return holds(relation, role, capability, target).some(grant => !grant.conditions.length)
}

export function tuples(relation: AccessRelation, principals: readonly Principal[]): Tuple[] {
  const out = new Map<string, Tuple>()
  const add = (principal: string, grant: Grant) => {
    const key = [principal, grant.capability, grant.target, conditionKey(grant.conditions)].join("|")
    if (!out.has(key)) out.set(key, { principal, capability: grant.capability, target: grant.target, conditions: grant.conditions })
  }
  for (const grant of relation.grants) add("role:" + grant.role, grant)
  for (const person of principals) {
    const held = new Set(person.roles)
    for (const grant of relation.grants) if (held.has(grant.role)) add("person:" + person.id, grant)
  }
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
  const changes: RelationChange[] = []
  for (const [key, now] of next) {
    const was = old.get(key) ?? []
    for (const tuple of now) {
      if (was.some(prior => conditionKey(prior.conditions) === conditionKey(tuple.conditions))) continue
      if (!was.length) changes.push({ kind: "gain", tuple, before: [] })
      else if (!was.some(prior => covers(prior.conditions, tuple.conditions))) changes.push({ kind: "loosen", tuple, before: was.map(prior => prior.conditions) })
      else changes.push({ kind: "tighten", tuple, before: was.map(prior => prior.conditions) })
    }
  }
  for (const [key, was] of old) {
    const now = next.get(key) ?? []
    for (const tuple of was) {
      if (now.some(item => conditionKey(item.conditions) === conditionKey(tuple.conditions))) continue
      if (!now.length) changes.push({ kind: "lose", tuple, before: [tuple.conditions] })
      else if (!now.some(item => covers(item.conditions, tuple.conditions))) changes.push({ kind: "tighten", tuple, before: [tuple.conditions] })
    }
  }
  return changes
}

export function constraintChanges(before: AccessRelation, after: AccessRelation): ConstraintChange[] {
  const key = (item: Constraint) => [item.kind, item.target, item.detail].join("|")
  const old = new Map(before.constraints.map(item => [key(item), item]))
  const next = new Map(after.constraints.map(item => [key(item), item]))
  return [...[...old].filter(([id]) => !next.has(id)).map(([, constraint]) => ({ kind: "drop" as const, constraint })),
    ...[...next].filter(([id]) => !old.has(id)).map(([, constraint]) => ({ kind: "add" as const, constraint }))]
}

export function widens(changes: readonly RelationChange[], constraints: readonly ConstraintChange[]) {
  return changes.some(change => change.kind === "gain" || change.kind === "loosen") || constraints.some(change => change.kind === "drop")
}

export function conditionHolds(condition: Condition, row: Readonly<Record<string, unknown>>, caller: string) {
  if ("raw" in condition) return undefined
  const actual = row[condition.field]
  const expected = condition.principal ? condition.value === "subject_id" ? caller : undefined : condition.value
  if (expected === undefined || actual === undefined || actual === null) return condition.op === "ne" && expected !== undefined ? actual !== expected : false
  if (condition.op === "eq") return String(actual) === expected
  if (condition.op === "ne") return String(actual) !== expected
  return undefined
}

export function admits(relation: AccessRelation, roles: readonly string[], capability: Capability, target: string, row: Readonly<Record<string, unknown>>, caller: string) {
  const held = new Set(roles)
  let unknown = false
  for (const grant of relation.grants) {
    if (!held.has(grant.role) || grant.capability !== capability || grant.target !== target) continue
    const results = grant.conditions.map(condition => conditionHolds(condition, row, caller))
    if (results.every(result => result === true)) return true
    if (results.some(result => result === undefined) && !results.some(result => result === false)) unknown = true
  }
  return unknown ? undefined : false
}
