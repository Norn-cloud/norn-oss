import { E, Norn, T } from "@norn/authoring/v2"

export const ops = Norn.domain({
  namespace: "ops",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "ops.desk",
})

export const Branch = Norn.object(ops, {
  name: "Branch",
  extends: "org.OrgUnit",
  properties: { region: T.text({ maxBytes: 256 }) },
})

export const BadCode = Norn.refusal(ops, { code: "bad_code", status: "precondition" })

export const tagBranch = Norn.action(ops, {
  id: "tag_branch",
  pins: { unit: "org.OrgUnit", branch: Branch },
  refusal: [BadCode],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.unit.unit_code === E.text(""), BadCode)],
    write: { branch: { region: E.orElse(ctx.unit.parent.display_name, ctx.unit.display_name) } },
  }),
})

export const desk = Norn.access(ops, { id: "desk", roles: ["clerk"] })
