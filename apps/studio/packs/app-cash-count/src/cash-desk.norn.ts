import { E, Norn, T } from "@norn/authoring/v2"

export const treasury = Norn.domain({
  namespace: "treasury",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "treasury.cash_office",
})

export const cashOffice = Norn.access(treasury, {
  id: "cash_office",
  roles: ["cashier", "supervisor"],
  reveal: { supervisor: ["treasury.blind_count"] },
})

const CashPrincipal = T.text({ maxBytes: 256 })
const Amount = T.decimal({ scale: 2, lo: "0", hi: "1000000.00" })
const HeldAmount = T.decimal({ scale: 2, lo: "0", hi: "1000000.00", currencySource: { property: "currency" } })
const Variance = T.decimal({ scale: 2, lo: "-1000000.00", hi: "1000000.00" })
const blindCount = "treasury.blind_count"

export const CashAccount = Norn.object(treasury, {
  name: "CashAccount",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 120 }),
    expected_balance: T.protected(blindCount, HeldAmount),
    resource_code: T.text({ maxBytes: 64 }),
    account_kind: T.enum(["cash_till", "petty_cash", "vault"]),
    currency: T.enum(["USD", "EGP"]),
    assigned_cashier_id: CashPrincipal,
    shift_number: T.int({ lo: 0, hi: 1000000000 }),
    closed_by: CashPrincipal,
  },
  lifecycle: { states: ["closed", "open", "counted", "reconciled", "retired"], initial: "closed" },
  unique: [["resource_code"]],
})

