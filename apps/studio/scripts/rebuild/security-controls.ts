import type { Construct, Controls } from "./controls.ts"
import type { Artifact } from "./describe.ts"
import { names } from "../studio-form.ts"

type Separation =
  | { kind: "independentActor"; action: string; binding?: string; actorFields: string[] }
  | { kind: "priorApproval"; action: string; approvalActions: string[]; lifecycle: string }
  | { kind: "emergencyStop"; action: string; lifecycle: string }

type Access = {
  policyId: string
  roles?: string[]
  grants?: Record<string, string[]>
  reveal?: Record<string, string[]>
  declassify?: Record<string, string[]>
  abac?: {
    makerChecker?: { action: string; requesterField: string }[]
    rules?: { roles: string[]; actions: string[]; resource: Record<string, string> }[]
  }
  separationOfDuties?: Separation[]
}
type Marking = { id: string; label: string; severity: string; mask: { kind: string } }
export type PolicyControls = { access: Access; markings: { marking: Marking; fields: string[] }[] }

function orderActions(rows: Construct[], grants: string[][]) {
  const actions = rows.filter((row) => row.kind === "action")
  const preceding = new Map(actions.map((action) => [action.key, new Set<string>()]))
  for (const grant of grants) {
    for (let i = 1; i < grant.length; i++) preceding.get(grant[i]!)?.add(grant[i - 1]!)
  }
  for (const [index, row] of rows.entries()) {
    if (row.kind !== "action") continue
    const next = actions.findIndex((action) => !preceding.get(action.key)!.size)
    if (next < 0) throw Error("The requested grants cannot share a single action order")
    const [action] = actions.splice(next, 1)
    rows[index] = action!
    for (const dependencies of preceding.values()) dependencies.delete(action!.key)
  }
}
export function securityControls(rows: Construct[], artifacts: Artifact[]) {
  const grants: string[][] = []
  const marks = artifacts.flatMap((a) => a.payload.markings ?? []) as Marking[]
  for (const a of artifacts) {
    const access = a.payload.extensions?.["norn.v2/1.0.0"]?.access as Access | undefined
    if (!access) continue
    const policy = rows.find((c) => c.kind === "policy" && c.key === access.policyId)
    if (!policy) throw Error("Missing access declaration")
    const namespace = access.policyId.slice(0, access.policyId.lastIndexOf("."))
    const markings = marks
      .filter((m) => m.id.startsWith(namespace + "."))
      .map((marking) => ({
        marking,
        fields: rows
          .filter((r) => r.kind === "field" && r.marking === marking.id)
          .map((r) => "field:" + r.owner.slice(namespace.length + 1) + ":" + r.key),
      }))
    policy.security = { access, markings }
    grants.push(...Object.values(access.grants ?? {}))
    for (const grant of rows)
      if (grant.kind === "grant" && grant.owner === access.policyId) grant.via = { kind: "policy", key: policy.key }
  }
  orderActions(rows, grants)
}

export async function authorAccess(ui: Controls, { access, markings }: PolicyControls, roles: Set<string>) {
  const split = access.policyId.lastIndexOf(".")
  const namespace = access.policyId.slice(0, split),
    key = access.policyId.slice(split + 1)
  const app = "domain/" + namespace
  const edit = async (section: string, item: string, command: string, values: Record<string, string>) => {
    const panel = await ui.view(app, section, item)
    if (
      panel.app !== app ||
      panel.section !== section ||
      panel.item !== item ||
      !panel.controls.some((c) => c.id === command)
    )
      throw Error("Open " + section + " to submit " + command)
    for (const [name, value] of Object.entries(values)) {
      const field = panel.fields.find((f) => f.key === name)
      if (!field || (field.options.length && !field.options.some((o) => o.id === value)))
        throw Error("Missing " + section + " control " + name)
    }
    const result = await ui.submit(panel, command, values)
    if (!result.ok) throw Error(section + " · " + item + " · " + result.message)
    return result.item
  }
  const readers = access.roles ?? []
  const conditions = access.abac?.rules ?? []
  const keys = new Set([
    ...readers,
    ...Object.keys(access.grants ?? {}),
    ...Object.keys(access.reveal ?? {}),
    ...Object.keys(access.declassify ?? {}),
    ...conditions.flatMap((c) => c.roles),
  ])
  for (const role of keys) {
    if (roles.has(role)) continue
    const item = await edit("security", "+role", "create-role", { key: role, label: names(role) })
    if (item !== "role:" + role) throw Error("Role creation changed the requested key")
    roles.add(role)
  }
  const short = (id: string) => id.slice(namespace.length + 1)
  for (const { marking, fields } of markings) {
    if (!fields.length) continue
    await edit("markings", "+", "save", {
      key: short(marking.id),
      label: marking.label,
      severity: marking.severity,
      mask: marking.mask.kind,
      ...Object.fromEntries(fields.map((f) => [f, "yes"])),
    })
  }
  const item = await edit("security", "+policy", "create-policy", { label: names(key), key, reader: readers[0] ?? "" })
  if (item !== "policy:" + key) throw Error("Policy creation changed the requested key")
  const choices: Record<string, string> = {}
  for (const role of keys) {
    choices["read:" + role] = readers.includes(role) ? "yes" : "no"
    for (const id of access.grants?.[role] ?? []) choices["act:" + role + ":" + id] = "yes"
    for (const id of access.reveal?.[role] ?? []) choices["reveal:" + role + ":" + short(id)] = "yes"
    for (const id of access.declassify?.[role] ?? []) choices["share:" + role + ":" + short(id)] = "yes"
  }
  for (const rule of conditions) {
    const fields = Object.entries(rule.resource)
    if (fields.length !== 1) throw Error("Conditional grant requires a single field")
    for (const role of rule.roles)
      for (const id of rule.actions)
        await edit("security", item, "add-condition", {
          when_role: role,
          when_action: id,
          when_field: fields[0]![0],
          when_value: fields[0]![1],
        })
  }
  await edit("security", item, "save", choices)
  const separate = async (action: string, data: Record<string, string>, binding?: string) => {
    const item = await edit("separation", "+", "choose", { action })
    if (item !== "new:" + action) throw Error("Separation opened the wrong action")
    const panel = await ui.view(app, "separation", item)
    const choosable = panel.fields.find((f) => f.key === "binding")
    await edit("separation", item, "save", { ...data, ...(binding && choosable ? { binding } : {}) })
  }
  for (const maker of access.abac?.makerChecker ?? [])
    await separate(maker.action, { rule: "makerChecker", field: maker.requesterField })
  for (const rule of access.separationOfDuties ?? []) {
    const data: Record<string, string> = { rule: rule.kind }
    if (rule.kind !== "independentActor" && rule.lifecycle !== "status")
      throw Error("The typed separation control requires a status lifecycle")
    if (rule.kind === "independentActor") {
      if (
        !rule.actorFields.length ||
        rule.actorFields.length > 8 ||
        new Set(rule.actorFields).size !== rule.actorFields.length
      )
        throw Error("Independent actor requires one to eight distinct person fields")
      for (const [index, field] of rule.actorFields.entries())
        data[index === 0 ? "field" : index === 1 ? "second" : "actor" + (index + 1)] = field
    } else if (rule.kind === "priorApproval") {
      if (rule.approvalActions.length !== 1) throw Error("Prior approval requires a single approval action")
      data.approval = rule.approvalActions[0]!
    }
    await separate(rule.action, data, rule.kind === "independentActor" ? rule.binding : undefined)
  }
}
