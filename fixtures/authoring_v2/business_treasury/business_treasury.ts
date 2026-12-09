import { E, Norn, P, T } from "@norn/authoring/v2"

export const treasury = Norn.domain({
  namespace: "treasury",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "treasury.desk",
})

const Code = T.text({ maxBytes: 64 })
const Principal = T.text({ maxBytes: 256 })
const Digest = T.text({ maxBytes: 128 })
const Money = T.decimal({ scale: 6, lo: "0", hi: "1000000000000" })
const CashVariance = T.decimal({ scale: 6, lo: "-1000000000000", hi: "1000000000000" })
const ShiftNumber = T.int({ lo: 0, hi: 1000000000 })
const blindCount = "treasury.blind_count"

export const FinancialAccount = Norn.object(treasury, {
  name: "FinancialAccount",
  implements: ["finance.HoldableResource"],
  properties: {
    resource_code: Code,
    account_kind: T.enum(["bank", "cash_till", "petty_cash", "collection", "owner_current", "vault"]),
    owner_id: Principal,
    custodian_id: Principal,
    facility_id: Principal,
    currency: T.currency(),
    book_balance: Money,
    assigned_cashier_id: Principal,
    shift_number: ShiftNumber,
  },
  lifecycle: { states: ["closed", "open", "counted", "reconciled", "retired"], initial: "closed" },
  unique: [["resource_code"]],
})

export const accountCash = Norn.ledger(treasury, { id: "account_cash", on: FinancialAccount, quantity: "book_balance", unit: "minor_unit" })

export const BankStatementLine = Norn.object(treasury, {
  name: "BankStatementLine",
  implements: ["finance.Observation"],
  properties: {
    source_system: Code,
    source_ref: Code,
    source_version: Code,
    digest: Digest,
    booking_date: T.date(),
    observed_at: T.instant(),
    recorded_at: T.instant(),
    recorded_by: Principal,
    amount: Money,
    currency: T.currency(),
    direction: T.enum(["credit", "debit"]),
  },
  links: { account: T.link(FinancialAccount, "one") },
  unique: [["source_system", "source_ref"]],
  invariants: {
    observation_recorded_in_order: (line) =>
      E.and(E.and(E.gt(E.len(line.source_system), 0), E.gt(E.len(line.source_ref), 0)), line.observed_at <= line.recorded_at),
  },
})

export const PayoutCommitment = Norn.object(treasury, {
  name: "PayoutCommitment",
  implements: ["finance.Commitment"],
  consumption: "affine",
  properties: {
    payout_ref: Code,
    provider_id: Principal,
    receiver_id: Principal,
    commitment: T.enum(["requested", "promised", "fulfilled", "cancelled", "breached"]),
    due_at: T.instant(),
    quantity: Money,
    currency: T.currency(),
    destination_hash: Digest,
    requested_by: Principal,
    approved_by: Principal,
    dispatch_ref: Code,
    dispatched_by: Principal,
    stage_entered_at: T.instant(),
    settlement_ref: Code,
  },
  links: { account: T.link(FinancialAccount, "one") },
  lifecycle: { states: ["draft", "approved", "dispatched", "settled", "failed", "cancelled"], initial: "draft" },
  unique: [["payout_ref"]],
  invariants: {
    positive_quantity: (payout) => payout.quantity > 0,
  },
})

export const PayoutDebitEvidence = Norn.object(treasury, {
  name: "PayoutDebitEvidence",
  extends: BankStatementLine,
  consumption: "affine",
  properties: {
    direction: T.enum(["debit"]),
    dispatch_ref: Code,
  },
  links: { payout: T.link(PayoutCommitment, "one") },
  lifecycle: { states: ["unmatched", "matched"], initial: "unmatched" },
})

export const ShiftExpectation = Norn.object(treasury, {
  name: "ShiftExpectation",
  implements: ["gov.Expectation"],
  properties: {
    account_code: Code,
    shift_number: ShiftNumber,
    expected_balance: T.protected(blindCount, Money),
  },
  links: { account: T.link(FinancialAccount, "one") },
  unique: [["account_code", "shift_number"]],
})

