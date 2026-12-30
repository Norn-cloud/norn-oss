import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Name } from "./base.ts"
import { Account, Period } from "./books.ts"
import { Party } from "./parties.ts"

const Note = T.text({ maxBytes: 480 })
const Expected = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})

export const Request = Norn.object(business, {
  name: "Request",
  implements: ["core.Process"],
  properties: {
    code: Code,
    kind: T.enum(["question", "complaint", "repair", "need", "sale_chance", "change"]),
    title: Name,
    details: T.text({ maxBytes: 2000 }),
    party_code: Key,
    item_code: Key,
    quantity: T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" }),
    needed_by: T.option(T.date()),
    expected_amount: Expected,
    currency_code: T.currency(),
    chance_bps: T.int({ lo: 0, hi: 10000 }),
    assigned_to: Key,
    phase: T.enum(["open", "answered", "resolved", "dropped"]),
    resolved_by: Key,
    outcome: Note,
    opened_by: Actor,
    opened_at: T.instant(),
    closed_at: T.option(T.instant()),
  },
  links: { party: T.link(Party, "one") },
  unique: [["code"]],
})

export const RequestClosed = Norn.refusal(business, { code: "request_closed", status: "conflict", message: "This request is already closed." })
export const openRequest = Norn.action(business, {
  id: "open_request",
  pins: { party: Party },
  produces: { request: Request },
  input: {
    code: Key, kind: Request.properties.kind, title: Name, details: Request.properties.details, item_code: Key, quantity: Request.properties.quantity, needed_by: T.option(T.date()),
    expected_amount: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), currency: T.currency(), chance_bps: Request.properties.chance_bps, assigned_to: Key,
  },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.title)) === 0, MissingValue), Norn.refuseIf(!ctx.party.active, Inactive)],
    write: { request: {
      party: ctx.party, code: ctx.input.code, kind: ctx.input.kind, title: ctx.input.title, details: ctx.input.details, party_code: ctx.party.code, item_code: ctx.input.item_code, quantity: ctx.input.quantity,
      needed_by: ctx.input.needed_by, expected_amount: ctx.input.expected_amount, currency_code: ctx.input.currency, chance_bps: ctx.input.chance_bps, assigned_to: ctx.input.assigned_to, phase: "open",
      resolved_by: "", outcome: "", opened_by: ctx.actor.id, opened_at: ctx.now, closed_at: null,
    } },
  }),
})
export const answerRequest = Norn.action(business, {
  id: "answer_request",
  pins: { request: Request },
  input: { outcome: Note, chance_bps: Request.properties.chance_bps, assigned_to: Key },
  refusal: [MissingValue, RequestClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.outcome)) === 0, MissingValue), Norn.refuseIf(ctx.request.phase === "resolved" || ctx.request.phase === "dropped", RequestClosed)],
    write: { request: { phase: "answered", outcome: ctx.input.outcome, chance_bps: ctx.input.chance_bps, assigned_to: ctx.input.assigned_to } },
  }),
})
export const resolveRequest = Norn.action(business, {
  id: "resolve_request",
  pins: { request: Request },
  input: { resolved_by: Key, outcome: Note },
  refusal: [MissingValue, RequestClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.outcome)) === 0 || (ctx.request.kind === "need" && ctx.input.resolved_by === ""), MissingValue), Norn.refuseIf(ctx.request.phase === "resolved" || ctx.request.phase === "dropped", RequestClosed)],
    write: { request: { phase: "resolved", resolved_by: ctx.input.resolved_by, outcome: ctx.input.outcome, closed_at: ctx.now } },
  }),
})
export const dropRequest = Norn.action(business, {
  id: "drop_request",
  pins: { request: Request },
  input: { outcome: Note },
  refusal: [MissingValue, RequestClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.outcome)) === 0, MissingValue), Norn.refuseIf(ctx.request.phase === "resolved" || ctx.request.phase === "dropped", RequestClosed)],
    write: { request: { phase: "dropped", outcome: ctx.input.outcome, closed_at: ctx.now } },
  }),
})

