import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue } from "./base.ts"
import { NotPaired, Payment } from "./cash.ts"
import { Order } from "./orders.ts"
import { Party } from "./parties.ts"

const nothing = E.dec("0.00")
const InvoiceMoney = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})
const RowMoney = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency" }, additivity: { kind: "additive" },
})
const RowPrice = T.decimal({
  scale: 6, lo: "0.000000", hi: "10000000.000000",
  currencySource: { property: "currency" }, additivity: { kind: "non_additive" },
})
const Rate = T.int({ lo: 0, hi: 10000 })
export const TaxCategory = T.enum(["S", "Z", "E", "AE", "K", "G", "O"])

export const TaxRate = Norn.object(business, {
  name: "TaxRate",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    authority_code: Key,
    category: TaxCategory,
    rate_bps: Rate,
    starts_on: T.date(),
    ends_on: T.option(T.date()),
  },
  links: { authority: T.link(Party, "one") },
  unique: [["code"]],
  invariants: { rate_fits_category: row => (row.category === "S") === (row.rate_bps > 0) },
})

export const RateWrong = Norn.refusal(business, { code: "rate_wrong", status: "invalid", message: "Only the standard category has a rate, and a rate ends after it starts." })
export const addTaxRate = Norn.action(business, {
  id: "add_tax_rate",
  pins: { authority: Party },
  produces: { tax_rate: TaxRate },
  input: { code: Key, label: TaxRate.properties.label, category: TaxCategory, rate_bps: Rate, starts_on: T.date() },
  refusal: [MissingValue, RateWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || !ctx.authority.active, MissingValue),
      Norn.refuseIf((ctx.input.category === "S") !== (ctx.input.rate_bps > 0), RateWrong),
    ],
    write: { tax_rate: {
      authority: ctx.authority, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, authority_code: ctx.authority.code, category: ctx.input.category,
      rate_bps: ctx.input.rate_bps, starts_on: ctx.input.starts_on, ends_on: null,
    } },
  }),
})

export const endTaxRate = Norn.action(business, {
  id: "end_tax_rate",
  pins: { tax_rate: TaxRate },
  input: { ends_on: T.date() },
  refusal: [RateWrong],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.ends_on < ctx.tax_rate.starts_on || ctx.input.ends_on > E.orElse(ctx.tax_rate.ends_on, ctx.input.ends_on), RateWrong)],
    write: { tax_rate: { ends_on: ctx.input.ends_on } },
  }),
})

export const InvoiceLine = Norn.object(business, {
  name: "InvoiceLine",
  implements: ["canon.LineItem"],
  properties: {
    row_id: Key,
    position: T.int({ lo: 1, hi: 95 }),
    kind: T.enum(["item", "charge", "allowance"]),
    item_code: Key,
    description: T.text({ maxBytes: 240 }),
    quantity: T.decimal({ scale: 6, lo: "0.000001", hi: "1000000000.000000" }),
    unit: T.text({ maxBytes: 32 }),
    unit_price: RowPrice,
    discount: RowMoney,
    currency: T.currency(),
    amount: RowMoney,
    tax_category: TaxCategory,
    tax_position: T.int({ lo: 1, hi: 5 }),
    tax_rate_bps: Rate,
    books_as: Key,
    returned: T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" }),
    credited: RowMoney,
    exchanged: RowMoney,
    order_line: Key,
  },
  links: { document: T.link("business.Invoice", "one") },
  invariants: {
    amount_adds_up: line => line.amount === E.round(line.unit_price * line.quantity, 2, "half_even") - line.discount,
    not_overcredited: line => line.credited + line.exchanged <= line.amount,
    rate_fits_category: line => (line.tax_category === "S") === (line.tax_rate_bps > 0),
  },
})

export const InvoiceTax = Norn.object(business, {
  name: "InvoiceTax",
  implements: ["canon.LineItem"],
  distinctFrom: [{ target: "business.InvoiceLine", reason: "A tax subtotal per rate, not something sold." }],
  properties: {
    row_id: Key,
    position: T.int({ lo: 1, hi: 5 }),
    tax_position: T.int({ lo: 1, hi: 5 }),
    category: TaxCategory,
    rate_bps: Rate,
    base: RowMoney,
    amount: RowMoney,
    currency: T.currency(),
    exemption_reason: T.text({ maxBytes: 240 }),
    credited: RowMoney,
    credited_tax: RowMoney,
  },
  links: { document: T.link("business.Invoice", "one") },
  invariants: {
    not_overcredited: row => row.credited <= row.base && row.credited_tax <= row.amount,
    tax_is_rate_of_base: row => E.abs(E.div(row.base * row.rate_bps, 10000, { scale: 2, rounding: "half_even" }) - row.amount) <= E.dec("1.00"),
    exemption_has_reason: row => row.category === "S" || row.category === "Z" || E.len(E.trim(row.exemption_reason)) > 0,
  },
})

