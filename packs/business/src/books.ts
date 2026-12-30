import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, Label, MissingValue, Moment, Name, Quantity, Unit, Valuation } from "./base.ts"
import { CashAccount, Payment, TillShift } from "./cash.ts"
import { Allocation, Invoice, InvoiceLine, InvoiceTax, TaxRate } from "./invoices.ts"
import { Party } from "./parties.ts"
import { Conversion, Movement } from "./stock.ts"

const nil = E.dec("0.000000")
const Signed = T.named("core.money_amount", T.decimal({ scale: 6, lo: "-100000000000.000000", hi: "100000000000.000000", additivity: { kind: "additive" } }))
const Balance = T.decimal({
  scale: 6, lo: "-1000000000000.000000", hi: "1000000000000.000000",
  currencySource: { property: "currency_code" }, additivity: { kind: "semi_additive" },
})
const Size = T.named("core.quantity", T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000000.000000" }))
export const Posted = T.decimal({ scale: 6, lo: "0.000001", hi: "100000000000.000000" })
const Stated = T.decimal({ scale: 6, lo: "0.000000", hi: "100000000000.000000" })
const BookCurrency = T.named("core.code", T.currency())
const highest = E.dec("1000000000000.000000")
const lowest = E.dec("-1000000000000.000000")

export const Account = Norn.object(business, {
  name: "Account",
  implements: ["core.Resource"],
  properties: {
    resource_code: Code,
    display_name: Label,
    class: T.enum(["asset", "contra_asset", "liability", "equity", "income", "contra_income", "cost_of_sales", "expense"]),
    quantity: Size,
    balance: Balance,
    unit: T.option(Unit),
    currency: T.option(BookCurrency),
    currency_code: T.currency(),
    valuation_method: Valuation,
    active: T.bool(),
  },
  links: { owner: T.link(Party, "one") },
  unique: [["resource_code"]],
})

export const Event = T.enum([
  "goods_purchased", "goods_sold", "goods_returned_by_customer", "goods_returned_to_supplier", "goods_brought_in", "goods_found", "goods_lost", "materials_used", "goods_made", "production_scrapped", "production_work", "conversion_work",
  "invoice_sent", "invoice_received", "tax_on_sale", "tax_on_purchase",
  "money_in", "money_out", "money_sent", "money_received", "refund_in", "refund_out", "money_in_used", "money_out_used", "refund_in_used", "refund_out_used",
  "credit_refunded_to_us", "credit_refunded_by_us", "till_over", "till_short", "bank_fee", "card_unused",
  "money_lent", "money_borrowed", "loan_returned_to_us", "loan_returned_by_us", "debt_forgiven_by_us", "debt_forgiven_to_us", "pay_earned", "pay_tax", "pay_insurance", "pay_other_withheld", "employer_insurance", "advance_taken_back", "wages_paid",
  "equipment_worn", "equipment_written_down", "equipment_disposed", "adjusted",
])

export const PostingRule = Norn.object(business, {
  name: "PostingRule",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    owner_code: Key,
    event: Event,
    applies_to: Key,
    active: T.bool(),
    closed_code: Key,
    proposed_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { owner: T.link(Party, "one"), debit: T.link(Account, "one"), credit: T.link(Account, "one") },
  unique: [["code"], ["owner_code", "event", "applies_to", "closed_code"]],
  lifecycle: { states: ["proposed", "in_use", "retired"], initial: "proposed", endings: { retired: "completed" } },
})

export const Period = Norn.object(business, {
  name: "Period",
  implements: ["core.TimeInterval"],
  properties: {
    code: Code,
    owner_code: Key,
    previous_code: Key,
    starts_at: T.named("core.time.instant", T.instant()),
    ends_at: T.named("core.time.instant", T.instant()),
    first_day: T.date(),
    last_day: T.date(),
    timezone: T.option(T.named("core.time.iana_timezone", T.text({ maxBytes: 64 }))),
    closed: T.bool(),
    next_closed: T.bool(),
    pay_open: T.int({ lo: 0, hi: 1000000 }),
    closed_by: T.option(Actor),
    reopened_because: T.text({ maxBytes: 240 }),
  },
  links: { owner: T.link(Party, "one") },
  unique: [["code"], ["owner_code", "first_day"], ["owner_code", "previous_code"]],
  invariants: {
    days_in_order: row => row.first_day <= row.last_day,
    next_needs_this: row => !row.next_closed || row.closed,
  },
})

export const EntryLine = Norn.object(business, {
  name: "EntryLine",
  implements: ["core.ValuedLedgerEffect"],
  properties: {
    row_id: Key,
    position: T.int({ lo: 1, hi: 20 }),
    account_code: Code,
    amount: Signed,
    currency: BookCurrency,
  },
  links: { event: T.link("business.Entry", "one") },
})

export const Entry = Norn.object(business, {
  name: "Entry",
  implements: ["core.ValuedEvent", "core.ReversibleEvent"],
  ownedRows: { effects: { of: EntryLine, max: 20 } },
  properties: {
    code: Code,
    owner_code: Key,
    source_kind: T.enum(["movement", "invoice_line", "invoice_tax", "payment", "allocation", "release", "adjustment"]),
    source_code: Key,
    event_kind: Event,
    rule_code: Key,
    period_code: Key,
    action: T.enum(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    occurred_at: Moment,
    quantity: Size,
    unit: T.option(Unit),
    currency: T.option(BookCurrency),
    valuation_currency: BookCurrency,
    is_reversal: T.bool(),
    reversed: T.bool(),
    recorded_by: Actor,
  },
  links: {
    provider: T.link(Party, "one"), receiver: T.link(Party, "one"), resource: T.link(Account, "one"),
    period: T.link(Period, "one"), reverses: T.link("business.Entry", "optional"),
  },
  unique: [["code"], ["owner_code", "source_kind", "source_code", "event_kind"]],
})

export const PeriodClosed = Norn.refusal(business, { code: "period_closed", status: "conflict", message: "This period is closed, or the date is outside it." })
export const PeriodOrder = Norn.refusal(business, { code: "period_order", status: "conflict", message: "Periods close in order and reopen in reverse order, and only after they have ended." })
export const RuleNotUsable = Norn.refusal(business, { code: "rule_not_usable", status: "conflict", message: "This posting rule is not in use, or does not fit what happened." })
export const AccountsMismatch = Norn.refusal(business, { code: "accounts_mismatch", status: "precondition", message: "These accounts do not belong to this organization and currency." })
export const AccountFull = Norn.refusal(business, { code: "account_full", status: "precondition", message: "This is more than one account can hold." })
export const LinesUnbalanced = Norn.refusal(business, { code: "lines_unbalanced", status: "invalid", message: "The lines do not match what happened." })
export const OwnRule = Norn.refusal(business, { code: "own_rule", status: "permission", message: "Someone else has to approve or retire the posting rule you proposed." })
export const NotReversible = Norn.refusal(business, { code: "not_reversible", status: "conflict", message: "This entry was already reversed, or belongs to something else." })

export const openAccount = Norn.action(business, {
  id: "open_account",
  pins: { owner: Party },
  produces: { account: Account },
  input: { code: Key, display_name: Name, class: Account.properties.class, currency: T.currency() },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.display_name)), 0)), MissingValue),
      Norn.refuseIf(!ctx.owner.active, Inactive),
    ],
    write: { owner: { keeps_ledger: true }, account: {
      owner: ctx.owner, resource_code: ctx.input.code, display_name: ctx.input.display_name, class: ctx.input.class, quantity: nil, balance: nil, unit: null,
      currency: ctx.input.currency, currency_code: ctx.input.currency, valuation_method: null, active: true,
    } },
  }),
})

