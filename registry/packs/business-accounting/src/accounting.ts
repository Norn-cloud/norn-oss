import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const policyScope = { dimensions: ["org", "environment"] } as const
const access = { artifactId: "accounting.access.policy", version }
const partyType = "directory.Party"
const partyPin = { artifactId: "directory.Party.entity", version, kind: "entity" } as const
const currencyPin = { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" } as const
const one = { to: "one", from: "many", required: true } as const
const Id = Schema.Struct({ id: Schema.String })
const Empty = Schema.Struct({})
const Money = Norn.decimal(6)
const Currency = Norn.ref("core.code")
const ConfiguredCurrency = Norn.ref("iso4217.currency_code")
const Unit = Schema.NullOr(Norn.ref("ucum.unit_code"))
const accountKinds = ["asset", "liability", "equity", "revenue", "expense"] as const
const invoiceKinds = ["sales", "purchase", "intercompany", "credit_note"] as const
const taxCategories = ["standard", "zero_rated", "exempt", "reverse_charge", "withholding"] as const
const economicActions = ["transfer_ownership", "transfer_custody", "consume", "produce"] as const
const paymentDirections = ["inbound", "outbound", "internal", "owner_draw"] as const
const modalities = ["obligation", "permission", "prohibition"] as const

export const AccountKind = Norn.vocabulary({
  name: "accounting.account_kind", title: "Account kind", version, values: accountKinds,
})
export const InvoiceKind = Norn.vocabulary({
  name: "accounting.invoice_kind", title: "Invoice kind", version, values: invoiceKinds,
})
export const TaxCategory = Norn.vocabulary({
  name: "accounting.tax_category", title: "Tax category", version, values: taxCategories,
})
export const DefaultPostingPolicy = Norn.setting({
  id: "accounting.default_posting_policy", settingKey: "accounting.default_posting_policy",
  title: "Default accounting posting policy", version, scopeRequired: scope, valueType: "json",
  value: { periodStatus: "open", separatePreparerAndPoster: true, signedDebits: "positive" },
  effectiveFrom: "2026-01-01T00:00:00Z", review: { state: "proposed" },
})

const AccountFields = Schema.Struct({
  id: Schema.String, resource_code: Norn.ref("core.code"), account_name: Schema.String,
  account_kind: Norn.ref("accounting.account_kind"), quantity: Norn.ref("core.quantity"), unit: Unit,
  currency: Schema.NullOr(Currency), currency_code: ConfiguredCurrency, valuation_method: Schema.NullOr(Schema.Literals(["fifo", "moving_average"])),
  owner_id: Schema.String, custodian_id: Schema.String, active: Schema.Boolean,
})
export const Account = Norn.type({
  name: "accounting.Account", title: "Ledger account", version, implements: ["core.Resource"],
  dependencies: [partyPin, currencyPin], properties: AccountFields,
  defaults: { quantity: 0, active: true },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "owner_account_code", properties: ["owner_id", "resource_code"] },
  ],
  links: [
    { id: "owner", target: partyType, cardinality: one },
    { id: "custodian", target: partyType, cardinality: one },
  ],
})

const PeriodFields = Schema.Struct({
  id: Schema.String, period_code: Norn.ref("core.code"), starts_at: Norn.ref("core.time.instant"),
  ends_at: Norn.ref("core.time.instant"), timezone: Schema.NullOr(Norn.ref("core.time.iana_timezone")),
  status: Schema.Literals(["open", "soft_closed", "closed"]), org_party_id: Schema.String,
})
export const FiscalPeriod = Norn.type({
  name: "accounting.FiscalPeriod", title: "Fiscal period", version, implements: ["core.TimeInterval"],
  dependencies: [partyPin], properties: PeriodFields, defaults: { status: "open" },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "organization_period", properties: ["org_party_id", "period_code"] },
  ],
  links: [{ id: "organization", target: partyType, cardinality: one }],
  lifecycles: [{
    property: "status", initial: ["open"], terminal: ["closed"], transitions: [
      { id: "soft_close", from: ["open"], to: "soft_closed" },
      { id: "reopen", from: ["soft_closed"], to: "open" },
      { id: "close", from: ["soft_closed"], to: "closed" },
    ],
  }],
})

const providerLink = { id: "provider", target: partyType, cardinality: one } as const
const receiverLink = { id: "receiver", target: partyType, cardinality: one } as const
const resourceLink = { id: "resource", target: Account, cardinality: one } as const
const fulfilsLink = { id: "fulfils", target: "core.Commitment", cardinality: { to: "one", from: "many" } } as const
const providerSlice = { name: "provider", type: partyType, key: { input: "provider_id" } } as const
const receiverSlice = { name: "receiver", type: partyType, key: { input: "receiver_id" } } as const
const resourceSlice = { name: "resource", type: Account, key: { input: "resource_id" } } as const
const linkProvider = { link: "provider", targetType: partyType, targetIdField: "provider_id" } as const
const linkReceiver = { link: "receiver", targetType: partyType, targetIdField: "receiver_id" } as const
const linkResource = { link: "resource", targetType: Account, targetIdField: "resource_id" } as const
const PartySlice = Schema.Struct({
  id: Schema.String, party_code: Schema.String, display_name: Schema.String, kind: Schema.String,
  org_unit_id: Schema.optionalKey(Schema.NullOr(Schema.String)), active: Schema.Boolean,
})

const JournalFields = Schema.Struct({
  id: Schema.String, entry_no: Norn.ref("core.code"), action: Schema.Literals(economicActions), occurred_at: Norn.ref("iso8601.timestamp"),
  quantity: Norn.ref("core.quantity"), unit: Unit, currency: Schema.NullOr(Currency),
  provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String,
  valuation_currency: Currency, is_reversal: Schema.Boolean, period_id: Schema.String,
  reverses_id: Schema.NullOr(Schema.String), line_count: Schema.Int,
  status: Schema.Literals(["draft", "posted", "reversed"]), pair_phase: Schema.Literals(["ready", "staged"]),
  prepared_by: Schema.String, posted_by: Schema.NullOr(Schema.String),
})
export const JournalEntry = Norn.type({
  name: "accounting.JournalEntry", title: "Journal entry", version,
  implements: ["core.ValuedEvent", "core.ReversibleEvent"], consumption: "affine",
  dependencies: [partyPin, currencyPin], properties: JournalFields,
  protected: ["prepared_by"],
  immutableAfterCreate: ["entry_no", "action", "occurred_at", "quantity", "unit", "currency", "valuation_currency",
    "is_reversal", "period_id", "reverses_id", "provider_id", "receiver_id", "resource_id", "prepared_by"],
  defaults: { status: "draft", is_reversal: false, line_count: 0, pair_phase: "ready" },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "entry_number", properties: ["entry_no"] },
  ],
  links: [
    providerLink, receiverLink, resourceLink, fulfilsLink,
    { id: "period", target: FiscalPeriod, cardinality: one },
    { id: "reverses", target: "accounting.JournalEntry", cardinality: { to: "one", from: "one" } },
  ],
  lifecycles: [{
    property: "status", initial: ["draft"], terminal: ["reversed"], endings: { reversed: "cancelled" },
    transitions: [
      { id: "post", from: ["draft"], to: "posted" },
      { id: "reverse", from: ["posted"], to: "reversed" },
    ],
  }, {
    property: "pair_phase", initial: ["ready"], terminal: [], transitions: [
      { id: "stage_pair", from: ["ready"], to: "staged" },
      { id: "start_next_pair", from: ["staged"], to: "ready" },
    ],
  }],
})
const LineFields = Schema.Struct({
  id: Schema.String, journal_entry_id: Schema.String, account_id: Schema.String,
  account_code: Norn.ref("core.code"), amount: Norn.ref("core.money_amount"),
  currency: Currency, memo: Schema.String, paired_line_id: Schema.String, source_line_id: Schema.String,
})
export const LedgerLine = Norn.type({
  name: "accounting.LedgerLine", title: "Signed ledger line", version, implements: ["core.ValuedLedgerEffect"],
  dependencies: [currencyPin], properties: LineFields, immutable: true,
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "source_once_per_entry", properties: ["journal_entry_id", "source_line_id"] },
  ],
  links: [
    { id: "event", target: JournalEntry, inverse: "effects", cardinality: one },
    { id: "account", target: Account, cardinality: one },
  ],
})