export const Invoice = Norn.object(business, {
  name: "Invoice",
  implements: ["core.Claim"],
  ownedRows: { lines: { of: InvoiceLine, max: 95 }, taxes: { of: InvoiceTax, max: 5 } },
  properties: {
    code: Code,
    issuer_code: Key,
    kind: T.enum(["invoice", "credit_note"]),
    invoice_date: T.date(),
    tax_date: T.date(),
    due_date: T.named("iso8601.date", T.date()),
    buyer_reference: T.text({ maxBytes: 128 }),
    order_code: Key,
    corrects_code: Key,
    returns_code: Key,
    agreement_code: Key,
    previous_bill: Key,
    seller_account: Key,
    buyer_account: Key,
    currency: T.named("core.code", T.currency()),
    currency_code: T.currency(),
    net_total: InvoiceMoney,
    tax_total: InvoiceMoney,
    amount: T.named("core.money_amount", T.decimal({ scale: 6, lo: "0.000001", hi: "30000000000.000000", additivity: { kind: "additive" } })),
    settled_amount: T.decimal({ scale: 2, lo: "0.00", hi: "30000000000.00", currencySource: { property: "currency_code" }, additivity: { kind: "additive" } }),
    credited_amount: T.decimal({ scale: 2, lo: "0.00", hi: "30000000000.00", currencySource: { property: "currency_code" }, additivity: { kind: "additive" } }),
    credited_tax: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00", currencySource: { property: "currency_code" }, additivity: { kind: "additive" } }),
    exchanged: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00", currencySource: { property: "currency_code" }, additivity: { kind: "additive" } }),
    cards_value: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00", currencySource: { property: "currency_code" }, additivity: { kind: "additive" } }),
    draft_code: Key,
    prepared_by: Actor,
    issued_by: T.option(Actor),
  },
  links: {
    creditor: T.link(Party, "one"), debtor: T.link(Party, "one"),
    arises_from: T.link(Order, "optional"), corrects: T.link("business.Invoice", "optional"),
  },
  unique: [["issuer_code", "code", "draft_code"]],
  invariants: {
    one_currency: row => row.currency === row.currency_code,
    amount_adds_up: row => row.amount === row.net_total + row.tax_total,
    not_oversettled: row => row.settled_amount <= row.amount,
    not_overcredited: row => row.credited_amount <= row.amount,
    not_overcredited_tax: row => row.credited_tax <= row.tax_total,
    not_overcredited_net: row => row.credited_amount <= row.net_total + row.credited_tax,
    cards_are_paid: row => row.cards_value <= row.settled_amount && row.cards_value + row.credited_amount + row.exchanged <= row.amount,
    not_overexchanged: row => row.credited_amount + row.exchanged <= row.net_total + row.credited_tax,
    due_after_date: row => row.invoice_date <= row.due_date,
  },
  lifecycle: {
    states: ["draft", "issued", "discarded"], initial: "draft",
    endings: { issued: "completed", discarded: "cancelled" },
  },
})

export const RowsWrong = Norn.refusal(business, { code: "rows_wrong", status: "invalid", message: "The lines, taxes and total of this invoice do not add up." })
export const DatesWrong = Norn.refusal(business, { code: "dates_wrong", status: "invalid", message: "An invoice cannot be due before its own date." })
export const NotADraft = Norn.refusal(business, { code: "not_a_draft", status: "conflict", message: "This invoice was already issued or discarded." })
export const OwnInvoice = Norn.refusal(business, { code: "own_invoice", status: "permission", message: "Someone else has to issue the invoice you prepared." })
export const WrongDocument = Norn.refusal(business, { code: "wrong_document", status: "precondition", message: "The parties, currency or number do not match this invoice." })
export const MoreThanAgreed = Norn.refusal(business, { code: "more_than_agreed", status: "precondition", message: "This is more than is left to bill or to credit." })
export const NotUsable = Norn.refusal(business, { code: "not_usable", status: "conflict", message: "One of these is not issued, was reversed or was already released." })

