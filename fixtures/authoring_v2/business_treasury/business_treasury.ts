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
const MoneySnapshot = T.decimal({
  scale: 6,
  lo: "0",
  hi: "1000000000000",
  currencySource: { property: "currency" },
  additivity: { kind: "semi_additive" },
})
const MoneyFlow = T.decimal({
  scale: 6,
  lo: "0",
  hi: "1000000000000",
  currencySource: { property: "currency" },
  additivity: { kind: "additive" },
})
const MoneyLimit = T.decimal({
  scale: 6,
  lo: "0",
  hi: "1000000000000",
  currencySource: { property: "currency" },
  additivity: { kind: "non_additive" },
})
const CashVariance = T.decimal({
  scale: 6,
  lo: "-1000000000000",
  hi: "1000000000000",
  currencySource: { property: "currency" },
  additivity: { kind: "semi_additive" },
})
const ShiftNumber = T.int({ lo: 0, hi: 1000000000 })
const TimestampMillis = T.int({ lo: 0, hi: 9007199254740991 })
const blindCount = "treasury.blind_count"

export const TreasuryParty = Norn.object(treasury, {
  name: "TreasuryParty",
  implements: ["core.Agent"],
  properties: {
    party_code: T.named("core.code", Code),
    display_name: T.named("core.display_name", T.text({ maxBytes: 200 })),
    kind: T.enum(["person", "organization", "system"]),
  },
  unique: [["party_code"]],
})

export const FinancialAccount = Norn.object(treasury, {
  name: "FinancialAccount",
  implements: ["core.HoldableResource"],
  properties: {
    resource_code: T.named("core.code", Code),
    account_kind: T.enum(["bank", "cash_till", "petty_cash", "collection", "owner_current", "vault"]),
    facility_id: Principal,
    currency: T.named("core.code", T.currency()),
    quantity: T.named("core.quantity", Money),
    unit: T.option(T.named("ucum.unit_code", Code)),
    valuation_method: T.option(T.enum(["fifo", "moving_average"])),
    assigned_cashier_id: Principal,
    expected_balance: T.protected(blindCount, Money),
    shift_number: ShiftNumber,
  },
  links: {
    owner: T.link(TreasuryParty, "one"),
    custodian: T.link(TreasuryParty, "one"),
    holds: T.link("core.Hold", "many"),
  },
  lifecycle: {
    states: ["closed", "open", "counted", "retired"],
    initial: "closed",
    endings: { retired: "completed" },
  },
  unique: [["resource_code"]],
})

export const accountCash = Norn.ledger(treasury, { id: "account_cash", on: FinancialAccount, quantity: "quantity", unit: "minor_unit" })

export const FinancialAccountResource = Norn.object(treasury, {
  name: "FinancialAccountResource",
  implements: ["core.Resource"],
  properties: {
    resource_code: T.named("core.code", Code),
    currency: T.named("core.code", T.currency()),
    quantity: T.named("core.quantity", Money),
    unit: T.option(T.named("ucum.unit_code", Code)),
    valuation_method: T.option(T.enum(["fifo", "moving_average"])),
  },
  links: {
    owner: T.link(TreasuryParty, "one"),
    custodian: T.link(TreasuryParty, "one"),
    account: T.link(FinancialAccount, "one"),
  },
  unique: [["resource_code"]],
})

export const BankStatementLine = Norn.object(treasury, {
  name: "BankStatementLine",
  implements: ["core.Observation"],
  properties: {
    observation_id: Code,
    source_system: Code,
    source_record: Code,
    phenomenon_time: T.option(T.record({ observed_at: T.instant() })),
    result_time: T.option(TimestampMillis),
    knowledge_frontier: T.option(TimestampMillis),
    issuer: Code,
    source_ref: Code,
    source_version: Code,
    digest: Digest,
    booking_date: T.named("iso8601.date", T.date()),
    observed_at: T.named("iso8601.timestamp", T.instant()),
    recorded_at: T.named("iso8601.timestamp", T.instant()),
    recorded_by: Principal,
    amount: MoneyFlow,
    currency: T.currency(),
    direction: T.enum(["credit", "debit"]),
  },
  links: { resource: T.link(FinancialAccountResource, "one") },
  unique: [["source_system", "source_ref"]],
  invariants: {
    observation_recorded_in_order: (line) =>
      E.and(E.and(E.gt(E.len(E.trim(line.source_system)), 0), E.gt(E.len(E.trim(line.source_ref)), 0)), line.observed_at <= line.recorded_at),
  },
})