const InvoiceFields = Schema.Struct({
  id: Schema.String, invoice_no: Norn.ref("core.code"), invoice_kind: Norn.ref("accounting.invoice_kind"),
  amount: Norn.ref("core.money_amount"), currency: Currency, currency_code: ConfiguredCurrency, due_date: Norn.ref("iso8601.date"),
  invoice_date: Norn.ref("iso8601.date"), status: Schema.Literals(["draft", "issued", "partially_settled", "settled", "voided"]),
  creditor_id: Schema.String, debtor_id: Schema.String, tax_category: Norn.ref("accounting.tax_category"),
  prepared_by: Schema.String, approved_by: Schema.NullOr(Schema.String), allocated_amount: Money, remaining_amount: Money,
})
export const Invoice = Norn.type({
  name: "accounting.Invoice", title: "Invoice claim", version, implements: ["core.Claim"], consumption: "affine",
  dependencies: [partyPin, currencyPin], properties: InvoiceFields, protected: ["prepared_by"],
  immutableAfterCreate: ["invoice_no", "invoice_kind", "amount", "currency", "due_date", "invoice_date",
    "creditor_id", "debtor_id", "tax_category", "prepared_by"],
  defaults: { status: "draft", allocated_amount: 0 },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "creditor_invoice_number", properties: ["creditor_id", "invoice_no"] },
  ],
  links: [
    { id: "creditor", target: partyType, cardinality: one },
    { id: "debtor", target: partyType, cardinality: one },
    { id: "arises_from", target: "core.Commitment", cardinality: { to: "one", from: "many" } },
  ],
  lifecycles: [{
    property: "status", initial: ["draft"], terminal: ["settled", "voided"],
    endings: { settled: "completed", voided: "cancelled" },
    transitions: [
      { id: "issue", from: ["draft"], to: "issued" },
      { id: "allocate", from: ["issued"], to: "partially_settled" },
      { id: "unallocate", from: ["partially_settled"], to: "issued" },
      { id: "settle", from: ["partially_settled"], to: "settled" },
      { id: "void", from: ["draft", "issued"], to: "voided" },
    ],
  }],
})

const PaymentFields = Schema.Struct({
  id: Schema.String, payment_ref: Norn.ref("core.code"), action: Schema.Literals(economicActions), occurred_at: Norn.ref("iso8601.timestamp"),
  quantity: Norn.ref("core.quantity"), unit: Unit, currency: Schema.NullOr(Currency),
  provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String,
  is_reversal: Schema.Boolean, payment_direction: Schema.Literals(paymentDirections),
  status: Schema.Literals(["draft", "approved", "settled", "reversed"]),
  prepared_by: Schema.String, approved_by: Schema.NullOr(Schema.String),
})
export const Payment = Norn.type({
  name: "accounting.Payment", title: "Payment event", version,
  implements: ["core.EconomicEvent", "core.ReversibleEvent"], consumption: "affine",
  dependencies: [partyPin, currencyPin], properties: PaymentFields, protected: ["prepared_by"],
  immutableAfterCreate: ["payment_ref", "action", "occurred_at", "quantity", "unit", "currency", "is_reversal",
    "payment_direction", "provider_id", "receiver_id", "resource_id", "prepared_by"],
  defaults: { status: "draft", is_reversal: false },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "payment_reference", properties: ["payment_ref"] },
  ],
  links: [providerLink, receiverLink, resourceLink, fulfilsLink, { id: "reverses", target: "accounting.Payment", cardinality: { to: "one", from: "one" } }],
  lifecycles: [{
    property: "status", initial: ["draft"], terminal: ["reversed"], endings: { reversed: "cancelled" },
    transitions: [
      { id: "approve", from: ["draft"], to: "approved" },
      { id: "settle", from: ["approved"], to: "settled" },
      { id: "reverse", from: ["settled"], to: "reversed" },
    ],
  }],
})

const AllocationFields = Schema.Struct({
  id: Schema.String, payment_id: Schema.String, invoice_id: Schema.String,
  action: Schema.Literals(economicActions), occurred_at: Norn.ref("iso8601.timestamp"),
  quantity: Norn.ref("core.quantity"), unit: Unit, currency: Schema.NullOr(Currency),
  provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String, status: Schema.Literals(["applied", "released"]),
  applied_quantity: Norn.decimal(6, { additivity: { kind: "additive" } }),
})
export const PaymentAllocation = Norn.type({
  name: "accounting.PaymentAllocation", title: "Payment allocation", version,
  implements: ["core.EconomicEvent"], consumption: "affine",
  dependencies: [partyPin, currencyPin], properties: AllocationFields, defaults: { status: "applied" },
  immutableAfterCreate: ["payment_id", "invoice_id", "action", "occurred_at", "quantity", "applied_quantity", "unit", "currency",
    "provider_id", "receiver_id", "resource_id"],
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    providerLink, receiverLink, resourceLink, fulfilsLink,
    { id: "reverses", target: "core.EconomicEvent", cardinality: { to: "one", from: "one" } },
    { id: "payment", target: Payment, cardinality: one },
    { id: "invoice", target: Invoice, cardinality: one },
  ],
  lifecycles: [{
    property: "status", initial: ["applied"], terminal: ["released"], endings: { released: "cancelled" },
    transitions: [{ id: "release", from: ["applied"], to: "released" }],
  }],
})

const TaxInput = Schema.Struct({
  id: Schema.String, authority: Schema.String, modality: Schema.Literals(modalities), summary: Schema.String,
  tax_category: Schema.Literals(taxCategories), rate_bps: Schema.Int, intercompany_allowed: Schema.Boolean,
})
export const TaxRule = Norn.type({
  name: "accounting.TaxRule", title: "Tax rule", version, extends: "gov.Norm",
  properties: Schema.Struct({
    id: Schema.String, authority: Schema.String, modality: Schema.Literals(modalities), summary: Schema.String,
    tax_category: Norn.ref("accounting.tax_category"), rate_bps: Schema.Int,
    intercompany_allowed: Schema.Boolean, active: Schema.Boolean,
  }),
  defaults: { active: true },
})