const TaxGroup = T.record({ tax_position: T.int({ lo: 1, hi: 5 }), category: TaxCategory, rate_bps: Rate })
const TaxPosition = T.int({ lo: 1, hi: 5 })
const LineGroup = T.record({ tax_position: TaxPosition, tax_category: TaxCategory, tax_rate_bps: Rate })

export const draftInvoice = Norn.action(business, {
  id: "draft_invoice",
  pins: { creditor: Party, debtor: Party },
  produces: { invoice: Invoice },
  ownedRows: { invoice: { lines: "lines", taxes: "taxes" } },
  input: {
    code: Key, draft_code: Key, kind: Invoice.properties.kind, invoice_date: T.date(), due_date: T.date(), buyer_reference: T.text({ maxBytes: 128 }),
    order_code: Key, corrects_code: Key, returns_code: Key, currency: T.currency(),
    net_total: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }), tax_total: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }),
  },
  refusal: [MissingValue, Inactive, DatesWrong, RowsWrong],
  decide: ctx => {
    return {
      refuse: [
        Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.code)), 0) || E.eq(E.len(E.trim(ctx.input.draft_code)), 0) || (ctx.input.kind === "credit_note" && ctx.input.corrects_code === ""), MissingValue),
        Norn.refuseIf(!ctx.creditor.active || !ctx.debtor.active || ctx.creditor.code === ctx.debtor.code, Inactive),
        Norn.refuseIf(ctx.input.due_date < ctx.input.invoice_date, DatesWrong),
        Norn.refuseIf(E.len(ctx.input.lines) === 0 || E.fold(ctx.input.lines, nothing, (sum, line) => line.kind === "allowance" ? sum - line.amount : sum + line.amount) !== ctx.input.net_total ||
          E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.input.currency), RowsWrong),
        Norn.refuseIf(ctx.input.net_total !== E.fold(ctx.input.taxes, nothing, (sum, tax) => sum + tax.base) ||
          ctx.input.tax_total !== E.fold(ctx.input.taxes, nothing, (sum, tax) => sum + tax.amount), RowsWrong),
        Norn.refuseIf(E.distinctCount(ctx.input.taxes, ["tax_position"]) !== E.len(ctx.input.taxes) || E.distinctCount(ctx.input.taxes, ["category", "rate_bps"]) !== E.len(ctx.input.taxes) || E.fold(ctx.input.taxes, false, (bad, tax) => bad || tax.currency !== ctx.input.currency || tax.credited + tax.credited_tax > nothing || E.abs(E.div(tax.base * tax.rate_bps, 10000, { scale: 2, rounding: "half_even" }) - tax.amount) > (ctx.input.kind === "credit_note" ? E.dec("1.00") : nothing)), RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.lines, false, (bad, line) => bad || line.returned > E.dec("0.000000") || line.credited + line.exchanged > nothing || !E.hasKey(ctx.input.taxes, E.record(TaxGroup, { tax_position: line.tax_position, category: line.tax_category, rate_bps: line.tax_rate_bps }))), RowsWrong),
        Norn.refuseIf(ctx.input.kind === "invoice" && ctx.input.order_code !== "" ? E.fold(ctx.input.lines, false, (bad, line) => bad || (line.kind === "item" && line.order_line === "")) : false, RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.taxes, false, (bad, tax) => bad || !E.hasKey(ctx.input.lines, E.record(LineGroup, { tax_position: tax.tax_position, tax_category: tax.category, tax_rate_bps: tax.rate_bps }))), RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.lines, nothing, (sum, line) => line.tax_position === 1 ? (line.kind === "allowance" ? sum - line.amount : sum + line.amount) : sum) !==
          E.fold(ctx.input.taxes, nothing, (sum, tax) => tax.tax_position === 1 ? sum + tax.base : sum), RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.lines, nothing, (sum, line) => line.tax_position === 2 ? (line.kind === "allowance" ? sum - line.amount : sum + line.amount) : sum) !==
          E.fold(ctx.input.taxes, nothing, (sum, tax) => tax.tax_position === 2 ? sum + tax.base : sum), RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.lines, nothing, (sum, line) => line.tax_position === 3 ? (line.kind === "allowance" ? sum - line.amount : sum + line.amount) : sum) !==
          E.fold(ctx.input.taxes, nothing, (sum, tax) => tax.tax_position === 3 ? sum + tax.base : sum), RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.lines, nothing, (sum, line) => line.tax_position === 4 ? (line.kind === "allowance" ? sum - line.amount : sum + line.amount) : sum) !==
          E.fold(ctx.input.taxes, nothing, (sum, tax) => tax.tax_position === 4 ? sum + tax.base : sum), RowsWrong),
        Norn.refuseIf(E.fold(ctx.input.lines, nothing, (sum, line) => line.tax_position === 5 ? (line.kind === "allowance" ? sum - line.amount : sum + line.amount) : sum) !==
          E.fold(ctx.input.taxes, nothing, (sum, tax) => tax.tax_position === 5 ? sum + tax.base : sum), RowsWrong),
      ],
      write: { invoice: {
        creditor: ctx.creditor, debtor: ctx.debtor, code: ctx.input.code, kind: ctx.input.kind,
        issuer_code: ctx.input.kind === "credit_note" ? ctx.debtor.code : ctx.creditor.code,
        invoice_date: ctx.input.invoice_date, tax_date: ctx.input.invoice_date, due_date: ctx.input.due_date, buyer_reference: ctx.input.buyer_reference,
        order_code: ctx.input.order_code, corrects_code: ctx.input.corrects_code, returns_code: ctx.input.returns_code, agreement_code: "", previous_bill: "", seller_account: "", buyer_account: "", currency: ctx.input.currency, currency_code: ctx.input.currency,
        net_total: ctx.input.net_total, tax_total: ctx.input.tax_total,
        amount: E.round(ctx.input.net_total + ctx.input.tax_total, 6, "half_even"),
        settled_amount: nothing, credited_amount: nothing, credited_tax: nothing, exchanged: nothing, cards_value: nothing, draft_code: ctx.input.draft_code, prepared_by: ctx.actor.id, issued_by: null, status: "draft",
      } },
    }
  },
})