export const AccountInUse = Norn.refusal(business, { code: "account_in_use", status: "precondition", message: "Only an empty account that is still open can be closed." })
export const closeAccount = Norn.action(business, {
  id: "close_account",
  pins: { account: Account },
  refusal: [AccountInUse],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.account.active || ctx.account.balance !== nil, AccountInUse)],
    write: { account: { active: false } },
  }),
})

export const proposeRule = Norn.action(business, {
  id: "propose_rule",
  pins: { owner: Party, debit: Account, credit: Account },
  produces: { rule: PostingRule },
  input: { code: Key, label: T.text({ maxBytes: 160 }), event: Event, applies_to: Key },
  refusal: [MissingValue, Inactive, AccountsMismatch],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.label)), 0)), MissingValue),
      Norn.refuseIf(!ctx.owner.active || !ctx.debit.active || !ctx.credit.active, Inactive),
      Norn.refuseIf(ctx.debit.owner.code !== ctx.owner.code || ctx.credit.owner.code !== ctx.owner.code || !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.credit.currency_code ||
        ctx.debit.resource_code === ctx.credit.resource_code, AccountsMismatch),
    ],
    write: { rule: {
      id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, owner_code: ctx.owner.code, event: ctx.input.event, applies_to: ctx.input.applies_to,
      active: false, closed_code: ctx.input.code, proposed_by: ctx.actor.id, approved_by: null, status: "proposed", owner: ctx.owner, debit: ctx.debit, credit: ctx.credit,
    } },
  }),
})

export const approveRule = Norn.action(business, {
  id: "approve_rule",
  pins: { rule: PostingRule },
  refusal: [RuleNotUsable, OwnRule],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.rule.status !== "proposed", RuleNotUsable),
      Norn.refuseIf(ctx.rule.proposed_by === ctx.actor.id, OwnRule),
    ],
    write: { rule: { status: "in_use", active: true, closed_code: "", approved_by: ctx.actor.id } },
  }),
})

export const retireRule = Norn.action(business, {
  id: "retire_rule",
  pins: { rule: PostingRule },
  refusal: [RuleNotUsable, OwnRule],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.rule.status !== "in_use" && ctx.rule.status !== "proposed", RuleNotUsable), Norn.refuseIf(ctx.rule.proposed_by === ctx.actor.id, OwnRule)],
    write: { rule: { status: "retired", active: false, closed_code: ctx.rule.code } },
  }),
})

const periodInput = {
  code: Key, starts_at: T.instant(), ends_at: T.instant(), first_day: T.date(), last_day: T.date(), timezone: T.text({ maxBytes: 64 }),
}

export const openFirstPeriod = Norn.action(business, {
  id: "open_first_period",
  pins: { owner: Party },
  produces: { period: Period },
  input: periodInput,
  refusal: [MissingValue, PeriodOrder],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.owner.active || E.eq(E.len(E.trim(ctx.input.code)), 0), MissingValue),
      Norn.refuseIf(ctx.input.starts_at >= ctx.input.ends_at || ctx.input.first_day > ctx.input.last_day, PeriodOrder),
    ],
    write: { owner: { keeps_books: true }, period: {
      code: ctx.input.code, owner_code: ctx.owner.code, previous_code: "", starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at,
      first_day: ctx.input.first_day, last_day: ctx.input.last_day, timezone: ctx.input.timezone, closed: false, next_closed: false, pay_open: 0, closed_by: null,
      reopened_because: "", owner: ctx.owner,
    } },
  }),
})

export const openNextPeriod = Norn.action(business, {
  id: "open_next_period",
  pins: { previous: Period, owner: Party },
  produces: { period: Period },
  input: { code: Key, ends_at: T.instant(), first_day: T.date(), last_day: T.date() },
  refusal: [MissingValue, PeriodOrder],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.owner.active || ctx.owner.code !== ctx.previous.owner_code || E.eq(E.len(E.trim(ctx.input.code)), 0), MissingValue),
      Norn.refuseIf(ctx.previous.ends_at >= ctx.input.ends_at || E.addDays(ctx.previous.last_day, 1) !== ctx.input.first_day || ctx.input.first_day > ctx.input.last_day, PeriodOrder),
    ],
    write: { period: {
      code: ctx.input.code, owner_code: ctx.owner.code, previous_code: ctx.previous.code, starts_at: ctx.previous.ends_at, ends_at: ctx.input.ends_at,
      first_day: ctx.input.first_day, last_day: ctx.input.last_day, timezone: ctx.previous.timezone, closed: false, next_closed: false, pay_open: 0, closed_by: null,
      reopened_because: "", owner: ctx.owner,
    } },
  }),
})