export const PayoutCommitment = Norn.object(treasury, {
  name: "PayoutCommitment",
  implements: ["core.Commitment"],
  consumption: "affine",
  properties: {
    payout_ref: T.named("core.code", Code),
    payout_stage: T.enum(["draft", "approved", "dispatched", "settled", "failed", "cancelled"]),
    due_at: T.named("iso8601.timestamp", T.instant()),
    quantity: T.named("core.quantity", Money),
    unit: T.option(T.named("ucum.unit_code", Code)),
    currency: T.named("core.code", T.currency()),
    destination_hash: Digest,
    requested_by: Principal,
    approved_by: Principal,
    dispatch_ref: Code,
    dispatched_by: Principal,
    stage_entered_at: T.named("iso8601.timestamp", T.instant()),
    settlement_ref: Code,
  },
  links: {
    provider: T.link(TreasuryParty, "one"),
    receiver: T.link(TreasuryParty, "one"),
    resource: T.link(FinancialAccountResource, "one"),
  },
  lifecycle: {
    states: ["requested", "promised", "fulfilled", "cancelled", "breached"],
    initial: "requested",
    endings: { fulfilled: "completed", cancelled: "cancelled", breached: "breached_visible" },
  },
  unique: [["payout_ref"]],
  invariants: {
    positive_quantity: (payout) => payout.quantity > 0,
  },
})

export const PayoutDebitEvidence = Norn.object(treasury, {
  name: "PayoutDebitEvidence",
  extends: BankStatementLine,
  properties: {
    direction: T.enum(["debit"]),
    dispatch_ref: Code,
  },
  links: { payout: T.link(PayoutCommitment, "one") },
})

export const PayoutDebitMatch = Norn.object(treasury, {
  name: "PayoutDebitMatch",
  implements: ["core.Process"],
  consumption: "affine",
  properties: {
    source_system: Code,
    source_ref: Code,
    dispatch_ref: Code,
    evidence_digest: Digest,
    recorded_by: Principal,
    matched_by: Principal,
  },
  links: {
    evidence: T.link(PayoutDebitEvidence, "one"),
    payout: T.link(PayoutCommitment, "one"),
  },
  lifecycle: {
    states: ["unmatched", "matched"],
    initial: "unmatched",
    endings: { matched: "completed" },
  },
  unique: [["source_system", "source_ref"]],
})

export const CashCountInspection = Norn.object(treasury, {
  name: "CashCountInspection",
  implements: ["core.Observation"],
  properties: {
    observation_id: Code,
    source_system: Code,
    source_record: Code,
    phenomenon_time: T.option(T.record({ observed_at: T.instant() })),
    result_time: T.option(TimestampMillis),
    knowledge_frontier: T.option(TimestampMillis),
    account_code: T.named("core.code", Code),
    facility_id: Principal,
    shift_number: ShiftNumber,
    assigned_cashier_id: Principal,
    inspector_principal: Principal,
    counted_amount: T.protected(blindCount, MoneySnapshot),
    expected_amount_snapshot: T.protected(blindCount, MoneySnapshot),
    currency: T.currency(),
  },
  links: { account: T.link(FinancialAccount, "one") },
  unique: [["account_code", "shift_number"]],
  invariants: {
    inspector_is_assigned_cashier: (count) => count.inspector_principal === count.assigned_cashier_id,
  },
})

export const CashCountReconciliation = Norn.object(treasury, {
  name: "CashCountReconciliation",
  implements: ["core.Process"],
  consumption: "affine",
  properties: {
    account_code: T.named("core.code", Code),
    shift_number: ShiftNumber,
    assigned_cashier_id: Principal,
    inspector_principal: Principal,
    reconciler_principal: Principal,
    outcome: T.protected(blindCount, T.enum(["conditional", "passed", "failed"])),
  },
  links: {
    count: T.link(CashCountInspection, "one"),
    account: T.link(FinancialAccount, "one"),
  },
  lifecycle: {
    states: ["submitted", "reconciled", "closed"],
    initial: "submitted",
    endings: { closed: "completed" },
  },
  unique: [["account_code", "shift_number"]],
  invariants: {
    inspector_is_assigned_cashier: (reconciliation) => reconciliation.inspector_principal === reconciliation.assigned_cashier_id,
  },
})