export const JournalPostingAuthority = Norn.law("posting_authority", {
  on: JournalEntry, when: entry => entry.status !== "draft",
  must: entry => entry.posted_by !== null && entry.posted_by !== entry.prepared_by && entry.line_count >= 2,
  because: "A posted entry has ledger effects and a poster independent of its preparer.",
})
export const InvoiceAllocationBounds = Norn.law("claim_allocation_bounds", {
  on: Invoice,
  must: invoice => invoice.allocated_amount >= 0 && invoice.allocated_amount <= invoice.amount &&
    invoice.remaining_amount === invoice.amount - invoice.allocated_amount &&
    (invoice.status !== "settled" || invoice.allocated_amount === invoice.amount),
  because: "A claim can be settled only for its full amount and cannot be over-allocated.",
})
// Synchronous rules validate the full captured record against closed schemas.
const AccountSlice = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, account_name: Schema.String, account_kind: Schema.String,
  quantity: Money, unit: Schema.optionalKey(Schema.NullOr(Schema.String)), currency: Schema.NullOr(Schema.String),
  currency_code: Schema.String, valuation_method: Schema.optionalKey(Schema.NullOr(Schema.String)),
  owner_id: Schema.String, custodian_id: Schema.String, active: Schema.Boolean,
})
const PeriodSlice = Schema.Struct({
  id: Schema.String, period_code: Schema.String, starts_at: Norn.timestamp("utc"), ends_at: Norn.timestamp("utc"),
  timezone: Schema.optionalKey(Schema.NullOr(Schema.String)), status: Schema.String, org_party_id: Schema.String,
})
const JournalSlice = Schema.Struct({
  id: Schema.String, entry_no: Schema.String, action: Schema.String, occurred_at: Norn.timestamp("utc"), quantity: Money,
  unit: Schema.optionalKey(Schema.NullOr(Schema.String)), currency: Schema.NullOr(Schema.String),
  provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String,
  valuation_currency: Schema.String, period_id: Schema.String, is_reversal: Schema.Boolean,
  reverses_id: Schema.optionalKey(Schema.NullOr(Schema.String)), line_count: Schema.Int, pair_phase: Schema.String,
  status: Schema.String, prepared_by: Schema.String, posted_by: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
const LineSlice = Schema.Struct({
  id: Schema.String, journal_entry_id: Schema.String, account_id: Schema.String, account_code: Schema.String,
  amount: Money, currency: Schema.String, memo: Schema.String, paired_line_id: Schema.String, source_line_id: Schema.String,
})
const InvoiceSlice = Schema.Struct({
  id: Schema.String, invoice_no: Schema.String, invoice_kind: Schema.String, amount: Money,
  currency: Schema.String, currency_code: Schema.String, due_date: Norn.date(), invoice_date: Norn.date(),
  status: Schema.String, creditor_id: Schema.String, debtor_id: Schema.String, tax_category: Schema.String,
  prepared_by: Schema.String, approved_by: Schema.optionalKey(Schema.NullOr(Schema.String)),
  allocated_amount: Money, remaining_amount: Money,
})
const PaymentSlice = Schema.Struct({
  id: Schema.String, payment_ref: Schema.String, action: Schema.String, occurred_at: Norn.timestamp("utc"),
  quantity: Money, unit: Schema.optionalKey(Schema.NullOr(Schema.String)), currency: Schema.NullOr(Schema.String),
  provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String,
  is_reversal: Schema.Boolean, payment_direction: Schema.String, status: Schema.String,
  prepared_by: Schema.String, approved_by: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
const AllocationSlice = Schema.Struct({
  id: Schema.String, payment_id: Schema.String, invoice_id: Schema.String, action: Schema.String,
  occurred_at: Norn.timestamp("utc"), quantity: Money, unit: Schema.optionalKey(Schema.NullOr(Schema.String)),
  currency: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String,
  status: Schema.String, applied_quantity: Money,
})

const OpenAccountInput = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, account_name: Schema.String,
  account_kind: Schema.Literals(accountKinds), currency: Schema.String, currency_code: Schema.String,
  owner_id: Schema.String, custodian_id: Schema.String,
})
export const OpenAccount = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.account.open", title: "Open a monetary ledger account", dependencies: [partyPin],
  input: OpenAccountInput, output: Id,
  derive: [{ field: "currency_code", inputRequired: false,
    expression: Norn.expression(OpenAccountInput, input => input.currency) }],
  slice: [
    { name: "owner", type: partyType, key: { input: "owner_id" } },
    { name: "custodian", type: partyType, key: { input: "custodian_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: OpenAccountInput, slice: Schema.Struct({ owner: PartySlice, custodian: PartySlice }),
  }), ctx => ctx.slice.owner.active && ctx.slice.custodian.active && ctx.input.account_name.trim() !== "")],
  createLinks: [
    { link: "owner", targetType: partyType, targetIdField: "owner_id" },
    { link: "custodian", targetType: partyType, targetIdField: "custodian_id" },
  ],
  effect: { kind: "upsert_input_object", type: Account, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Account, change: "created" }],
})

const OpenPeriodInput = Schema.Struct({
  id: Schema.String, period_code: Schema.String, starts_at: Norn.timestamp("utc"), ends_at: Norn.timestamp("utc"),
  timezone: Schema.optionalKey(Schema.NullOr(Schema.String)), org_party_id: Schema.String,
})
export const OpenFiscalPeriod = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.fiscal_period.open", title: "Open an organization's fiscal period", dependencies: [partyPin],
  input: OpenPeriodInput, output: Id, slice: [{ name: "organization", type: partyType, key: { input: "org_party_id" } }],
  preconditions: [Norn.expression(Schema.Struct({
    input: OpenPeriodInput, slice: Schema.Struct({ organization: PartySlice }),
  }), ctx => ctx.slice.organization.active && ctx.slice.organization.kind === "organization" &&
    Norn.timestampBefore(ctx.input.starts_at, ctx.input.ends_at))],
  createLinks: [{ link: "organization", targetType: partyType, targetIdField: "org_party_id" }],
  effect: { kind: "upsert_input_object", type: FiscalPeriod, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: FiscalPeriod, change: "created" }],
})
export const SoftClosePeriod = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.fiscal_period.soft_close", title: "Soft-close a fiscal period", input: Id, output: Id,
  effect: { kind: "fire_transition", type: FiscalPeriod, objectIdField: "id", lifecycle: "status", transition: "soft_close" },
  writes: [{ type: FiscalPeriod, change: "modified" }],
})
export const ReopenPeriod = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.fiscal_period.reopen", title: "Reopen a soft-closed fiscal period", input: Id, output: Id,
  effect: { kind: "fire_transition", type: FiscalPeriod, objectIdField: "id", lifecycle: "status", transition: "reopen" },
  writes: [{ type: FiscalPeriod, change: "modified" }],
})
export const ClosePeriod = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.fiscal_period.close", title: "Close a fiscal period", input: Id, output: Id,
  effect: { kind: "fire_transition", type: FiscalPeriod, objectIdField: "id", lifecycle: "status", transition: "close" },
  writes: [{ type: FiscalPeriod, change: "modified" }],
})

const JournalInput = Schema.Struct({
  id: Schema.String, entry_no: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String, period_id: Schema.String,
  occurred_at: Norn.timestamp("utc"), quantity: Money, currency: Schema.String, prepared_by: Schema.String,
  action: Schema.String, valuation_currency: Schema.String,
})
const JournalContext = Schema.Struct({
  input: JournalInput,
  slice: Schema.Struct({ provider: PartySlice, receiver: PartySlice, resource: AccountSlice, period: PeriodSlice }),
})
const periodInputSlice = { name: "period", type: FiscalPeriod, key: { input: "period_id" } } as const
const linkPeriod = { link: "period", targetType: FiscalPeriod, targetIdField: "period_id" } as const
const monetaryAction = Norn.expression(Empty, () => "transfer_ownership")
export const PrepareJournalEntry = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.journal_entry.prepare", title: "Prepare a journal entry in an open period", dependencies: [partyPin],
  input: JournalInput, output: Id, fromCaller: ["prepared_by"], slice: [providerSlice, receiverSlice, resourceSlice, periodInputSlice], createLinks: [linkProvider, linkReceiver, linkResource, linkPeriod],
  derive: [
    { field: "action", inputRequired: false, expression: monetaryAction },
    { field: "valuation_currency", inputRequired: false, expression: Norn.expression(JournalInput, input => input.currency) },
  ],
  preconditions: [Norn.expression(JournalContext, ctx =>
    ctx.slice.provider.active && ctx.slice.receiver.active && ctx.slice.resource.active &&
    ctx.slice.resource.owner_id === ctx.slice.period.org_party_id && (ctx.slice.resource.currency ?? "") === ctx.input.currency &&
    ctx.slice.period.status === "open" && ctx.input.quantity > 0 &&
    Norn.timestampAtOrBefore(ctx.slice.period.starts_at, ctx.input.occurred_at) &&
    Norn.timestampBefore(ctx.input.occurred_at, ctx.slice.period.ends_at))],
  effect: { kind: "upsert_input_object", type: JournalEntry, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: JournalEntry, change: "created" }],
})