export const PayNotStated = Norn.refusal(business, { code: "pay_not_stated", status: "conflict", message: "A pay run of this period is approved, but its gross pay is not stated for the books yet." })

export const closeFirstPeriod = Norn.action(business, {
  id: "close_first_period",
  pins: { period: Period },
  refusal: [PeriodClosed, PeriodOrder, PayNotStated],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.period.closed, PeriodClosed),
      Norn.refuseIf(ctx.period.pay_open > 0, PayNotStated),
      Norn.refuseIf(ctx.period.previous_code !== "" || ctx.period.ends_at > ctx.now, PeriodOrder),
    ],
    write: { period: { closed: true, closed_by: ctx.actor.id } },
  }),
})

export const closeNextPeriod = Norn.action(business, {
  id: "close_next_period",
  pins: { period: Period, previous: Period },
  refusal: [PeriodClosed, PeriodOrder, PayNotStated],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.period.closed, PeriodClosed),
      Norn.refuseIf(ctx.period.pay_open > 0, PayNotStated),
      Norn.refuseIf(ctx.period.previous_code !== ctx.previous.code || ctx.period.owner_code !== ctx.previous.owner_code || !ctx.previous.closed ||
        ctx.period.ends_at > ctx.now, PeriodOrder),
    ],
    write: { period: { closed: true, closed_by: ctx.actor.id }, previous: { next_closed: true } },
  }),
})

export const BookValue = Norn.object(business, {
  name: "BookValue",
  implements: ["data.Observation"],
  properties: {
    observation_id: Key,
    source_system: Key,
    source_record: Key,
    occurred_at: T.named("core.time.instant", T.instant()),
    observed_at: T.named("core.time.instant", T.instant()),
    observable_property: Key,
    payload_digest: Key,
    amount: Stated,
    currency_code: T.currency(),
    event: Event,
    owner_code: Key,
    item_code: Key,
    provider_code: Key,
    receiver_code: Key,
    action: T.enum(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    is_reversal: T.bool(),
    reverses_code: Key,
    stated_by: Actor,
  },
  unique: [["source_record", "event"]],
})

export const NotTheCost = Norn.refusal(business, { code: "not_the_cost", status: "conflict", message: "This is not what the goods of this movement cost." })
export const NotPosted = Norn.refusal(business, { code: "not_posted", status: "precondition", message: "Moving your own goods does not change the books." })
export const stateBookValue = Norn.action(business, {
  id: "state_book_value",
  pins: { movement: Movement },
  produces: { value: BookValue },
  input: { amount: Posted, evidence: Key },
  refusal: [MissingValue, NotPosted, NotTheCost],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.evidence)), 0), MissingValue),
      Norn.refuseIf(ctx.movement.reason === "transfer", NotPosted),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.movement.moved_cost, "business.cost", "stated_is_moved_cost"), NotTheCost),
    ],
    write: { value: {
      observation_id: ctx.movement.code, source_system: "stock", source_record: ctx.movement.code, occurred_at: ctx.movement.occurred_at, observed_at: ctx.now,
      observable_property: "moved_cost", payload_digest: ctx.input.evidence, amount: ctx.input.amount,
      currency_code: ctx.movement.cost_currency, stated_by: ctx.actor.id, owner_code: ctx.movement.owner_code, item_code: ctx.movement.item_code,
      provider_code: ctx.movement.provider.code, receiver_code: ctx.movement.receiver.code, action: ctx.movement.action, is_reversal: ctx.movement.is_reversal, reverses_code: ctx.movement.reverses_code,
      event: E.if(ctx.movement.reason === "conversion" || ctx.movement.reason === "making", E.if(ctx.movement.incoming !== ctx.movement.is_reversal, "goods_made", "materials_used"), E.if(ctx.movement.reason === "opening", "goods_brought_in", E.if(ctx.movement.reason === "purchase", "goods_purchased", E.if(ctx.movement.reason === "sale", "goods_sold",
        E.if(ctx.movement.reason === "customer_return", "goods_returned_by_customer", E.if(ctx.movement.reason === "supplier_return", "goods_returned_to_supplier",
          E.if(ctx.movement.reason === "count" && ctx.movement.incoming !== ctx.movement.is_reversal, "goods_found", "goods_lost"))))))),
    } },
  }),
})

export const stateConversionWork = Norn.action(business, {
  id: "state_conversion_work",
  pins: { conversion: Conversion },
  produces: { value: BookValue },
  input: { amount: Posted, evidence: Key },
  refusal: [MissingValue, NotTheCost],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.evidence)) === 0, MissingValue),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.conversion.work_cost, "business.cost", "stated_is_work_cost"), NotTheCost),
    ],
    write: { value: {
      observation_id: ctx.conversion.code, source_system: "stock", source_record: ctx.conversion.code, occurred_at: ctx.conversion.occurred_at, observed_at: ctx.now, observable_property: "work_cost", payload_digest: ctx.input.evidence,
      amount: ctx.input.amount, currency_code: ctx.conversion.cost_currency, stated_by: ctx.actor.id, owner_code: ctx.conversion.owner_code, item_code: ctx.conversion.product_code,
      provider_code: ctx.conversion.owner_code, receiver_code: ctx.conversion.owner_code, action: "consume", is_reversal: false, reverses_code: "", event: "conversion_work",
    } },
  }),
})

