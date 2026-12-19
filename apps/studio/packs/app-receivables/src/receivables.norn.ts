import { E, Norn, T } from "@norn/authoring/v2"

const ReceivablesVersion = "1.0.0"

export const receivables = Norn.domain({
  namespace: "receivables",
  version: ReceivablesVersion,
  scope: ["org", "environment"],
  access: "receivables.operations",
})

const Reference = T.text({ maxBytes: 120 })
const Principal = T.text({ maxBytes: 256 })
const AmountMinor = T.int({ lo: 0, hi: 10000000000 })
const PositiveMinor = T.int({ lo: 1, hi: 10000000000 })
const Currency = T.currency()
const SourceVersion = T.int({ lo: 1, hi: 999999999 })
const Selection = T.int({ lo: 0, hi: 1000000000 })

export const Receivable = Norn.object(receivables, {
  name: "Receivable",
  implements: ["source.Synced"],
  properties: {
    id: Reference,
    order_ref: Reference,
    customer: Reference,
    account_ref: Reference,
    currency: Currency,
    amount_minor: PositiveMinor,
    received_minor: AmountMinor,
    reported_minor: AmountMinor,
    report_reference: Reference,
    report_code: Reference,
    status: T.enum(["open", "part_paid", "paid"]),
    last_credit_code: Reference,
    last_applied_by: Principal,
    selection: Selection,
    selected_credit_code: Reference,
    selected_credit_by: Principal,
    selected_credit_at: T.instant(),
  },
  unique: [["order_ref"]],
  invariants: {
    received_within_order: row => E.le(row.received_minor, row.amount_minor),
  },
})

export const BuyerReport = Norn.object(receivables, {
  name: "BuyerReport",
  implements: ["source.Synced"],
  properties: {
    id: Reference,
    report_code: Reference,
    order_ref: Reference,
    reported_minor: PositiveMinor,
    report_reference: Reference,
    recorded_by: Principal,
    recorded_at: T.instant(),
  },
  unique: [["report_code"]],
})

export const BankCredit = Norn.object(receivables, {
  name: "BankCredit",
  implements: ["source.Synced"],
  properties: {
    id: Reference,
    credit_code: Reference,
    source_system: Reference,
    source_ref: Reference,
    source_version: SourceVersion,
    digest: T.text({ maxBytes: 128 }),
    order_ref: Reference,
    customer: Reference,
    account_ref: Reference,
    currency: Currency,
    amount_minor: PositiveMinor,
    direction: T.enum(["credit", "debit"]),
    booking_date: T.date(),
    observed_at: T.instant(),
    recorded_at: T.instant(),
    recorded_by: Principal,
    status: T.enum(["current", "superseded", "allocated"]),
    allocated_to: Reference,
    allocated_by: Principal,
    allocated_proposal: Reference,
    allocated_amount_minor: AmountMinor,
    allocated_at: T.instant(),
  },
  unique: [["credit_code"], ["source_system", "source_ref", "source_version"]],
})

export const CreditSource = Norn.object(receivables, {
  name: "CreditSource",
  implements: ["source.Synced"],
  properties: {
    id: Reference,
    source_system: Reference,
    source_ref: Reference,
    current_credit_code: Reference,
    current_version: SourceVersion,
  },
  links: { credit: T.link(BankCredit, "one") },
  unique: [["source_system", "source_ref"]],
})

export const EvidenceRequest = Norn.object(receivables, {
  name: "EvidenceRequest",
  implements: ["core.Process"],
  properties: {
    request_code: Reference,
    order_ref: Reference,
    requested_by: Principal,
    requested_at: T.instant(),
    reason: Reference,
    customer: Reference,
    account_ref: Reference,
    currency: Currency,
    status: T.enum(["open", "resolved"]),
    resolved_by: Principal,
    resolved_at: T.instant(),
    resolved_reference: Reference,
    resolved_credit_code: Reference,
  },
  unique: [["request_code"]],
})

