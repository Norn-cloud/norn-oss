import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const policyScope = { dimensions: ["org", "environment"] } as const
const access = { artifactId: "directory.access.policy", version }
const Id = Schema.Struct({ id: Schema.String })

const partyKinds = ["person", "organization", "system"] as const
const agreementKinds = ["employment", "supplier", "prepayment", "lease", "brand_ownership", "equity", "sla"] as const
const documentKinds = ["contract_file", "id_verification", "legal_source", "evidence_seal", "audit_bundle"] as const
// ISO 4217 snapshot from std.value_types.entity@0.2.0 for the closed action input schema.
const iso4217CurrencyCodes = [
  "AED", "AFN", "ALL", "AMD", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BDT", "BHD", "BIF",
  "BMD", "BND", "BOB", "BOV", "BRL", "BSD", "BTN", "BWP", "BYN", "BZD", "CAD", "CDF", "CHE", "CHF",
  "CHW", "CLF", "CLP", "CNY", "COP", "COU", "CRC", "CUP", "CVE", "CZK", "DJF", "DKK", "DOP", "DZD",
  "EGP", "ERN", "ETB", "EUR", "FJD", "FKP", "GBP", "GEL", "GHS", "GIP", "GMD", "GNF", "GTQ", "GYD",
  "HKD", "HNL", "HTG", "HUF", "IDR", "ILS", "INR", "IQD", "IRR", "ISK", "JMD", "JOD", "JPY", "KES",
  "KGS", "KHR", "KMF", "KPW", "KRW", "KWD", "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LYD",
  "MAD", "MDL", "MGA", "MKD", "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MXV", "MYR",
  "MZN", "NAD", "NGN", "NIO", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN",
  "PYG", "QAR", "RON", "RSD", "RUB", "RWF", "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE",
  "SOS", "SRD", "SSP", "STN", "SVC", "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY", "TTD",
  "TWD", "TZS", "UAH", "UGX", "USD", "USN", "UYI", "UYU", "UYW", "UZS", "VED", "VES", "VND", "VUV",
  "WST", "XAD", "XAF", "XAG", "XAU", "XBA", "XBB", "XBC", "XBD", "XCD", "XCG", "XDR", "XOF", "XPD",
  "XPF", "XPT", "XSU", "XUA", "YER", "ZAR", "ZMW", "ZWG",
] as const
const facilityKinds = ["branch", "warehouse", "workshop", "studio", "vault", "headquarters"] as const
const agreementStatuses = ["draft", "active", "suspended", "terminated"] as const

export const PartyKind = Norn.vocabulary({
  name: "directory.party_kind", title: "Party kind", version, values: partyKinds,
})
export const AgreementKind = Norn.vocabulary({
  name: "directory.agreement_kind", title: "Agreement kind", version, values: agreementKinds,
})
export const DocumentKind = Norn.vocabulary({
  name: "directory.document_kind", title: "Document kind", version, values: documentKinds,
})

export const BusinessMarkings = Norn.markings({
  id: "directory.ifc.markings", title: "Business information markings", version,
  markings: [
    { id: "pii_contact", label: "Personal contact information", severity: "high", category: "pii", mask: { kind: "redacted" } },
    { id: "payroll_comp", label: "Payroll compensation", severity: "critical", category: "compensation", mask: { kind: "redacted" } },
    { id: "treasury_secret", label: "Treasury secrets", severity: "critical", category: "treasury", mask: { kind: "redacted" } },
    { id: "audit_restricted", label: "Restricted audit evidence", severity: "high", category: "governance", mask: { kind: "last-n", count: 4 } },
  ],
})

const PartyFields = Schema.Struct({
  id: Schema.String,
  party_code: Norn.ref("core.code"),
  display_name: Norn.ref("core.display_name"),
  kind: Schema.Literals(partyKinds),
  org_unit_id: Schema.NullOr(Schema.String),
  active: Schema.Boolean,
})

export const Party = Norn.type({
  name: "directory.Party", title: "Party", version, implements: ["core.Agent"],
  properties: PartyFields,
  defaults: { active: true },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "code", properties: ["party_code"] },
  ],
})

const FacilityFields = Schema.Struct({
  id: Schema.String,
  site_code: Norn.ref("core.code"),
  facility_code: Norn.ref("core.code"),
  display_name: Norn.ref("core.display_name"),
  facility_kind: Schema.Literals(facilityKinds),
  org_unit_id: Schema.String,
  active: Schema.Boolean,
})