export const TillNotDecided = Norn.refusal(business, { code: "till_not_decided", status: "precondition", message: "Only an accepted shift with a difference can be booked." })
export const stateTillDifference = Norn.action(business, {
  id: "state_till_difference",
  pins: { shift: TillShift, account: CashAccount, owner: Party },
  produces: { value: BookValue },
  input: { amount: Posted, over: T.bool(), evidence: Key },
  refusal: [MissingValue, TillNotDecided, NotTheCost],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.evidence)) === 0, MissingValue),
      Norn.refuseIf(ctx.shift.status !== "accepted" || ctx.input.amount === nil || ctx.account.resource_code !== ctx.shift.account_code || ctx.account.owner.code !== ctx.owner.code, TillNotDecided),
      Norn.refuseIf(Norn.declassify(ctx.shift.difference !== (ctx.input.over ? ctx.input.amount : nil - ctx.input.amount), "business.blind_count", "stated_is_difference"), NotTheCost),
    ],
    write: { value: {
      observation_id: ctx.shift.code, source_system: "till", source_record: ctx.shift.code, occurred_at: ctx.shift.opened_at, observed_at: ctx.now,
      observable_property: "difference", payload_digest: ctx.input.evidence, amount: ctx.input.amount, currency_code: ctx.account.currency_code, stated_by: ctx.actor.id,
      owner_code: ctx.owner.code, item_code: ctx.account.resource_code, provider_code: ctx.owner.code, receiver_code: ctx.owner.code, action: E.if(ctx.input.over, "produce", "consume"),
      is_reversal: false, reverses_code: "", event: E.if(ctx.input.over, "till_over", "till_short"),
    } },
  }),
})

