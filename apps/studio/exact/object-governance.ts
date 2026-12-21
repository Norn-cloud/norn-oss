type Row = Record<string, unknown>
type Field = { id: string; label: string; markings?: readonly string[] }

export type GovernanceField = {
  id: string; field: string; fieldLabel: string; marking: string; label: string
  severity: string; mask: string; tone: string; sentence: string; revealedBy: string
}
export type GovernanceColumn = { id: string; label: string; kind: string }
export type GovernanceCell = { id: string; allowed: boolean; condition: string }
export type GovernanceRole = { id: string; label: string; cells: GovernanceCell[]; sentence: string }
export type GovernanceSeparation = { id: string; action: string; actionLabel: string; kind: string; title: string; sentence: string }
export type GovernanceLaw = { id: string; classification: string; sentence: string }
export type GovernanceAction = { id: string; label: string; binding: string; mode: string; policy: string; roles: string; sentence: string }
export type ObjectGovernanceData = {
  markedCount: number; roleCount: number; separationCount: number; lawCount: number; actionCount: number
  columns: GovernanceColumn[]; markedFields: GovernanceField[]; roles: GovernanceRole[]
  separations: GovernanceSeparation[]; laws: GovernanceLaw[]; actions: GovernanceAction[]
}
export type GovernanceType = { id: string; label: string; fields: readonly Field[] }

const dict = (value: unknown): value is Row => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0
const texts = (value: unknown) => Array.isArray(value) ? value.filter(text) : []
const rows = (value: unknown) => Array.isArray(value) ? value.filter(dict) : []
const sentenceList = (values: readonly string[]) =>
  values.length < 2 ? values.join("") : values.slice(0, -1).join(", ") + " and " + values.at(-1)
const humanize = (id: string) => (id.split(".").at(-1) ?? id).replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/_/g, " ")
  .replace(/^./, c => c.toUpperCase())
const severityTone: Record<string, string> = { critical: "rose", high: "rose", medium: "amber", low: "sky" }

export function emptyGovernance(): ObjectGovernanceData {
  return { markedCount: 0, roleCount: 0, separationCount: 0, lawCount: 0, actionCount: 0,
    columns: [], markedFields: [], roles: [], separations: [], laws: [], actions: [] }
}

export function fieldMarkings(raw: unknown) {
  return dict(raw) ? texts(raw.markings) : []
}

function envelopes(artifacts: readonly unknown[]) {
  return artifacts.flatMap(raw => {
    if (!dict(raw)) return []
    const artifact = dict(raw.artifact) ? raw.artifact : raw
    return dict(artifact.payload) && text(artifact.kind)
      ? [{ kind: artifact.kind, artifactId: text(artifact.artifactId) ? artifact.artifactId : "", payload: artifact.payload }] : []
  })
}