export const CashCount = Norn.object(treasury, {
  name: "CashCount",
  implements: ["gov.Inspection"],
  properties: {
    account_code: Code,
    shift_number: ShiftNumber,
    assigned_cashier_id: Principal,
    inspector_principal: Principal,
    counted_amount: T.protected(blindCount, Money),
    currency: T.currency(),
  },
  links: { account: T.link(FinancialAccount, "one"), expectation: T.link(ShiftExpectation, "one") },
  unique: [["account_code", "shift_number"]],
  invariants: {
    inspector_is_assigned_cashier: (count) => count.inspector_principal === count.assigned_cashier_id,
  },
})

export const CountReview = Norn.object(treasury, {
  name: "CountReview",
  implements: ["gov.Inspection"],
  consumption: "affine",
  properties: {
    account_code: Code,
    shift_number: ShiftNumber,
    assigned_cashier_id: Principal,
    reconciler_principal: Principal,
    outcome: T.enum(["passed", "failed"]),
  },
  links: { account: T.link(FinancialAccount, "one"), count: T.link(CashCount, "one") },
  lifecycle: { states: ["reconciled", "closed"], initial: "reconciled" },
  unique: [["account_code", "shift_number"]],
})

export const CountVariance = Norn.object(treasury, {
  name: "CountVariance",
  implements: ["gov.Measurement"],
  properties: {
    account_code: Code,
    shift_number: ShiftNumber,
    counted_amount: T.protected(blindCount, Money),
    expected_amount_snapshot: T.protected(blindCount, Money),
    variance_amount: T.protected(blindCount, CashVariance),
  },
  links: { count: T.link(CashCount, "one") },
  unique: [["account_code", "shift_number"]],
})

export const TreasuryRule = Norn.object(treasury, {
  name: "TreasuryRule",
  implements: ["gov.Norm"],
  properties: {
    authority: Principal,
    modality: T.enum(["obligation", "permission", "prohibition"]),
    summary: T.text({ maxBytes: 1024 }),
    entity_id: Principal,
    role_scope: Code,
    single_approval_limit: Money,
    dual_approval_limit: Money,
    currency: T.currency(),
    active: T.bool(),
  },
})

export const payoutStatesAgree = Norn.law(treasury, {
  id: "payout_states_agree",
  on: PayoutCommitment,
  invariant: (p) =>
    (p.commitment === "requested" && p.status === "draft") ||
    (p.commitment === "promised" && (p.status === "approved" || p.status === "dispatched")) ||
    (p.commitment === "fulfilled" && p.status === "settled") ||
    (p.commitment === "breached" && p.status === "failed") ||
    (p.commitment === "cancelled" && p.status === "cancelled"),
})

export const payoutSeparationOfDuties = Norn.law(treasury, {
  id: "payout_separation_of_duties",
  on: PayoutCommitment,
  invariant: (p) =>
    E.or(
      E.and(E.eq(E.len(p.approved_by), 0), p.status === "draft" || p.status === "cancelled"),
      E.and(E.gt(E.len(p.approved_by), 0), p.approved_by !== p.requested_by),
    ),
})

export const payoutDispatchIndependent = Norn.law(treasury, {
  id: "payout_dispatch_independent",
  on: PayoutCommitment,
  invariant: (p) =>
    E.or(
      p.status !== "dispatched" && p.status !== "settled" && p.status !== "failed",
      E.and(E.and(E.gt(E.len(p.dispatched_by), 0), E.gt(E.len(p.dispatch_ref), 0)), p.dispatched_by !== p.requested_by),
    ),
})

export const payoutSettledWithEvidence = Norn.law(treasury, {
  id: "payout_settled_with_evidence",
  on: PayoutCommitment,
  invariant: (p) => E.or(p.status !== "settled", E.gt(E.len(p.settlement_ref), 0)),
})

export const cashConservation = Norn.law(treasury, {
  id: "cash_conservation",
  on: CountVariance,
  invariant: (row) => row.expected_amount_snapshot + row.variance_amount === row.counted_amount,
})

export const countReconciledIndependently = Norn.law(treasury, {
  id: "count_reconciled_independently",
  on: CountReview,
  invariant: (review) => E.and(E.gt(E.len(review.reconciler_principal), 0), review.reconciler_principal !== review.assigned_cashier_id),
})