export const postMovement = Norn.action(business, {
  id: "post_movement",
  pins: { rule: PostingRule, debit: Account, credit: Account, value: BookValue, provider: Party, receiver: Party, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => {
    const signed = ctx.value.amount
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.value.is_reversal || ctx.value.amount === nil || ctx.rule.status !== "in_use" || ctx.rule.event !== ctx.value.event || (ctx.rule.applies_to !== "" && ctx.rule.applies_to !== ctx.value.item_code), RuleNotUsable),
        Norn.refuseIf(ctx.value.owner_code !== ctx.rule.owner_code || !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.value.currency_code ||
          ctx.credit.currency_code !== ctx.value.currency_code || ctx.provider.code !== ctx.value.provider_code || ctx.receiver.code !== ctx.value.receiver_code, AccountsMismatch),
        Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at ||
          ctx.input.booked_at < ctx.value.occurred_at, PeriodClosed),
        Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.value.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
        Norn.refuseIf(E.abs(ctx.debit.balance + signed) > highest || E.abs(ctx.credit.balance - signed) > highest, AccountFull),
      ],
      write: {
        debit: { balance: E.max(E.min(ctx.debit.balance + signed, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + signed), highest) },
        credit: { balance: E.max(E.min(ctx.credit.balance - signed, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - signed), highest) },
        entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "movement", event_kind: ctx.rule.event, source_code: ctx.value.source_record, period_code: ctx.period.code, action: ctx.value.action, occurred_at: ctx.input.booked_at,
          quantity: ctx.value.amount, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const postMovementReversal = Norn.action(business, {
  id: "post_movement_reversal",
  pins: { rule: PostingRule, debit: Account, credit: Account, value: BookValue, provider: Party, receiver: Party, period: Period, original: Entry },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, NotReversible, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => {
    const signed = nil - ctx.value.amount
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(!ctx.value.is_reversal || ctx.original.reversed || ctx.original.is_reversal || ctx.original.source_kind !== "movement" || ctx.original.source_code !== ctx.value.reverses_code ||
          ctx.original.owner_code !== ctx.rule.owner_code || ctx.original.rule_code !== ctx.rule.code || ctx.original.event_kind !== ctx.value.event || ctx.original.quantity !== ctx.value.amount || ctx.original.valuation_currency !== ctx.value.currency_code, NotReversible),
        Norn.refuseIf(ctx.rule.status === "proposed" || ctx.value.amount === nil, RuleNotUsable),
        Norn.refuseIf(ctx.value.owner_code !== ctx.rule.owner_code || !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.value.currency_code ||
          ctx.credit.currency_code !== ctx.value.currency_code || ctx.provider.code !== ctx.value.provider_code || ctx.receiver.code !== ctx.value.receiver_code, AccountsMismatch),
        Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at ||
          ctx.input.booked_at < ctx.original.occurred_at || ctx.input.booked_at < ctx.value.occurred_at, PeriodClosed),
        Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.value.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
        Norn.refuseIf(E.abs(ctx.debit.balance + signed) > highest || E.abs(ctx.credit.balance - signed) > highest, AccountFull),
      ],
      write: {
        original: { reversed: true },
        debit: { balance: E.max(E.min(ctx.debit.balance + signed, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + signed), highest) },
        credit: { balance: E.max(E.min(ctx.credit.balance - signed, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - signed), highest) },
        entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, reverses: ctx.original, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "movement", event_kind: ctx.rule.event, source_code: ctx.value.source_record, period_code: ctx.period.code, action: ctx.value.action, occurred_at: ctx.input.booked_at,
          quantity: ctx.value.amount, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: true, reversed: false, recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const postInvoiceLine = Norn.action(business, {
  id: "post_invoice_line",
  pins: { rule: PostingRule, debit: Account, credit: Account, line: InvoiceLine, invoice: Invoice, provider: Party, receiver: Party, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => {
    const selling = ctx.invoice.issuer_code === ctx.rule.owner_code
    const signed = (ctx.line.kind === "allowance") !== (ctx.invoice.kind === "credit_note") ? nil - ctx.line.amount : nil + ctx.line.amount
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.invoice.status !== "issued" || ctx.line.amount === E.dec("0.00"), RuleNotUsable),
        Norn.refuseIf(ctx.line.document.code !== ctx.invoice.code || ctx.line.document.issuer_code !== ctx.invoice.issuer_code || ctx.line.document.draft_code !== ctx.invoice.draft_code, RuleNotUsable),
        Norn.refuseIf(ctx.rule.status !== "in_use" || ctx.rule.event !== E.if(selling, "invoice_sent", "invoice_received") || ctx.rule.applies_to !== ctx.line.books_as, RuleNotUsable),
        Norn.refuseIf(ctx.provider.code !== ctx.invoice.creditor.code || ctx.receiver.code !== ctx.invoice.debtor.code ||
          (ctx.provider.code !== ctx.rule.owner_code && ctx.receiver.code !== ctx.rule.owner_code) || !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.invoice.currency_code ||
          ctx.credit.currency_code !== ctx.invoice.currency_code ||
          (selling ? ctx.invoice.seller_account !== "" && ctx.invoice.seller_account !== ctx.debit.resource_code : ctx.invoice.buyer_account !== "" && ctx.invoice.buyer_account !== ctx.credit.resource_code), AccountsMismatch),
        Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at ||
          ctx.invoice.invoice_date > ctx.period.last_day, PeriodClosed),
        Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
          E.fold(ctx.input.lines, nil, (sum, leg) => leg.account_code === ctx.debit.resource_code ? sum + leg.amount : sum) !== signed ||
          E.fold(ctx.input.lines, nil, (sum, leg) => leg.account_code === ctx.credit.resource_code ? sum - leg.amount : sum) !== signed ||
          E.fold(ctx.input.lines, false, (bad, leg) => bad || leg.currency !== ctx.invoice.currency_code || (leg.account_code !== ctx.debit.resource_code && leg.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
        Norn.refuseIf(E.abs(ctx.debit.balance + signed) > highest || E.abs(ctx.credit.balance - signed) > highest, AccountFull),
      ],
      write: {
        invoice: { seller_account: selling ? ctx.debit.resource_code : ctx.invoice.seller_account, buyer_account: selling ? ctx.invoice.buyer_account : ctx.credit.resource_code },
        debit: { balance: E.max(E.min(ctx.debit.balance + signed, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + signed), highest) },
        credit: { balance: E.max(E.min(ctx.credit.balance - signed, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - signed), highest) },
        entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "invoice_line", event_kind: ctx.rule.event, source_code: ctx.line.row_id, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: E.round(nil + ctx.line.amount, 6, "half_even"), unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const RateNotValid = Norn.refusal(business, { code: "rate_not_valid", status: "precondition", message: "This tax rate was not valid on the day of the invoice." })
export const postInvoiceTax = Norn.action(business, {
  id: "post_invoice_tax",
  pins: { rule: PostingRule, debit: Account, credit: Account, tax_rate: TaxRate, tax: InvoiceTax, invoice: Invoice, provider: Party, receiver: Party, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, RuleNotUsable, RateNotValid, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => {
    const selling = ctx.invoice.issuer_code === ctx.rule.owner_code
    const signed = ctx.invoice.kind === "credit_note" ? nil - ctx.tax.amount : nil + ctx.tax.amount
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.invoice.status !== "issued" || ctx.tax.amount === E.dec("0.00"), RuleNotUsable),
        Norn.refuseIf(ctx.tax.document.code !== ctx.invoice.code || ctx.tax.document.issuer_code !== ctx.invoice.issuer_code || ctx.tax.document.draft_code !== ctx.invoice.draft_code, RuleNotUsable),
        Norn.refuseIf(ctx.rule.status !== "in_use" || ctx.rule.event !== E.if(selling, "tax_on_sale", "tax_on_purchase") || (ctx.rule.applies_to !== ctx.tax.category && ctx.rule.applies_to !== ctx.tax_rate.code), RuleNotUsable),
        Norn.refuseIf(ctx.tax_rate.category !== ctx.tax.category || ctx.tax_rate.rate_bps !== ctx.tax.rate_bps || ctx.invoice.tax_date < ctx.tax_rate.starts_on ||
          ctx.invoice.tax_date > E.orElse(ctx.tax_rate.ends_on, ctx.invoice.tax_date), RateNotValid),
        Norn.refuseIf(ctx.provider.code !== ctx.invoice.creditor.code || ctx.receiver.code !== ctx.invoice.debtor.code ||
          (ctx.provider.code !== ctx.rule.owner_code && ctx.receiver.code !== ctx.rule.owner_code) || !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.invoice.currency_code ||
          ctx.credit.currency_code !== ctx.invoice.currency_code ||
          (selling ? ctx.invoice.seller_account !== "" && ctx.invoice.seller_account !== ctx.debit.resource_code : ctx.invoice.buyer_account !== "" && ctx.invoice.buyer_account !== ctx.credit.resource_code), AccountsMismatch),
        Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at ||
          ctx.invoice.invoice_date > ctx.period.last_day, PeriodClosed),
        Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.invoice.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
        Norn.refuseIf(E.abs(ctx.debit.balance + signed) > highest || E.abs(ctx.credit.balance - signed) > highest, AccountFull),
      ],
      write: {
        invoice: { seller_account: selling ? ctx.debit.resource_code : ctx.invoice.seller_account, buyer_account: selling ? ctx.invoice.buyer_account : ctx.credit.resource_code },
        debit: { balance: E.max(E.min(ctx.debit.balance + signed, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + signed), highest) },
        credit: { balance: E.max(E.min(ctx.credit.balance - signed, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - signed), highest) },
        entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "invoice_tax", event_kind: ctx.rule.event, source_code: ctx.tax.row_id, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: E.round(nil + ctx.tax.amount, 6, "half_even"), unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const postPayment = Norn.action(business, {
  id: "post_payment",
  pins: { rule: PostingRule, debit: Account, credit: Account, payment: Payment, provider: Party, receiver: Party, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => {
    const signed = ctx.payment.quantity
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.payment.is_reversal || ctx.rule.status !== "in_use" || ctx.rule.event !== E.if(ctx.payment.is_fee, "bank_fee", E.if(ctx.payment.action === "transfer_custody", E.if(ctx.payment.incoming, "money_received", "money_sent"), E.if(ctx.payment.is_refund, E.if(ctx.payment.incoming, "refund_in", "refund_out"), E.if(ctx.payment.incoming, "money_in", "money_out")))) ||
          (ctx.rule.applies_to !== "" && ctx.rule.applies_to !== ctx.payment.resource.resource_code), RuleNotUsable),
        Norn.refuseIf(ctx.payment.resource.owner.code !== ctx.rule.owner_code || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code ||
          !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.payment.currency_code || ctx.credit.currency_code !== ctx.payment.currency_code, AccountsMismatch),
        Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at || ctx.input.booked_at < ctx.payment.occurred_at, PeriodClosed),
        Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.payment.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
        Norn.refuseIf(E.abs(ctx.debit.balance + signed) > highest || E.abs(ctx.credit.balance - signed) > highest, AccountFull),
      ],
      write: {
        debit: { balance: E.max(E.min(ctx.debit.balance + signed, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + signed), highest) },
        credit: { balance: E.max(E.min(ctx.credit.balance - signed, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - signed), highest) },
        entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "payment", event_kind: ctx.rule.event, source_code: ctx.payment.code, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: ctx.payment.quantity, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const postPaymentReversal = Norn.action(business, {
  id: "post_payment_reversal",
  pins: { rule: PostingRule, debit: Account, credit: Account, payment: Payment, provider: Party, receiver: Party, period: Period, original: Entry },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, NotReversible, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => {
    const signed = nil - ctx.payment.quantity
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(!ctx.payment.is_reversal || ctx.original.reversed || ctx.original.is_reversal || ctx.original.source_kind !== "payment" || ctx.original.source_code !== ctx.payment.reverses_code ||
          ctx.original.owner_code !== ctx.rule.owner_code || ctx.original.rule_code !== ctx.rule.code, NotReversible),
        Norn.refuseIf(ctx.rule.status === "proposed", RuleNotUsable),
        Norn.refuseIf(ctx.payment.resource.owner.code !== ctx.rule.owner_code || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code ||
          !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.payment.currency_code || ctx.credit.currency_code !== ctx.payment.currency_code, AccountsMismatch),
        Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at || ctx.input.booked_at < ctx.original.occurred_at || ctx.input.booked_at < ctx.payment.occurred_at, PeriodClosed),
        Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== signed ||
          E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.payment.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
        Norn.refuseIf(E.abs(ctx.debit.balance + signed) > highest || E.abs(ctx.credit.balance - signed) > highest, AccountFull),
      ],
      write: {
        original: { reversed: true },
        debit: { balance: E.max(E.min(ctx.debit.balance + signed, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + signed), highest) },
        credit: { balance: E.max(E.min(ctx.credit.balance - signed, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - signed), highest) },
        entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, reverses: ctx.original, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "payment", event_kind: ctx.rule.event, source_code: ctx.payment.code, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: ctx.payment.quantity, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: true, reversed: false, recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const postAllocation = Norn.action(business, {
  id: "post_allocation",
  pins: { rule: PostingRule, debit: Account, credit: Account, allocation: Allocation, payment: Payment, provider: Party, receiver: Party, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.allocation.purpose === "credit" || ctx.allocation.purpose === "settle" || ctx.allocation.payment_code !== ctx.payment.code || ctx.allocation.released || ctx.rule.status !== "in_use" || (ctx.rule.applies_to !== "" && ctx.rule.applies_to !== ctx.payment.account_code) ||
        ctx.rule.event !== E.if(ctx.allocation.purpose === "wages", "wages_paid", E.if(ctx.allocation.purpose === "debt", E.if(ctx.payment.receiver.code === ctx.rule.owner_code, "money_borrowed", "money_lent"),
          E.if(ctx.allocation.purpose === "repayment", E.if(ctx.payment.receiver.code === ctx.rule.owner_code, "loan_returned_to_us", "loan_returned_by_us"), E.if(ctx.payment.receiver.code === ctx.rule.owner_code, "refund_out_used", "refund_in_used")))), RuleNotUsable),
      Norn.refuseIf(ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code ||
        (ctx.provider.code !== ctx.rule.owner_code && ctx.receiver.code !== ctx.rule.owner_code) || (ctx.payment.paired_code === "" && ctx.payment.method !== "stored_value" && ctx.payment.resource.owner.code !== ctx.rule.owner_code) ||
        (ctx.allocation.purpose === "refund" ? ctx.allocation.refund.paired_code === "" && ctx.allocation.refund.resource.owner.code !== ctx.rule.owner_code : false) ||
        !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.allocation.currency || ctx.credit.currency_code !== ctx.allocation.currency, AccountsMismatch),
      Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at || ctx.input.booked_at < ctx.allocation.happened_at, PeriodClosed),
      Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== ctx.allocation.amount ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== ctx.allocation.amount ||
        E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.payment.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
      Norn.refuseIf(E.abs(ctx.debit.balance + ctx.allocation.amount) > highest || E.abs(ctx.credit.balance - ctx.allocation.amount) > highest, AccountFull),
    ],
    write: {
      debit: { balance: E.max(E.min(ctx.debit.balance + ctx.allocation.amount, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + ctx.allocation.amount), highest) },
      credit: { balance: E.max(E.min(ctx.credit.balance - ctx.allocation.amount, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - ctx.allocation.amount), highest) },
      entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "allocation", event_kind: ctx.rule.event, source_code: ctx.allocation.code, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: ctx.allocation.amount, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
        },
    },
  }),
})

export const postSettlement = Norn.action(business, {
  id: "post_settlement",
  pins: { rule: PostingRule, debit: Account, credit: Account, allocation: Allocation, payment: Payment, provider: Party, receiver: Party, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.allocation.purpose !== "settle" || ctx.allocation.payment_code !== ctx.payment.code || ctx.allocation.released || ctx.rule.status !== "in_use" || (ctx.rule.applies_to !== "" && ctx.rule.applies_to !== ctx.payment.account_code && ctx.rule.applies_to !== (ctx.allocation.invoice.issuer_code === ctx.rule.owner_code ? ctx.allocation.invoice.seller_account : ctx.allocation.invoice.buyer_account)) ||
        ctx.rule.event !== E.if(ctx.payment.is_refund, E.if(ctx.payment.receiver.code === ctx.rule.owner_code, "credit_refunded_to_us", "credit_refunded_by_us"),
            E.if(ctx.payment.receiver.code === ctx.rule.owner_code, "money_in_used", "money_out_used")), RuleNotUsable),
      Norn.refuseIf(ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code ||
        (ctx.provider.code !== ctx.rule.owner_code && ctx.receiver.code !== ctx.rule.owner_code) || (ctx.payment.paired_code === "" && ctx.payment.method !== "stored_value" && ctx.payment.resource.owner.code !== ctx.rule.owner_code) ||
        !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.allocation.currency || ctx.credit.currency_code !== ctx.allocation.currency ||
        (ctx.payment.receiver.code === ctx.rule.owner_code ? ctx.credit.resource_code : ctx.debit.resource_code) !== (ctx.allocation.invoice.issuer_code === ctx.rule.owner_code ? ctx.allocation.invoice.seller_account : ctx.allocation.invoice.buyer_account), AccountsMismatch),
      Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at || ctx.input.booked_at < ctx.allocation.happened_at || ctx.allocation.invoice.invoice_date > ctx.period.last_day, PeriodClosed),
      Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== ctx.allocation.amount ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== ctx.allocation.amount ||
        E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.payment.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
      Norn.refuseIf(E.abs(ctx.debit.balance + ctx.allocation.amount) > highest || E.abs(ctx.credit.balance - ctx.allocation.amount) > highest, AccountFull),
    ],
    write: {
      debit: { balance: E.max(E.min(ctx.debit.balance + ctx.allocation.amount, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + ctx.allocation.amount), highest) },
      credit: { balance: E.max(E.min(ctx.credit.balance - ctx.allocation.amount, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - ctx.allocation.amount), highest) },
      entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "allocation", event_kind: ctx.rule.event, source_code: ctx.allocation.code, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: ctx.allocation.amount, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
        },
    },
  }),
})

export const postRelease = Norn.action(business, {
  id: "post_release",
  pins: { rule: PostingRule, debit: Account, credit: Account, allocation: Allocation, payment: Payment, provider: Party, receiver: Party, period: Period, original: Entry },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key, booked_at: T.instant() },
  refusal: [MissingValue, NotReversible, RuleNotUsable, AccountsMismatch, PeriodClosed, LinesUnbalanced, AccountFull],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.original.reversed || ctx.original.source_kind !== "allocation" || ctx.original.source_code !== ctx.allocation.code ||
        ctx.original.owner_code !== ctx.rule.owner_code || ctx.original.rule_code !== ctx.rule.code || ctx.original.resource.resource_code !== ctx.debit.resource_code, NotReversible),
      Norn.refuseIf(!ctx.allocation.released || ctx.allocation.purpose === "credit" || ctx.allocation.payment_code !== ctx.payment.code || ctx.rule.status === "proposed", RuleNotUsable),
      Norn.refuseIf(ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code ||
        (ctx.provider.code !== ctx.rule.owner_code && ctx.receiver.code !== ctx.rule.owner_code) ||
        !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.allocation.currency || ctx.credit.currency_code !== ctx.allocation.currency, AccountsMismatch),
      Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.rule.owner_code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at || ctx.input.booked_at < ctx.original.occurred_at || ctx.input.booked_at < E.orElse(ctx.allocation.released_at, ctx.payment.occurred_at), PeriodClosed),
      Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== nil - ctx.allocation.amount ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== nil - ctx.allocation.amount ||
        E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.payment.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
      Norn.refuseIf(E.abs(ctx.debit.balance - ctx.allocation.amount) > highest || E.abs(ctx.credit.balance + ctx.allocation.amount) > highest, AccountFull),
    ],
    write: {
      original: { reversed: true },
      debit: { balance: E.max(E.min(ctx.debit.balance - ctx.allocation.amount, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance - ctx.allocation.amount), highest) },
      credit: { balance: E.max(E.min(ctx.credit.balance + ctx.allocation.amount, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance + ctx.allocation.amount), highest) },
      entry: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.debit, reverses: ctx.original, period: ctx.period, code: ctx.input.code, owner_code: ctx.rule.owner_code, rule_code: ctx.rule.code,
          source_kind: "release", event_kind: ctx.rule.event, source_code: ctx.allocation.code, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.input.booked_at,
          quantity: ctx.allocation.amount, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
          is_reversal: true, reversed: false, recorded_by: ctx.actor.id,
        },
    },
  }),
})