export const AllocationProposal = Norn.object(receivables, {
  name: "AllocationProposal",
  implements: ["core.Process"],
  properties: {
    proposal_code: Reference,
    order_ref: Reference,
    credit_code: Reference,
    source_system: Reference,
    source_ref: Reference,
    source_version: SourceVersion,
    source_digest: T.text({ maxBytes: 128 }),
    amount_minor: PositiveMinor,
    definition_version: Reference,
    requested_by: Principal,
    requested_at: T.instant(),
    expires_on: T.date(),
    status: T.enum(["pending", "approved", "declined", "applied"]),
    reviewer: Principal,
    decided_at: T.instant(),
    decision_reason: Reference,
    order_amount_minor: PositiveMinor,
    order_received_minor: AmountMinor,
    order_reported_minor: AmountMinor,
    order_report_reference: Reference,
    order_report_code: Reference,
    order_selection: Selection,
  },
  links: {
    receivable: T.link(Receivable, "one"),
    credit: T.link(BankCredit, "one"),
    source: T.link(CreditSource, "one"),
  },
  unique: [["proposal_code"]],
})

export const MissingReference = Norn.refusal(receivables, { code: "missing_reference", status: "invalid" })
export const NotEligible = Norn.refusal(receivables, { code: "not_eligible", status: "precondition" })
export const NotCurrentCredit = Norn.refusal(receivables, { code: "credit_not_current", status: "conflict" })
export const ProposalExpired = Norn.refusal(receivables, { code: "proposal_expired", status: "conflict" })
export const AlreadyDecided = Norn.refusal(receivables, { code: "already_decided", status: "conflict" })
export const SelfReview = Norn.refusal(receivables, { code: "self_review", status: "permission" })
export const NotApproved = Norn.refusal(receivables, { code: "not_approved", status: "precondition" })
export const CreditUsed = Norn.refusal(receivables, { code: "credit_used", status: "conflict" })

export const openReceivable = Norn.action(receivables, {
  id: "open_receivable",
  produces: { receivable: Receivable },
  input: {
    order_ref: Reference,
    customer: Reference,
    account_ref: Reference,
    currency: Currency,
    amount_minor: PositiveMinor,
  },
  refusal: [MissingReference],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.order_ref)), 0), E.or(E.eq(E.len(E.trim(ctx.input.customer)), 0), E.eq(E.len(E.trim(ctx.input.account_ref)), 0))), MissingReference)],
    write: { receivable: {
      id: ctx.input.order_ref,
      order_ref: ctx.input.order_ref,
      customer: ctx.input.customer,
      account_ref: ctx.input.account_ref,
      currency: ctx.input.currency,
      amount_minor: ctx.input.amount_minor,
      received_minor: 0,
      reported_minor: 0,
      report_reference: "",
      report_code: "",
      status: "open",
      last_credit_code: "",
      last_applied_by: "",
      selection: 0,
      selected_credit_code: "",
      selected_credit_by: "",
      selected_credit_at: ctx.now,
    } },
  }),
})

export const recordReport = Norn.action(receivables, {
  id: "record_report",
  pins: { receivable: Receivable },
  produces: { report: BuyerReport },
  input: {
    report_code: Reference,
    reported_minor: PositiveMinor,
    report_reference: Reference,
  },
  refusal: [MissingReference],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.report_code)), 0), E.eq(E.len(E.trim(ctx.input.report_reference)), 0)), MissingReference)],
    write: {
      receivable: { reported_minor: ctx.input.reported_minor, report_reference: ctx.input.report_reference, report_code: ctx.input.report_code },
      report: {
        id: ctx.input.report_code,
        report_code: ctx.input.report_code,
        order_ref: ctx.receivable.order_ref,
        reported_minor: ctx.input.reported_minor,
        report_reference: ctx.input.report_reference,
        recorded_by: ctx.actor.id,
        recorded_at: ctx.now,
      },
    },
  }),
})

export const requestEvidence = Norn.action(receivables, {
  id: "request_evidence",
  pins: { receivable: Receivable },
  produces: { request: EvidenceRequest },
  input: { request_code: Reference, reason: Reference },
  refusal: [MissingReference],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.request_code)), 0), E.eq(E.len(E.trim(ctx.input.reason)), 0)), MissingReference)],
    write: { request: {
      request_code: ctx.input.request_code,
      order_ref: ctx.receivable.order_ref,
      requested_by: ctx.actor.id,
      requested_at: ctx.now,
      reason: ctx.input.reason,
      resolved_by: "",
      resolved_at: ctx.now,
      resolved_reference: "",
      resolved_credit_code: "",
      customer: ctx.receivable.customer,
      account_ref: ctx.receivable.account_ref,
      currency: ctx.receivable.currency,
      status: "open",
    } },
  }),
})