export const orderedSpendLimits = Norn.law(treasury, {
  id: "ordered_spend_limits",
  on: TreasuryRule,
  invariant: (rule) => rule.dual_approval_limit >= rule.single_approval_limit,
})

export const countVarianceTolerance = Norn.setting(treasury, {
  key: "count_variance_tolerance",
  type: T.decimal({ scale: 6, lo: "0", hi: "1000000" }),
  value: "0.000000",
  effectiveFrom: "2026-12-01",
})

export const MissingReference = Norn.refusal(treasury, { code: "missing_reference", status: "invalid" })
export const NonPositiveAmount = Norn.refusal(treasury, { code: "non_positive_amount", status: "invalid" })
export const CurrencyMismatch = Norn.refusal(treasury, { code: "currency_mismatch", status: "invalid" })
export const NonZeroBalance = Norn.refusal(treasury, { code: "non_zero_balance", status: "conflict", payload: { balance: Money } })
export const NotCashAccount = Norn.refusal(treasury, { code: "not_cash_account", status: "conflict" })
export const ShiftNotClosed = Norn.refusal(treasury, { code: "shift_not_closed", status: "conflict" })
export const ShiftNotOpen = Norn.refusal(treasury, { code: "shift_not_open", status: "conflict" })
export const ShiftNotCounted = Norn.refusal(treasury, { code: "shift_not_counted", status: "conflict" })
export const NotAssignedCashier = Norn.refusal(treasury, { code: "not_assigned_cashier", status: "permission" })
export const ShiftNotReconciled = Norn.refusal(treasury, { code: "shift_not_reconciled", status: "conflict" })
export const StaleCount = Norn.refusal(treasury, { code: "stale_count", status: "conflict" })
export const CashierCannotReconcile = Norn.refusal(treasury, { code: "cashier_cannot_reconcile", status: "permission" })
export const PayoutNotDraft = Norn.refusal(treasury, { code: "payout_not_draft", status: "conflict" })
export const PayoutNotApproved = Norn.refusal(treasury, { code: "payout_not_approved", status: "conflict" })
export const PayoutNotDispatched = Norn.refusal(treasury, { code: "payout_not_dispatched", status: "conflict" })
export const RequesterCannotAct = Norn.refusal(treasury, { code: "requester_cannot_act", status: "permission" })
export const DispatchNamespaceReserved = Norn.refusal(treasury, { code: "dispatch_namespace_reserved", status: "invalid" })
export const FutureObservation = Norn.refusal(treasury, { code: "future_observation", status: "invalid" })
export const EvidenceAlreadyMatched = Norn.refusal(treasury, { code: "evidence_already_matched", status: "conflict" })
export const EvidenceMismatch = Norn.refusal(treasury, { code: "evidence_mismatch", status: "conflict" })
export const EvidenceOutOfOrder = Norn.refusal(treasury, { code: "evidence_out_of_order", status: "conflict" })
export const EvidenceNotIndependent = Norn.refusal(treasury, { code: "evidence_not_independent", status: "permission" })
export const DisorderedLimits = Norn.refusal(treasury, { code: "disordered_limits", status: "invalid" })

export const registerAccount = Norn.action(treasury, {
  id: "register_account",
  produces: { account: FinancialAccount },
  input: {
    resource_code: Code,
    account_kind: FinancialAccount.properties.account_kind,
    owner_id: Principal,
    custodian_id: Principal,
    facility_id: Principal,
    currency: T.currency(),
  },
  refusal: [MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(
        E.or(
          E.or(E.eq(E.len(ctx.input.resource_code), 0), E.eq(E.len(ctx.input.owner_id), 0)),
          E.or(E.eq(E.len(ctx.input.custodian_id), 0), E.eq(E.len(ctx.input.facility_id), 0)),
        ),
        MissingReference,
      ),
    ],
    write: {
      account: {
        status: E.if<"closed">(E.bool(true), "closed", "closed"),
        resource_code: ctx.input.resource_code,
        account_kind: ctx.input.account_kind,
        owner_id: ctx.input.owner_id,
        custodian_id: ctx.input.custodian_id,
        facility_id: ctx.input.facility_id,
        currency: ctx.input.currency,
        book_balance: E.dec("0.000000"),
        assigned_cashier_id: E.text(""),
        shift_number: 0,
      },
    },
  }),
})