export const CountVariance = Norn.object(treasury, {
  name: "CountVariance",
  implements: ["core.Observation"],
  properties: {
    observation_id: Code,
    source_system: Code,
    source_record: Code,
    phenomenon_time: T.option(T.record({ observed_at: T.instant() })),
    result_time: T.option(TimestampMillis),
    knowledge_frontier: T.option(TimestampMillis),
    account_code: T.named("core.code", Code),
    shift_number: ShiftNumber,
    counted_amount: T.protected(blindCount, MoneySnapshot),
    expected_amount_snapshot: T.protected(blindCount, MoneySnapshot),
    variance_amount: T.protected(blindCount, CashVariance),
    currency: T.currency(),
  },
  links: {
    count: T.link(CashCountInspection, "one"),
    reconciliation: T.link(CashCountReconciliation, "one"),
  },
  unique: [["account_code", "shift_number"]],
})

export const TreasuryRule = Norn.object(treasury, {
  name: "TreasuryRule",
  implements: ["canon.Catalog"],
  properties: {
    id: Code,
    code: T.named("core.code", Code),
    label: T.text({ maxBytes: 256 }),
    authority: Principal,
    modality: T.enum(["obligation", "permission", "prohibition"]),
    summary: T.text({ maxBytes: 1024 }),
    entity_id: Principal,
    role_scope: Code,
    single_approval_limit: MoneyLimit,
    dual_approval_limit: MoneyLimit,
    currency: T.currency(),
    active: T.bool(),
  },
  unique: [["code"]],
})

export const payoutStatesAgree = Norn.law(treasury, {
  id: "payout_states_agree",
  on: PayoutCommitment,
  invariant: (p) =>
    (p.status === "requested" && p.payout_stage === "draft") ||
    (p.status === "promised" && (p.payout_stage === "approved" || p.payout_stage === "dispatched")) ||
    (p.status === "fulfilled" && p.payout_stage === "settled") ||
    (p.status === "breached" && p.payout_stage === "failed") ||
    (p.status === "cancelled" && p.payout_stage === "cancelled"),
})

export const payoutSeparationOfDuties = Norn.law(treasury, {
  id: "payout_separation_of_duties",
  on: PayoutCommitment,
  invariant: (p) =>
    E.or(
      E.and(E.eq(E.len(E.trim(p.approved_by)), 0), p.payout_stage === "draft" || p.payout_stage === "cancelled"),
      E.and(E.gt(E.len(E.trim(p.approved_by)), 0), p.approved_by !== p.requested_by),
    ),
})

export const payoutDispatchIndependent = Norn.law(treasury, {
  id: "payout_dispatch_independent",
  on: PayoutCommitment,
  invariant: (p) =>
    E.or(
      p.payout_stage !== "dispatched" && p.payout_stage !== "settled" && p.payout_stage !== "failed",
      E.and(E.and(E.gt(E.len(E.trim(p.dispatched_by)), 0), E.gt(E.len(E.trim(p.dispatch_ref)), 0)), p.dispatched_by !== p.requested_by),
    ),
})

export const payoutSettledWithEvidence = Norn.law(treasury, {
  id: "payout_settled_with_evidence",
  on: PayoutCommitment,
  invariant: (p) => E.or(p.payout_stage !== "settled", E.gt(E.len(E.trim(p.settlement_ref)), 0)),
})

export const cashConservation = Norn.law(treasury, {
  id: "cash_conservation",
  on: CountVariance,
  invariant: (row) => row.expected_amount_snapshot + row.variance_amount === row.counted_amount,
})

export const countReconciledIndependently = Norn.law(treasury, {
  id: "count_reconciled_independently",
  on: CashCountReconciliation,
  invariant: (reconciliation) =>
    E.or(
      E.and(reconciliation.status === "submitted", E.eq(E.len(E.trim(reconciliation.reconciler_principal)), 0)),
      E.and(
        E.gt(E.len(E.trim(reconciliation.reconciler_principal)), 0),
        reconciliation.reconciler_principal !== reconciliation.assigned_cashier_id &&
          reconciliation.reconciler_principal !== reconciliation.inspector_principal,
      ),
    ),
})

export const debitMatchIndependent = Norn.law(treasury, {
  id: "debit_match_independent",
  on: PayoutDebitMatch,
  invariant: (match) =>
    E.or(
      E.and(match.status === "unmatched", E.eq(E.len(E.trim(match.matched_by)), 0)),
      E.and(E.gt(E.len(E.trim(match.matched_by)), 0), match.matched_by !== match.recorded_by),
    ),
})