export const resolveEvidenceRequest = Norn.action(receivables, {
  id: "resolve_evidence_request",
  pins: { request: EvidenceRequest, credit: BankCredit, source: CreditSource },
  refusal: [AlreadyDecided, NotCurrentCredit, NotEligible],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.request.status !== "open", AlreadyDecided),
      Norn.refuseIf(E.or(ctx.credit.order_ref !== ctx.request.order_ref, E.or(ctx.credit.customer !== ctx.request.customer, E.or(ctx.credit.account_ref !== ctx.request.account_ref, E.or(ctx.credit.currency !== ctx.request.currency, E.or(ctx.credit.direction !== "credit", ctx.credit.status !== "current"))))), NotEligible),
      Norn.refuseIf(E.or(ctx.source.current_credit_code !== ctx.credit.credit_code, E.or(ctx.source.current_version !== ctx.credit.source_version, ctx.source.credit.credit_code !== ctx.credit.credit_code)), NotCurrentCredit),
    ],
    write: { request: {
      status: "resolved", resolved_by: ctx.actor.id, resolved_at: ctx.now, resolved_reference: ctx.credit.source_ref,
      resolved_credit_code: ctx.credit.credit_code,
    } },
  }),
})

export const recordCredit = Norn.action(receivables, {
  id: "record_credit",
  produces: { credit: BankCredit, source: CreditSource },
  input: {
    credit_code: Reference,
    source_system: Reference,
    source_ref: Reference,
    source_version: SourceVersion,
    digest: T.text({ maxBytes: 128 }),
    order_ref: Reference,
    customer: Reference,
    account_ref: Reference,
    direction: BankCredit.properties.direction,
    amount_minor: PositiveMinor,
    currency: Currency,
    booking_date: T.date(),
    observed_at: T.instant(),
  },
  refusal: [MissingReference, NotEligible],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.credit_code)), 0) || E.eq(E.len(E.trim(ctx.input.digest)), 0), MissingReference),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.source_system)), 0) || E.eq(E.len(E.trim(ctx.input.source_ref)), 0), MissingReference),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.order_ref)), 0) || E.eq(E.len(E.trim(ctx.input.customer)), 0) ||
        E.eq(E.len(E.trim(ctx.input.account_ref)), 0), MissingReference),
      Norn.refuseIf(ctx.input.observed_at > ctx.now, NotEligible),
      Norn.refuseIf(E.gt(ctx.input.booking_date, ctx.today), NotEligible),
    ],
    write: {
      credit: {
        id: ctx.input.credit_code,
        credit_code: ctx.input.credit_code,
        source_system: ctx.input.source_system,
        source_ref: ctx.input.source_ref,
        source_version: ctx.input.source_version,
        digest: ctx.input.digest,
        order_ref: ctx.input.order_ref,
        customer: ctx.input.customer,
        account_ref: ctx.input.account_ref,
        currency: ctx.input.currency,
        amount_minor: ctx.input.amount_minor,
        direction: ctx.input.direction,
        booking_date: ctx.input.booking_date,
        observed_at: ctx.input.observed_at,
        recorded_at: ctx.now,
        recorded_by: ctx.actor.id,
        status: "current",
        allocated_to: "",
        allocated_by: "",
        allocated_proposal: "",
        allocated_amount_minor: 0,
        allocated_at: ctx.now,
      },
      source: {
        id: ctx.input.source_ref,
        source_system: ctx.input.source_system,
        source_ref: ctx.input.source_ref,
        current_credit_code: ctx.input.credit_code,
        current_version: ctx.input.source_version,
        credit: ctx.input.credit_code,
      },
    },
  }),
})

