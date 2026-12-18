import { E, Norn, T, marking } from "@norn/authoring/v2"

export const treasury = Norn.domain({
  namespace: "treasury",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "treasury.cash_office",
})

export const cashOffice = Norn.access(treasury, {
  id: "cash_office",
  roles: ["cashier"],
  reveal: { supervisor: ["treasury.blind_count"] },
})

export const Float = Norn.object(treasury, {
  name: "Float",
  implements: ["finance.CashContainer"],
  invariants: { balance_non_negative: drawer => E.ge(drawer.expected_balance, E.dec("0")) },
  properties: { expected_balance: marking("treasury.blind_count", T.decimal({ scale: 2, lo: "0", hi: "1000000.00" })), currency: T.enum(["EGP", "USD"]) },
})
export const openDrawer = Norn.action(treasury, {
  id: "open_drawer",
  produces: { drawer: Float },
  input: { currency: Float.properties.currency },
  decide: (ctx) => ({ write: { drawer: { expected_balance: E.dec("1000.00"), currency: ctx.input.currency } } }),
})

const Principal = T.text({ maxBytes: 256 })
const Amount = T.decimal({ scale: 2, lo: "0", hi: "1000000.00" })
const Variance = T.decimal({ scale: 2, lo: "-1000000.00", hi: "1000000.00" })
const blindCount = "treasury.blind_count"

export const CashAccount = Norn.object(treasury, {
  name: "CashAccount",
  implements: ["finance.CashContainer"],
  properties: {
    expected_balance: T.protected(blindCount, Amount),
    resource_code: T.text({ maxBytes: 64 }),
    account_kind: T.enum(["cash_till", "petty_cash", "vault"]),
    currency: T.enum(["USD", "EGP"]),
    assigned_cashier_id: Principal,
    shift_number: T.int({ lo: 0, hi: 1000000000 }),
    closed_by: Principal,
  },
  lifecycle: { states: ["closed", "open", "counted", "reconciled", "retired"], initial: "closed" },
  unique: [["resource_code"]],
})

export const CashCount = Norn.object(treasury, {
  name: "CashCount",
  implements: ["treasury.CountEvidence"],
  properties: {
    account_code: T.text({ maxBytes: 64 }),
    shift_number: T.int({ lo: 1, hi: 1000000000 }),
    assigned_cashier_id: Principal,
    inspector_principal: Principal,
    counted_amount: T.protected(blindCount, Amount),
    currency: T.enum(["USD", "EGP"]),
  },
  links: { account: T.link(CashAccount, "one") },
  unique: [["account_code", "shift_number"]],
  invariants: {
    count_is_submitted_by_cashier: count => count.inspector_principal === count.assigned_cashier_id,
  },
})

export const CountReview = Norn.object(treasury, {
  name: "CountReview",
  implements: ["treasury.ReconciliationDecision"],
  properties: {
    account_code: T.text({ maxBytes: 64 }),
    shift_number: T.int({ lo: 1, hi: 1000000000 }),
    assigned_cashier_id: Principal,
    reconciler_principal: Principal,
    outcome: T.enum(["passed", "failed"]),
  },
  links: { account: T.link(CashAccount, "one"), count: T.link(CashCount, "one") },
  unique: [["account_code", "shift_number"]],
})

export const CountVariance = Norn.object(treasury, {
  name: "CountVariance",
  implements: ["gov.Measurement"],
  properties: {
    account_code: T.text({ maxBytes: 64 }),
    shift_number: T.int({ lo: 1, hi: 1000000000 }),
    counted_amount: T.protected(blindCount, Amount),
    expected_amount_snapshot: T.protected(blindCount, Amount),
    variance_amount: T.protected(blindCount, Variance),
  },
  links: { count: T.link(CashCount, "one") },
  unique: [["account_code", "shift_number"]],
  invariants: {
    cash_conserved: variance => variance.expected_amount_snapshot + variance.variance_amount === variance.counted_amount,
  },
})

export const MissingReference = Norn.refusal(treasury, { code: "missing_reference", status: "invalid" })
export const ShiftNotClosed = Norn.refusal(treasury, { code: "shift_not_closed", status: "conflict" })
export const ShiftNotOpen = Norn.refusal(treasury, { code: "shift_not_open", status: "conflict" })
export const ShiftNotCounted = Norn.refusal(treasury, { code: "shift_not_counted", status: "conflict" })
export const ShiftNotReconciled = Norn.refusal(treasury, { code: "shift_not_reconciled", status: "conflict" })
export const StaleCount = Norn.refusal(treasury, { code: "stale_count", status: "conflict" })
export const NotAssignedCashier = Norn.refusal(treasury, { code: "not_assigned_cashier", status: "permission" })
export const CashierCannotReconcile = Norn.refusal(treasury, { code: "cashier_cannot_reconcile", status: "permission" })