export const orderedSpendLimits = Norn.law(treasury, {
  id: "ordered_spend_limits",
  on: TreasuryRule,
  invariant: (rule) => E.and(rule.single_approval_limit >= 0, rule.dual_approval_limit >= rule.single_approval_limit),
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
export const CountNotSubmitted = Norn.refusal(treasury, { code: "count_not_submitted", status: "conflict" })
export const CountNotReconciled = Norn.refusal(treasury, { code: "count_not_reconciled", status: "conflict" })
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

export const registerParty = Norn.action(treasury, {
  id: "register_party",
  produces: { party: TreasuryParty },
  input: {
    party_code: Code,
    display_name: T.text({ maxBytes: 200 }),
    kind: TreasuryParty.properties.kind,
  },
  refusal: [MissingReference],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.party_code)), 0), E.eq(E.len(E.trim(ctx.input.display_name)), 0)), MissingReference)],
    write: {
      party: {
        party_code: ctx.input.party_code,
        display_name: ctx.input.display_name,
        kind: ctx.input.kind,
      },
    },
  }),
})

export const registerAccount = Norn.action(treasury, {
  id: "register_account",
  pins: { owner: TreasuryParty, custodian: TreasuryParty },
  produces: { account: FinancialAccount, resource: FinancialAccountResource },
  input: {
    resource_code: Code,
    account_kind: FinancialAccount.properties.account_kind,
    facility_id: Principal,
    currency: T.currency(),
  },
  refusal: [MissingReference],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.resource_code)), 0), E.eq(E.len(E.trim(ctx.input.facility_id)), 0)), MissingReference)],
    write: {
      account: {
        status: E.if<"closed">(E.bool(true), "closed", "closed"),
        owner: ctx.owner,
        custodian: ctx.custodian,
        resource_code: ctx.input.resource_code,
        account_kind: ctx.input.account_kind,
        facility_id: ctx.input.facility_id,
        currency: ctx.input.currency,
        quantity: E.dec("0.000000"),
        unit: null,
        valuation_method: null,
        assigned_cashier_id: E.text(""),
        expected_balance: E.dec("0.000000"),
        shift_number: 0,
      },
      resource: {
        owner: ctx.owner,
        custodian: ctx.custodian,
        account: ctx.account,
        resource_code: ctx.input.resource_code,
        currency: ctx.input.currency,
        quantity: E.dec("0.000000"),
        unit: null,
        valuation_method: null,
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
      Norn.refuseIf(ctx.account.quantity !== 0, NonZeroBalance, { balance: ctx.account.quantity }),
    ],
    write: { account: { status: "retired" } },
  }),
})

export const openShift = Norn.action(treasury, {
  id: "open_shift",
  pins: { account: FinancialAccount },
  input: { assigned_cashier_id: Principal, expected_balance: Money },
  refusal: [ShiftNotClosed, NotCashAccount, MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "closed", ShiftNotClosed),
      Norn.refuseIf(
        ctx.account.account_kind !== "cash_till" && ctx.account.account_kind !== "petty_cash" && ctx.account.account_kind !== "vault",
        NotCashAccount,
      ),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.assigned_cashier_id)), 0), MissingReference),
    ],
    write: {
      account: {
        status: "open",
        assigned_cashier_id: ctx.input.assigned_cashier_id,
        expected_balance: ctx.input.expected_balance,
        shift_number: ctx.account.shift_number + 1,
      },
    },
  }),
})

export const submitCount = Norn.action(treasury, {
  id: "submit_count",
  pins: { account: FinancialAccount },
  produces: { count: CashCountInspection, reconciliation: CashCountReconciliation },
  input: { observation_id: Code, counted_amount: Money },
  refusal: [ShiftNotOpen, NotAssignedCashier, MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.account.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.actor.id !== ctx.account.assigned_cashier_id, NotAssignedCashier),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.observation_id)), 0), MissingReference),
    ],
    write: {
      account: { status: "counted" },
      count: {
        account: ctx.account,
        observation_id: ctx.input.observation_id,
        source_system: E.text("cash_count"),
        source_record: ctx.account.resource_code,
        phenomenon_time: E.record(T.record({ observed_at: T.instant() }), { observed_at: ctx.now }),
        result_time: null,
        knowledge_frontier: null,
        account_code: ctx.account.resource_code,
        facility_id: ctx.account.facility_id,
        shift_number: ctx.account.shift_number,
        assigned_cashier_id: ctx.account.assigned_cashier_id,
        inspector_principal: ctx.actor.id,
        counted_amount: ctx.input.counted_amount,
        expected_amount_snapshot: ctx.account.expected_balance,
        currency: ctx.account.currency,
      },
      reconciliation: {
        status: E.if<"submitted">(E.bool(true), "submitted", "submitted"),
        count: ctx.count,
        account: ctx.account,
        account_code: ctx.account.resource_code,
        shift_number: ctx.account.shift_number,
        assigned_cashier_id: ctx.account.assigned_cashier_id,
        inspector_principal: ctx.actor.id,
        reconciler_principal: E.text(""),
        outcome: "conditional",
      },
    },
  }),
})