export const retireAccount = Norn.action(treasury, {
  id: "retire_account",
  pins: { account: FinancialAccount },
  refusal: [ShiftNotClosed, NonZeroBalance],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "closed", ShiftNotClosed),
      Norn.refuseIf(ctx.account.book_balance !== 0, NonZeroBalance, { balance: ctx.account.book_balance }),
    ],
    write: { account: { status: "retired" } },
  }),
})

export const openShift = Norn.action(treasury, {
  id: "open_shift",
  pins: { account: FinancialAccount },
  produces: { expectation: ShiftExpectation },
  input: { assigned_cashier_id: Principal, expected_balance: Money },
  refusal: [ShiftNotClosed, NotCashAccount, MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "closed", ShiftNotClosed),
      Norn.refuseIf(
        ctx.account.account_kind !== "cash_till" && ctx.account.account_kind !== "petty_cash" && ctx.account.account_kind !== "vault",
        NotCashAccount,
      ),
      Norn.refuseIf(E.eq(E.len(ctx.input.assigned_cashier_id), 0), MissingReference),
    ],
    write: {
      account: { status: "open", assigned_cashier_id: ctx.input.assigned_cashier_id, shift_number: ctx.account.shift_number + 1 },
      expectation: {
        account: ctx.account,
        account_code: ctx.account.resource_code,
        shift_number: ctx.account.shift_number + 1,
        expected_balance: ctx.input.expected_balance,
      },
    },
  }),
})

export const submitCount = Norn.action(treasury, {
  id: "submit_count",
  pins: { expectation: ShiftExpectation, account: FinancialAccount },
  produces: { count: CashCount },
  input: { counted_amount: Money },
  refusal: [ShiftNotOpen, StaleCount, NotAssignedCashier],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.expectation.shift_number !== ctx.account.shift_number, StaleCount),
      Norn.refuseIf(ctx.actor.id !== ctx.account.assigned_cashier_id, NotAssignedCashier),
    ],
    write: {
      account: { status: "counted" },
      count: {
        account: ctx.account,
        expectation: ctx.expectation,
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
  pins: { count: CashCount, expectation: ShiftExpectation, account: FinancialAccount },
  produces: { review: CountReview, variance: CountVariance },
  refusal: [ShiftNotCounted, StaleCount, CashierCannotReconcile],
  decide: (ctx) => {
    const variance = ctx.count.counted_amount - ctx.expectation.expected_balance
    const outcome = Norn.match(
      [E.le(E.abs(variance), countVarianceTolerance)],
      [
        { when: [P.is(true)], value: "passed" },
        { when: [P.any()], value: "failed" },
      ],
      { hitPolicy: "first" },
    )
    return {
      refuse: [
        Norn.refuseIf(ctx.account.status !== "counted", ShiftNotCounted),
        Norn.refuseIf(
          ctx.count.shift_number !== ctx.account.shift_number ||
            ctx.expectation.shift_number !== ctx.count.shift_number ||
            ctx.expectation.account_code !== ctx.count.account_code,
          StaleCount,
        ),
        Norn.refuseIf(ctx.actor.id === ctx.count.assigned_cashier_id, CashierCannotReconcile),
      ],
      write: {
        account: { status: "reconciled" },
        review: {
          status: E.if<"reconciled">(E.bool(true), "reconciled", "reconciled"),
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
          expected_amount_snapshot: ctx.expectation.expected_balance,
          variance_amount: variance,
        },
      },
    }
  },
})

export const closeShift = Norn.action(treasury, {
  id: "close_shift",
  consumes: { review: CountReview },
  pins: { account: FinancialAccount },
  refusal: [ShiftNotReconciled, StaleCount, CashierCannotReconcile],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "reconciled", ShiftNotReconciled),
      Norn.refuseIf(ctx.review.shift_number !== ctx.account.shift_number, StaleCount),
      Norn.refuseIf(ctx.actor.id === ctx.review.assigned_cashier_id, CashierCannotReconcile),
    ],
    write: {
      review: { status: "closed" },
      account: { status: "closed" },
    },
  }),
})