const PairInput = Schema.Struct({
  id: Schema.String, debit_id: Schema.String, credit_id: Schema.String,
  debit_account_id: Schema.String, credit_account_id: Schema.String, memo: Schema.String,
  debit_amount: Money, credit_amount: Money, editor: Schema.String,
  line_count: Schema.Int, valuation_currency: Schema.String, debit_code: Schema.String,
  credit_code: Schema.String, debit_source: Schema.String, credit_source: Schema.String,
})
const PairValues = Schema.Struct({
  id: Schema.String, debit_id: Schema.String, credit_id: Schema.String,
  debit_account_id: Schema.String, credit_account_id: Schema.String, memo: Schema.String,
  debit_amount: Money, credit_amount: Money, editor: Schema.String,
  debit_code: Schema.String, credit_code: Schema.String, valuation_currency: Schema.String,
  debit_source: Schema.String, credit_source: Schema.String, line_count: Schema.Int,
  original_debit_id: Schema.optionalKey(Schema.String), original_credit_id: Schema.optionalKey(Schema.String),
})
const LineValues = Schema.Struct({
  id: Schema.String, journal_entry_id: Schema.String, account_id: Schema.String, account_code: Schema.String,
  amount: Money, currency: Schema.String, memo: Schema.String, paired_line_id: Schema.String, source_line_id: Schema.String,
})
const PairDecisionInput = Schema.Struct({
  event: Schema.Struct({ input: PairValues, actor: Schema.String, operationId: Schema.String }),
  slice: Schema.Struct({
    entry: JournalSlice, period: PeriodSlice, debit: Schema.optionalKey(AccountSlice), credit: Schema.optionalKey(AccountSlice),
    original_debit: Schema.optionalKey(LineSlice), original_credit: Schema.optionalKey(LineSlice),
    debit_account: Schema.optionalKey(AccountSlice), credit_account: Schema.optionalKey(AccountSlice),
  }),
})
const RecordPair = Norn.decision({
  id: "accounting.journal_entry.record_pair", title: "Record debit and credit in one transaction",
  version, contract: "decide", scopeRequired: scope, input: PairDecisionInput,
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("create"), objectType: Schema.Literal("accounting.LedgerLine"), key: Schema.String, values: LineValues,
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [
    { op: "create", objectType: "accounting.LedgerLine", key: ctx.event.input.debit_id, values: {
      id: ctx.event.input.debit_id, journal_entry_id: ctx.event.input.id, account_id: ctx.event.input.debit_account_id,
      account_code: ctx.event.input.debit_code, amount: ctx.event.input.debit_amount, currency: ctx.event.input.valuation_currency,
      memo: ctx.event.input.memo, paired_line_id: ctx.event.input.credit_id, source_line_id: ctx.event.input.debit_source,
    } },
    { op: "create", objectType: "accounting.LedgerLine", key: ctx.event.input.credit_id, values: {
      id: ctx.event.input.credit_id, journal_entry_id: ctx.event.input.id, account_id: ctx.event.input.credit_account_id,
      account_code: ctx.event.input.credit_code, amount: ctx.event.input.credit_amount, currency: ctx.event.input.valuation_currency,
      memo: ctx.event.input.memo, paired_line_id: ctx.event.input.debit_id, source_line_id: ctx.event.input.credit_source,
    } },
  ],
  commands: [], timers: [],
}))

const entrySlice = { name: "entry", type: JournalEntry, key: { input: "id" } } as const
const entryPeriodSlice = { name: "period", type: FiscalPeriod, key: { property: { from: "entry", property: "period_id" } } } as const
const pairLinks = [
  { source: { objectType: "accounting.LedgerLine", idField: "debit_id" }, link: "event", targetType: JournalEntry, targetIdField: "id" },
  { source: { objectType: "accounting.LedgerLine", idField: "debit_id" }, link: "account", targetType: Account, targetIdField: "debit_account_id" },
  { source: { objectType: "accounting.LedgerLine", idField: "credit_id" }, link: "event", targetType: JournalEntry, targetIdField: "id" },
  { source: { objectType: "accounting.LedgerLine", idField: "credit_id" }, link: "account", targetType: Account, targetIdField: "credit_account_id" },
] as const
const pairWrites = [{ type: JournalEntry, change: "modified" }, { type: LedgerLine, change: "created" }] as const
const appendPair = {
  kind: "fire_transition", type: JournalEntry, objectIdField: "id", lifecycle: "pair_phase",
  transition: "stage_pair", setFields: { line_count: "line_count" },
} as const
const CountContext = Schema.Struct({ slice: Schema.Struct({ entry: Schema.Struct({
  line_count: Schema.Int, valuation_currency: Schema.String,
}) }) })
const incrementLineCount = { field: "line_count", inputRequired: false,
    expression: Norn.expression(CountContext, ctx => ctx.slice.entry.line_count + 2, { root: "context" }) } as const
const derivePairCurrency = { field: "valuation_currency", inputRequired: false,
    expression: Norn.expression(CountContext, ctx => ctx.slice.entry.valuation_currency, { root: "context" }) } as const

const PairContext = Schema.Struct({
  input: PairInput,
  slice: Schema.Struct({ entry: JournalSlice, period: PeriodSlice, debit: AccountSlice, credit: AccountSlice }),
})
export const AddLedgerPair = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.journal_entry.add_pair", title: "Add signed ledger lines to a draft journal entry",
  input: PairInput, output: Id, fromCaller: ["editor"],
  slice: [
    entrySlice, entryPeriodSlice,
    { name: "debit", type: Account, key: { input: "debit_account_id" } },
    { name: "credit", type: Account, key: { input: "credit_account_id" } },
  ],
  derive: [
    incrementLineCount, derivePairCurrency,
    { field: "debit_code", inputRequired: false,
      expression: Norn.expression(PairContext, ctx => ctx.slice.debit.resource_code, { root: "context" }) },
    { field: "credit_code", inputRequired: false,
      expression: Norn.expression(PairContext, ctx => ctx.slice.credit.resource_code, { root: "context" }) },
    { field: "debit_source", inputRequired: false, expression: Norn.expression(PairInput, input => input.debit_id) },
    { field: "credit_source", inputRequired: false, expression: Norn.expression(PairInput, input => input.credit_id) },
  ],
  preconditions: [Norn.expression(PairContext, ctx =>
    ctx.slice.entry.status === "draft" && ctx.input.editor === ctx.slice.entry.prepared_by &&
    !ctx.slice.entry.is_reversal && ctx.slice.period.status === "open" &&
    ctx.input.debit_id !== ctx.input.credit_id && ctx.input.debit_account_id !== ctx.input.credit_account_id &&
    ctx.input.debit_amount > 0 && ctx.input.credit_amount < 0 && ctx.slice.debit.active && ctx.slice.credit.active &&
    ctx.slice.debit.owner_id === ctx.slice.period.org_party_id && ctx.slice.credit.owner_id === ctx.slice.period.org_party_id &&
    (ctx.slice.debit.currency ?? "") === ctx.slice.entry.valuation_currency &&
    (ctx.slice.credit.currency ?? "") === ctx.slice.entry.valuation_currency)],
  effect: appendPair, createLinks: pairLinks, synchronousRule: RecordPair, writes: pairWrites,
})

const NextPairInput = Schema.Struct({ id: Schema.String, editor: Schema.String })
export const StartNextLedgerPair = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "accounting.journal_entry.start_next_pair", title: "Open the next pair of lines on a draft journal",
  input: NextPairInput, output: Id, fromCaller: ["editor"], slice: [entrySlice, entryPeriodSlice],
  preconditions: [Norn.expression(Schema.Struct({ input: NextPairInput, slice: Schema.Struct({
    entry: JournalSlice, period: PeriodSlice,
  }) }), ctx => ctx.slice.entry.status === "draft" && ctx.input.editor === ctx.slice.entry.prepared_by &&
    ctx.slice.period.status === "open")],
  effect: { kind: "fire_transition", type: JournalEntry, objectIdField: "id", lifecycle: "pair_phase", transition: "start_next_pair" },
  writes: [{ type: JournalEntry, change: "modified" }],
})