export const reconcileCount = Norn.action(treasury, {
  id: "reconcile_count",
  pins: { reconciliation: CashCountReconciliation, count: CashCountInspection, account: FinancialAccount },
  produces: { variance: CountVariance },
  refusal: [CountNotSubmitted, ShiftNotCounted, StaleCount, CashierCannotReconcile],
  decide: (ctx) => {
    const variance = ctx.count.counted_amount - ctx.count.expected_amount_snapshot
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
        Norn.refuseIf(ctx.reconciliation.status !== "submitted", CountNotSubmitted),
        Norn.refuseIf(ctx.account.status !== "counted", ShiftNotCounted),
        Norn.refuseIf(
          ctx.count.account_code !== ctx.account.resource_code ||
            ctx.count.shift_number !== ctx.account.shift_number ||
            ctx.count.account.resource_code !== ctx.account.resource_code ||
            ctx.reconciliation.account_code !== ctx.account.resource_code ||
            ctx.reconciliation.shift_number !== ctx.account.shift_number ||
            ctx.reconciliation.account.resource_code !== ctx.account.resource_code ||
            ctx.reconciliation.count.account_code !== ctx.count.account_code ||
            ctx.reconciliation.count.shift_number !== ctx.count.shift_number ||
            ctx.reconciliation.count.observation_id !== ctx.count.observation_id,
          StaleCount,
        ),
        Norn.refuseIf(
          ctx.actor.id === ctx.count.assigned_cashier_id ||
            ctx.actor.id === ctx.count.inspector_principal ||
            ctx.actor.id === ctx.reconciliation.assigned_cashier_id ||
            ctx.actor.id === ctx.reconciliation.inspector_principal,
          CashierCannotReconcile,
        ),
      ],
      write: {
        reconciliation: {
          status: "reconciled",
          reconciler_principal: ctx.actor.id,
          outcome,
        },
        variance: {
          count: ctx.count,
          reconciliation: ctx.reconciliation,
          observation_id: ctx.count.observation_id,
          source_system: E.text("cash_reconciliation"),
          source_record: ctx.count.account_code,
          phenomenon_time: E.record(T.record({ observed_at: T.instant() }), { observed_at: ctx.now }),
          result_time: null,
          knowledge_frontier: null,
          account_code: ctx.count.account_code,
          shift_number: ctx.count.shift_number,
          counted_amount: ctx.count.counted_amount,
          expected_amount_snapshot: ctx.count.expected_amount_snapshot,
          variance_amount: variance,
          currency: ctx.count.currency,
        },
      },
    }
  },
})

export const closeShift = Norn.action(treasury, {
  id: "close_shift",
  consumes: { reconciliation: CashCountReconciliation },
  pins: { count: CashCountInspection, account: FinancialAccount },
  refusal: [CountNotReconciled, ShiftNotCounted, StaleCount, CashierCannotReconcile],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.reconciliation.status !== "reconciled", CountNotReconciled),
      Norn.refuseIf(ctx.account.status !== "counted", ShiftNotCounted),
      Norn.refuseIf(
        ctx.count.account_code !== ctx.account.resource_code ||
          ctx.count.shift_number !== ctx.account.shift_number ||
          ctx.count.account.resource_code !== ctx.account.resource_code ||
          ctx.reconciliation.account_code !== ctx.account.resource_code ||
          ctx.reconciliation.shift_number !== ctx.account.shift_number ||
          ctx.reconciliation.account.resource_code !== ctx.account.resource_code ||
          ctx.reconciliation.count.account_code !== ctx.count.account_code ||
          ctx.reconciliation.count.shift_number !== ctx.count.shift_number ||
          ctx.reconciliation.count.observation_id !== ctx.count.observation_id,
        StaleCount,
      ),
      Norn.refuseIf(
        ctx.actor.id === ctx.count.assigned_cashier_id ||
          ctx.actor.id === ctx.count.inspector_principal ||
          ctx.actor.id === ctx.reconciliation.assigned_cashier_id ||
          ctx.actor.id === ctx.reconciliation.inspector_principal,
        CashierCannotReconcile,
      ),
    ],
    write: {
      reconciliation: { status: "closed" },
      account: { status: "closed" },
    },
  }),
})