export function projectObjectGovernance(artifacts: readonly unknown[], type: GovernanceType): ObjectGovernanceData {
  const all = envelopes(artifacts)
  const definitions = new Map<string, Row>()
  for (const { kind, payload } of all) if (kind === "entity")
    for (const marking of rows(payload.markings)) if (text(marking.id)) definitions.set(marking.id, marking)
  const markedFields = type.fields.flatMap(field => (field.markings ?? []).map((marking): GovernanceField => {
    const known = definitions.get(marking)
    const label = known && text(known.label) ? known.label : marking
    const severity = known && text(known.severity) ? known.severity : ""
    const mask = known && dict(known.mask) && text(known.mask.kind) ? known.mask.kind : ""
    return { id: field.id + ":" + marking, field: field.id, fieldLabel: field.label, marking, label, severity, mask,
      tone: severityTone[severity] ?? "neutral",
      sentence: mask ? `${field.label} carries ${label}; without a reveal grant it is shown ${mask}.` : `${field.label} carries ${label}.`, revealedBy: "" }
  }))
  const marks = new Set(markedFields.map(field => field.marking))

  const bound = all.flatMap(({ kind, payload }) => {
    if (kind !== "action" || !text(payload.actionId)) return []
    const extension = dict(payload.extensions) ? payload.extensions["norn.v2/1.0.0"] : undefined
    const contract = dict(extension) && dict(extension.action) && dict(extension.action.contract) ? extension.action.contract : {}
    const access = dict(payload.access) && text(payload.access.artifactId) ? payload.access.artifactId : ""
    return rows(contract.bindings).filter(binding => binding.objectType === type.id && text(binding.name) && text(binding.mode))
      .slice(0, 1).map(binding => ({ id: payload.actionId as string, binding: binding.name as string, mode: binding.mode as string,
        access, policy: access.replace(/\.policy$/, "") }))
  })
  const policies = new Map<string, Row>()
  for (const { kind, artifactId, payload } of all) if (kind === "policy" && artifactId) policies.set(artifactId, payload)
  const members = (policy: Row) => {
    const extension = dict(policy.extensions) ? policy.extensions["norn.v2/1.0.0"] : undefined
    return dict(extension) && dict(extension.access) ? texts(extension.access.roles) : []
  }

  const grants = new Map<string, Map<string, Set<string>>>()
  const grant = (role: string, column: string, condition: string) => {
    const held = grants.get(role) ?? new Map<string, Set<string>>()
    grants.set(role, held.set(column, (held.get(column) ?? new Set()).add(condition)))
  }
  const columns = new Map<string, GovernanceColumn>()
  const makers: { action: string; field: string }[] = []
  const duties: Row[] = []
  const membership = new Map<string, Set<string>>()
  const ruleRoles = (rule: Row) => rows(rule.allOf).flatMap(condition => dict(condition.role) ? texts(condition.role.anyOf) : [])
  const requester = (condition: Row) => dict(condition.resource) && condition.resource.op === "ne" && dict(condition.resource.value) &&
    condition.resource.value.principalAttribute === "subject_id" && text(condition.resource.name) ? condition.resource.name : ""
  const shown = (value: unknown) => dict(value) && text(value.principalAttribute)
    ? `the caller's ${humanize(value.principalAttribute).toLowerCase()}` : typeof value === "string" ? value : JSON.stringify(value)
  const clause = (condition: Row, hoisted: ReadonlySet<string>) => {
    if (!dict(condition.resource) || !text(condition.resource.name)) return []
    const field = humanize(condition.resource.name).toLowerCase(), value = shown(condition.resource.value)
    const subject = requester(condition)
    if (subject) return hoisted.has(subject) ? [] : [`the person recorded in ${field} is someone else`]
    if (condition.resource.op === "eq") return [`${field} is ${value}`]
    if (condition.resource.op === "ne") return [`${field} is not ${value}`]
    return [`${field} ${String(condition.resource.op)} ${value}`]
  }
  const conditionOf = (rule: Row, hoisted: ReadonlySet<string>) => sentenceList(rows(rule.allOf).flatMap(condition => clause(condition, hoisted)))
  for (const { kind, payload } of all) {
    if (kind !== "policy") continue
    for (const rule of rows(payload.rules)) {
      const roles = ruleRoles(rule)
      const actions = texts(rule.actions)
      if (rule.resourceType === type.id && actions.includes("norn.read")) {
        columns.set("read", { id: "read", label: "Read", kind: "read" })
        for (const role of roles) grant(role, "read", conditionOf(rule, new Set()))
      }
      if (rule.resourceType === "norn.Marking") {
        const covered = rows(rule.allOf).flatMap(condition => dict(condition.marking) ? texts(condition.marking.anyOf) : []).filter(m => marks.has(m))
        for (const action of actions) for (const marking of covered) {
          const verb = action === "norn.reveal" ? "reveal" : action === "norn.declassify" ? "declassify" : ""
          if (!verb) continue
          const id = verb + ":" + marking
          columns.set(id, { id, label: `${verb === "reveal" ? "Reveal" : "Declassify"} ${definitions.get(marking)?.label ?? marking}`, kind: verb })
          for (const role of roles) grant(role, id, "")
        }
      }
    }
  }
  for (const action of bound) {
    columns.set(action.id, { id: action.id, label: humanize(action.id), kind: "action" })
    const policy = policies.get(action.access)
    if (!policy) continue
    const own = rows(policy.rules).filter(rule => texts(rule.actions).includes(action.id))
    const hoisted = new Set(own.length ? rows(own[0]!.allOf).map(requester).filter(field => field &&
      own.every(rule => rows(rule.allOf).some(condition => requester(condition) === field))) : [])
    for (const field of hoisted) makers.push({ action: action.id, field })
    for (const rule of own) for (const role of ruleRoles(rule)) grant(role, action.id, conditionOf(rule, hoisted))
    for (const role of members(policy)) {
      if (!grants.get(role)?.has(action.id)) grant(role, action.id, "")
      membership.set(role, (membership.get(role) ?? new Set()).add(action.policy))
    }
    for (const duty of rows(policy.separationOfDuties))
      if (duty.resourceType === type.id && duty.action === action.id && text(duty.kind)) duties.push(duty)
  }
  const order = ["read", "action", "reveal", "declassify"]
  const columnList = [...columns.values()].sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind) || a.label.localeCompare(b.label))
  const when = (alternatives: ReadonlySet<string> | undefined) =>
    !alternatives || alternatives.has("") ? "" : "only when " + [...alternatives].sort().join(", or when ")

  const roles = [...grants.keys()].sort().map((role): GovernanceRole => {
    const held = grants.get(role)!
    const cells = columnList.map(column => ({ id: column.id, allowed: held.has(column.id), condition: when(held.get(column.id)) }))
    const cellOf = new Map(cells.map(cell => [cell.id, cell]))
    const phrase = (column: GovernanceColumn) => {
      const cell = cellOf.get(column.id)!
      const label = column.kind === "action" ? column.label : column.label[0]!.toLowerCase() + column.label.slice(1)
      return cell.condition ? `${label} ${cell.condition}` : label
    }
    const of = (kind: string) => columnList.filter(column => column.kind === kind && held.has(column.id))
    const read = cellOf.get("read")
    const runs = of("action")
    const plain = runs.filter(column => !cellOf.get(column.id)!.condition).map(column => column.label)
    const parts = [
      ...(read?.allowed ? [`read ${type.label}` + (read.condition ? ` ${read.condition}` : "")] : []),
      ...(plain.length ? [`run ${sentenceList(plain)}`] : []),
      ...runs.filter(column => cellOf.get(column.id)!.condition).map(column => `run ${phrase(column)}`),
      ...[...of("reveal"), ...of("declassify")].map(phrase),
    ]
    const memberOf = [...membership.get(role) ?? []].sort()
    return { id: role, label: humanize(role), cells,
      sentence: `${humanize(role)} may ${sentenceList(parts)}.` +
        (memberOf.length ? ` As a member of ${sentenceList(memberOf)} it runs every action through ${memberOf.length > 1 ? "those policies" : "that policy"}.` : "") }
  })

  for (const field of markedFields) field.revealedBy = roles.filter(role => role.cells.some(cell => cell.id === "reveal:" + field.marking && cell.allowed))
    .map(role => role.label).join(", ")
  const actionLabel = (action: string) => humanize(action)
  const separations: GovernanceSeparation[] = []
  const seen = new Set<string>()
  const add = (row: GovernanceSeparation) => { if (!seen.has(row.id)) { seen.add(row.id); separations.push(row) } }
  for (const { action, field } of makers) add({ id: `makerChecker:${action}:${field}`, action, actionLabel: actionLabel(action),
    kind: "makerChecker", title: "Maker-checker",
    sentence: `The person recorded in ${humanize(field).toLowerCase()} cannot ${actionLabel(action).toLowerCase()} the same ${type.label}.` })
  for (const duty of duties) {
    const action = duty.action as string, kind = duty.kind as string, label = actionLabel(action)
    const binding = text(duty.binding) ? duty.binding : ""
    const key = `${kind}:${action}` + (binding ? `:${binding}` : "")
    const on = binding ? ` on ${binding}` : ""
    if (kind === "independentActor") {
      const fields = texts(duty.actorFields).map(field => humanize(field).toLowerCase())
      add({ id: key, action, actionLabel: label, kind, title: "Independent actor",
        sentence: `${label} must be done by someone other than the person recorded in ${sentenceList(fields)}${on}.` })
    } else if (kind === "priorApproval") {
      const approvals = texts(duty.approvalActions).map(actionLabel)
      add({ id: key, action, actionLabel: label, kind, title: "Prior approval",
        sentence: `${label} needs ${sentenceList(approvals)} to have happened first.` })
    } else if (kind === "emergencyStop") {
      add({ id: key, action, actionLabel: label, kind, title: "Emergency stop",
        sentence: `${label} is declared an emergency stop: it may only restrict future operations.` })
    } else {
      add({ id: key, action, actionLabel: label, kind, title: humanize(kind), sentence: `${label} is checked by ${kind}.` })
    }
  }

  const laws = all.flatMap(({ kind, payload }) => kind === "entity" && dict(payload.objectType) && payload.objectType.name === type.id
    ? rows(payload.objectType.invariants) : [])
    .flatMap((law): GovernanceLaw[] => text(law.id) ? [{ id: law.id, classification: text(law.classification) ? law.classification : "",
      sentence: `Every ${type.label} must satisfy ${law.id}.` }] : [])

  const modes: Record<string, string> = { pin: "changes an existing", produce: "creates a", consume: "consumes a" }
  const actions = bound.sort((a, b) => a.id.localeCompare(b.id)).map((action): GovernanceAction => {
    const allowed = roles.flatMap(role => role.cells.filter(cell => cell.id === action.id && cell.allowed).map(cell => ({ role, cell })))
    const member = (role: GovernanceRole) => membership.get(role.id)?.has(action.policy) ?? false
    const everyAction = allowed.filter(({ role, cell }) => member(role) && !cell.condition).map(({ role }) => role.label)
    const plain = allowed.filter(({ role, cell }) => !member(role) && !cell.condition).map(({ role }) => role.label)
    const conditional = allowed.filter(({ cell }) => cell.condition).map(({ role, cell }) => `${role.label} may run it ${cell.condition}`)
    const verb = modes[action.mode] ?? `binds a`
    const clauses = [
      ...(everyAction.length ? [`${sentenceList(everyAction)} ${everyAction.length > 1 ? "run" : "runs"} every action through ${action.policy} as ${everyAction.length > 1 ? "members" : "a member"}`] : []),
      ...(plain.length ? [`${sentenceList(plain)} may run it`] : []),
      ...conditional,
    ]
    return { id: action.id, label: humanize(action.id), binding: action.binding, mode: action.mode, policy: action.policy,
      roles: allowed.map(({ role, cell }) => cell.condition ? `${role.label} (${cell.condition})` : role.label).join(", "),
      sentence: `${humanize(action.id)} ${verb} ${type.label}` + (action.policy ? ` under ${action.policy}` : "") +
        (clauses.length ? `; ${clauses.join("; ")}.` : ".") }
  })

  return { markedCount: markedFields.length, roleCount: roles.length, separationCount: separations.length, lawCount: laws.length,
    actionCount: actions.length, columns: columnList, markedFields, roles, separations, laws, actions }
}