const PostInput = Schema.Struct({ id: Schema.String, posted_by: Schema.String })
const PostContext = Schema.Struct({ slice: Schema.Struct({ entry: JournalSlice, period: PeriodSlice }) })
const postJournal = { kind: "fire_transition", type: JournalEntry, objectIdField: "id", lifecycle: "status",
  transition: "post", setFields: { posted_by: "posted_by" } } as const
export const PostJournalEntry = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.journal_entry.post", title: "Post a prepared journal entry independently",
  input: PostInput, output: Id, fromCaller: ["posted_by"], independentOf: ["prepared_by"],
  slice: [entrySlice, entryPeriodSlice],
  preconditions: [Norn.expression(PostContext, ctx => !ctx.slice.entry.is_reversal &&
    ctx.slice.period.status === "open" && ctx.slice.entry.line_count >= 2)],
  effect: postJournal, writes: [{ type: JournalEntry, change: "modified" }],
})

const ReversalInput = Schema.Struct({
  id: Schema.String, entry_no: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String, period_id: Schema.String,
  occurred_at: Norn.timestamp("utc"), reverses_id: Schema.String, prepared_by: Schema.String,
  is_reversal: Schema.Boolean, action: Schema.String, quantity: Money,
  currency: Schema.String, valuation_currency: Schema.String,
})
const reversalOriginalSlice = { name: "original", type: JournalEntry, key: { input: "reverses_id" } } as const
const ReversalContext = Schema.Struct({
  input: ReversalInput,
  slice: Schema.Struct({ original: JournalSlice, period: PeriodSlice, original_period: PeriodSlice }),
})
export const PrepareJournalReversal = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.journal_entry.prepare_reversal", title: "Prepare a linked journal reversal",
  dependencies: [partyPin], input: ReversalInput, output: Id, fromCaller: ["prepared_by"],
  slice: [
    providerSlice, receiverSlice, resourceSlice, periodInputSlice, reversalOriginalSlice,
    { name: "original_period", type: FiscalPeriod, key: { property: { from: "original", property: "period_id" } } },
  ],
  createLinks: [linkProvider, linkReceiver, linkResource, linkPeriod, { link: "reverses", targetType: JournalEntry, targetIdField: "reverses_id" }],
  derive: [
    { field: "is_reversal", inputRequired: false, expression: Norn.expression(Empty, () => true) },
    { field: "action", inputRequired: false, expression: monetaryAction },
    { field: "quantity", inputRequired: false,
      expression: Norn.expression(ReversalContext, ctx => ctx.slice.original.quantity, { root: "context" }) },
    { field: "currency", inputRequired: false,
      expression: Norn.expression(ReversalContext, ctx => ctx.slice.original.valuation_currency, { root: "context" }) },
    { field: "valuation_currency", inputRequired: false,
      expression: Norn.expression(ReversalContext, ctx => ctx.slice.original.valuation_currency, { root: "context" }) },
  ],
  preconditions: [Norn.expression(ReversalContext, ctx =>
    ctx.slice.original.status === "posted" && !ctx.slice.original.is_reversal &&
    ctx.input.provider_id === ctx.slice.original.receiver_id && ctx.input.receiver_id === ctx.slice.original.provider_id &&
    ctx.input.resource_id === ctx.slice.original.resource_id &&
    ctx.slice.period.status === "open" && ctx.slice.period.org_party_id === ctx.slice.original_period.org_party_id &&
    Norn.timestampAtOrBefore(ctx.slice.original.occurred_at, ctx.input.occurred_at) &&
    Norn.timestampAtOrBefore(ctx.slice.period.starts_at, ctx.input.occurred_at) &&
    Norn.timestampBefore(ctx.input.occurred_at, ctx.slice.period.ends_at))],
  effect: { kind: "upsert_input_object", type: JournalEntry, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: JournalEntry, change: "created" }],
})

const MirrorInput = Schema.Struct({
  id: Schema.String, debit_id: Schema.String, credit_id: Schema.String,
  debit_account_id: Schema.String, credit_account_id: Schema.String, memo: Schema.String, editor: Schema.String,
  original_debit_id: Schema.String, original_credit_id: Schema.String,
  line_count: Schema.Int, valuation_currency: Schema.String, debit_code: Schema.String, credit_code: Schema.String,
  debit_source: Schema.String, credit_source: Schema.String, debit_amount: Money, credit_amount: Money,
})
const MirrorContext = Schema.Struct({
  input: MirrorInput,
  slice: Schema.Struct({ entry: JournalSlice, period: PeriodSlice, original_debit: LineSlice, original_credit: LineSlice }),
})
export const AddReversalPair = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.journal_entry.add_reversal_pair", title: "Mirror an original pair on its reversal",
  input: MirrorInput, output: Id, fromCaller: ["editor"],
  slice: [
    entrySlice, entryPeriodSlice,
    { name: "original_debit", type: LedgerLine, key: { input: "original_debit_id" } },
    { name: "original_credit", type: LedgerLine, key: { input: "original_credit_id" } },
    { name: "debit_account", type: Account, key: { input: "debit_account_id" } },
    { name: "credit_account", type: Account, key: { input: "credit_account_id" } },
  ],
  derive: [
    incrementLineCount, derivePairCurrency,
    { field: "debit_amount", inputRequired: false,
      expression: Norn.expression(MirrorContext, ctx => 0 - ctx.slice.original_credit.amount, { root: "context" }) },
    { field: "credit_amount", inputRequired: false,
      expression: Norn.expression(MirrorContext, ctx => 0 - ctx.slice.original_debit.amount, { root: "context" }) },
    { field: "debit_code", inputRequired: false,
      expression: Norn.expression(MirrorContext, ctx => ctx.slice.original_credit.account_code, { root: "context" }) },
    { field: "credit_code", inputRequired: false,
      expression: Norn.expression(MirrorContext, ctx => ctx.slice.original_debit.account_code, { root: "context" }) },
    { field: "debit_source", inputRequired: false, expression: Norn.expression(MirrorInput, input => input.original_credit_id) },
    { field: "credit_source", inputRequired: false, expression: Norn.expression(MirrorInput, input => input.original_debit_id) },
  ],
  preconditions: [Norn.expression(MirrorContext, ctx =>
    ctx.slice.entry.status === "draft" && ctx.input.editor === ctx.slice.entry.prepared_by &&
    ctx.slice.entry.is_reversal && ctx.slice.period.status === "open" &&
    ctx.input.debit_id !== ctx.input.credit_id && ctx.slice.original_debit.amount > 0 && ctx.slice.original_credit.amount < 0 &&
    ctx.slice.original_debit.journal_entry_id === (ctx.slice.entry.reverses_id ?? "") &&
    ctx.slice.original_debit.paired_line_id === ctx.input.original_credit_id &&
    ctx.input.debit_account_id === ctx.slice.original_credit.account_id &&
    ctx.input.credit_account_id === ctx.slice.original_debit.account_id)],
  effect: appendPair, createLinks: pairLinks, synchronousRule: RecordPair, writes: pairWrites,
})