export const Adjustment = Norn.object(business, {
  name: "Adjustment",
  implements: ["core.Process"],
  properties: {
    code: Code,
    owner_code: Key,
    amount: Posted,
    currency_code: T.currency(),
    reason: T.text({ maxBytes: 240 }),
    booked_at: T.instant(),
    prepared_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { owner: T.link(Party, "one"), debit: T.link(Account, "one"), credit: T.link(Account, "one"), period: T.link(Period, "one") },
  unique: [["code"]],
  lifecycle: { states: ["prepared", "posted", "rejected"], initial: "prepared", endings: { posted: "completed", rejected: "cancelled" } },
})

export const OwnAdjustment = Norn.refusal(business, { code: "own_adjustment", status: "permission", message: "Someone else has to decide on the adjustment you prepared." })
export const AdjustmentDecided = Norn.refusal(business, { code: "adjustment_decided", status: "conflict", message: "This adjustment was already posted or rejected." })

export const prepareAdjustment = Norn.action(business, {
  id: "prepare_adjustment",
  pins: { owner: Party, debit: Account, credit: Account, period: Period },
  produces: { adjustment: Adjustment },
  input: { code: Key, amount: Posted, reason: T.text({ maxBytes: 240 }), booked_at: T.instant() },
  refusal: [MissingValue, Inactive, AccountsMismatch, PeriodClosed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.reason)), 0)), MissingValue),
      Norn.refuseIf(!ctx.owner.active || !ctx.debit.active || !ctx.credit.active, Inactive),
      Norn.refuseIf(ctx.debit.owner.code !== ctx.owner.code || ctx.credit.owner.code !== ctx.owner.code || ctx.debit.resource_code === ctx.credit.resource_code ||
        !ctx.debit.active || !ctx.credit.active || ctx.debit.currency_code !== ctx.credit.currency_code, AccountsMismatch),
      Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.owner.code || ctx.input.booked_at < ctx.period.starts_at || ctx.input.booked_at >= ctx.period.ends_at, PeriodClosed),
    ],
    write: { adjustment: {
      code: ctx.input.code, owner_code: ctx.owner.code, amount: ctx.input.amount, currency_code: ctx.debit.currency_code, reason: ctx.input.reason,
      booked_at: ctx.input.booked_at, prepared_by: ctx.actor.id, approved_by: null, status: "prepared", owner: ctx.owner, debit: ctx.debit, credit: ctx.credit, period: ctx.period,
    } },
  }),
})