export const Work = Norn.object(business, {
  name: "Work",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.Request", reason: "Something the business plans to do, not something it was asked." }],
  properties: {
    code: Code,
    title: Name,
    parent_code: Key,
    owner_code: Key,
    assigned_to: Key,
    order_code: Key,
    starts_on: T.date(),
    due_on: T.date(),
    planned_minutes: T.int({ lo: 0, hi: 100000000 }),
    phase: T.enum(["planned", "started", "done", "dropped"]),
    open_parts: T.int({ lo: 0, hi: 100000 }),
    closed_at: T.option(T.instant()),
    outcome: Note,
    planned_by: Actor,
  },
  links: { owner: T.link(Party, "one"), parent: T.link("business.Work", "optional") },
  unique: [["code"]],
  invariants: { starts_before_due: row => row.starts_on <= row.due_on },
})
export const WorkClosed = Norn.refusal(business, { code: "work_closed", status: "conflict", message: "This work is already done or dropped." })
export const OutsideParent = Norn.refusal(business, { code: "outside_parent", status: "precondition", message: "A part starts and ends within the work it belongs to." })
export const PartsOpen = Norn.refusal(business, { code: "parts_open", status: "precondition", message: "Some parts of this work are still open." })
export const HasParent = Norn.refusal(business, { code: "has_parent", status: "precondition", message: "Close a part together with the work it belongs to." })

export const planWork = Norn.action(business, {
  id: "plan_work",
  pins: { owner: Party },
  produces: { work: Work },
  input: { code: Key, title: Name, assigned_to: Key, order_code: Key, starts_on: T.date(), due_on: T.date(), planned_minutes: Work.properties.planned_minutes },
  refusal: [MissingValue],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.title)) === 0 || !ctx.owner.active || ctx.input.due_on < ctx.input.starts_on, MissingValue)],
    write: { work: {
      owner: ctx.owner, code: ctx.input.code, title: ctx.input.title, parent_code: "", owner_code: ctx.owner.code, assigned_to: ctx.input.assigned_to, order_code: ctx.input.order_code,
      starts_on: ctx.input.starts_on, due_on: ctx.input.due_on, planned_minutes: ctx.input.planned_minutes, phase: "planned", open_parts: 0, closed_at: null, outcome: "", planned_by: ctx.actor.id,
    } },
  }),
})
export const planPart = Norn.action(business, {
  id: "plan_part",
  pins: { parent: Work, owner: Party },
  produces: { work: Work },
  input: { code: Key, title: Name, assigned_to: Key, starts_on: T.date(), due_on: T.date(), planned_minutes: Work.properties.planned_minutes },
  refusal: [MissingValue, WorkClosed, OutsideParent],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.title)) === 0 || ctx.owner.code !== ctx.parent.owner_code || ctx.input.due_on < ctx.input.starts_on, MissingValue),
      Norn.refuseIf(ctx.parent.phase === "done" || ctx.parent.phase === "dropped" || ctx.parent.open_parts >= 100000, WorkClosed),
      Norn.refuseIf(ctx.input.starts_on < ctx.parent.starts_on || ctx.input.due_on > ctx.parent.due_on, OutsideParent),
    ],
    write: {
      parent: { open_parts: E.min(ctx.parent.open_parts + 1, 100000) },
      work: {
        owner: ctx.owner, parent: ctx.parent, code: ctx.input.code, title: ctx.input.title, parent_code: ctx.parent.code, owner_code: ctx.owner.code, assigned_to: ctx.input.assigned_to, order_code: ctx.parent.order_code,
        starts_on: ctx.input.starts_on, due_on: ctx.input.due_on, planned_minutes: ctx.input.planned_minutes, phase: "planned", open_parts: 0, closed_at: null, outcome: "", planned_by: ctx.actor.id,
      },
    },
  }),
})
export const startWork = Norn.action(business, {
  id: "start_work",
  pins: { work: Work },
  refusal: [WorkClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.work.phase !== "planned", WorkClosed)],
    write: { work: { phase: "started" } },
  }),
})
export const closeWork = Norn.action(business, {
  id: "close_work",
  pins: { work: Work },
  input: { done: T.bool(), outcome: Note },
  refusal: [MissingValue, WorkClosed, HasParent, PartsOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.input.done && E.len(E.trim(ctx.input.outcome)) === 0, MissingValue),
      Norn.refuseIf(ctx.work.phase === "done" || ctx.work.phase === "dropped", WorkClosed),
      Norn.refuseIf(ctx.work.parent_code !== "", HasParent),
      Norn.refuseIf(ctx.work.open_parts > 0, PartsOpen),
    ],
    write: { work: { phase: E.if(ctx.input.done, "done", "dropped"), outcome: ctx.input.outcome, closed_at: ctx.now } },
  }),
})
export const closePart = Norn.action(business, {
  id: "close_part",
  pins: { work: Work, parent: Work },
  input: { done: T.bool(), outcome: Note },
  refusal: [MissingValue, WorkClosed, HasParent, PartsOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.input.done && E.len(E.trim(ctx.input.outcome)) === 0, MissingValue),
      Norn.refuseIf(ctx.work.phase === "done" || ctx.work.phase === "dropped", WorkClosed),
      Norn.refuseIf(ctx.work.parent_code !== ctx.parent.code, HasParent),
      Norn.refuseIf(ctx.work.open_parts > 0, PartsOpen),
    ],
    write: {
      work: { phase: E.if(ctx.input.done, "done", "dropped"), outcome: ctx.input.outcome, closed_at: ctx.now },
      parent: { open_parts: E.max(ctx.parent.open_parts - 1, 0) },
    },
  }),
})
export const moveWork = Norn.action(business, {
  id: "move_work",
  pins: { work: Work },
  input: { starts_on: T.date(), due_on: T.date(), assigned_to: Key },
  refusal: [WorkClosed, PartsOpen, HasParent, MissingValue],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.input.due_on < ctx.input.starts_on, MissingValue),
      Norn.refuseIf(ctx.work.phase === "done" || ctx.work.phase === "dropped", WorkClosed),
      Norn.refuseIf(ctx.work.parent_code !== "", HasParent),
      Norn.refuseIf(ctx.work.open_parts > 0 && (ctx.input.starts_on > ctx.work.starts_on || ctx.input.due_on < ctx.work.due_on), PartsOpen),
    ],
    write: { work: { starts_on: ctx.input.starts_on, due_on: ctx.input.due_on, assigned_to: ctx.input.assigned_to } },
  }),
})