export const requestPayout = Norn.action(treasury, {
  id: "request_payout",
  pins: { provider: TreasuryParty, receiver: TreasuryParty, resource: FinancialAccountResource },
  produces: { payout: PayoutCommitment },
  input: {
    payout_ref: Code,
    due_at: T.instant(),
    quantity: Money,
    currency: T.currency(),
    destination_hash: Digest,
  },
  refusal: [CurrencyMismatch, NonPositiveAmount, MissingReference],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.currency !== ctx.resource.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.input.quantity <= 0, NonPositiveAmount),
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.payout_ref)), 0), E.eq(E.len(E.trim(ctx.input.destination_hash)), 0)), MissingReference),
    ],
    write: {
      payout: {
        status: E.if<"requested">(E.bool(true), "requested", "requested"),
        provider: ctx.provider,
        receiver: ctx.receiver,
        resource: ctx.resource,
        payout_ref: ctx.input.payout_ref,
        payout_stage: "draft",
        due_at: ctx.input.due_at,
        quantity: ctx.input.quantity,
        unit: null,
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
      Norn.refuseIf(ctx.payout.status !== "requested" || ctx.payout.payout_stage !== "draft", PayoutNotDraft),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
    ],
    write: {
      payout: {
        status: "promised",
        payout_stage: "approved",
        approved_by: ctx.actor.id,
        stage_entered_at: ctx.now,
      },
    },
  }),
})

export const dispatchPayout = Norn.action(treasury, {
  id: "dispatch_payout",
  pins: { payout: PayoutCommitment, resource: FinancialAccountResource },
  produces: { line: BankStatementLine },
  input: { dispatch_ref: Code, digest: Digest, booking_date: T.date(), observed_at: T.instant(), currency: T.currency() },
  refusal: [PayoutNotApproved, RequesterCannotAct, CurrencyMismatch, EvidenceMismatch, MissingReference, FutureObservation],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "promised" || ctx.payout.payout_stage !== "approved", PayoutNotApproved),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
      Norn.refuseIf(ctx.input.currency !== ctx.payout.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.resource.resource_code !== ctx.payout.resource.resource_code, EvidenceMismatch),
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.dispatch_ref)), 0), E.eq(E.len(E.trim(ctx.input.digest)), 0)), MissingReference),
      Norn.refuseIf(E.or(ctx.input.observed_at > ctx.now, E.gt(ctx.input.booking_date, ctx.today)), FutureObservation),
    ],
    write: {
      payout: {
        payout_stage: "dispatched",
        dispatch_ref: ctx.input.dispatch_ref,
        dispatched_by: ctx.actor.id,
        stage_entered_at: ctx.input.observed_at,
      },
      line: {
        resource: ctx.resource,
        observation_id: ctx.input.dispatch_ref,
        source_system: E.text("dispatch"),
        source_record: ctx.input.dispatch_ref,
        phenomenon_time: E.record(T.record({ observed_at: T.instant() }), { observed_at: ctx.input.observed_at }),
        result_time: null,
        knowledge_frontier: null,
        issuer: E.text("dispatch"),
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
  pins: { resource: FinancialAccountResource },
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
      Norn.refuseIf(ctx.input.currency !== ctx.resource.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.input.amount <= 0, NonPositiveAmount),
      Norn.refuseIf(
        E.or(
          E.or(E.eq(E.len(E.trim(ctx.input.source_system)), 0), E.eq(E.len(E.trim(ctx.input.source_ref)), 0)),
          E.or(E.eq(E.len(E.trim(ctx.input.source_version)), 0), E.eq(E.len(E.trim(ctx.input.digest)), 0)),
        ),
        MissingReference,
      ),
      Norn.refuseIf(E.eq(E.trim(ctx.input.source_system), E.text("dispatch")), DispatchNamespaceReserved),
      Norn.refuseIf(E.or(ctx.input.observed_at > ctx.now, E.gt(ctx.input.booking_date, ctx.today)), FutureObservation),
    ],
    write: {
      line: {
        resource: ctx.resource,
        observation_id: ctx.input.source_ref,
        source_system: ctx.input.source_system,
        source_record: ctx.input.source_ref,
        phenomenon_time: E.record(T.record({ observed_at: T.instant() }), { observed_at: ctx.input.observed_at }),
        result_time: null,
        knowledge_frontier: null,
        issuer: ctx.input.source_system,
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
  pins: { payout: PayoutCommitment, resource: FinancialAccountResource },
  produces: { evidence: PayoutDebitEvidence, match: PayoutDebitMatch },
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
      Norn.refuseIf(ctx.input.currency !== ctx.resource.currency, CurrencyMismatch),
      Norn.refuseIf(ctx.input.amount <= 0, NonPositiveAmount),
      Norn.refuseIf(
        E.or(
          E.or(E.or(E.eq(E.len(E.trim(ctx.input.source_system)), 0), E.eq(E.len(E.trim(ctx.input.source_ref)), 0)), E.eq(E.len(E.trim(ctx.input.dispatch_ref)), 0)),
          E.or(E.eq(E.len(E.trim(ctx.input.source_version)), 0), E.eq(E.len(E.trim(ctx.input.digest)), 0)),
        ),
        MissingReference,
      ),
      Norn.refuseIf(E.eq(E.trim(ctx.input.source_system), E.text("dispatch")), DispatchNamespaceReserved),
      Norn.refuseIf(E.or(ctx.input.observed_at > ctx.now, E.gt(ctx.input.booking_date, ctx.today)), FutureObservation),
    ],
    write: {
      evidence: {
        resource: ctx.resource,
        payout: ctx.payout,
        observation_id: ctx.input.source_ref,
        source_system: ctx.input.source_system,
        source_record: ctx.input.source_ref,
        phenomenon_time: E.record(T.record({ observed_at: T.instant() }), { observed_at: ctx.input.observed_at }),
        result_time: null,
        knowledge_frontier: null,
        issuer: ctx.input.source_system,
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
      match: {
        status: E.if<"unmatched">(E.bool(true), "unmatched", "unmatched"),
        evidence: ctx.evidence,
        payout: ctx.payout,
        source_system: ctx.input.source_system,
        source_ref: ctx.input.source_ref,
        dispatch_ref: ctx.input.dispatch_ref,
        evidence_digest: ctx.input.digest,
        recorded_by: ctx.actor.id,
        matched_by: E.text(""),
      },
    },
  }),
})