export const postAdjustment = Norn.action(business, {
  id: "post_adjustment",
  pins: { adjustment: Adjustment, owner: Party, debit: Account, credit: Account, period: Period },
  produces: { entry: Entry },
  ownedRows: { entry: { effects: "lines" } },
  input: { code: Key },
  refusal: [MissingValue, AdjustmentDecided, OwnAdjustment, PeriodClosed, AccountsMismatch, LinesUnbalanced, AccountFull],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.adjustment.status !== "prepared", AdjustmentDecided),
      Norn.refuseIf(ctx.adjustment.prepared_by === ctx.actor.id, OwnAdjustment),
      Norn.refuseIf(ctx.period.closed || ctx.owner.code !== ctx.period.owner_code, PeriodClosed),
      Norn.refuseIf(!ctx.debit.active || !ctx.credit.active, AccountsMismatch),
      Norn.refuseIf(E.len(ctx.input.lines) !== 2 ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.debit.resource_code ? sum + line.amount : sum) !== ctx.adjustment.amount ||
        E.fold(ctx.input.lines, nil, (sum, line) => line.account_code === ctx.credit.resource_code ? sum - line.amount : sum) !== ctx.adjustment.amount ||
        E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.adjustment.currency_code || (line.account_code !== ctx.debit.resource_code && line.account_code !== ctx.credit.resource_code)), LinesUnbalanced),
      Norn.refuseIf(E.abs(ctx.debit.balance + ctx.adjustment.amount) > highest || E.abs(ctx.credit.balance - ctx.adjustment.amount) > highest, AccountFull),
    ],
    write: {
      adjustment: { status: "posted", approved_by: ctx.actor.id },
      debit: { balance: E.max(E.min(ctx.debit.balance + ctx.adjustment.amount, highest), lowest), quantity: E.min(E.abs(ctx.debit.balance + ctx.adjustment.amount), highest) },
      credit: { balance: E.max(E.min(ctx.credit.balance - ctx.adjustment.amount, highest), lowest), quantity: E.min(E.abs(ctx.credit.balance - ctx.adjustment.amount), highest) },
      entry: {
        provider: ctx.owner, receiver: ctx.owner, resource: ctx.debit, period: ctx.period, code: ctx.input.code, owner_code: ctx.adjustment.owner_code, rule_code: "",
        source_kind: "adjustment", event_kind: "adjusted", source_code: ctx.adjustment.code, period_code: ctx.period.code, action: "transfer_ownership", occurred_at: ctx.adjustment.booked_at,
        quantity: ctx.adjustment.amount, unit: null, currency: ctx.debit.currency, valuation_currency: ctx.debit.currency_code,
        is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const rejectAdjustment = Norn.action(business, {
  id: "reject_adjustment",
  pins: { adjustment: Adjustment },
  refusal: [AdjustmentDecided, OwnAdjustment],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.adjustment.status !== "prepared", AdjustmentDecided),
      Norn.refuseIf(ctx.adjustment.prepared_by === ctx.actor.id, OwnAdjustment),
    ],
    write: { adjustment: { status: "rejected", approved_by: ctx.actor.id } },
  }),
})