export const Facility = Norn.type({
  name: "directory.Facility", title: "Facility", version, extends: "location.Site",
  properties: FacilityFields,
  defaults: { active: true },
  identity: [{ name: "facility_id", properties: ["id"] }],
  links: [
    { id: "org_unit", target: "org.OrgUnit", cardinality: { to: "one", from: "many", required: true } },
  ],
})

const AgreementFields = Schema.Struct({
  id: Schema.String,
  title: Schema.String,
  agreement_kind: Norn.ref("directory.agreement_kind"),
  party_id: Schema.String,
  counterparty_id: Schema.String,
  facility_id: Schema.NullOr(Schema.String),
  currency: Norn.ref("iso4217.currency_code"),
  committed_amount: Norn.decimal(6),
  effective_from: Norn.ref("iso8601.date"),
  effective_to: Schema.NullOr(Norn.ref("iso8601.date")),
  status: Schema.Literals(agreementStatuses),
})

export const Agreement = Norn.type({
  name: "directory.Agreement", title: "Business agreement", version, extends: "agree.Agreement",
  dependencies: [{ artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" }],
  consumption: "affine",
  properties: AgreementFields,
  defaults: { status: "draft" },
  links: [
    { id: "party", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "counterparty", target: Party, cardinality: { to: "one", from: "many", required: true } },
  ],
  lifecycles: [{
    property: "status",
    initial: ["draft"],
    terminal: ["terminated"],
    endings: { terminated: "cancelled" },
    transitions: [
      { id: "activate", from: ["draft", "suspended"], to: "active" },
      { id: "suspend", from: ["active"], to: "suspended" },
      { id: "terminate", from: ["active", "suspended"], to: "terminated" },
    ],
  }],
})

const DocumentFields = Schema.Struct({
  id: Schema.String,
  document_kind: Norn.ref("directory.document_kind"),
  subject_ref: Schema.String,
  contact_email: Schema.NullOr(Schema.String),
  source_system: Schema.String,
  source_ref: Schema.String,
  evidence_digest: Schema.String,
  recorded_by: Schema.String,
  recorded_at: Norn.timestamp("utc"),
  branch_code: Norn.ref("core.code"),
  issuer: Schema.String,
  source_version: Schema.String,
  digest: Schema.String,
  accepted_at: Schema.Int,
})

export const Document = Norn.type({
  name: "directory.Document", title: "Recorded document evidence", version, implements: ["core.Evidence"],
  properties: DocumentFields,
  immutable: true,
  protected: ["recorded_by"],
  origins: { recorded_at: "clock", accepted_at: "clock" },
  propertyMarkings: { contact_email: ["pii_contact"], evidence_digest: ["audit_restricted"], digest: ["audit_restricted"] },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "source_once", properties: ["source_system", "source_ref"] },
  ],
})

export const EffectiveDateRange = Norn.law("effective_date_range", {
  on: Agreement,
  must: agreement => Norn.daysBetween(agreement.effective_from, agreement.effective_to ?? agreement.effective_from) >= 0,
  because: "An agreement has a valid effective date and any end date falls on or after it.",
})
export const DocumentEvidenceDigest = Norn.law("evidence_digest", {
  on: Document,
  must: document => document.evidence_digest.trim() !== "" && document.digest === document.evidence_digest,
  because: "The document and its evidence contract retain the same non-empty digest.",
})

const PartyInput = Schema.Struct({
  id: Schema.String,
  party_code: Schema.String,
  display_name: Schema.String,
  kind: Schema.Literals(partyKinds),
  org_unit_id: Schema.optionalKey(Schema.NullOr(Schema.String)),
})

export const CreateParty = Norn.action({
  id: "directory.party.create", title: "Create a party", version, scopeRequired: scope, access,
  input: PartyInput, output: Id, idempotent: true, ledgered: true,
  preconditions: [Norn.expression(Schema.Struct({ input: PartyInput }), ctx =>
    ctx.input.display_name.trim() !== "" &&
    partyKinds.includes(ctx.input.kind) &&
    (ctx.input.org_unit_id === null || (ctx.input.org_unit_id ?? "").trim() !== ""))],
  effect: { kind: "upsert_input_object", type: Party, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Party, change: "created" }],
})