export const registerAccount = Norn.action(treasury, {
  id: "register_account",
  access: "treasury.cash_operations",
  produces: { account: CashAccount },
  input: {
    resource_code: CashAccount.properties.resource_code,
    account_kind: CashAccount.properties.account_kind,
    currency: CashAccount.properties.currency,
    assigned_cashier_id: CashAccount.properties.assigned_cashier_id,
  },
  refusal: [MissingReference],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(
        E.or(
          E.eq(E.len(ctx.input.resource_code), 0),
          E.eq(E.len(ctx.input.assigned_cashier_id), 0),
        ),
        MissingReference,
      ),
    ],
    write: { account: {
      resource_code: ctx.input.resource_code,
      account_kind: ctx.input.account_kind,
      currency: ctx.input.currency,
      expected_balance: E.dec("0.00"),
      status: "closed",
      assigned_cashier_id: ctx.input.assigned_cashier_id,
      shift_number: 0,
      closed_by: "",
    } },
  }),
})

export const openShift = Norn.action(treasury, {
  id: "open_shift",
  access: "treasury.cash_operations",
  pins: { account: CashAccount },
  input: { expected_balance: Amount, previous_shift: CashAccount.properties.shift_number },
  refusal: [ShiftNotClosed, MissingReference, StaleCount],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "closed", ShiftNotClosed),
      Norn.refuseIf(ctx.input.previous_shift !== ctx.account.shift_number, StaleCount),
      Norn.refuseIf(E.eq(E.len(ctx.account.assigned_cashier_id), 0), MissingReference),
    ],
    write: {
      account: {
        status: "open",
        shift_number: ctx.account.shift_number + 1,
        expected_balance: ctx.input.expected_balance,
        closed_by: "",
      },
    },
  }),
})

export const submitCount = Norn.action(treasury, {
  id: "submit_count",
  access: "treasury.cash_operations",
  pins: { account: CashAccount },
  produces: { count: CashCount },
  input: { counted_amount: Amount, shift_number: CashCount.properties.shift_number },
  refusal: [ShiftNotOpen, StaleCount, NotAssignedCashier],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.input.shift_number !== ctx.account.shift_number, StaleCount),
      Norn.refuseIf(ctx.actor.id !== ctx.account.assigned_cashier_id, NotAssignedCashier),
    ],
    write: {
      account: { status: "counted" },
      count: {
        account: ctx.account,
        account_code: ctx.account.resource_code,
        shift_number: ctx.account.shift_number,
        assigned_cashier_id: ctx.account.assigned_cashier_id,
        inspector_principal: ctx.actor.id,
        counted_amount: ctx.input.counted_amount,
        currency: ctx.account.currency,
      },
    },
  }),
})

export const reconcileCount = Norn.action(treasury, {
  id: "reconcile_count",
  access: "treasury.cash_operations",
  pins: { account: CashAccount, count: CashCount },
  produces: { review: CountReview, variance: CountVariance },
  refusal: [ShiftNotCounted, StaleCount, CashierCannotReconcile],
  decide: ctx => {
    const variance = E.sub(ctx.count.counted_amount, ctx.account.expected_balance)
    const outcome = Norn.match(
      [E.eq(variance, E.dec("0.00"))],
      [
        { when: [true], value: "passed" },
        { when: [false], value: "failed" },
      ],
      { hitPolicy: "first" },
    )
    return {
      refuse: [
        Norn.refuseIf(ctx.account.status !== "counted", ShiftNotCounted),
        Norn.refuseIf(
          ctx.count.shift_number !== ctx.account.shift_number ||
            ctx.count.account_code !== ctx.account.resource_code,
          StaleCount,
        ),
        Norn.refuseIf(ctx.actor.id === ctx.count.assigned_cashier_id, CashierCannotReconcile),
      ],
      write: {
        account: { status: "reconciled" },
        review: {
          account: ctx.account,
          count: ctx.count,
          account_code: ctx.count.account_code,
          shift_number: ctx.count.shift_number,
          assigned_cashier_id: ctx.count.assigned_cashier_id,
          reconciler_principal: ctx.actor.id,
          outcome: Norn.declassify(outcome, blindCount, "count_outcome_release"),
        },
        variance: {
          count: ctx.count,
          account_code: ctx.count.account_code,
          shift_number: ctx.count.shift_number,
          counted_amount: ctx.count.counted_amount,
          expected_amount_snapshot: ctx.account.expected_balance,
          variance_amount: variance,
        },
      },
    }
  },
})

export const closeShift = Norn.action(treasury, {
  id: "close_shift",
  access: "treasury.cash_operations",
  pins: { account: CashAccount, review: CountReview },
  refusal: [ShiftNotReconciled, StaleCount, CashierCannotReconcile],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "reconciled", ShiftNotReconciled),
      Norn.refuseIf(
        ctx.review.shift_number !== ctx.account.shift_number ||
          ctx.review.account_code !== ctx.account.resource_code ||
          ctx.review.assigned_cashier_id !== ctx.account.assigned_cashier_id,
        StaleCount,
      ),
      Norn.refuseIf(ctx.actor.id === ctx.review.assigned_cashier_id, CashierCannotReconcile),
    ],
    write: {
      account: { status: "closed", closed_by: ctx.actor.id },
    },
  }),
})

export const cashOperations = Norn.access(treasury, {
  id: "cash_operations",
  grants: {
    cashier: [submitCount],
    supervisor: [registerAccount, openShift, reconcileCount, closeShift],
  },
  reveal: { supervisor: [blindCount] },
  declassify: { supervisor: [blindCount] },
  abac: {
    makerChecker: [
      { action: reconcileCount, requesterField: "assigned_cashier_id" },
      { action: closeShift, requesterField: "assigned_cashier_id" },
    ],
  },
})