export const settlePayout = Norn.action(treasury, {
  id: "settle_payout",
  consumes: { match: PayoutDebitMatch, payout: PayoutCommitment },
  pins: { evidence: PayoutDebitEvidence },
  refusal: [PayoutNotDispatched, EvidenceAlreadyMatched, EvidenceMismatch, EvidenceNotIndependent, EvidenceOutOfOrder],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "promised" || ctx.payout.payout_stage !== "dispatched", PayoutNotDispatched),
      Norn.refuseIf(ctx.match.status !== "unmatched", EvidenceAlreadyMatched),
      Norn.refuseIf(
        ctx.evidence.dispatch_ref !== ctx.payout.dispatch_ref ||
          ctx.evidence.currency !== ctx.payout.currency ||
          ctx.evidence.amount !== ctx.payout.quantity ||
          ctx.evidence.resource.resource_code !== ctx.payout.resource.resource_code ||
          ctx.evidence.payout.payout_ref !== ctx.payout.payout_ref ||
          ctx.match.source_system !== ctx.evidence.source_system ||
          ctx.match.source_ref !== ctx.evidence.source_ref ||
          ctx.match.dispatch_ref !== ctx.evidence.dispatch_ref ||
          ctx.match.evidence_digest !== ctx.evidence.digest ||
          ctx.match.recorded_by !== ctx.evidence.recorded_by ||
          ctx.match.evidence.source_system !== ctx.evidence.source_system ||
          ctx.match.evidence.source_ref !== ctx.evidence.source_ref ||
          ctx.match.payout.payout_ref !== ctx.payout.payout_ref,
        EvidenceMismatch,
      ),
      Norn.refuseIf(
        ctx.evidence.recorded_by === ctx.payout.requested_by ||
          ctx.evidence.recorded_by === ctx.payout.dispatched_by ||
          ctx.evidence.recorded_by === ctx.actor.id ||
          ctx.match.recorded_by === ctx.payout.requested_by ||
          ctx.match.recorded_by === ctx.payout.dispatched_by ||
          ctx.match.recorded_by === ctx.actor.id,
        EvidenceNotIndependent,
      ),
      Norn.refuseIf(ctx.payout.stage_entered_at > ctx.evidence.observed_at || ctx.evidence.observed_at > ctx.evidence.recorded_at, EvidenceOutOfOrder),
    ],
    write: {
      payout: {
        status: "fulfilled",
        payout_stage: "settled",
        settlement_ref: ctx.evidence.source_ref,
        stage_entered_at: ctx.now,
      },
      match: {
        status: "matched",
        matched_by: ctx.actor.id,
      },
    },
  }),
})

