import { Norn, T } from "@norn/authoring/v2"

export const passes = Norn.domain({ namespace: "passes", version: "1.0.0", scope: ["org", "environment"], access: "passes.desk" })

export const Pass = Norn.object(passes, {
  name: "Pass",
  implements: ["core.Process"],
  consumption: "affine",
  properties: {
    pass_number: T.text({ maxBytes: 64 }),
    holder: T.text({ maxBytes: 120 }),
  },
  lifecycle: { states: ["active", "replaced"], initial: "active" },
  unique: [["pass_number"]],
})

export const NotActive = Norn.refusal(passes, { code: "not_active", status: "conflict" })

export const issue = Norn.action(passes, {
  id: "issue",
  produces: { pass: Pass },
  input: { pass_number: T.text({ maxBytes: 64 }), holder: T.text({ maxBytes: 120 }) },
  decide: ctx => ({ write: { pass: { pass_number: ctx.input.pass_number, holder: ctx.input.holder, status: "active" } } }),
})

export const replace = Norn.action(passes, {
  id: "replace",
  consumes: { pass: Pass },
  produces: { next: Pass },
  input: { pass_number: T.text({ maxBytes: 64 }) },
  refusal: [NotActive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.pass.status !== "active", NotActive)],
    write: {
      pass: { status: "replaced" },
      next: { pass_number: ctx.input.pass_number, holder: ctx.pass.holder, status: "active" },
    },
  }),
})

export const desk = Norn.access(passes, { id: "desk", roles: ["issuer"], grants: { issuer: [issue, replace] } })