export const requestPayout = Norn.action(treasury, {
  id: "request_payout",
  pins: { account: FinancialAccount },
  produces: { payout: PayoutCommitment },
  input: {
    payout_ref: Code,
    provider_id: Principal,
    receiver_id: Principal,
    due_at: T.instant(),
    quantity: Money,
    currency: T.currency(),
    destination_hash: Digest,
  },
  refusal: [CurrencyMismatch, NonPositiveAmount, MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.currency !== ctx.account.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.input.quantity <= 0, NonPositiveAmount),
      Norn.refuseIf(
        E.or(
          E.or(E.eq(E.len(ctx.input.payout_ref), 0), E.eq(E.len(ctx.input.destination_hash), 0)),
          E.or(E.eq(E.len(ctx.input.provider_id), 0), E.eq(E.len(ctx.input.receiver_id), 0)),
        ),
        MissingReference,
      ),
    ],
    write: {
      payout: {
        status: E.if<"draft">(E.bool(true), "draft", "draft"),
        account: ctx.account,
        payout_ref: ctx.input.payout_ref,
        provider_id: ctx.input.provider_id,
        receiver_id: ctx.input.receiver_id,
        commitment: "requested",
        due_at: ctx.input.due_at,
        quantity: ctx.input.quantity,
        currency: ctx.input.currency,
        destination_hash: ctx.input.destination_hash,
        requested_by: ctx.actor.id,
        approved_by: E.text(""),
        dispatch_ref: E.text(""),
        dispatched_by: E.text(""),
        stage_entered_at: ctx.now,
        settlement_ref: E.text(""),
      },
    },
  }),
})

export const approvePayout = Norn.action(treasury, {
  id: "approve_payout",
  pins: { payout: PayoutCommitment },
  refusal: [PayoutNotDraft, RequesterCannotAct],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "draft", PayoutNotDraft),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
    ],
    write: { payout: { status: "approved", commitment: "promised", approved_by: ctx.actor.id, stage_entered_at: ctx.now } },
  }),
})

export const dispatchPayout = Norn.action(treasury, {
  id: "dispatch_payout",
  pins: { payout: PayoutCommitment, account: FinancialAccount },
  produces: { line: BankStatementLine },
  input: { dispatch_ref: Code, digest: Digest, booking_date: T.date(), observed_at: T.instant() },
  refusal: [PayoutNotApproved, RequesterCannotAct, MissingReference, FutureObservation],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "approved", PayoutNotApproved),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
      Norn.refuseIf(E.or(E.eq(E.len(ctx.input.dispatch_ref), 0), E.eq(E.len(ctx.input.digest), 0)), MissingReference),
      Norn.refuseIf(E.or(ctx.input.observed_at > ctx.now, E.gt(ctx.input.booking_date, ctx.today)), FutureObservation),
    ],
    write: {
      payout: { status: "dispatched", dispatch_ref: ctx.input.dispatch_ref, dispatched_by: ctx.actor.id, stage_entered_at: ctx.input.observed_at },
      line: {
        account: ctx.account,
        source_system: E.text("dispatch"),
        source_ref: ctx.input.dispatch_ref,
        source_version: E.text("1"),
        digest: ctx.input.digest,
        booking_date: ctx.input.booking_date,
        observed_at: ctx.input.observed_at,
        recorded_at: ctx.now,
        recorded_by: ctx.actor.id,
        amount: ctx.payout.quantity,
        currency: ctx.payout.currency,
        direction: "debit",
      },
    },
  }),
})