export const correctCredit = Norn.action(receivables, {
  id: "correct_credit",
  pins: { receivable: Receivable, source: CreditSource, credit: BankCredit },
  produces: { corrected: BankCredit },
  input: {
    credit_code: Reference,
    source_version: SourceVersion,
    digest: T.text({ maxBytes: 128 }),
    direction: BankCredit.properties.direction,
    amount_minor: PositiveMinor,
    booking_date: T.date(),
    observed_at: T.instant(),
  },
  refusal: [MissingReference, NotCurrentCredit, NotEligible, CreditUsed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.credit.status === "allocated", CreditUsed),
      Norn.refuseIf(ctx.credit.status !== "current" || ctx.source.current_credit_code !== ctx.credit.credit_code || ctx.source.current_version !== ctx.credit.source_version || ctx.source.credit.credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_system !== ctx.credit.source_system || ctx.source.source_ref !== ctx.credit.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.order_ref !== ctx.receivable.order_ref, NotEligible),
      Norn.refuseIf(ctx.input.observed_at > ctx.now, NotCurrentCredit),
      Norn.refuseIf(ctx.input.booking_date > ctx.today, NotEligible),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.credit_code)), 0) || E.eq(E.len(E.trim(ctx.input.digest)), 0), MissingReference),
      Norn.refuseIf(ctx.input.source_version <= ctx.source.current_version, NotCurrentCredit),
    ],
    write: {
      receivable: { selected_credit_code: E.if(E.eq(ctx.receivable.selected_credit_code, ctx.credit.credit_code), "", ctx.receivable.selected_credit_code) },
      credit: { status: "superseded" },
      source: { current_credit_code: ctx.input.credit_code, current_version: ctx.input.source_version, credit: ctx.input.credit_code },
      corrected: {
        id: ctx.input.credit_code,
        credit_code: ctx.input.credit_code,
        source_system: ctx.credit.source_system,
        source_ref: ctx.credit.source_ref,
        source_version: ctx.input.source_version,
        digest: ctx.input.digest,
        order_ref: ctx.credit.order_ref,
        customer: ctx.credit.customer,
        account_ref: ctx.credit.account_ref,
        currency: ctx.credit.currency,
        amount_minor: ctx.input.amount_minor,
        direction: ctx.input.direction,
        booking_date: ctx.input.booking_date,
        observed_at: ctx.input.observed_at,
        recorded_at: ctx.now,
        recorded_by: ctx.actor.id,
        status: "current",
        allocated_to: "",
        allocated_by: "",
        allocated_proposal: "",
        allocated_amount_minor: 0,
        allocated_at: ctx.now,
      },
    },
  }),
})

export const chooseCredit = Norn.action(receivables, {
  id: "choose_credit",
  pins: { receivable: Receivable, source: CreditSource, credit: BankCredit },
  refusal: [NotCurrentCredit, NotEligible],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.credit.status !== "current", NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_version !== ctx.credit.source_version, NotCurrentCredit),
      Norn.refuseIf(ctx.source.credit.credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_system !== ctx.credit.source_system, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_ref !== ctx.credit.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.order_ref !== ctx.receivable.order_ref, NotEligible),
      Norn.refuseIf(ctx.credit.customer !== ctx.receivable.customer, NotEligible),
      Norn.refuseIf(ctx.credit.account_ref !== ctx.receivable.account_ref, NotEligible),
      Norn.refuseIf(ctx.credit.currency !== ctx.receivable.currency, NotEligible),
      Norn.refuseIf(ctx.credit.direction !== "credit", NotEligible),
      Norn.refuseIf(ctx.credit.amount_minor > ctx.receivable.amount_minor - ctx.receivable.received_minor, NotEligible),
      Norn.refuseIf(ctx.credit.amount_minor > ctx.receivable.reported_minor - ctx.receivable.received_minor, NotEligible),
    ],
    write: { receivable: {
      selection: ctx.receivable.selection + 1,
      selected_credit_code: ctx.credit.credit_code,
      selected_credit_by: ctx.actor.id,
      selected_credit_at: ctx.now,
    } },
  }),
})

