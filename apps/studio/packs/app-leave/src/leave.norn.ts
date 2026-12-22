import { E, Norn, T } from "@norn/authoring/v2"

export const company_leave__domain = Norn.domain({
  namespace: "company_leave",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "company_leave.reader",
})

export const company_leave__reader = Norn.access(company_leave__domain, { id: "reader", roles: ["company_leave_editor", "company_leave_reviewer"] })
export const company_leave__PositiveRule = Norn.refusal(company_leave__domain, { code: "positive", status: "precondition" })
export const company_leave__Within_yearRule = Norn.refusal(company_leave__domain, { code: "within_year", status: "precondition" })
export const company_leave__StaleRevision = Norn.refusal(company_leave__domain, { code: "stale_revision", status: "conflict" })
export const company_leave__WrongStage = Norn.refusal(company_leave__domain, { code: "wrong_stage", status: "precondition" })
export const company_leave__EditLocked = Norn.refusal(company_leave__domain, { code: "edit_locked", status: "precondition" })
export const company_leave__RevisionExhausted = Norn.refusal(company_leave__domain, { code: "revision_exhausted", status: "conflict" })
export const company_leave__IndependentStep = Norn.refusal(company_leave__domain, { code: "independent_step", status: "permission" })
export const company_leave__MissingField = Norn.refusal(company_leave__domain, { code: "missing_field", status: "invalid" })
export const company_leave__RouteCondition = Norn.refusal(company_leave__domain, { code: "route_condition", status: "precondition" })

export const company_leave__Record = Norn.object(company_leave__domain, {
  name: "Record",
  implements: ["core.Process"],
  properties: {
    id: T.text({ maxBytes: 120 }),
    code: T.text({ maxBytes: 120 }),
    label: T.text({ maxBytes: 120 }),
    reference: T.text({ maxBytes: 120 }),
    name: T.text({ maxBytes: 120 }),
    start_date: T.date(),
    end_date: T.date(),
    days: T.int({ lo: -1000000000, hi: 1000000000 }),
    stage: T.text({ maxBytes: 24 }),
    revision: T.int({ lo: 1, hi: 2000000000 }),
    created_by: T.text({ maxBytes: 256 }),
    updated_by: T.text({ maxBytes: 256 }),
    updated_at: T.instant(),
  },
  unique: [["reference"]],
  invariants: { known_stage: row => (row.stage === "draft") || (row.stage === "pending") || (row.stage === "approved") || (row.stage === "declined"), require_name: row => E.gt(E.len(E.trim(row.name)), 0) },
})

export const company_leave__StepEvent = Norn.object(company_leave__domain, {
  name: "StepEvent",
  implements: ["core.Process"],
  properties: {
    record_ref: T.text({ maxBytes: 120 }),
    revision: T.int({ lo: 1, hi: 2000000000 }),
    step_key: T.text({ maxBytes: 24 }),
    step_label: T.text({ maxBytes: 120 }),
    from_stage: T.text({ maxBytes: 24 }),
    to_stage: T.text({ maxBytes: 24 }),
    actor_id: T.text({ maxBytes: 256 }),
    occurred_at: T.instant(),
  },
  links: { record: T.link(company_leave__Record, "one") },
  unique: [["record_ref", "revision"]],
})

export const company_leave__create = Norn.action(company_leave__domain, {
  id: "create",
  access: "company_leave.permissions",
  produces: { record: company_leave__Record, event: company_leave__StepEvent },
  input: { reference: T.text({ maxBytes: 120 }), name: T.text({ maxBytes: 120 }), start_date: T.date(), end_date: T.date(), days: T.int({ lo: -1000000000, hi: 1000000000 }) },
  refusal: [company_leave__MissingField, company_leave__PositiveRule, company_leave__Within_yearRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reference)), 0), company_leave__MissingField),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.name)), 0), company_leave__MissingField),
      Norn.refuseIf((true) && (!((ctx.input.days > 0))), company_leave__PositiveRule),
      Norn.refuseIf((true) && (!((ctx.input.days <= 365))), company_leave__Within_yearRule)],
    write: { record: {
      id: ctx.input.reference, code: ctx.input.reference, label: ctx.input.name, reference: ctx.input.reference,
      name: ctx.input.name,
      start_date: ctx.input.start_date,
      end_date: ctx.input.end_date,
      days: ctx.input.days,
      stage: "draft", revision: 1,
      created_by: ctx.actor.id, updated_by: ctx.actor.id, updated_at: ctx.now,
    }, event: {
      record: ctx.input.reference, record_ref: ctx.input.reference,
      revision: 1, step_key: "create", step_label: "Created",
      from_stage: "", to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now,
    } },
  }),
})

