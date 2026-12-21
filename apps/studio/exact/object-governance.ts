type Row = Record<string, unknown>
type Field = { id: string; label: string; markings?: readonly string[] }

export type GovernanceField = {
  id: string; field: string; fieldLabel: string; marking: string; label: string
  severity: string; mask: string; tone: string; sentence: string; revealedBy: string
}
export type GovernanceColumn = { id: string; label: string; kind: string }
export type GovernanceCell = { id: string; allowed: boolean }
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
    return dict(artifact.payload) && text(artifact.kind) ? [{ kind: artifact.kind, payload: artifact.payload }] : []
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
    const policy = dict(payload.access) && text(payload.access.artifactId) ? payload.access.artifactId.replace(/\.policy$/, "") : ""
    return rows(contract.bindings).filter(binding => binding.objectType === type.id && text(binding.name) && text(binding.mode))
      .slice(0, 1).map(binding => ({ id: payload.actionId as string, binding: binding.name as string, mode: binding.mode as string, policy }))
  })

  const grants = new Map<string, Set<string>>()
  const grant = (role: string, column: string) => grants.set(role, (grants.get(role) ?? new Set()).add(column))
  const columns = new Map<string, GovernanceColumn>()
  const makers: { action: string; field: string }[] = []
  const duties: Row[] = []
  for (const { kind, payload } of all) {
    if (kind !== "policy") continue
    for (const rule of rows(payload.rules)) {
      const conditions = rows(rule.allOf)
      const roles = conditions.flatMap(condition => dict(condition.role) ? texts(condition.role.anyOf) : [])
      const actions = texts(rule.actions)
      if (rule.resourceType === type.id) {
        const requester = conditions.flatMap(condition => dict(condition.resource) && condition.resource.op === "ne" &&
          dict(condition.resource.value) && condition.resource.value.principalAttribute === "subject_id" && text(condition.resource.name)
          ? [condition.resource.name] : [])
        for (const action of actions) {
          const id = action === "norn.read" ? "read" : action
          if (action.startsWith("norn.") && action !== "norn.read") continue
          columns.set(id, { id, label: action === "norn.read" ? "Read" : humanize(action), kind: action === "norn.read" ? "read" : "action" })
          for (const role of roles) grant(role, id)
          for (const field of requester) makers.push({ action, field })
        }
      }
      if (rule.resourceType === "norn.Marking") {
        const covered = conditions.flatMap(condition => dict(condition.marking) ? texts(condition.marking.anyOf) : []).filter(m => marks.has(m))
        for (const action of actions) for (const marking of covered) {
          const verb = action === "norn.reveal" ? "reveal" : action === "norn.declassify" ? "declassify" : ""
          if (!verb) continue
          const id = verb + ":" + marking
          columns.set(id, { id, label: `${verb === "reveal" ? "Reveal" : "Declassify"} ${definitions.get(marking)?.label ?? marking}`, kind: verb })
          for (const role of roles) grant(role, id)
        }
      }
    }
    for (const duty of rows(payload.separationOfDuties)) if (duty.resourceType === type.id && text(duty.action) && text(duty.kind)) duties.push(duty)
  }
  for (const action of bound) if (!columns.has(action.id)) columns.set(action.id, { id: action.id, label: humanize(action.id), kind: "action" })
  const order = ["read", "action", "reveal", "declassify"]
  const columnList = [...columns.values()].sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind) || a.label.localeCompare(b.label))

  const roles = [...grants.keys()].sort().map((role): GovernanceRole => {
    const held = grants.get(role)!
    const has = (kind: string) => columnList.filter(column => column.kind === kind && held.has(column.id)).map(column => column.label)
    const parts = [
      ...(held.has("read") ? [`read ${type.label}`] : []),
      ...(has("action").length ? [`run ${sentenceList(has("action"))}`] : []),
      ...[...has("reveal"), ...has("declassify")].map(label => label[0]!.toLowerCase() + label.slice(1)),
    ]
    return { id: role, label: humanize(role), cells: columnList.map(column => ({ id: column.id, allowed: held.has(column.id) })),
      sentence: `${humanize(role)} may ${sentenceList(parts)}.` }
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
    if (kind === "independentActor") {
      const fields = texts(duty.actorFields).map(field => humanize(field).toLowerCase())
      add({ id: `${kind}:${action}`, action, actionLabel: label, kind, title: "Independent actor",
        sentence: `${label} must be done by someone other than the person recorded in ${sentenceList(fields)}.` })
    } else if (kind === "priorApproval") {
      const approvals = texts(duty.approvalActions).map(actionLabel)
      add({ id: `${kind}:${action}`, action, actionLabel: label, kind, title: "Prior approval",
        sentence: `${label} needs ${sentenceList(approvals)} to have happened first.` })
    } else if (kind === "emergencyStop") {
      add({ id: `${kind}:${action}`, action, actionLabel: label, kind, title: "Emergency stop",
        sentence: `${label} is declared an emergency stop: it may only restrict future operations.` })
    } else {
      add({ id: `${kind}:${action}`, action, actionLabel: label, kind, title: humanize(kind), sentence: `${label} is checked by ${kind}.` })
    }
  }

  const laws = all.flatMap(({ kind, payload }) => kind === "entity" && dict(payload.objectType) && payload.objectType.name === type.id
    ? rows(payload.objectType.invariants) : [])
    .flatMap((law): GovernanceLaw[] => text(law.id) ? [{ id: law.id, classification: text(law.classification) ? law.classification : "",
      sentence: `Every ${type.label} must satisfy ${law.id}.` }] : [])

  const modes: Record<string, string> = { pin: "changes an existing", produce: "creates a", consume: "consumes a" }
  const actions = bound.sort((a, b) => a.id.localeCompare(b.id)).map((action): GovernanceAction => {
    const who = roles.filter(role => role.cells.some(cell => cell.id === action.id && cell.allowed)).map(role => role.label)
    const verb = modes[action.mode] ?? `binds a`
    return { id: action.id, label: humanize(action.id), binding: action.binding, mode: action.mode, policy: action.policy, roles: who.join(", "),
      sentence: `${humanize(action.id)} ${verb} ${type.label}` + (action.policy ? ` under ${action.policy}` : "") +
        (who.length ? `; ${sentenceList(who)} may run it.` : ".") }
  })

  return { markedCount: markedFields.length, roleCount: roles.length, separationCount: separations.length, lawCount: laws.length,
    actionCount: actions.length, columns: columnList, markedFields, roles, separations, laws, actions }
}