const DeactivatePartyInput = Schema.Struct({ id: Schema.String, active: Schema.Boolean })
const DeactivatePartyContext = Schema.Struct({
  slice: Schema.Struct({ party: Schema.Struct({ active: Schema.Boolean }) }),
})
export const DeactivateParty = Norn.action({
  id: "directory.party.deactivate", title: "Deactivate a party", version, scopeRequired: scope, access,
  input: DeactivatePartyInput, output: Id, idempotent: true, ledgered: true,
  derive: [{ field: "active", inputRequired: false, expression: Norn.expression(Id, () => false) }],
  slice: [{ name: "party", type: Party, key: { input: "id" } }],
  preconditions: [Norn.expression(DeactivatePartyContext, ctx => ctx.slice.party.active, { root: "context" })],
  effect: { kind: "upsert_input_object", type: Party, objectIdField: "id", writeMode: { kind: "update_only" } },
  writes: [{ type: Party, change: "modified" }],
})

const FacilityInput = Schema.Struct({
  id: Schema.String,
  site_code: Schema.String,
  facility_code: Schema.String,
  display_name: Schema.String,
  facility_kind: Schema.Literals(facilityKinds),
  org_unit_id: Schema.String,
})

export const RegisterFacility = Norn.action({
  id: "directory.facility.register", title: "Register a facility", version, scopeRequired: scope, access,
  input: FacilityInput, output: Id, idempotent: true, ledgered: true,
  derive: [
    { field: "site_code", inputRequired: false, expression: Norn.expression(FacilityInput, facility => facility.facility_code) },
  ],
  preconditions: [Norn.expression(Schema.Struct({ input: FacilityInput }), ctx =>
    ctx.input.facility_code.trim() !== "" && ctx.input.display_name.trim() !== "" && facilityKinds.includes(ctx.input.facility_kind))],
  slice: [{ name: "org_unit", type: "org.OrgUnit", key: { input: "org_unit_id" } }],
  createLinks: [{ link: "org_unit", targetType: "org.OrgUnit", targetIdField: "org_unit_id" }],
  effect: { kind: "upsert_input_object", type: Facility, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Facility, change: "created" }],
})

const AgreementInput = Schema.Struct({
  id: Schema.String,
  title: Schema.String,
  agreement_kind: Schema.Literals(agreementKinds),
  party_id: Schema.String,
  counterparty_id: Schema.String,
  facility_id: Schema.optionalKey(Schema.NullOr(Schema.String)),
  currency: Schema.Literals(iso4217CurrencyCodes),
  committed_amount: Norn.decimal(6),
  effective_from: Norn.date(),
  effective_to: Schema.optionalKey(Schema.NullOr(Norn.date())),
})

export const CreateAgreement = Norn.action({
  id: "directory.agreement.create", title: "Create a draft agreement", version, scopeRequired: scope, access,
  input: AgreementInput, output: Id, idempotent: true, ledgered: true,
  preconditions: [Norn.expression(Schema.Struct({ input: AgreementInput }), ctx =>
    ctx.input.id.trim() !== "" &&
    ctx.input.title.trim() !== "" &&
    agreementKinds.includes(ctx.input.agreement_kind) &&
    ctx.input.committed_amount >= 0 &&
    Norn.daysBetween(ctx.input.effective_from, ctx.input.effective_to ?? ctx.input.effective_from) >= 0 &&
    (ctx.input.facility_id === null || (ctx.input.facility_id ?? "").trim() !== ""))],
  slice: [
    { name: "party", type: Party, key: { input: "party_id" } },
    { name: "counterparty", type: Party, key: { input: "counterparty_id" } },
  ],
  createLinks: [
    { link: "party", targetType: Party, targetIdField: "party_id" },
    { link: "counterparty", targetType: Party, targetIdField: "counterparty_id" },
  ],
  effect: { kind: "upsert_input_object", type: Agreement, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Agreement, change: "created" }],
})