const ReversePostInput = Schema.Struct({ id: Schema.String, posted_by: Schema.String, reverses_id: Schema.String })
const MarkJournalReversed = Norn.decision({
  id: "accounting.journal_entry.mark_original_reversed", title: "Mark the original reversed atomically with posting",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ entry: JournalSlice, period: PeriodSlice, original: JournalSlice }),
    event: Schema.Struct({ input: ReversePostInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("transition"), objectType: Schema.Literal("accounting.JournalEntry"), key: Schema.String,
      lifecycle: Schema.Literal("status"), transition: Schema.Literal("reverse"),
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{ op: "transition", objectType: "accounting.JournalEntry", key: ctx.event.input.reverses_id, lifecycle: "status", transition: "reverse" }],
  commands: [], timers: [],
}))
export const PostJournalReversal = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.journal_entry.reverse", title: "Post the complete journal reversal and close its original",
  input: ReversePostInput, output: Id, fromCaller: ["posted_by"], independentOf: ["prepared_by"],
  slice: [entrySlice, entryPeriodSlice, reversalOriginalSlice],
  preconditions: [Norn.expression(Schema.Struct({
    input: ReversePostInput, slice: Schema.Struct({ entry: JournalSlice, period: PeriodSlice, original: JournalSlice }),
  }), ctx => ctx.slice.entry.is_reversal && (ctx.slice.entry.reverses_id ?? "") === ctx.input.reverses_id &&
    ctx.slice.original.status === "posted" && ctx.slice.period.status === "open" &&
    ctx.slice.entry.line_count === ctx.slice.original.line_count && ctx.slice.entry.line_count >= 2)],
  effect: postJournal, synchronousRule: MarkJournalReversed, writes: [{ type: JournalEntry, change: "modified" }],
})

const InvoiceInput = Schema.Struct({
  id: Schema.String, invoice_no: Schema.String, invoice_kind: Schema.Literals(invoiceKinds),
  amount: Money, currency: Schema.String, currency_code: Schema.String, due_date: Norn.date(), invoice_date: Norn.date(),
  creditor_id: Schema.String, debtor_id: Schema.String, tax_category: Schema.Literals(taxCategories),
  prepared_by: Schema.String, remaining_amount: Money,
})
export const PrepareInvoice = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.invoice.prepare", title: "Prepare an invoice or credit-note claim",
  dependencies: [partyPin], input: InvoiceInput, output: Id, fromCaller: ["prepared_by"],
  derive: [
    { field: "currency_code", inputRequired: false, expression: Norn.expression(InvoiceInput, input => input.currency) },
    { field: "remaining_amount", inputRequired: false, expression: Norn.expression(InvoiceInput, input => input.amount) },
  ],
  slice: [
    { name: "creditor", type: partyType, key: { input: "creditor_id" } },
    { name: "debtor", type: partyType, key: { input: "debtor_id" } },
  ],
  createLinks: [
    { link: "creditor", targetType: partyType, targetIdField: "creditor_id" },
    { link: "debtor", targetType: partyType, targetIdField: "debtor_id" },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: InvoiceInput, slice: Schema.Struct({ creditor: PartySlice, debtor: PartySlice }),
  }), ctx => ctx.input.amount > 0 && ctx.input.creditor_id !== ctx.input.debtor_id &&
    ctx.slice.creditor.active && ctx.slice.debtor.active &&
    (ctx.input.invoice_kind !== "intercompany" ||
      (ctx.slice.creditor.kind === "organization" && ctx.slice.debtor.kind === "organization")) &&
    Norn.daysBetween(ctx.input.invoice_date, ctx.input.due_date) >= 0)],
  effect: { kind: "upsert_input_object", type: Invoice, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Invoice, change: "created" }],
})

const ApprovalInput = Schema.Struct({ id: Schema.String, approved_by: Schema.String })
export const IssueInvoice = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.invoice.issue", title: "Approve and issue an invoice independently",
  input: ApprovalInput, output: Id, fromCaller: ["approved_by"], independentOf: ["prepared_by"],
  effect: { kind: "fire_transition", type: Invoice, objectIdField: "id", lifecycle: "status", transition: "issue",
    setFields: { approved_by: "approved_by" } },
  writes: [{ type: Invoice, change: "modified" }],
})
export const SettleInvoice = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.invoice.settle", title: "Settle a fully allocated invoice", input: Id, output: Id,
  slice: [{ name: "invoice", type: Invoice, key: { input: "id" } }],
  preconditions: [Norn.expression(Schema.Struct({ slice: Schema.Struct({ invoice: InvoiceSlice }) }),
    ctx => ctx.slice.invoice.allocated_amount === ctx.slice.invoice.amount)],
  effect: { kind: "fire_transition", type: Invoice, objectIdField: "id", lifecycle: "status", transition: "settle" },
  writes: [{ type: Invoice, change: "modified" }],
})
export const VoidInvoice = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.invoice.void", title: "Void an unallocated invoice", input: Id, output: Id,
  effect: { kind: "fire_transition", type: Invoice, objectIdField: "id", lifecycle: "status", transition: "void" },
  writes: [{ type: Invoice, change: "modified" }],
})

const PaymentInput = Schema.Struct({
  id: Schema.String, payment_ref: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String, payment_direction: Schema.Literals(paymentDirections),
  quantity: Money, currency: Schema.String, occurred_at: Norn.timestamp("utc"), prepared_by: Schema.String,
  action: Schema.String,
})
const PaymentContext = Schema.Struct({
  input: PaymentInput, slice: Schema.Struct({ provider: PartySlice, receiver: PartySlice, resource: AccountSlice }),
})
export const RecordPayment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.payment.record", title: "Record a payment for independent approval", dependencies: [partyPin],
  input: PaymentInput, output: Id, fromCaller: ["prepared_by"], slice: [providerSlice, receiverSlice, resourceSlice], createLinks: [linkProvider, linkReceiver, linkResource],
  derive: [{ field: "action", inputRequired: false, expression: monetaryAction }],
  preconditions: [Norn.expression(PaymentContext, ctx =>
    ctx.input.quantity > 0 && ctx.input.provider_id !== ctx.input.receiver_id &&
    ctx.slice.provider.active && ctx.slice.receiver.active && ctx.slice.resource.active &&
    (ctx.slice.resource.currency ?? "") === ctx.input.currency &&
    (ctx.input.payment_direction === "inbound"
      ? ctx.slice.resource.owner_id === ctx.input.receiver_id
      : ctx.slice.resource.owner_id === ctx.input.provider_id) &&
    (ctx.input.payment_direction !== "owner_draw" ||
      (ctx.slice.provider.kind === "organization" && ctx.slice.receiver.kind === "person")))],
  effect: { kind: "upsert_input_object", type: Payment, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Payment, change: "created" }],
})
export const ApprovePayment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.payment.approve", title: "Approve a payment independently",
  input: ApprovalInput, output: Id, fromCaller: ["approved_by"], independentOf: ["prepared_by"],
  effect: { kind: "fire_transition", type: Payment, objectIdField: "id", lifecycle: "status", transition: "approve",
    setFields: { approved_by: "approved_by" } },
  writes: [{ type: Payment, change: "modified" }],
})
export const SettlePayment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.payment.settle", title: "Settle an approved payment", input: Id, output: Id,
  slice: [{ name: "payment", type: Payment, key: { input: "id" } }],
  preconditions: [Norn.expression(Schema.Struct({ slice: Schema.Struct({ payment: PaymentSlice }) }),
    ctx => !ctx.slice.payment.is_reversal && (ctx.slice.payment.approved_by ?? "") !== "")],
  effect: { kind: "fire_transition", type: Payment, objectIdField: "id", lifecycle: "status", transition: "settle" },
  writes: [{ type: Payment, change: "modified" }],
})

