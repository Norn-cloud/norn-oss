import { Norn, T } from "@norn/authoring/v2"

export const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.admin" })
export const Role = Norn.object(ops, {
  name: "Role", implements: ["core.Role"],
  properties: { name: T.text({ maxBytes: 32 }), active: T.bool() },
  unique: [["name"]],
  catalog: { tier: "config", action: "ops.save", rows: [
    { key: "qa", fields: { name: "QA", active: true } },
    { key: "admin", fields: { name: "Admin", active: false } },
  ] },
})
export const SiteRole = Norn.object(ops, { name: "SiteRole", extends: Role, properties: { zone: T.text({ maxBytes: 16 }) } })
