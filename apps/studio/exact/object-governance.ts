import { accessRelation, declaredClaims, settled, type AccessRelation, type Condition, type DeclaredClaim } from "./access-relation.ts"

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
  markedCount: number; roleCount: number; separationCount: number; claimCount: number; lawCount: number; actionCount: number
  columns: GovernanceColumn[]; markedFields: GovernanceField[]; roles: GovernanceRole[]
  separations: GovernanceSeparation[]; claims: DeclaredClaim[]; laws: GovernanceLaw[]; actions: GovernanceAction[]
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
  return { markedCount: 0, roleCount: 0, separationCount: 0, claimCount: 0, lawCount: 0, actionCount: 0,
    columns: [], markedFields: [], roles: [], separations: [], claims: [], laws: [], actions: [] }
}

export function fieldMarkings(raw: unknown) {
  return dict(raw) ? texts(raw.markings) : []
}

function invariants(artifacts: readonly unknown[], type: string) {
  return artifacts.flatMap(raw => {
    if (!dict(raw)) return []
    const artifact = dict(raw.artifact) ? raw.artifact : raw
    const payload = dict(artifact.payload) ? artifact.payload : {}
    return artifact.kind === "entity" && dict(payload.objectType) && payload.objectType.name === type ? rows(payload.objectType.invariants) : []
  })
}

const requester = (condition: Condition) => !("raw" in condition || "marking" in condition) && condition.binding === undefined && condition.principal && condition.op === "ne" && condition.value === "subject_id" ? condition.field : ""
const clause = (condition: Condition, hoisted: ReadonlySet<string>, marking: (id: string) => string) => {
  if ("raw" in condition) return ["a native condition holds"]
  if ("marking" in condition) return [`the caller may see ${marking(condition.marking)}`]
  const field = humanize(condition.field).toLowerCase() + (condition.binding === undefined ? "" : ` on the ${humanize(condition.binding).toLowerCase()}`)
  const subject = requester(condition)
  if (subject && hoisted.has(subject)) return []
  if (condition.principal && condition.op === "ne" && condition.value === "subject_id") return [`the person recorded in ${field} is someone else`]
  const value = condition.principal ? `the caller's ${humanize(condition.value).toLowerCase()}` : condition.value
  if (condition.op === "eq") return [`${field} is ${value}`]
  if (condition.op === "ne") return [`${field} is not ${value}`]
  return [`${field} ${condition.op} ${value}`]
}

export function projectObjectGovernance(artifacts: readonly unknown[], type: GovernanceType, relation: AccessRelation = accessRelation(artifacts)): ObjectGovernanceData {
  const definitions = new Map(relation.markings.map(marking => [marking.id, marking]))
  const conditionOf = (conditions: readonly Condition[], hoisted: ReadonlySet<string>) =>
    sentenceList(conditions.flatMap(item => clause(item, hoisted, id => definitions.get(id)?.label ?? id)))
  const effective = settled(relation)
  const compiled = relation.objects.find(object => object.id === type.id)
  const inherited = new Map(compiled?.fields.map(field => [field.id, field.markings]))
  const known = new Set(type.fields.map(field => field.id))
  const fields: Field[] = [...(compiled?.markings.length ? [{ id: "every_record", label: "Every record", markings: compiled.markings }] : []),
    ...type.fields.map(field => ({ ...field, markings: [...new Set([...field.markings ?? [], ...inherited.get(field.id) ?? []])] })),
    ...(compiled?.fields ?? []).filter(field => !known.has(field.id)).map(field => ({ ...field, label: humanize(field.id) }))]
  const markedFields = fields.flatMap(field => (field.markings ?? []).map((marking): GovernanceField => {
    const known = definitions.get(marking)
    const label = known?.label ?? marking, severity = known?.severity ?? "", mask = known?.mask ?? ""
    return { id: field.id + ":" + marking, field: field.id, fieldLabel: field.label, marking, label, severity, mask,
      tone: severityTone[severity] ?? "neutral",
      sentence: mask ? `${field.label} carries ${label}; without a reveal grant it is shown ${mask}.` : `${field.label} carries ${label}.`, revealedBy: "" }
  }))
  const marks = new Set(markedFields.map(field => field.marking))
  const bound = relation.actions.flatMap(action => action.bindings.filter(binding => binding.object === type.id).slice(0, 1)
    .map(binding => ({ id: action.id, binding: binding.name, mode: binding.mode, policy: action.access.replace(/\.policy$/, "") })))

  const grants = new Map<string, Map<string, Set<string>>>()
  const grant = (role: string, column: string, condition: string) => {
    const held = grants.get(role) ?? new Map<string, Set<string>>()
    grants.set(role, held.set(column, (held.get(column) ?? new Set()).add(condition)))
  }
  const columns = new Map<string, GovernanceColumn>()
  const makers: { action: string; field: string }[] = []
  const duties: Row[] = []
  const membership = new Map<string, Set<string>>()
  for (const held of effective) {
    if (held.capability === "read" && held.target === type.id) {
      columns.set("read", { id: "read", label: "Read", kind: "read" })
      grant(held.role, "read", conditionOf(held.conditions, new Set()))
    }
    if ((held.capability === "reveal" || held.capability === "declassify") && marks.has(held.target)) {
      const id = held.capability + ":" + held.target
      columns.set(id, { id, label: `${held.capability === "reveal" ? "Reveal" : "Declassify"} ${definitions.get(held.target)?.label ?? held.target}`, kind: held.capability })
      grant(held.role, id, "")
    }
  }
  for (const action of bound) {
    columns.set(action.id, { id: action.id, label: humanize(action.id), kind: "action" })
    const own = effective.filter(held => held.capability === "run" && held.target === action.id)
    const hoisted = new Set(own.length ? own[0]!.conditions.map(requester).filter(field => field &&
      own.every(held => held.conditions.some(condition => requester(condition) === field))) : [])
    for (const field of hoisted) makers.push({ action: action.id, field })
    for (const held of own) {
      grant(held.role, action.id, conditionOf(held.conditions, hoisted))
      if (held.member) membership.set(held.role, (membership.get(held.role) ?? new Set()).add(held.policy))
    }
    for (const constraint of relation.constraints) if (constraint.kind === "separation" && constraint.target === action.id) {
      const duty: unknown = JSON.parse(constraint.detail)
      if (dict(duty) && duty.resourceType === type.id && text(duty.kind)) duties.push(duty)
    }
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
    } else {
      add({ id: key, action, actionLabel: label, kind, title: humanize(kind), sentence: `${label} is checked by ${kind}.` })
    }
  }

  const claims = declaredClaims(relation, claim => claim.object === type.id && bound.some(action => action.id === claim.action), actionLabel)

  const laws = invariants(artifacts, type.id)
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

  return { markedCount: markedFields.length, roleCount: roles.length, separationCount: separations.length, claimCount: claims.length, lawCount: laws.length,
    actionCount: actions.length, columns: columnList, markedFields, roles, separations, claims, laws, actions }
}
