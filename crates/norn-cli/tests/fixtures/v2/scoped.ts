import { Norn, T } from "@norn/authoring/v2"

export const floor = Norn.domain({ namespace: "floor", version: "1.0.0", scope: ["org", "environment"], access: "floor.desk" })
const name = T.text({ maxBytes: 64 })

export const Expense = Norn.object(floor, {
  name: "Expense",
  implements: ["core.Process"],
  properties: { company: name, branch: name, approved: T.bool() },
})

export const Mandate = Norn.object(floor, {
  name: "Mandate",
  implements: ["core.Process"],
  properties: { holder: T.text({ maxBytes: 256 }), company: name, branch: name },
})

export const Period = Norn.object(floor, {
  name: "Period",
  implements: ["core.Process"],
  properties: { closed: T.bool() },
})

export const file = Norn.action(floor, {
  id: "file",
  produces: { expense: Expense },
  input: { company: Expense.properties.company, branch: Expense.properties.branch },
  decide: ctx => ({ write: { expense: { company: ctx.input.company, branch: ctx.input.branch, approved: false } } }),
})

export const Outside = Norn.refusal(floor, { code: "outside" })

export const approve = Norn.action(floor, {
  id: "approve",
  pins: { expense: Expense },
  refusal: [Outside],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.expense.company === "", Outside)],
    write: { expense: { approved: true } },
  }),
})

export const quote = Norn.action(floor, {
  id: "quote",
  preflightOnly: true,
  pins: { expense: Expense },
  decide: _ctx => ({ write: { expense: { approved: true } } }),
})

export const issue = Norn.action(floor, {
  id: "issue",
  produces: { mandate: Mandate },
  input: { holder: Mandate.properties.holder, company: Mandate.properties.company, branch: Mandate.properties.branch },
  decide: ctx => ({ write: { mandate: { holder: ctx.input.holder, company: ctx.input.company, branch: ctx.input.branch } } }),
})

export const spend = Norn.action(floor, {
  id: "spend",
  pins: { mandate: Mandate },
  produces: { expense: Expense },
  input: { company: Expense.properties.company, branch: Expense.properties.branch },
  refusal: [Outside],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.input.company !== ctx.mandate.company, Outside),
      Norn.refuseIf(ctx.input.branch !== ctx.mandate.branch, Outside),
    ],
    write: { expense: { company: ctx.input.company, branch: ctx.input.branch, approved: false } },
  }),
})

export const open = Norn.action(floor, {
  id: "open",
  produces: { period: Period },
  decide: _ctx => ({ write: { period: { closed: false } } }),
})

export const close = Norn.action(floor, {
  id: "close",
  global: true,
  pins: { period: Period },
  decide: _ctx => ({ write: { period: { closed: true } } }),
})

export const desk = Norn.access(floor, {
  id: "desk",
  roles: ["owner"],
  grants: { manager: [close, file] },
  abac: {
    rules: [
      {
        roles: ["manager"],
        actions: [approve, quote],
        reads: Expense,
        resource: { company: { principal: "company" }, branch: { principal: "branch" } },
      },
      {
        roles: ["regional"],
        actions: [approve],
        reads: Expense,
        resource: { company: { principal: "company" }, branch: { principal: "branches", match: "in" } },
      },
      { roles: ["cashier"], actions: [spend], reads: Mandate, resource: { holder: { principal: "subject_id" } } },
      {
        roles: ["cashier"],
        reads: Expense,
        resource: { company: { principal: "company" }, branch: { principal: "branch" } },
      },
      { roles: ["approver"], actions: [approve], resource: { company: "north" } },
      {
        roles: ["courier"],
        actions: [approve],
        resource: { company: { principal: "company" }, branch: { principal: "branch" } },
      },
    ],
  },
})

export const audit = Norn.access(floor, { id: "audit", roles: ["auditor"] })