export const company_leave__edit = Norn.action(company_leave__domain, {
  id: "edit",
  access: "company_leave.permissions",
  pins: { record: company_leave__Record },
  produces: { event: company_leave__StepEvent },
  input: { previous: T.int({ lo: 1, hi: 2000000000 }), name: T.text({ maxBytes: 120 }), start_date: T.date(), end_date: T.date(), days: T.int({ lo: -1000000000, hi: 1000000000 }) },
  refusal: [company_leave__StaleRevision, company_leave__EditLocked, company_leave__RevisionExhausted, company_leave__MissingField, company_leave__PositiveRule, company_leave__Within_yearRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, company_leave__StaleRevision),
      Norn.refuseIf(ctx.record.stage !== "draft", company_leave__EditLocked),
      Norn.refuseIf(ctx.record.revision >= 2000000000, company_leave__RevisionExhausted),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.name)), 0), company_leave__MissingField),
      Norn.refuseIf((true) && (!((ctx.input.days > 0))), company_leave__PositiveRule),
      Norn.refuseIf((true) && (!((ctx.input.days <= 365))), company_leave__Within_yearRule)],
    write: { record: { name: ctx.input.name, start_date: ctx.input.start_date, end_date: ctx.input.end_date, days: ctx.input.days, label: ctx.input.name, revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }, event: {
      record: ctx.record, record_ref: ctx.record.reference,
      revision: ctx.record.revision + 1, step_key: "edit", step_label: "Edited",
      from_stage: ctx.record.stage, to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now,
    } },
  }),
})

export const company_leave__submit = Norn.action(company_leave__domain, {
  id: "submit",
  access: "company_leave.permissions",
  pins: { record: company_leave__Record },
  produces: { event: company_leave__StepEvent },
  input: { previous: T.int({ lo: 1, hi: 2000000000 }) },
  refusal: [company_leave__StaleRevision, company_leave__WrongStage, company_leave__RevisionExhausted, company_leave__PositiveRule, company_leave__Within_yearRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, company_leave__StaleRevision),
      Norn.refuseIf(ctx.record.stage !== "draft", company_leave__WrongStage),
      Norn.refuseIf(ctx.record.revision >= 2000000000, company_leave__RevisionExhausted),
      Norn.refuseIf((true) && (!((ctx.record.days > 0))), company_leave__PositiveRule),
      Norn.refuseIf((true) && (!((ctx.record.days <= 365))), company_leave__Within_yearRule)],
    write: { record: { stage: "pending", revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }, event: {
      record: ctx.record, record_ref: ctx.record.reference,
      revision: ctx.record.revision + 1, step_key: "submit", step_label: "Submit for review",
      from_stage: ctx.record.stage, to_stage: "pending", actor_id: ctx.actor.id, occurred_at: ctx.now,
    } },
  }),
})