export const issueInvoice = Norn.action(business, {
  id: "issue_invoice",
  pins: { invoice: Invoice },
  refusal: [NotADraft, OwnInvoice, WrongDocument],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.invoice.status !== "draft", NotADraft),
      Norn.refuseIf(ctx.invoice.prepared_by === ctx.actor.id, OwnInvoice),
      Norn.refuseIf(ctx.invoice.kind !== "invoice" || ctx.invoice.order_code !== "", WrongDocument),
    ],
    write: { invoice: { status: "issued", draft_code: "", issued_by: ctx.actor.id } },
  }),
})

export const issueOrderInvoice = Norn.action(business, {
  id: "issue_order_invoice",
  pins: { order: Order, invoice: Invoice },
  refusal: [NotADraft, OwnInvoice, WrongDocument, NotUsable, MoreThanAgreed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.invoice.status !== "draft", NotADraft),
      Norn.refuseIf(ctx.invoice.prepared_by === ctx.actor.id, OwnInvoice),
      Norn.refuseIf(ctx.invoice.kind !== "invoice" || ctx.invoice.order_code !== ctx.order.code || ctx.invoice.currency_code !== ctx.order.currency_code ||
        ctx.invoice.creditor.code !== ctx.order.provider.code || ctx.invoice.debtor.code !== ctx.order.receiver.code, WrongDocument),
      Norn.refuseIf(ctx.order.status === "requested" || ctx.order.status === "cancelled", NotUsable),
      Norn.refuseIf(ctx.order.billed + ctx.order.covered + ctx.invoice.net_total + E.div((ctx.order.total - ctx.order.cancelled_amount) * ctx.order.discount_bps, 10000, { scale: 2, rounding: "half_even" }) > ctx.order.total - ctx.order.cancelled_amount, MoreThanAgreed),
    ],
    write: {
      invoice: { status: "issued", draft_code: "", issued_by: ctx.actor.id, arises_from: ctx.order },
      order: { billed: ctx.order.billed + ctx.invoice.net_total },
    },
  }),
})