export const recordStatementLine = Norn.action(treasury, {
  id: "record_statement_line",
  pins: { account: FinancialAccount },
  produces: { line: BankStatementLine },
  input: {
    source_system: Code,
    source_ref: Code,
    source_version: Code,
    digest: Digest,
    booking_date: T.date(),
    observed_at: T.instant(),
    amount: Money,
    currency: T.currency(),
    direction: BankStatementLine.properties.direction,
  },
  refusal: [CurrencyMismatch, NonPositiveAmount, MissingReference, DispatchNamespaceReserved, FutureObservation],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.currency !== ctx.account.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.input.amount <= 0, NonPositiveAmount),
      Norn.refuseIf(
        E.or(
          E.or(E.eq(E.len(ctx.input.source_system), 0), E.eq(E.len(ctx.input.source_ref), 0)),
          E.or(E.eq(E.len(ctx.input.source_version), 0), E.eq(E.len(ctx.input.digest), 0)),
        ),
        MissingReference,
      ),
      Norn.refuseIf(E.eq(ctx.input.source_system, E.text("dispatch")), DispatchNamespaceReserved),
      Norn.refuseIf(E.or(ctx.input.observed_at > ctx.now, E.gt(ctx.input.booking_date, ctx.today)), FutureObservation),
    ],
    write: {
      line: {
        account: ctx.account,
        source_system: ctx.input.source_system,
        source_ref: ctx.input.source_ref,
        source_version: ctx.input.source_version,
        digest: ctx.input.digest,
        booking_date: ctx.input.booking_date,
        observed_at: ctx.input.observed_at,
        recorded_at: ctx.now,
        recorded_by: ctx.actor.id,
        amount: ctx.input.amount,
        currency: ctx.input.currency,
        direction: ctx.input.direction,
      },
    },
  }),
})

export const recordPayoutDebit = Norn.action(treasury, {
  id: "record_payout_debit",
  pins: { payout: PayoutCommitment, account: FinancialAccount },
  produces: { evidence: PayoutDebitEvidence },
  input: {
    source_system: Code,
    source_ref: Code,
    source_version: Code,
    dispatch_ref: Code,
    digest: Digest,
    booking_date: T.date(),
    observed_at: T.instant(),
    amount: Money,
    currency: T.currency(),
  },
  refusal: [CurrencyMismatch, NonPositiveAmount, MissingReference, DispatchNamespaceReserved, FutureObservation],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.currency !== ctx.account.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.input.amount <= 0, NonPositiveAmount),
      Norn.refuseIf(
        E.or(
          E.or(E.or(E.eq(E.len(ctx.input.source_system), 0), E.eq(E.len(ctx.input.source_ref), 0)), E.eq(E.len(ctx.input.dispatch_ref), 0)),
          E.or(E.eq(E.len(ctx.input.source_version), 0), E.eq(E.len(ctx.input.digest), 0)),
        ),
        MissingReference,
      ),
      Norn.refuseIf(E.eq(ctx.input.source_system, E.text("dispatch")), DispatchNamespaceReserved),
      Norn.refuseIf(E.or(ctx.input.observed_at > ctx.now, E.gt(ctx.input.booking_date, ctx.today)), FutureObservation),
    ],
    write: {
      evidence: {
        status: E.if<"unmatched">(E.bool(true), "unmatched", "unmatched"),
        account: ctx.account,
        payout: ctx.payout,
        source_system: ctx.input.source_system,
        source_ref: ctx.input.source_ref,
        source_version: ctx.input.source_version,
        dispatch_ref: ctx.input.dispatch_ref,
        digest: ctx.input.digest,
        booking_date: ctx.input.booking_date,
        observed_at: ctx.input.observed_at,
        recorded_at: ctx.now,
        recorded_by: ctx.actor.id,
        amount: ctx.input.amount,
        currency: ctx.input.currency,
        direction: "debit",
      },
    },
  }),
})

export const settlePayout = Norn.action(treasury, {
  id: "settle_payout",
  consumes: { evidence: PayoutDebitEvidence, payout: PayoutCommitment },
  refusal: [PayoutNotDispatched, EvidenceAlreadyMatched, EvidenceMismatch, EvidenceNotIndependent, EvidenceOutOfOrder],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "dispatched", PayoutNotDispatched),
      Norn.refuseIf(ctx.evidence.status !== "unmatched", EvidenceAlreadyMatched),
      Norn.refuseIf(
        ctx.evidence.dispatch_ref !== ctx.payout.dispatch_ref ||
          ctx.evidence.currency !== ctx.payout.currency ||
          ctx.evidence.amount !== ctx.payout.quantity ||
          ctx.evidence.account.resource_code !== ctx.payout.account.resource_code,
        EvidenceMismatch,
      ),
      Norn.refuseIf(
        ctx.evidence.recorded_by === ctx.payout.requested_by ||
          ctx.evidence.recorded_by === ctx.payout.dispatched_by ||
          ctx.evidence.recorded_by === ctx.actor.id,
        EvidenceNotIndependent,
      ),
      Norn.refuseIf(ctx.payout.stage_entered_at > ctx.evidence.observed_at || ctx.evidence.observed_at > ctx.evidence.recorded_at, EvidenceOutOfOrder),
    ],
    write: {
      payout: { status: "settled", commitment: "fulfilled", settlement_ref: ctx.evidence.source_ref, stage_entered_at: ctx.now },
      evidence: { status: "matched" },
    },
  }),
})