const AllocationInput = Schema.Struct({
  id: Schema.String, payment_id: Schema.String, invoice_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, resource_id: Schema.String, quantity: Money,
  action: Schema.String, occurred_at: Norn.timestamp("utc"), currency: Schema.String, applied_state: Schema.String, applied_quantity: Money,
})
const ApplyContext = Schema.Struct({
  input: AllocationInput, slice: Schema.Struct({ invoice: InvoiceSlice, payment: PaymentSlice }),
  aggregates: Schema.Struct({ applied_to_payment: Money }),
})
const ReleaseContext = Schema.Struct({
  slice: Schema.Struct({ allocation: AllocationSlice, invoice: InvoiceSlice, payment: PaymentSlice }),
})
const AllocationChanges = Schema.Struct({
  facts: Schema.Array(Schema.Struct({
    op: Schema.Literals(["patch", "transition"]), objectType: Schema.Literal("accounting.Invoice"), key: Schema.String,
    patch: Schema.optionalKey(Schema.Struct({ allocated_amount: Money, remaining_amount: Money })),
    lifecycle: Schema.optionalKey(Schema.Literal("status")),
    transition: Schema.optionalKey(Schema.Literals(["allocate", "unallocate"])),
  })),
  commands: Schema.Array(Empty), timers: Schema.Array(Empty),
})
const ApplyAllocation = Norn.decision({
  id: "accounting.allocation.consume_capacity", title: "Apply payment capacity and invoice credit together",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    event: Schema.Struct({ input: AllocationInput, actor: Schema.String, operationId: Schema.String }),
    slice: Schema.Struct({
      invoice: InvoiceSlice, payment: PaymentSlice, provider: PartySlice, receiver: PartySlice, resource: AccountSlice,
    }),
  }),
  output: AllocationChanges,
}, ctx => ({
  facts: ctx.slice.invoice.status === "issued" ? [
    { op: "patch", objectType: "accounting.Invoice", key: ctx.slice.invoice.id,
      patch: { allocated_amount: ctx.slice.invoice.allocated_amount + ctx.event.input.quantity,
        remaining_amount: ctx.slice.invoice.remaining_amount - ctx.event.input.quantity } },
    { op: "transition", objectType: "accounting.Invoice", key: ctx.slice.invoice.id, lifecycle: "status", transition: "allocate" },
  ] as const : [
    { op: "patch", objectType: "accounting.Invoice", key: ctx.slice.invoice.id,
      patch: { allocated_amount: ctx.slice.invoice.allocated_amount + ctx.event.input.quantity,
        remaining_amount: ctx.slice.invoice.remaining_amount - ctx.event.input.quantity } },
  ] as const,
  commands: [], timers: [],
}))
const ReleaseAllocation = Norn.decision({
  id: "accounting.allocation.restore_capacity", title: "Restore payment and invoice capacity together",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    event: Schema.Struct({ input: Id, actor: Schema.String, operationId: Schema.String }),
    slice: Schema.Struct({
      allocation: AllocationSlice, invoice: InvoiceSlice, payment: PaymentSlice,
    }),
  }),
  output: AllocationChanges,
}, ctx => ({
  facts: ctx.slice.invoice.allocated_amount === ctx.slice.allocation.quantity ? [
    { op: "patch", objectType: "accounting.Invoice", key: ctx.slice.invoice.id,
      patch: { allocated_amount: ctx.slice.invoice.allocated_amount - ctx.slice.allocation.quantity,
        remaining_amount: ctx.slice.invoice.remaining_amount + ctx.slice.allocation.quantity } },
    { op: "transition", objectType: "accounting.Invoice", key: ctx.slice.invoice.id, lifecycle: "status", transition: "unallocate" },
  ] as const : [
    { op: "patch", objectType: "accounting.Invoice", key: ctx.slice.invoice.id,
      patch: { allocated_amount: ctx.slice.invoice.allocated_amount - ctx.slice.allocation.quantity,
        remaining_amount: ctx.slice.invoice.remaining_amount + ctx.slice.allocation.quantity } },
  ] as const,
  commands: [], timers: [],
}))
export const ApplyPaymentAllocation = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.payment_allocation.apply", title: "Allocate a settled payment within both outstanding balances",
  dependencies: [partyPin], input: AllocationInput, output: Id,
  aggregates: [{ name: "applied_to_payment", type: PaymentAllocation,
    filter: { payment_id: "payment_id", status: "applied_state" },
    aggregate: { kind: "sum", property: "applied_quantity" }, maxItems: 500 }],
  slice: [
    providerSlice, receiverSlice, resourceSlice,
    { name: "invoice", type: Invoice, key: { input: "invoice_id" } },
    { name: "payment", type: Payment, key: { input: "payment_id" } },
  ],
  createLinks: [
    linkProvider, linkReceiver, linkResource,
    { link: "invoice", targetType: Invoice, targetIdField: "invoice_id" },
    { link: "payment", targetType: Payment, targetIdField: "payment_id" },
  ],
  derive: [
    { field: "action", inputRequired: false, expression: monetaryAction },
    { field: "applied_state", inputRequired: false, expression: Norn.expression(Empty, () => "applied") },
    { field: "applied_quantity", inputRequired: false, expression: Norn.expression(AllocationInput, input => input.quantity) },
    { field: "occurred_at", inputRequired: false, expression: Norn.commitTime() },
    { field: "currency", inputRequired: false,
      expression: Norn.expression(ApplyContext, ctx => ctx.slice.invoice.currency, { root: "context" }) },
  ],
  preconditions: [Norn.expression(ApplyContext, ctx =>
    (ctx.slice.invoice.status === "issued" || ctx.slice.invoice.status === "partially_settled") &&
    ctx.slice.payment.status === "settled" && !ctx.slice.payment.is_reversal && ctx.slice.payment.payment_direction !== "owner_draw" &&
    ctx.input.quantity > 0 && ctx.slice.invoice.currency === (ctx.slice.payment.currency ?? "") &&
    ctx.input.quantity <= ctx.slice.invoice.remaining_amount &&
    ctx.input.quantity + ctx.aggregates.applied_to_payment <= ctx.slice.payment.quantity &&
    ctx.input.provider_id === ctx.slice.invoice.debtor_id && ctx.input.provider_id === ctx.slice.payment.provider_id &&
    ctx.input.receiver_id === ctx.slice.invoice.creditor_id && ctx.input.receiver_id === ctx.slice.payment.receiver_id &&
    ctx.input.resource_id === ctx.slice.payment.resource_id)],
  effect: { kind: "upsert_input_object", type: PaymentAllocation, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: ApplyAllocation,
  writes: [{ type: PaymentAllocation, change: "created" }, { type: Invoice, change: "modified" }],
})
export const ReleasePaymentAllocation = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.payment_allocation.release", title: "Release an allocation from an unsettled claim",
  input: Id, output: Id,
  slice: [
    { name: "allocation", type: PaymentAllocation, key: { input: "id" } },
    { name: "invoice", type: Invoice, key: { property: { from: "allocation", property: "invoice_id" } } },
    { name: "payment", type: Payment, key: { property: { from: "allocation", property: "payment_id" } } },
  ],
  preconditions: [Norn.expression(ReleaseContext, ctx => ctx.slice.invoice.status === "partially_settled" &&
    ctx.slice.payment.status === "settled" && ctx.slice.allocation.quantity <= ctx.slice.invoice.allocated_amount)],
  effect: { kind: "fire_transition", type: PaymentAllocation, objectIdField: "id", lifecycle: "status", transition: "release" },
  synchronousRule: ReleaseAllocation,
  writes: [{ type: PaymentAllocation, change: "modified" }, { type: Invoice, change: "modified" }],
})