export const failPayout = Norn.action(treasury, {
  id: "fail_payout",
  consumes: { payout: PayoutCommitment },
  refusal: [PayoutNotDispatched],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.payout.status !== "promised" || ctx.payout.payout_stage !== "dispatched", PayoutNotDispatched)],
    write: { payout: { status: "breached", payout_stage: "failed", stage_entered_at: ctx.now } },
  }),
})

export const cancelDraftPayout = Norn.action(treasury, {
  id: "cancel_draft_payout",
  consumes: { payout: PayoutCommitment },
  refusal: [PayoutNotDraft, RequesterCannotAct],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "requested" || ctx.payout.payout_stage !== "draft", PayoutNotDraft),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
    ],
    write: { payout: { status: "cancelled", payout_stage: "cancelled", stage_entered_at: ctx.now } },
  }),
})

export const cancelApprovedPayout = Norn.action(treasury, {
  id: "cancel_approved_payout",
  consumes: { payout: PayoutCommitment },
  refusal: [PayoutNotApproved, RequesterCannotAct],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.payout.status !== "promised" || ctx.payout.payout_stage !== "approved", PayoutNotApproved),
      Norn.refuseIf(ctx.actor.id === ctx.payout.requested_by, RequesterCannotAct),
    ],
    write: { payout: { status: "cancelled", payout_stage: "cancelled", stage_entered_at: ctx.now } },
  }),
})

export const recordTreasuryRule = Norn.action(treasury, {
  id: "record_treasury_rule",
  produces: { rule: TreasuryRule },
  input: {
    id: Code,
    code: Code,
    label: T.text({ maxBytes: 256 }),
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
      Norn.refuseIf(
        E.or(
          E.or(E.eq(E.len(E.trim(ctx.input.id)), 0), E.eq(E.len(E.trim(ctx.input.code)), 0)),
          E.or(
            E.or(E.eq(E.len(E.trim(ctx.input.label)), 0), E.eq(E.len(E.trim(ctx.input.authority)), 0)),
            E.or(
              E.or(E.eq(E.len(E.trim(ctx.input.summary)), 0), E.eq(E.len(E.trim(ctx.input.entity_id)), 0)),
              E.eq(E.len(E.trim(ctx.input.role_scope)), 0),
            ),
          ),
        ),
        MissingReference,
      ),
    ],
    write: {
      rule: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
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
    treasury_operator: [registerParty, registerAccount, retireAccount, requestPayout, dispatchPayout, cancelDraftPayout, cancelApprovedPayout],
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
      { action: settlePayout, requesterField: "recorded_by", binding: "match" },
      { action: reconcileCount, requesterField: "assigned_cashier_id", binding: "reconciliation" },
      { action: closeShift, requesterField: "assigned_cashier_id", binding: "reconciliation" },
    ],
    rules: [{ roles: ["treasury_approver"], actions: [cancelApprovedPayout], resource: { status: "promised" } }],
  },
  separationOfDuties: [
    { kind: "independentActor", action: reconcileCount, binding: "count", actorFields: ["assigned_cashier_id", "inspector_principal"] },
    { kind: "independentActor", action: reconcileCount, binding: "reconciliation", actorFields: ["assigned_cashier_id", "inspector_principal"] },
    { kind: "independentActor", action: closeShift, binding: "count", actorFields: ["assigned_cashier_id", "inspector_principal"] },
    { kind: "independentActor", action: closeShift, binding: "reconciliation", actorFields: ["assigned_cashier_id", "inspector_principal"] },
    { kind: "independentActor", action: approvePayout, binding: "payout", actorFields: ["requested_by"] },
    { kind: "independentActor", action: dispatchPayout, binding: "payout", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelDraftPayout, binding: "payout", actorFields: ["requested_by"] },
    { kind: "independentActor", action: cancelApprovedPayout, binding: "payout", actorFields: ["requested_by"] },
    { kind: "independentActor", action: settlePayout, binding: "evidence", actorFields: ["recorded_by"] },
    { kind: "independentActor", action: settlePayout, binding: "match", actorFields: ["recorded_by"] },
  ],
})

export const audit = Norn.access(treasury, {
  id: "audit",
  roles: ["auditor"],
})