export const movePart = Norn.action(business, {
  id: "move_part",
  pins: { work: Work, parent: Work },
  input: { starts_on: T.date(), due_on: T.date(), assigned_to: Key },
  refusal: [WorkClosed, PartsOpen, HasParent, OutsideParent, MissingValue],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.input.due_on < ctx.input.starts_on, MissingValue),
      Norn.refuseIf(ctx.work.phase === "done" || ctx.work.phase === "dropped", WorkClosed),
      Norn.refuseIf(ctx.work.parent_code !== ctx.parent.code, HasParent),
      Norn.refuseIf(ctx.input.starts_on < ctx.parent.starts_on || ctx.input.due_on > ctx.parent.due_on, OutsideParent),
      Norn.refuseIf(ctx.work.open_parts > 0 && (ctx.input.starts_on > ctx.work.starts_on || ctx.input.due_on < ctx.work.due_on), PartsOpen),
    ],
    write: { work: { starts_on: ctx.input.starts_on, due_on: ctx.input.due_on, assigned_to: ctx.input.assigned_to } },
  }),
})

export const Budget = Norn.object(business, {
  name: "Budget",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    owner_code: Key,
    account_code: Key,
    period_code: Key,
    kind: T.enum(["plan", "forecast"]),
    amount: Expected,
    currency_code: T.currency(),
    replaces: Key,
    closed_code: Key,
    proposed_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { account: T.link(Account, "one"), period: T.link(Period, "one") },
  unique: [["code"], ["owner_code", "account_code", "period_code", "kind", "closed_code"]],
  lifecycle: { states: ["proposed", "in_use", "replaced", "rejected"], initial: "proposed", endings: { replaced: "completed", rejected: "cancelled" } },
})
export const BudgetDecided = Norn.refusal(business, { code: "budget_decided", status: "conflict", message: "This budget is not in a state that allows this." })
export const BudgetMismatch = Norn.refusal(business, { code: "budget_mismatch", status: "precondition", message: "The account, period and currency must belong to the same company." })
export const proposeBudget = Norn.action(business, {
  id: "propose_budget",
  pins: { account: Account, period: Period },
  produces: { budget: Budget },
  input: { code: Key, label: Name, kind: Budget.properties.kind, amount: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), replaces: Key },
  refusal: [MissingValue, BudgetMismatch],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.label)) === 0, MissingValue), Norn.refuseIf(!ctx.account.active || ctx.period.closed || ctx.account.owner.code !== ctx.period.owner_code, BudgetMismatch)],
    write: { budget: {
      account: ctx.account, period: ctx.period, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, owner_code: ctx.period.owner_code, account_code: ctx.account.resource_code, period_code: ctx.period.code,
      kind: ctx.input.kind, amount: ctx.input.amount, currency_code: ctx.account.currency_code, replaces: ctx.input.replaces, closed_code: ctx.input.code, proposed_by: ctx.actor.id, approved_by: null, status: "proposed",
    } },
  }),
})
export const approveBudget = Norn.action(business, {
  id: "approve_budget",
  pins: { budget: Budget, period: Period },
  refusal: [BudgetDecided, BudgetMismatch],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.budget.status !== "proposed", BudgetDecided), Norn.refuseIf(ctx.period.code !== ctx.budget.period_code || ctx.period.closed, BudgetMismatch)],
    write: { budget: { status: "in_use", closed_code: "", approved_by: ctx.actor.id } },
  }),
})
export const endBudget = Norn.action(business, {
  id: "end_budget",
  pins: { budget: Budget },
  refusal: [BudgetDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.budget.status !== "in_use", BudgetDecided)],
    write: { budget: { status: "replaced", closed_code: ctx.budget.code } },
  }),
})
export const rejectBudget = Norn.action(business, {
  id: "reject_budget",
  pins: { budget: Budget },
  refusal: [BudgetDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.budget.status !== "proposed", BudgetDecided)],
    write: { budget: { status: "rejected" } },
  }),
})