export const NextStillClosed = Norn.refusal(business, { code: "next_still_closed", status: "conflict", message: "Reopen the later period first." })
export const OwnPeriod = Norn.refusal(business, { code: "own_period", status: "permission", message: "Someone else has to reopen the period you closed." })
export const reopenPeriod = Norn.action(business, {
  id: "reopen_period",
  pins: { period: Period, previous: Period },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, PeriodOrder, NextStillClosed, OwnPeriod],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue),
      Norn.refuseIf(!ctx.period.closed || ctx.period.previous_code !== ctx.previous.code || ctx.period.owner_code !== ctx.previous.owner_code, PeriodOrder),
      Norn.refuseIf(ctx.period.next_closed, NextStillClosed),
      Norn.refuseIf(E.orElse(ctx.period.closed_by, "") === ctx.actor.id, OwnPeriod),
    ],
    write: { period: { closed: false, reopened_because: ctx.input.reason }, previous: { next_closed: false } },
  }),
})

export const reopenFirstPeriod = Norn.action(business, {
  id: "reopen_first_period",
  pins: { period: Period },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, PeriodOrder, NextStillClosed, OwnPeriod],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue),
      Norn.refuseIf(!ctx.period.closed || ctx.period.previous_code !== "", PeriodOrder),
      Norn.refuseIf(ctx.period.next_closed, NextStillClosed),
      Norn.refuseIf(E.orElse(ctx.period.closed_by, "") === ctx.actor.id, OwnPeriod),
    ],
    write: { period: { closed: false, reopened_because: ctx.input.reason } },
  }),
})