export const OtherTaxRate = Norn.refusal(business, { code: "other_tax_rate", status: "precondition", message: "One credit note takes back one tax rate, and not more than the invoice has at that rate." })
export const TaxNotTheRest = Norn.refusal(business, { code: "tax_not_the_rest", status: "precondition", message: "The tax differs from the rate. That is only right for the tax still left on the invoice." })
export const issueCreditNote = Norn.action(business, {
  id: "issue_credit_note",
  pins: { invoice: Invoice, original: Invoice, credit_tax: InvoiceTax, original_tax: InvoiceTax },
  refusal: [NotADraft, OwnInvoice, WrongDocument, NotUsable, MoreThanAgreed, OtherTaxRate, TaxNotTheRest],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.invoice.status !== "draft", NotADraft),
      Norn.refuseIf(ctx.invoice.prepared_by === ctx.actor.id, OwnInvoice),
      Norn.refuseIf(ctx.invoice.kind !== "credit_note" || ctx.invoice.returns_code !== "" || ctx.original.order_code !== "" || ctx.original.kind !== "invoice" ||
        ctx.invoice.corrects_code !== ctx.original.code || ctx.invoice.issuer_code !== ctx.original.issuer_code || ctx.invoice.currency_code !== ctx.original.currency_code ||
        ctx.invoice.creditor.code !== ctx.original.debtor.code || ctx.invoice.debtor.code !== ctx.original.creditor.code, WrongDocument),
      Norn.refuseIf(ctx.original.status !== "issued", NotUsable),
      Norn.refuseIf(ctx.original.credited_amount + ctx.original.exchanged + ctx.original.cards_value + ctx.invoice.amount > ctx.original.amount || ctx.original.credited_amount + ctx.original.exchanged + ctx.invoice.net_total > ctx.original.net_total + ctx.original.credited_tax, MoreThanAgreed),
      Norn.refuseIf(ctx.credit_tax.document.code !== ctx.invoice.code || ctx.credit_tax.document.issuer_code !== ctx.invoice.issuer_code || ctx.credit_tax.document.draft_code !== ctx.invoice.draft_code ||
        ctx.original_tax.document.code !== ctx.original.code || ctx.original_tax.document.issuer_code !== ctx.original.issuer_code || ctx.original_tax.document.draft_code !== ctx.original.draft_code ||
        ctx.credit_tax.category !== ctx.original_tax.category || ctx.credit_tax.rate_bps !== ctx.original_tax.rate_bps || ctx.credit_tax.base !== ctx.invoice.net_total || ctx.original_tax.credited + ctx.invoice.net_total > ctx.original_tax.base, OtherTaxRate),
      Norn.refuseIf(ctx.invoice.tax_total !== (ctx.original_tax.credited + ctx.invoice.net_total === ctx.original_tax.base ? ctx.original_tax.amount - ctx.original_tax.credited_tax : E.min(E.div(ctx.invoice.net_total * ctx.original_tax.rate_bps, 10000, { scale: 2, rounding: "half_even" }), ctx.original_tax.amount - ctx.original_tax.credited_tax)), TaxNotTheRest),
    ],
    write: {
      invoice: { status: "issued", draft_code: "", issued_by: ctx.actor.id, corrects: ctx.original, tax_date: ctx.original.tax_date, seller_account: ctx.original.seller_account, buyer_account: ctx.original.buyer_account },
      original: { credited_amount: E.round(ctx.original.credited_amount + ctx.invoice.amount, 2, "half_even"), credited_tax: ctx.original.credited_tax + ctx.invoice.tax_total },
      original_tax: { credited: ctx.original_tax.credited + ctx.invoice.net_total, credited_tax: ctx.original_tax.credited_tax + ctx.invoice.tax_total },
    },
  }),
})