export const company_leave__approve = Norn.action(company_leave__domain, {
  id: "approve",
  access: "company_leave.permissions",
  pins: { record: company_leave__Record },
  produces: { event: company_leave__StepEvent },
  input: { previous: T.int({ lo: 1, hi: 2000000000 }) },
  refusal: [company_leave__StaleRevision, company_leave__WrongStage, company_leave__RevisionExhausted, company_leave__IndependentStep, company_leave__PositiveRule, company_leave__Within_yearRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, company_leave__StaleRevision),
      Norn.refuseIf(ctx.record.stage !== "pending", company_leave__WrongStage),
      Norn.refuseIf(ctx.record.revision >= 2000000000, company_leave__RevisionExhausted),
      Norn.refuseIf(E.or(ctx.actor.id === ctx.record.created_by, ctx.actor.id === ctx.record.updated_by), company_leave__IndependentStep),
      Norn.refuseIf((true) && (!((ctx.record.days > 0))), company_leave__PositiveRule),
      Norn.refuseIf((true) && (!((ctx.record.days <= 365))), company_leave__Within_yearRule)],
    write: { record: { stage: "approved", revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }, event: {
      record: ctx.record, record_ref: ctx.record.reference,
      revision: ctx.record.revision + 1, step_key: "approve", step_label: "Approve",
      from_stage: ctx.record.stage, to_stage: "approved", actor_id: ctx.actor.id, occurred_at: ctx.now,
    } },
  }),
})

export const company_leave__decline = Norn.action(company_leave__domain, {
  id: "decline",
  access: "company_leave.permissions",
  pins: { record: company_leave__Record },
  produces: { event: company_leave__StepEvent },
  input: { previous: T.int({ lo: 1, hi: 2000000000 }) },
  refusal: [company_leave__StaleRevision, company_leave__WrongStage, company_leave__RevisionExhausted, company_leave__IndependentStep, company_leave__PositiveRule, company_leave__Within_yearRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, company_leave__StaleRevision),
      Norn.refuseIf(ctx.record.stage !== "pending", company_leave__WrongStage),
      Norn.refuseIf(ctx.record.revision >= 2000000000, company_leave__RevisionExhausted),
      Norn.refuseIf(E.or(ctx.actor.id === ctx.record.created_by, ctx.actor.id === ctx.record.updated_by), company_leave__IndependentStep),
      Norn.refuseIf((true) && (!((ctx.record.days > 0))), company_leave__PositiveRule),
      Norn.refuseIf((true) && (!((ctx.record.days <= 365))), company_leave__Within_yearRule)],
    write: { record: { stage: "declined", revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }, event: {
      record: ctx.record, record_ref: ctx.record.reference,
      revision: ctx.record.revision + 1, step_key: "decline", step_label: "Decline",
      from_stage: ctx.record.stage, to_stage: "declined", actor_id: ctx.actor.id, occurred_at: ctx.now,
    } },
  }),
})

export const company_leave__withdraw = Norn.action(company_leave__domain, {
  id: "withdraw",
  access: "company_leave.permissions",
  pins: { record: company_leave__Record },
  produces: { event: company_leave__StepEvent },
  input: { previous: T.int({ lo: 1, hi: 2000000000 }) },
  refusal: [company_leave__StaleRevision, company_leave__WrongStage, company_leave__RevisionExhausted, company_leave__PositiveRule, company_leave__Within_yearRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.revision !== ctx.input.previous, company_leave__StaleRevision),
      Norn.refuseIf(ctx.record.stage !== "pending", company_leave__WrongStage),
      Norn.refuseIf(ctx.record.revision >= 2000000000, company_leave__RevisionExhausted),
      Norn.refuseIf((true) && (!((ctx.record.days > 0))), company_leave__PositiveRule),
      Norn.refuseIf((true) && (!((ctx.record.days <= 365))), company_leave__Within_yearRule)],
    write: { record: { stage: "draft", revision: ctx.record.revision + 1, updated_by: ctx.actor.id, updated_at: ctx.now }, event: {
      record: ctx.record, record_ref: ctx.record.reference,
      revision: ctx.record.revision + 1, step_key: "withdraw", step_label: "Withdraw",
      from_stage: ctx.record.stage, to_stage: "draft", actor_id: ctx.actor.id, occurred_at: ctx.now,
    } },
  }),
})

export const company_leave__permissions = Norn.access(company_leave__domain, {
  id: "permissions",
  grants: {
    "company_leave_editor": [company_leave__create, company_leave__edit, company_leave__submit, company_leave__withdraw],
    "company_leave_reviewer": [company_leave__approve, company_leave__decline],
  },
})