export const ActivateAgreement = Norn.action({
  id: "directory.agreement.activate", title: "Activate a draft agreement", version, scopeRequired: scope, access,
  input: Id, output: Id, idempotent: true, ledgered: true,
  slice: [{ name: "agreement", type: Agreement, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: Agreement, objectIdField: "id", lifecycle: "status", transition: "activate" },
  writes: [{ type: Agreement, change: "modified" }],
})

export const TerminateAgreement = Norn.action({
  id: "directory.agreement.terminate", title: "Terminate an agreement", version, scopeRequired: scope, access,
  input: Id, output: Id, idempotent: true, ledgered: true,
  slice: [{ name: "agreement", type: Agreement, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: Agreement, objectIdField: "id", lifecycle: "status", transition: "terminate" },
  writes: [{ type: Agreement, change: "modified" }],
})

const DocumentInput = Schema.Struct({
  id: Schema.String,
  document_kind: Schema.Literals(documentKinds),
  subject_ref: Schema.String,
  contact_email: Schema.optionalKey(Schema.NullOr(Schema.String)),
  source_system: Schema.String,
  source_ref: Schema.String,
  evidence_digest: Schema.String,
  recorded_by: Schema.String,
  recorded_at: Norn.timestamp("utc"),
  branch_code: Schema.String,
  issuer: Schema.String,
  source_version: Schema.String,
  digest: Schema.String,
  accepted_at: Schema.Int,
})

export const RecordDocument = Norn.action({
  id: "directory.document.record", title: "Record document evidence", version, scopeRequired: scope, access,
  input: DocumentInput, output: Id, idempotent: true, ledgered: true,
  fromCaller: ["recorded_by"],
  preconditions: [Norn.expression(Schema.Struct({ input: DocumentInput }), ctx =>
    documentKinds.includes(ctx.input.document_kind) &&
    ctx.input.subject_ref.trim() !== "" &&
    (ctx.input.contact_email === null || (ctx.input.contact_email ?? "").trim() !== "") &&
    ctx.input.source_system.trim() !== "" &&
    ctx.input.source_ref.trim() !== "" &&
    ctx.input.evidence_digest.trim() !== "" &&
    ctx.input.branch_code.trim() !== "" &&
    ctx.input.issuer.trim() !== "" &&
    ctx.input.source_version.trim() !== "")],
  derive: [
    { field: "digest", inputRequired: false, expression: Norn.expression(DocumentInput, document => document.evidence_digest) },
    { field: "recorded_at", inputRequired: false, expression: Norn.commitTime() },
    { field: "accepted_at", inputRequired: false, expression: Norn.commitTimeMillis() },
  ],
  effect: { kind: "upsert_input_object", type: Document, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Document, change: "created" }],
})

export const PartyAccess = Norn.access({
  id: "directory.access", title: "Scoped party and organization access", version,
  rules: [
    { ruleId: "read_party", resourceType: Party, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "branch_operator", "finance_controller", "auditor", "member"] } }] },
    { ruleId: "slice_party", resourceType: Party, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "branch_operator", "finance_controller"] } }] },
    { ruleId: "read_facility", resourceType: Facility, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "branch_operator", "finance_controller", "auditor", "member"] } }] },
    { ruleId: "slice_facility", resourceType: Facility, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "branch_operator", "finance_controller"] } }] },
    { ruleId: "slice_facility_org_unit", resourceType: "org.OrgUnit", actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "branch_operator"] } }] },
    { ruleId: "read_agreement", resourceType: Agreement, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller", "auditor"] } }] },
    { ruleId: "slice_agreement", resourceType: Agreement, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller"] } }] },
    { ruleId: "read_document", resourceType: Document, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller", "auditor"] } }] },
    { ruleId: "slice_document", resourceType: Document, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller"] } }] },
    { ruleId: "write_party", resourceType: Party, actions: [CreateParty, DeactivateParty], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin"] } }] },
    { ruleId: "register_facility", resourceType: Facility, actions: [RegisterFacility], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "branch_operator"] } }] },
    { ruleId: "write_agreement", resourceType: Agreement, actions: [CreateAgreement, ActivateAgreement, TerminateAgreement], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller"] } }] },
    { ruleId: "record_document", resourceType: Document, actions: [RecordDocument], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller"] } }] },
    { ruleId: "reveal_contact", resourceType: "norn.Marking", actions: ["norn.reveal"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin"] } }, { marking: { anyOf: ["pii_contact"] } }] },
    { ruleId: "reveal_audit_evidence", resourceType: "norn.Marking", actions: ["norn.reveal"], scope: policyScope,
      allOf: [{ role: { anyOf: ["org_admin", "finance_controller"] } }, { marking: { anyOf: ["audit_restricted"] } }] },
  ],
})