export const issueOrderCredit = Norn.action(business, {
  id: "issue_order_credit",
  pins: { order: Order, invoice: Invoice, original: Invoice, credit_tax: InvoiceTax, original_tax: InvoiceTax },
  refusal: [NotADraft, OwnInvoice, WrongDocument, NotUsable, MoreThanAgreed, OtherTaxRate, TaxNotTheRest],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.invoice.status !== "draft", NotADraft),
      Norn.refuseIf(ctx.invoice.prepared_by === ctx.actor.id, OwnInvoice),
      Norn.refuseIf(ctx.invoice.kind !== "credit_note" || ctx.invoice.returns_code !== "" || ctx.original.order_code !== ctx.order.code || ctx.original.kind !== "invoice" ||
        ctx.invoice.corrects_code !== ctx.original.code || ctx.invoice.issuer_code !== ctx.original.issuer_code || ctx.invoice.currency_code !== ctx.original.currency_code ||
        ctx.invoice.creditor.code !== ctx.original.debtor.code || ctx.invoice.debtor.code !== ctx.original.creditor.code, WrongDocument),
      Norn.refuseIf(ctx.original.status !== "issued", NotUsable),
      Norn.refuseIf(ctx.original.credited_amount + ctx.original.exchanged + ctx.original.cards_value + ctx.invoice.amount > ctx.original.amount || ctx.original.credited_amount + ctx.original.exchanged + ctx.invoice.net_total > ctx.original.net_total + ctx.original.credited_tax || ctx.invoice.net_total > ctx.order.billed, MoreThanAgreed),
      Norn.refuseIf(ctx.credit_tax.document.code !== ctx.invoice.code || ctx.credit_tax.document.issuer_code !== ctx.invoice.issuer_code || ctx.credit_tax.document.draft_code !== ctx.invoice.draft_code ||
        ctx.original_tax.document.code !== ctx.original.code || ctx.original_tax.document.issuer_code !== ctx.original.issuer_code || ctx.original_tax.document.draft_code !== ctx.original.draft_code ||
        ctx.credit_tax.category !== ctx.original_tax.category || ctx.credit_tax.rate_bps !== ctx.original_tax.rate_bps || ctx.credit_tax.base !== ctx.invoice.net_total || ctx.original_tax.credited + ctx.invoice.net_total > ctx.original_tax.base, OtherTaxRate),
      Norn.refuseIf(ctx.invoice.tax_total !== (ctx.original_tax.credited + ctx.invoice.net_total === ctx.original_tax.base ? ctx.original_tax.amount - ctx.original_tax.credited_tax : E.min(E.div(ctx.invoice.net_total * ctx.original_tax.rate_bps, 10000, { scale: 2, rounding: "half_even" }), ctx.original_tax.amount - ctx.original_tax.credited_tax)), TaxNotTheRest),
    ],
    write: {
      invoice: { status: "issued", draft_code: "", issued_by: ctx.actor.id, corrects: ctx.original, tax_date: ctx.original.tax_date, seller_account: ctx.original.seller_account, buyer_account: ctx.original.buyer_account },
      original: { credited_amount: E.round(ctx.original.credited_amount + ctx.invoice.amount, 2, "half_even"), credited_tax: ctx.original.credited_tax + ctx.invoice.tax_total },
      original_tax: { credited: ctx.original_tax.credited + ctx.invoice.net_total, credited_tax: ctx.original_tax.credited_tax + ctx.invoice.tax_total },
      order: { billed: E.max(ctx.order.billed - ctx.invoice.net_total, nothing) },
    },
  }),
})

export const discardInvoice = Norn.action(business, {
  id: "discard_invoice",
  pins: { invoice: Invoice },
  refusal: [NotADraft],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.invoice.status !== "draft", NotADraft)],
    write: { invoice: { status: "discarded" } },
  }),
})

export const Allocation = Norn.object(business, {
  name: "Allocation",
  implements: ["canon.Settlement"],
  properties: {
    code: Key,
    kind: T.enum(["payment", "refund"]),
    purpose: T.enum(["settle", "credit", "refund", "debt", "repayment", "wages"]),
    amount: T.decimal({ scale: 6, lo: "0.000001", hi: "10000000000.000000", currencySource: { property: "currency" }, additivity: { kind: "additive" } }),
    currency: T.currency(),
    payment_code: Key,
    run_code: Key,
    slip_code: Key,
    happened_at: T.instant(),
    released: T.bool(),
    recorded_by: Actor,
    released_by: T.option(Actor),
    released_at: T.option(T.instant()),
  },
  links: {
    invoice: T.link(Invoice, "optional"), credit: T.link(Invoice, "optional"),
    payment: T.link(Payment, "optional"), refund: T.link(Payment, "optional"),
    debt: T.link("business.Debt", "optional"),
  },
  unique: [["code"]],
})

export const Applied = T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" })
export const PartiesDiffer = Norn.refusal(business, { code: "parties_differ", status: "precondition", message: "These two are not between the same parties in the same currency." })
export const MoreThanOpen = Norn.refusal(business, { code: "more_than_open", status: "precondition", message: "This is more than is still open on one of them." })

export const PaysAnotherOrder = Norn.refusal(business, { code: "pays_another_order", status: "precondition", message: "This money was collected for another order." })