export const CashCount = Norn.object(treasury, {
  name: "CashCount",
  implements: ["core.Process"],
  properties: {
    account_code: T.text({ maxBytes: 64 }),
    shift_number: T.int({ lo: 1, hi: 1000000000 }),
    assigned_cashier_id: CashPrincipal,
    inspector_principal: CashPrincipal,
    counted_amount: T.protected(blindCount, HeldAmount),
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
  implements: ["core.Process"],
  properties: {
    account_code: T.text({ maxBytes: 64 }),
    shift_number: T.int({ lo: 1, hi: 1000000000 }),
    assigned_cashier_id: CashPrincipal,
    reconciler_principal: CashPrincipal,
    outcome: T.enum(["passed", "failed"]),
  },
  links: { account: T.link(CashAccount, "one"), count: T.link(CashCount, "one") },
  unique: [["account_code", "shift_number"]],
})

export const CountVariance = Norn.object(treasury, {
  name: "CountVariance",
  implements: ["core.Process"],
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

export const MissingCashReference = Norn.refusal(treasury, { code: "missing_reference", status: "invalid" })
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
  refusal: [MissingCashReference],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(
        E.or(
          E.eq(E.len(ctx.input.resource_code), 0),
          E.eq(E.len(ctx.input.assigned_cashier_id), 0),
        ),
        MissingCashReference,
      ),
    ],
    write: { account: {
      id: ctx.input.resource_code,
      code: ctx.input.resource_code,
      label: E.if(E.eq(ctx.input.account_kind, "cash_till"), "Cash till", E.if(E.eq(ctx.input.account_kind, "petty_cash"), "Petty cash", "Cash vault")),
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
  refusal: [ShiftNotClosed, MissingCashReference, StaleCount],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "closed", ShiftNotClosed),
      Norn.refuseIf(ctx.input.previous_shift !== ctx.account.shift_number, StaleCount),
      Norn.refuseIf(E.eq(E.len(ctx.account.assigned_cashier_id), 0), MissingCashReference),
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

export const treasuryLabels = Norn.lexicon(treasury, {
  id: "arabic",
  title: "Arabic labels",
  requiredLocales: ["ar"],
  reviewStatus: "needs_review",
  entries: [
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "id" }, label: { ar: "المعرّف" } },
    { target: { kind: "objectType", objectType: "treasury.CashAccount" }, label: { ar: "خزينة نقدية" }, plural: { ar: { other: "الخزائن النقدية" } } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "account_kind" }, label: { ar: "نوع الخزينة" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "account_kind", value: "cash_till" }, label: { ar: "درج نقدي" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "account_kind", value: "petty_cash" }, label: { ar: "عهدة نثرية" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "account_kind", value: "vault" }, label: { ar: "خزنة" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "assigned_cashier_id" }, label: { ar: "أمين الصندوق المسؤول" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "closed_by" }, label: { ar: "أُغلقت بواسطة" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "code" }, label: { ar: "الرمز" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "currency" }, label: { ar: "العملة" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "currency", value: "USD" }, label: { ar: "دولار أمريكي" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "currency", value: "EGP" }, label: { ar: "جنيه مصري" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "expected_balance" }, label: { ar: "الرصيد المتوقع" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "label" }, label: { ar: "الوصف" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "resource_code" }, label: { ar: "رمز الخزينة" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "shift_number" }, label: { ar: "رقم الوردية" } },
    { target: { kind: "property", objectType: "treasury.CashAccount", property: "status" }, label: { ar: "الحالة" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "status", value: "closed" }, label: { ar: "مغلقة" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "status", value: "open" }, label: { ar: "مفتوحة" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "status", value: "counted" }, label: { ar: "تم الجرد" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "status", value: "reconciled" }, label: { ar: "تمت التسوية" } },
    { target: { kind: "enumValue", objectType: "treasury.CashAccount", property: "status", value: "retired" }, label: { ar: "خارج الخدمة" } },
    { target: { kind: "objectType", objectType: "treasury.CashCount" }, label: { ar: "جرد نقدي" }, plural: { ar: { other: "عمليات الجرد النقدي" } } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "account_code" }, label: { ar: "رمز الخزينة" } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "assigned_cashier_id" }, label: { ar: "أمين الصندوق المسؤول" } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "counted_amount" }, label: { ar: "المبلغ المعدود" } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "currency" }, label: { ar: "العملة" } },
    { target: { kind: "enumValue", objectType: "treasury.CashCount", property: "currency", value: "USD" }, label: { ar: "دولار أمريكي" } },
    { target: { kind: "enumValue", objectType: "treasury.CashCount", property: "currency", value: "EGP" }, label: { ar: "جنيه مصري" } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "inspector_principal" }, label: { ar: "قام بالجرد" } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "shift_number" }, label: { ar: "رقم الوردية" } },
    { target: { kind: "property", objectType: "treasury.CashCount", property: "account" }, label: { ar: "الخزينة" } },
    { target: { kind: "objectType", objectType: "treasury.CountReview" }, label: { ar: "مراجعة جرد" }, plural: { ar: { other: "مراجعات الجرد" } } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "account_code" }, label: { ar: "رمز الخزينة" } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "assigned_cashier_id" }, label: { ar: "أمين الصندوق المسؤول" } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "outcome" }, label: { ar: "النتيجة" } },
    { target: { kind: "enumValue", objectType: "treasury.CountReview", property: "outcome", value: "passed" }, label: { ar: "مطابق" } },
    { target: { kind: "enumValue", objectType: "treasury.CountReview", property: "outcome", value: "failed" }, label: { ar: "غير مطابق" } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "reconciler_principal" }, label: { ar: "قام بالتسوية" } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "shift_number" }, label: { ar: "رقم الوردية" } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "account" }, label: { ar: "الخزينة" } },
    { target: { kind: "property", objectType: "treasury.CountReview", property: "count" }, label: { ar: "الجرد" } },
    { target: { kind: "objectType", objectType: "treasury.CountVariance" }, label: { ar: "فرق جرد" }, plural: { ar: { other: "فروق الجرد" } } },
    { target: { kind: "property", objectType: "treasury.CountVariance", property: "account_code" }, label: { ar: "رمز الخزينة" } },
    { target: { kind: "property", objectType: "treasury.CountVariance", property: "count" }, label: { ar: "الجرد" } },
    { target: { kind: "property", objectType: "treasury.CountVariance", property: "counted_amount" }, label: { ar: "المبلغ المعدود" } },
    { target: { kind: "property", objectType: "treasury.CountVariance", property: "expected_amount_snapshot" }, label: { ar: "المبلغ المتوقع وقت الجرد" } },
    { target: { kind: "property", objectType: "treasury.CountVariance", property: "shift_number" }, label: { ar: "رقم الوردية" } },
    { target: { kind: "property", objectType: "treasury.CountVariance", property: "variance_amount" }, label: { ar: "مبلغ الفرق" } },
    { target: { kind: "action", actionId: "treasury.register_account" }, label: { ar: "تسجيل خزينة" } },
    { target: { kind: "action", actionId: "treasury.open_shift" }, label: { ar: "فتح وردية" } },
    { target: { kind: "action", actionId: "treasury.submit_count" }, label: { ar: "تقديم الجرد النقدي" } },
    { target: { kind: "action", actionId: "treasury.reconcile_count" }, label: { ar: "تسوية الجرد" } },
    { target: { kind: "action", actionId: "treasury.close_shift" }, label: { ar: "إغلاق الوردية" } },
  ],
})