const CreditApplicationInput = Schema.Struct({
  id: Schema.String, credit_invoice_id: Schema.String, target_invoice_id: Schema.String, quantity: Money,
  currency: Schema.String, applied_at: Norn.timestamp("utc"),
})
export const CreditApplication = Norn.type({
  name: "accounting.CreditApplication", title: "Direct credit note application", version,
  implements: ["core.Exchange"], immutable: true,
  properties: Schema.Struct({
    id: Schema.String, credit_invoice_id: Schema.String, target_invoice_id: Schema.String, quantity: Money,
    currency: Currency, applied_at: Norn.ref("iso8601.timestamp"),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "credit_invoice", target: Invoice, cardinality: one },
    { id: "target_invoice", target: Invoice, cardinality: one },
  ],
})
const CreditApplicationSlice = Schema.Struct({ credit_invoice: InvoiceSlice, target_invoice: InvoiceSlice })
const CreditApplicationContext = Schema.Struct({ input: CreditApplicationInput, slice: CreditApplicationSlice })
const ConsumeCreditCapacity = Norn.decision({
  id: "accounting.credit_note.consume_capacity", title: "Apply capacity to both invoice claims",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: CreditApplicationSlice,
    event: Schema.Struct({ input: CreditApplicationInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: AllocationChanges,
}, ctx => {
  const creditPatch = { op: "patch", objectType: "accounting.Invoice", key: ctx.slice.credit_invoice.id,
    patch: { allocated_amount: ctx.slice.credit_invoice.allocated_amount + ctx.event.input.quantity,
      remaining_amount: ctx.slice.credit_invoice.remaining_amount - ctx.event.input.quantity } } as const
  const targetPatch = { op: "patch", objectType: "accounting.Invoice", key: ctx.slice.target_invoice.id,
    patch: { allocated_amount: ctx.slice.target_invoice.allocated_amount + ctx.event.input.quantity,
      remaining_amount: ctx.slice.target_invoice.remaining_amount - ctx.event.input.quantity } } as const
  const promoteCredit = { op: "transition", objectType: "accounting.Invoice", key: ctx.slice.credit_invoice.id,
    lifecycle: "status", transition: "allocate" } as const
  const promoteTarget = { op: "transition", objectType: "accounting.Invoice", key: ctx.slice.target_invoice.id,
    lifecycle: "status", transition: "allocate" } as const
  return {
    facts: ctx.slice.credit_invoice.status === "issued"
      ? (ctx.slice.target_invoice.status === "issued"
        ? [creditPatch, targetPatch, promoteCredit, promoteTarget] : [creditPatch, targetPatch, promoteCredit])
      : (ctx.slice.target_invoice.status === "issued" ? [creditPatch, targetPatch, promoteTarget] : [creditPatch, targetPatch]),
    commands: [], timers: [],
  }
})
export const ApplyCreditNote = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "accounting.credit_note.apply", title: "Apply an issued credit note to an open invoice",
  input: CreditApplicationInput, output: Id,
  slice: [
    { name: "credit_invoice", type: Invoice, key: { input: "credit_invoice_id" } },
    { name: "target_invoice", type: Invoice, key: { input: "target_invoice_id" } },
  ],
  createLinks: [
    { link: "credit_invoice", targetType: Invoice, targetIdField: "credit_invoice_id" },
    { link: "target_invoice", targetType: Invoice, targetIdField: "target_invoice_id" },
  ],
  derive: [
    { field: "applied_at", inputRequired: false, expression: Norn.commitTime() },
    { field: "currency", inputRequired: false,
      expression: Norn.expression(CreditApplicationContext, ctx => ctx.slice.target_invoice.currency, { root: "context" }) },
  ],
  preconditions: [Norn.expression(CreditApplicationContext, ctx =>
    ctx.slice.credit_invoice.invoice_kind === "credit_note" && ctx.slice.target_invoice.invoice_kind !== "credit_note" &&
    (ctx.slice.credit_invoice.status === "issued" || ctx.slice.credit_invoice.status === "partially_settled") &&
    (ctx.slice.target_invoice.status === "issued" || ctx.slice.target_invoice.status === "partially_settled") &&
    ctx.slice.credit_invoice.id !== ctx.slice.target_invoice.id &&
    ctx.slice.credit_invoice.creditor_id === ctx.slice.target_invoice.debtor_id &&
    ctx.slice.credit_invoice.debtor_id === ctx.slice.target_invoice.creditor_id &&
    ctx.slice.credit_invoice.currency === ctx.slice.target_invoice.currency &&
    ctx.input.quantity > 0 &&
    ctx.input.quantity <= ctx.slice.credit_invoice.remaining_amount &&
    ctx.input.quantity <= ctx.slice.target_invoice.remaining_amount)],
  effect: { kind: "upsert_input_object", type: CreditApplication, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: ConsumeCreditCapacity,
  writes: [{ type: CreditApplication, change: "created" }, { type: Invoice, change: "modified" }],
})

export const RegisterTaxRule = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true, id: "accounting.tax_rule.register", title: "Register a tax rule", input: TaxInput, output: Id,
  preconditions: [Norn.expression(Schema.Struct({ input: TaxInput }), ctx =>
    ctx.input.authority.trim() !== "" && ctx.input.summary.trim() !== "" &&
    ctx.input.rate_bps >= 0 && ctx.input.rate_bps <= 10000 &&
    ((ctx.input.tax_category !== "zero_rated" && ctx.input.tax_category !== "exempt") || ctx.input.rate_bps === 0))],
  effect: { kind: "upsert_input_object", type: TaxRule, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: TaxRule, change: "created" }],
})

const readRoles = [{ role: { anyOf: ["accountant", "finance_controller", "auditor"] } }] as const
const sliceRoles = [{ role: { anyOf: ["accountant", "finance_controller"] } }] as const
const accountant = [{ role: { anyOf: ["accountant"] } }] as const
const controller = [{ role: { anyOf: ["finance_controller"] } }] as const
export const AccountingAccess = Norn.access({
  id: "accounting.access", title: "Scoped accounting authority", version,
  rules: [
    { ruleId: "read_account", resourceType: Account, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_period", resourceType: FiscalPeriod, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_journal", resourceType: JournalEntry, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_line", resourceType: LedgerLine, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_invoice", resourceType: Invoice, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_payment", resourceType: Payment, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_allocation", resourceType: PaymentAllocation, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_credit_application", resourceType: CreditApplication, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "read_tax", resourceType: TaxRule, actions: ["norn.read"], scope: policyScope, allOf: readRoles },
    { ruleId: "slice_party", resourceType: partyType, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_account", resourceType: Account, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_period", resourceType: FiscalPeriod, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_journal", resourceType: JournalEntry, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_line", resourceType: LedgerLine, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_invoice", resourceType: Invoice, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_payment", resourceType: Payment, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "slice_allocation", resourceType: PaymentAllocation, actions: ["norn.read.slice"], scope: policyScope, allOf: sliceRoles },
    { ruleId: "open_account", resourceType: Account, actions: [OpenAccount], scope: policyScope, allOf: controller },
    { ruleId: "manage_period", resourceType: FiscalPeriod, actions: [OpenFiscalPeriod, SoftClosePeriod, ReopenPeriod, ClosePeriod],
      scope: policyScope, allOf: controller },
    { ruleId: "prepare_journal", resourceType: JournalEntry,
      actions: [PrepareJournalEntry, AddLedgerPair, StartNextLedgerPair, PrepareJournalReversal, AddReversalPair], scope: policyScope, allOf: accountant },
    { ruleId: "write_lines", resourceType: LedgerLine, actions: [AddLedgerPair, AddReversalPair], scope: policyScope, allOf: accountant },
    { ruleId: "post_journal", resourceType: JournalEntry, actions: [PostJournalEntry, PostJournalReversal], scope: policyScope, allOf: controller },
    { ruleId: "prepare_invoice", resourceType: Invoice, actions: [PrepareInvoice], scope: policyScope, allOf: accountant },
    { ruleId: "manage_invoice", resourceType: Invoice, actions: [IssueInvoice, SettleInvoice, VoidInvoice], scope: policyScope, allOf: controller },
    { ruleId: "record_payment", resourceType: Payment, actions: [RecordPayment], scope: policyScope, allOf: accountant },
    { ruleId: "manage_payment", resourceType: Payment, actions: [ApprovePayment, SettlePayment], scope: policyScope, allOf: controller },
    { ruleId: "apply_allocation", resourceType: PaymentAllocation, actions: [ApplyPaymentAllocation, ReleasePaymentAllocation], scope: policyScope, allOf: accountant },
    { ruleId: "apply_credit", resourceType: CreditApplication, actions: [ApplyCreditNote], scope: policyScope, allOf: accountant },
    { ruleId: "allocate_invoice", resourceType: Invoice, actions: [ApplyPaymentAllocation, ReleasePaymentAllocation, ApplyCreditNote],
      scope: policyScope, allOf: accountant },
    { ruleId: "register_tax", resourceType: TaxRule, actions: [RegisterTaxRule], scope: policyScope, allOf: controller },
  ],
})