export const applyPayment = Norn.action(business, {
  id: "apply_payment",
  pins: { payment: Payment, invoice: Invoice },
  produces: { allocation: Allocation },
  input: { code: Key, amount: Applied },
  refusal: [MissingValue, NotPaired, NotUsable, PartiesDiffer, PaysAnotherOrder, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf((ctx.payment.provider.keeps_books && ctx.payment.receiver.keeps_books && (!ctx.payment.incoming || ctx.payment.paired_code === "") && ctx.payment.method !== "stored_value"), NotPaired),
      Norn.refuseIf(ctx.invoice.status !== "issued" || ctx.payment.reversed || ctx.payment.is_reversal ||
        ctx.payment.is_refund !== (ctx.invoice.kind === "credit_note"), NotUsable),
      Norn.refuseIf(ctx.payment.provider.code !== ctx.invoice.debtor.code || ctx.payment.receiver.code !== ctx.invoice.creditor.code ||
        ctx.payment.currency_code !== ctx.invoice.currency_code, PartiesDiffer),
      Norn.refuseIf(ctx.payment.order_code !== "" && ctx.payment.order_code !== ctx.invoice.order_code, PaysAnotherOrder),
      Norn.refuseIf(ctx.payment.allocated + ctx.input.amount > ctx.payment.quantity || ctx.invoice.settled_amount + ctx.input.amount > ctx.invoice.amount, MoreThanOpen),
    ],
    write: {
      payment: { allocated: ctx.payment.allocated + ctx.input.amount },
      invoice: { settled_amount: ctx.invoice.settled_amount + ctx.input.amount },
      allocation: { kind: "payment", purpose: "settle", invoice: ctx.invoice, payment: ctx.payment, currency: ctx.invoice.currency_code, code: ctx.input.code, amount: E.round(ctx.input.amount, 6, "half_even"), payment_code: ctx.payment.code, run_code: "", slip_code: "", happened_at: ctx.payment.occurred_at, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const NotOneAccount = Norn.refusal(business, { code: "not_one_account", status: "precondition", message: "The invoice and the credit note have to be on the same account. Book one of them first, use another invoice, or pay the credit back." })
export const applyCredit = Norn.action(business, {
  id: "apply_credit",
  pins: { credit: Invoice, invoice: Invoice },
  produces: { allocation: Allocation },
  input: { code: Key, amount: Applied },
  refusal: [MissingValue, NotUsable, PartiesDiffer, NotOneAccount, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.invoice.status !== "issued" || ctx.credit.status !== "issued" || ctx.invoice.kind !== "invoice" || ctx.credit.kind !== "credit_note", NotUsable),
      Norn.refuseIf(ctx.credit.debtor.code !== ctx.invoice.creditor.code || ctx.credit.creditor.code !== ctx.invoice.debtor.code ||
        ctx.credit.currency_code !== ctx.invoice.currency_code, PartiesDiffer),
      Norn.refuseIf((ctx.invoice.creditor.keeps_ledger && ctx.credit.seller_account === "" && ctx.invoice.seller_account === "") || (ctx.invoice.debtor.keeps_ledger && ctx.credit.buyer_account === "" && ctx.invoice.buyer_account === "") ||
        (ctx.credit.seller_account !== "" && ctx.invoice.seller_account !== "" && ctx.credit.seller_account !== ctx.invoice.seller_account) ||
        (ctx.credit.buyer_account !== "" && ctx.invoice.buyer_account !== "" && ctx.credit.buyer_account !== ctx.invoice.buyer_account), NotOneAccount),
      Norn.refuseIf(ctx.credit.settled_amount + ctx.input.amount > ctx.credit.amount || ctx.invoice.settled_amount + ctx.input.amount > ctx.invoice.amount, MoreThanOpen),
    ],
    write: {
      credit: { settled_amount: ctx.credit.settled_amount + ctx.input.amount, seller_account: ctx.credit.seller_account === "" ? ctx.invoice.seller_account : ctx.credit.seller_account, buyer_account: ctx.credit.buyer_account === "" ? ctx.invoice.buyer_account : ctx.credit.buyer_account },
      invoice: { settled_amount: ctx.invoice.settled_amount + ctx.input.amount, seller_account: ctx.invoice.seller_account === "" ? ctx.credit.seller_account : ctx.invoice.seller_account, buyer_account: ctx.invoice.buyer_account === "" ? ctx.credit.buyer_account : ctx.invoice.buyer_account },
      allocation: { kind: "payment", purpose: "credit", invoice: ctx.invoice, credit: ctx.credit, currency: ctx.invoice.currency_code, code: ctx.input.code, amount: E.round(ctx.input.amount, 6, "half_even"), payment_code: "", run_code: "", slip_code: "", happened_at: ctx.now, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const applyRefund = Norn.action(business, {
  id: "apply_refund",
  pins: { payment: Payment, refund: Payment },
  produces: { allocation: Allocation },
  input: { code: Key, amount: Applied, currency: T.currency() },
  refusal: [PaysAnotherOrder, MissingValue, NotPaired, NotUsable, PartiesDiffer, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf((ctx.payment.provider.keeps_books && ctx.payment.receiver.keeps_books && (!ctx.payment.incoming || ctx.payment.paired_code === "") && ctx.payment.method !== "stored_value") || (ctx.refund.provider.keeps_books && ctx.refund.receiver.keeps_books && (!ctx.refund.incoming || ctx.refund.paired_code === "") && ctx.refund.method !== "stored_value"), NotPaired),
      Norn.refuseIf(ctx.payment.order_code !== "", PaysAnotherOrder),
      Norn.refuseIf(ctx.payment.reversed || ctx.payment.is_reversal || ctx.refund.reversed || ctx.refund.is_reversal || ctx.payment.is_refund || !ctx.refund.is_refund, NotUsable),
      Norn.refuseIf(ctx.payment.provider.code !== ctx.refund.receiver.code || ctx.payment.receiver.code !== ctx.refund.provider.code ||
        ctx.payment.currency_code !== ctx.input.currency || ctx.refund.currency_code !== ctx.input.currency, PartiesDiffer),
      Norn.refuseIf(ctx.payment.allocated + ctx.input.amount > ctx.payment.quantity || ctx.refund.allocated + ctx.input.amount > ctx.refund.quantity, MoreThanOpen),
    ],
    write: {
      payment: { allocated: ctx.payment.allocated + ctx.input.amount },
      refund: { allocated: ctx.refund.allocated + ctx.input.amount },
      allocation: { kind: "refund", purpose: "refund", payment: ctx.payment, refund: ctx.refund, currency: ctx.input.currency, code: ctx.input.code, amount: E.round(ctx.input.amount, 6, "half_even"), payment_code: ctx.payment.code, run_code: "", slip_code: "", happened_at: E.if(ctx.refund.occurred_at > ctx.payment.occurred_at, ctx.refund.occurred_at, ctx.payment.occurred_at), released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const CardsOut = Norn.refusal(business, { code: "cards_out", status: "conflict", message: "Gift cards were given out for this money. Take the unused cards back first." })

export const releasePayment = Norn.action(business, {
  id: "release_payment",
  pins: { allocation: Allocation, payment: Payment, invoice: Invoice },
  refusal: [NotUsable, CardsOut],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "settle" || (!ctx.payment.incoming && ((ctx.payment.is_refund && ctx.payment.claim_code !== "") || ctx.payment.paired_code !== "")) || (ctx.payment.method === "stored_value" && !ctx.payment.incoming), NotUsable), Norn.refuseIf(ctx.invoice.settled_amount - ctx.allocation.amount < ctx.invoice.cards_value, CardsOut)],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { claim_code: "", order_code: ctx.payment.shipment_code === "" ? "" : ctx.payment.order_code, allocated: E.max(E.round(ctx.payment.allocated - ctx.allocation.amount, 2, "half_even"), nothing) },
      invoice: { settled_amount: E.max(E.round(ctx.invoice.settled_amount - ctx.allocation.amount, 2, "half_even"), nothing) },
    },
  }),
})

export const releaseRefund = Norn.action(business, {
  id: "release_refund",
  pins: { allocation: Allocation, payment: Payment, refund: Payment },
  refusal: [NotUsable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "refund" || (!ctx.refund.incoming && (ctx.refund.claim_code !== "" || ctx.refund.paired_code !== "")), NotUsable)],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { allocated: E.max(E.round(ctx.payment.allocated - ctx.allocation.amount, 2, "half_even"), nothing) },
      refund: { allocated: E.max(E.round(ctx.refund.allocated - ctx.allocation.amount, 2, "half_even"), nothing) },
    },
  }),
})

export const releaseCredit = Norn.action(business, {
  id: "release_credit",
  pins: { allocation: Allocation, credit: Invoice, invoice: Invoice },
  refusal: [NotUsable, CardsOut],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "credit", NotUsable), Norn.refuseIf(ctx.invoice.settled_amount - ctx.allocation.amount < ctx.invoice.cards_value, CardsOut)],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      credit: { settled_amount: E.max(E.round(ctx.credit.settled_amount - ctx.allocation.amount, 2, "half_even"), nothing) },
      invoice: { settled_amount: E.max(E.round(ctx.invoice.settled_amount - ctx.allocation.amount, 2, "half_even"), nothing) },
    },
  }),
})
