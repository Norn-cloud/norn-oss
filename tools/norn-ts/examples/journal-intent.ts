import { Agg, Norn, T } from "@norn/authoring/v2"

export const book = Norn.domain({
  namespace: "book",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "book.access",
})

export const Voucher = Norn.object(book, {
  name: "Voucher",
  implements: ["core.Process"],
  properties: {
    debit: T.int({ lo: 0, hi: 3 }),
    credit: T.int({ lo: 0, hi: 3 }),
    posted: T.bool(),
  },
})

export const balanced = Norn.law(book, {
  id: "balanced",
  on: Voucher,
  invariant: v => !v.posted || v.debit === v.credit,
})

export const matchingDraft = Norn.law(book, {
  id: "matching_draft",
  on: Voucher,
  invariant: v => v.debit === v.credit,
})

export const alreadyPosted = Norn.refusal(book, { code: "already_posted", status: "precondition" })
export const create = Norn.action(book, {
  id: "create",
  produces: { voucher: Voucher },
  input: { amount: Voucher.properties.debit },
  decide: ctx => ({
    write: { voucher: { debit: ctx.input.amount, credit: ctx.input.amount, posted: false } },
  }),
})

export const post = Norn.action(book, {
  id: "post",
  pins: { voucher: Voucher },
  refusal: [alreadyPosted],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.voucher.posted, alreadyPosted)],
    write: { voucher: { posted: true } },
  }),
})

export const pending = Norn.view(book, {
  id: "pending",
  from: Voucher,
  where: v => !v.posted,
  groupBy: ["posted"],
  select: { posted: v => v.posted, rows: Agg.count() },
  orderBy: [{ column: "posted" }],
  limit: { default: 1, max: 1 },
})

export const access = Norn.access(book, { id: "access", roles: ["writer"], grants: { writer: [create, post] } })

export const reliableBooks = Norn.goal(book, {
  id: "reliable_books",
  name: "Keep the journal ready for close",
  priorityTier: "strategic_mission",
  scopeOwner: "finance",
})

export const postingBalance = Norn.constraint(book, {
  id: "posting_balance",
  name: "Balanced postings",
  goal: reliableBooks,
  priorityTier: "legal_normative",
  law: balanced,
  rationale: "Every posted voucher has matching debit and credit totals.",
})

export const backlog = Norn.objective(book, {
  id: "backlog",
  name: "Reduce the number of unposted vouchers",
  goal: reliableBooks,
  priorityTier: "operational_target",
  view: pending,
  column: "rows",
  unitCode: "vouchers",
  direction: "minimize",
})