export const proposeAllocation = Norn.action(receivables, {
  id: "propose_allocation",
  pins: { receivable: Receivable, source: CreditSource, credit: BankCredit },
  produces: { proposal: AllocationProposal },
  input: { proposal_code: Reference, amount_minor: PositiveMinor, expires_on: T.date() },
  refusal: [MissingReference, NotEligible, NotCurrentCredit],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.proposal_code)), 0), MissingReference),
      Norn.refuseIf(ctx.credit.status !== "current", NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_version !== ctx.credit.source_version, NotCurrentCredit),
      Norn.refuseIf(ctx.source.credit.credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_system !== ctx.credit.source_system, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_ref !== ctx.credit.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.receivable.selected_credit_code !== ctx.credit.credit_code, NotEligible),
      Norn.refuseIf(ctx.input.amount_minor > ctx.receivable.reported_minor - ctx.receivable.received_minor, NotEligible),
      Norn.refuseIf(E.or(ctx.credit.direction !== "credit", E.or(ctx.credit.order_ref !== ctx.receivable.order_ref, E.or(ctx.credit.customer !== ctx.receivable.customer, E.or(ctx.credit.account_ref !== ctx.receivable.account_ref, E.or(ctx.credit.currency !== ctx.receivable.currency, E.or(ctx.input.amount_minor !== ctx.credit.amount_minor, E.or(ctx.input.amount_minor > ctx.receivable.amount_minor - ctx.receivable.received_minor, E.or(ctx.input.expires_on < ctx.today, E.eq(E.len(ctx.credit.source_ref), 0))))))))), NotEligible),
    ],
    write: { proposal: {
      proposal_code: ctx.input.proposal_code,
      order_ref: ctx.receivable.order_ref,
      credit_code: ctx.credit.credit_code,
      source_system: ctx.credit.source_system,
      source_ref: ctx.credit.source_ref,
      source_version: ctx.credit.source_version,
      source_digest: ctx.credit.digest,
      amount_minor: ctx.input.amount_minor,
      definition_version: ReceivablesVersion,
      requested_by: ctx.actor.id,
      requested_at: ctx.now,
      expires_on: ctx.input.expires_on,
      status: "pending",
      reviewer: "",
      decided_at: ctx.now,
      decision_reason: "",
      order_amount_minor: ctx.receivable.amount_minor,
      order_received_minor: ctx.receivable.received_minor,
      order_reported_minor: ctx.receivable.reported_minor,
      order_report_reference: ctx.receivable.report_reference,
      order_report_code: ctx.receivable.report_code,
      order_selection: ctx.receivable.selection,
      receivable: ctx.receivable,
      source: ctx.source,
      credit: ctx.credit,
    } },
  }),
})

export const decideAllocation = Norn.action(receivables, {
  id: "decide_allocation",
  pins: { proposal: AllocationProposal, receivable: Receivable, source: CreditSource, credit: BankCredit },
  input: { decision: T.enum(["approved", "declined"]), reason: Reference },
  refusal: [AlreadyDecided, SelfReview, ProposalExpired, NotCurrentCredit, MissingReference],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.proposal.status !== "pending", AlreadyDecided),
      Norn.refuseIf(ctx.proposal.definition_version !== ReceivablesVersion, NotCurrentCredit),
      Norn.refuseIf(ctx.proposal.order_amount_minor !== ctx.receivable.amount_minor, NotCurrentCredit),
      Norn.refuseIf(ctx.proposal.order_received_minor !== ctx.receivable.received_minor, NotCurrentCredit),
      Norn.refuseIf(ctx.proposal.order_reported_minor !== ctx.receivable.reported_minor, NotCurrentCredit),
      Norn.refuseIf(ctx.proposal.order_report_reference !== ctx.receivable.report_reference, NotCurrentCredit),
      Norn.refuseIf(ctx.proposal.order_report_code !== ctx.receivable.report_code, NotCurrentCredit),
      Norn.refuseIf(ctx.proposal.order_selection !== ctx.receivable.selection, NotCurrentCredit),
      Norn.refuseIf(ctx.actor.id === ctx.proposal.requested_by, SelfReview),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingReference),
      Norn.refuseIf(ctx.proposal.expires_on < ctx.today, ProposalExpired),
      Norn.refuseIf(E.or(ctx.proposal.order_ref !== ctx.receivable.order_ref, ctx.receivable.selected_credit_code !== ctx.credit.credit_code), NotCurrentCredit),
      Norn.refuseIf(ctx.credit.credit_code !== ctx.proposal.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.source_system !== ctx.proposal.source_system, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.source_ref !== ctx.proposal.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.source_version !== ctx.proposal.source_version, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.digest !== ctx.proposal.source_digest, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_system !== ctx.proposal.source_system, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_ref !== ctx.proposal.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.status !== "current", NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_version !== ctx.credit.source_version, NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.credit.credit_code !== ctx.credit.credit_code, NotCurrentCredit),
    ],
    write: { proposal: {
      status: ctx.input.decision,
      reviewer: ctx.actor.id,
      decided_at: ctx.now,
      decision_reason: ctx.input.reason,
    } },
  }),
})