export const failPayout = Norn.action(treasury, {
  id: "fail_payout",
  consumes: { payout: PayoutCommitment },
  refusal: [PayoutNotDispatched],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.payout.status !== "dispatched", PayoutNotDispatched)],
    write: { payout: { status: "failed", commitment: "breached", stage_entered_at: ctx.now } },
  }),
})

export const cancelDraftPayout = Norn.action(treasury, {
  id: "cancel_draft_payout",
  consumes: { payout: PayoutCommitment },
  refusal: [PayoutNotDraft, RequesterCannotAct],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "draft", PayoutNotDraft),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
    ],
    write: { payout: { status: "cancelled", commitment: "cancelled", stage_entered_at: ctx.now } },
  }),
})

export const cancelApprovedPayout = Norn.action(treasury, {
  id: "cancel_approved_payout",
  consumes: { payout: PayoutCommitment },
  refusal: [PayoutNotApproved, RequesterCannotAct],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "approved", PayoutNotApproved),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
    ],
    write: { payout: { status: "cancelled", commitment: "cancelled", stage_entered_at: ctx.now } },
  }),
})

export const recordTreasuryRule = Norn.action(treasury, {
  id: "record_treasury_rule",
  produces: { rule: TreasuryRule },
  input: {
    authority: Principal,
    modality: TreasuryRule.properties.modality,
    summary: TreasuryRule.properties.summary,
    entity_id: Principal,
    role_scope: Code,
    single_approval_limit: Money,
    dual_approval_limit: Money,
    currency: T.currency(),
    active: T.bool(),
  },
  refusal: [DisorderedLimits, MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.dual_approval_limit < ctx.input.single_approval_limit, DisorderedLimits),
      Norn.refuseIf(E.or(E.eq(E.len(ctx.input.authority), 0), E.eq(E.len(ctx.input.entity_id), 0)), MissingReference),
    ],
    write: {
      rule: {
        authority: ctx.input.authority,
        modality: ctx.input.modality,
        summary: ctx.input.summary,
        entity_id: ctx.input.entity_id,
        role_scope: ctx.input.role_scope,
        single_approval_limit: ctx.input.single_approval_limit,
        dual_approval_limit: ctx.input.dual_approval_limit,
        currency: ctx.input.currency,
        active: ctx.input.active,
      },
    },
  }),
})

export const desk = Norn.access(treasury, {
  id: "desk",
  grants: {
    treasury_operator: [registerAccount, retireAccount, requestPayout, dispatchPayout, cancelDraftPayout, cancelApprovedPayout],
    cashier: [submitCount],
    treasury_reconciler: [openShift, reconcileCount, closeShift, settlePayout, failPayout],
    treasury_approver: [approvePayout, recordTreasuryRule],
    bank_feed_ingester: [recordStatementLine, recordPayoutDebit],
  },
  reveal: { treasury_reconciler: [blindCount] },
  abac: {
    makerChecker: [
      { action: approvePayout, requesterField: "requested_by" },
      { action: dispatchPayout, requesterField: "requested_by" },
      { action: cancelDraftPayout, requesterField: "requested_by" },
      { action: cancelApprovedPayout, requesterField: "requested_by" },
      { action: settlePayout, requesterField: "recorded_by" },
      { action: reconcileCount, requesterField: "assigned_cashier_id" },
      { action: closeShift, requesterField: "assigned_cashier_id" },
    ],
    rules: [{ roles: ["treasury_approver"], actions: [cancelApprovedPayout], resource: { status: "approved" } }],
  },
})

export const audit = Norn.access(treasury, {
  id: "audit",
  roles: ["auditor"],
})
