import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const AgreementStatus = Schema.Literals(["draft", "active", "suspended", "terminated"])
const ObligationStatus = Schema.Literals(["open", "fulfilled", "breached", "waived"])

export const Agreement = Norn.type({
  name: "agree.Agreement",
  role: "thing",
  title: "Agreement",
  version: "0.1.0",
  description: "Mutual arrangement between parties establishing terms and obligations (FIBO FND Agreements).",
  dependencies: [{ artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" }],
  properties: Schema.Struct({
    id: Schema.String,
    title: Schema.String,
    status: AgreementStatus,
    effective_from: Norn.ref("iso8601.date"),
    effective_to: Schema.NullOr(Norn.ref("iso8601.date")),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const AgreementValidTermDates = Norn.law("valid_term_dates", {
  on: Agreement,
  must: (self) =>
    self.effective_to === null ||
    !Norn.dateBefore(self.effective_to ?? self.effective_from, self.effective_from),
  because: "An agreement's effective window cannot end before it starts (#47).",
})

export const Contract = Norn.type({
  name: "agree.Contract",
  role: "thing",
  title: "Contract",
  version: "0.1.0",
  description: "Legally enforceable specialization of an Agreement.",
  properties: Schema.Struct({
    id: Schema.String,
    jurisdiction: Schema.String,
    governing_law: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "agreement", description: "Underlying agreement.", target: Agreement, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const Obligation = Norn.type({
  name: "agree.Obligation",
  role: "thing",
  title: "Obligation",
  version: "0.1.0",
  description: "Concrete commitment owed by an obligor to an obligee under an Agreement.",
  properties: Schema.Struct({
    id: Schema.String,
    obligor_principal: Schema.String,
    obligee_principal: Schema.String,
    summary: Schema.String,
    status: ObligationStatus,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "agreement", description: "Underlying agreement.", target: Agreement, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const SLA = Norn.type({
  name: "agree.SLA",
  role: "thing",
  title: "Service level agreement",
  version: "0.1.0",
  description: "Measurable service-level commitment attached to an Agreement.",
  properties: Schema.Struct({
    id: Schema.String,
    metric_name: Schema.String,
    threshold_value: Schema.Int,
    unit_code: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "agreement", description: "Underlying agreement.", target: Agreement, cardinality: { to: "one", from: "many", required: true } },
  ],
})

export const Term = Norn.type({
  name: "agree.Term",
  role: "thing",
  title: "Term",
  version: "0.1.0",
  description: "Discrete clause or condition of an Agreement.",
  properties: Schema.Struct({
    id: Schema.String,
    code: Schema.String,
    text: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "agreement", description: "Underlying agreement.", target: Agreement, cardinality: { to: "one", from: "many", required: true } },
  ],
})

const RegisterAgreementInput = Schema.Struct({
  id: Schema.String,
  title: Schema.String,
  status: AgreementStatus,
  effective_from: Schema.String,
  effective_to: Schema.NullOr(Schema.String),
})

export const RegisterAgreement = Norn.action({
  id: "agree.agreement.register",
  title: "Register an agreement",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RegisterAgreementInput,
  output: Schema.Struct({ id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: RegisterAgreementInput }),
      (ctx) =>
        ctx.input.effective_to === null ||
        !Norn.dateBefore(ctx.input.effective_to ?? ctx.input.effective_from, ctx.input.effective_from),
      { root: "context" },
    ),
  ],
  writes: [{ type: Agreement, change: "created" }],
  effect: { kind: "upsert_input_object", type: Agreement, objectIdField: "id", writeMode: { kind: "create_only" } },
})