export const applyAllocation = Norn.action(receivables, {
  id: "apply_allocation",
  pins: { receivable: Receivable, proposal: AllocationProposal, source: CreditSource, credit: BankCredit },
  refusal: [NotApproved, ProposalExpired, NotCurrentCredit, NotEligible, CreditUsed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.or(ctx.proposal.status !== "approved", E.or(ctx.proposal.reviewer === "", ctx.proposal.reviewer === ctx.proposal.requested_by)), NotApproved),
      Norn.refuseIf(ctx.proposal.definition_version !== ReceivablesVersion, NotApproved),
      Norn.refuseIf(ctx.credit.status === "allocated", CreditUsed),
      Norn.refuseIf(ctx.receivable.selected_credit_code !== ctx.credit.credit_code, NotApproved),
      Norn.refuseIf(ctx.actor.id !== ctx.proposal.requested_by, NotApproved),
      Norn.refuseIf(ctx.proposal.order_ref !== ctx.receivable.order_ref, NotApproved),
      Norn.refuseIf(ctx.proposal.order_amount_minor !== ctx.receivable.amount_minor, NotApproved),
      Norn.refuseIf(ctx.proposal.order_received_minor !== ctx.receivable.received_minor, NotApproved),
      Norn.refuseIf(ctx.proposal.order_reported_minor !== ctx.receivable.reported_minor, NotApproved),
      Norn.refuseIf(ctx.proposal.order_report_reference !== ctx.receivable.report_reference, NotApproved),
      Norn.refuseIf(ctx.proposal.order_report_code !== ctx.receivable.report_code, NotApproved),
      Norn.refuseIf(ctx.proposal.order_selection !== ctx.receivable.selection, NotApproved),
      Norn.refuseIf(ctx.proposal.expires_on < ctx.today, ProposalExpired),
      Norn.refuseIf(ctx.credit.credit_code !== ctx.proposal.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.source_system !== ctx.proposal.source_system, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.source_ref !== ctx.proposal.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.source_version !== ctx.proposal.source_version, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.digest !== ctx.proposal.source_digest, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_system !== ctx.proposal.source_system, NotCurrentCredit),
      Norn.refuseIf(ctx.source.source_ref !== ctx.proposal.source_ref, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.status !== "current", NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_version !== ctx.credit.source_version, NotCurrentCredit),
      Norn.refuseIf(ctx.source.current_credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.source.credit.credit_code !== ctx.credit.credit_code, NotCurrentCredit),
      Norn.refuseIf(ctx.credit.direction !== "credit" || E.or(ctx.credit.order_ref !== ctx.receivable.order_ref, E.or(ctx.credit.customer !== ctx.receivable.customer, E.or(ctx.credit.account_ref !== ctx.receivable.account_ref, E.or(ctx.credit.currency !== ctx.receivable.currency, E.or(ctx.credit.digest !== ctx.proposal.source_digest, E.or(ctx.credit.source_version !== ctx.proposal.source_version, E.or(ctx.credit.amount_minor !== ctx.proposal.amount_minor, ctx.proposal.amount_minor > ctx.receivable.amount_minor - ctx.receivable.received_minor))))))), NotEligible),
    ],
    write: {
      receivable: {
        received_minor: ctx.receivable.received_minor + ctx.proposal.amount_minor,
        status: E.if<"open" | "part_paid" | "paid">(
          E.eq(ctx.receivable.received_minor + ctx.proposal.amount_minor, ctx.receivable.amount_minor),
          "paid",
          "part_paid",
        ),
        last_credit_code: ctx.credit.credit_code,
        last_applied_by: ctx.actor.id,
      },
      credit: {
        status: "allocated",
        allocated_to: ctx.receivable.order_ref,
        allocated_by: ctx.actor.id,
        allocated_proposal: ctx.proposal.proposal_code,
        allocated_amount_minor: ctx.proposal.amount_minor,
        allocated_at: ctx.now,
      },
      proposal: { status: "applied" },
    },
  }),
})

export const operations = Norn.access(receivables, {
  id: "operations",
  grants: {
    collector: [openReceivable, recordReport, requestEvidence, proposeAllocation, applyAllocation],
    reviewer: [recordCredit, correctCredit, chooseCredit, resolveEvidenceRequest, decideAllocation],
  },
  abac: { makerChecker: [{ action: decideAllocation, requesterField: "requested_by" }] },
})