export const Reading = Norn.object(business, {
  name: "Reading",
  implements: ["data.Observation"],
  properties: {
    observation_id: Key,
    source_system: Key,
    source_record: Key,
    occurred_at: T.named("core.time.instant", T.instant()),
    observed_at: T.named("core.time.instant", T.instant()),
    observable_property: Key,
    payload_digest: Key,
    subject_kind: T.enum(["item", "stock", "equipment", "place", "party", "work"]),
    subject_code: Key,
    value: T.decimal({ scale: 6, lo: "-1000000000.000000", hi: "1000000000.000000" }),
    unit_code: T.text({ maxBytes: 32 }),
    recorded_by: Actor,
  },
  unique: [["source_system", "source_record"]],
})
export const recordReading = Norn.action(business, {
  id: "record_reading",
  produces: { reading: Reading },
  input: {
    source_system: Key, source_record: Key, digest: Key, occurred_at: T.instant(), measure: Key, subject_kind: Reading.properties.subject_kind, subject_code: Key, value: Reading.properties.value, unit_code: Reading.properties.unit_code,
  },
  refusal: [MissingValue],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.source_system)) === 0 || E.len(E.trim(ctx.input.source_record)) === 0 || E.len(E.trim(ctx.input.digest)) === 0 || E.len(E.trim(ctx.input.measure)) === 0 ||
      E.len(E.trim(ctx.input.subject_code)) === 0 || ctx.input.occurred_at > ctx.now, MissingValue)],
    write: { reading: {
      observation_id: ctx.input.source_record, source_system: ctx.input.source_system, source_record: ctx.input.source_record, occurred_at: ctx.input.occurred_at, observed_at: ctx.now, observable_property: ctx.input.measure,
      payload_digest: ctx.input.digest, subject_kind: ctx.input.subject_kind, subject_code: ctx.input.subject_code, value: ctx.input.value, unit_code: ctx.input.unit_code, recorded_by: ctx.actor.id,
    } },
  }),
})
