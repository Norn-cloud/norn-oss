import { Norn } from "@norn/authoring"






export const StudioAccess = Norn.access({
  id: "studio.workspace.access",
  title: "Hosted Studio workspace roles",
  version: "1.0.0",
  rules: [
    {
      ruleId: "read",
      actions: ["studio.read"],
      resourceType: "studio.Workspace",
      scope: { dimensions: ["org"] },
      allOf: [{ role: { anyOf: ["viewer", "member", "admin", "owner"] } }],
    },
    {
      ruleId: "propose",
      actions: ["studio.propose"],
      resourceType: "studio.Workspace",
      scope: { dimensions: ["org"] },
      allOf: [{ role: { anyOf: ["member", "admin", "owner"] } }],
    },
    {
      ruleId: "approve",
      actions: ["studio.approve"],
      resourceType: "studio.Workspace",
      scope: { dimensions: ["org"] },
      allOf: [{ role: { anyOf: ["admin", "owner"] } }],
    },
  ],
})
