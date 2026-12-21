import type { Construct, Controls } from "./controls.ts"
import type { Artifact } from "./describe.ts"
import { names } from "../studio-form.ts"

type Separation =
  | { kind: "independentActor"; action: string; actorFields: string[] }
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

export function securityControls(rows: Construct[], artifacts: Artifact[]) {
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
    for (const grant of rows)
      if (grant.kind === "grant" && grant.owner === access.policyId) grant.via = { kind: "policy", key: policy.key }
  }
}

export async function authorAccess(ui: Controls, { access, markings }: PolicyControls, roles: Map<string, string>) {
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
    if (!item.startsWith("role:")) throw Error("Role creation did not return a role")
    roles.set(role, item.slice(5))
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
  const first = keys.values().next().value
  if (!first) throw Error("A policy needs a role")
  const item = await edit("security", "+policy", "create-policy", { label: names(key), key, reader: roles.get(first)! })
  const choices: Record<string, string> = {}
  for (const role of keys) {
    const duty = roles.get(role)!
    choices["read:" + duty] = readers.includes(role) ? "yes" : "no"
    for (const id of access.grants?.[role] ?? []) choices["act:" + duty + ":" + id] = "yes"
    for (const id of access.reveal?.[role] ?? []) choices["reveal:" + duty + ":" + short(id)] = "yes"
    for (const id of access.declassify?.[role] ?? []) choices["share:" + duty + ":" + short(id)] = "yes"
  }
  for (const rule of conditions) {
    const fields = Object.entries(rule.resource)
    if (fields.length !== 1) throw Error("Conditional grant requires a single field")
    for (const role of rule.roles)
      for (const id of rule.actions)
        await edit("security", item, "add-condition", {
          when_role: roles.get(role)!,
          when_action: id,
          when_field: fields[0]![0],
          when_value: fields[0]![1],
        })
  }
  await edit("security", item, "save", choices)
  for (const maker of access.abac?.makerChecker ?? [])
    await edit("separation", "+", "save", { action: maker.action, rule: "makerChecker", field: maker.requesterField })
  for (const rule of access.separationOfDuties ?? []) {
    const data: Record<string, string> = { action: rule.action, rule: rule.kind }
    if (rule.kind === "independentActor") {
      if (!rule.actorFields.length || rule.actorFields.length > 2)
        throw Error("Independent actor requires one or two person fields")
      data.field = rule.actorFields[0]!
      data.second = rule.actorFields[1] ?? ""
    } else if (rule.kind === "priorApproval") {
      if (rule.approvalActions.length !== 1) throw Error("Prior approval requires a single approval action")
      data.approval = rule.approvalActions[0]!
    }
    await edit("separation", "+", "save", data)
  }
}
