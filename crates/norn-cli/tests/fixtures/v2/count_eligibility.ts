import { E, marking, Norn, T } from "@norn/authoring/v2"

export const survey = Norn.domain({ namespace: "survey", version: "1.0.0", scope: ["org", "environment"], access: "survey.desk", timezone: "UTC" })
export const authority = Norn.domain({ namespace: "authority", version: "1.0.0", scope: ["org", "environment"], access: "authority.governance", timezone: "UTC" })

const code = T.text({ maxBytes: 48 })
const text96 = T.text({ maxBytes: 96 })
const text256 = T.text({ maxBytes: 256 })
const drawerCode = T.named("core.code", T.text({ maxBytes: 32 }))
const amount = T.decimal({ scale: 2, lo: "0.00", hi: "10000.00" })

export const Visit = Norn.object(survey, {
  name: "Visit",
  implements: ["core.Process"],
  consumption: "affine",
  unique: [["visit_ref"]],
  properties: {
    company: code,
    branch: code,
    drawer_code: drawerCode,
    visit_ref: text96,
    counted_by: text256,
  },
  lifecycle: { states: ["open", "counting", "closed"], initial: "open", endings: { closed: "completed" } },
})

export const Drawer = Norn.object(survey, {
  name: "Drawer",
  implements: ["canon.Catalog"],
  unique: [["company", "branch", "code"]],
  properties: {
    id: text96,
    code: drawerCode,
    label: text96,
    company: code,
    branch: code,
    expected: marking("survey.private", amount),
  },
})

export const Authorization = Norn.object(authority, {
  name: "Authorization",
  implements: ["core.Process"],
  unique: [["principal", "company"]],
  properties: {
    principal: text256,
    issued_by: text256,
    company: code,
    branch: code,
    grant_scope: T.enum(["company", "branch", "staff", "none"]),
    role: T.enum(["company", "supervisor", "cashier", "workshop", "other"]),
    valid_from: T.option(T.date()),
    valid_to: T.option(T.date()),
    governance_note: text256,
  },
  lifecycle: { states: ["active", "suspended", "revoked"], initial: "active", endings: { suspended: "cancelled", revoked: "cancelled" } },
  countEligibility: {
    subjectType: "survey.Visit",
    beginAction: "survey.begin_count",
    recordAction: "survey.record_count",
    actorField: "counted_by",
    subjectCompanyField: "company",
    subjectBranchField: "branch",
    principalField: "principal",
    issuerField: "issued_by",
    activeField: "status",
    companyField: "company",
    branchField: "branch",
    grantScopeField: "grant_scope",
    roleField: "role",
    validFromField: "valid_from",
    validToField: "valid_to",
    branchRoles: ["cashier"],
  },
})

export const Reading = Norn.object(survey, {
  name: "Reading",
  implements: ["data.Observation"],
  unique: [["observation_id"], ["source_system", "source_record"]],
  properties: {
    observation_id: text96,
    source_record: text96,
    occurred_at: T.named("core.time.instant", T.instant()),
    observed_at: T.named("core.time.instant", T.instant()),
    source_system: text96,
    observable_property: text96,
    payload_digest: T.text({ maxBytes: 64 }),
    amount,
    band: T.enum(["exact", "minor", "major"]),
    difference: marking("survey.private", T.decimal({ scale: 2, lo: "-10000.00", hi: "10000.00" })),
  },
  links: { visit: T.link(Visit, "one") },
})

export const invalid = Norn.refusal(survey, { code: "invalid", status: "precondition" })
export const duplicate = Norn.refusal(survey, { code: "duplicate", status: "conflict" })
export const invalidAuthority = Norn.refusal(authority, { code: "invalid", status: "precondition" })

export const registerDrawer = Norn.action(survey, {
  id: "register_drawer",
  produces: { drawer: Drawer },
  input: {
    code: Drawer.properties.code,
    label: Drawer.properties.label,
    company: Drawer.properties.company,
    branch: Drawer.properties.branch,
  },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(
        E.len(E.trim(ctx.input.code)) === 0 ||
          E.len(E.trim(ctx.input.label)) === 0 ||
          E.len(E.trim(ctx.input.company)) === 0 ||
          E.len(E.trim(ctx.input.branch)) === 0,
        invalid,
      ),
    ],
    write: {
      drawer: {
        id: ctx.input.code,
        code: ctx.input.code,
        label: ctx.input.label,
        company: ctx.input.company,
        branch: ctx.input.branch,
        expected: E.dec("100.00"),
      },
    },
  }),
})

export const grantAuthority = Norn.action(authority, {
  id: "grant_authority",
  produces: { auth: Authorization },
  input: {
    principal: Authorization.properties.principal,
    company: Authorization.properties.company,
    branch: Authorization.properties.branch,
    grant_scope: Authorization.properties.grant_scope,
    role: Authorization.properties.role,
    valid_from: Authorization.properties.valid_from,
    valid_to: Authorization.properties.valid_to,
    governance_note: Authorization.properties.governance_note,
  },
  refusal: [invalidAuthority],
  decide: ctx => {
    const validRoleScope =
      (ctx.input.role === "company" && ctx.input.grant_scope === "company") ||
      (ctx.input.role === "supervisor" && ctx.input.grant_scope === "branch") ||
      ((ctx.input.role === "cashier" || ctx.input.role === "workshop") && ctx.input.grant_scope === "staff") ||
      (ctx.input.role === "other" && ctx.input.grant_scope === "none")
    const invalidDates =
      E.isSome(ctx.input.valid_from) &&
      E.isSome(ctx.input.valid_to) &&
      E.gt(E.orElse(ctx.input.valid_from, ctx.today), E.orElse(ctx.input.valid_to, ctx.today))
    return {
      refuse: [
        Norn.refuseIf(
          ctx.input.principal === ctx.actor.id ||
            E.len(E.trim(ctx.input.principal)) === 0 ||
            E.len(E.trim(ctx.input.company)) === 0 ||
            E.len(E.trim(ctx.input.branch)) === 0 ||
            E.len(E.trim(ctx.input.governance_note)) === 0 ||
            !validRoleScope ||
            invalidDates,
          invalidAuthority,
        ),
      ],
      write: {
        auth: {
          principal: ctx.input.principal,
          issued_by: ctx.actor.id,
          company: ctx.input.company,
          branch: ctx.input.branch,
          grant_scope: ctx.input.grant_scope,
          role: ctx.input.role,
          valid_from: ctx.input.valid_from,
          valid_to: ctx.input.valid_to,
          governance_note: ctx.input.governance_note,
          status: "active",
        },
      },
    }
  },
})

export const reviseNote = Norn.action(authority, {
  id: "revise_note",
  pins: { auth: Authorization },
  input: { note: Authorization.properties.governance_note },
  refusal: [invalidAuthority],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalidAuthority)],
    write: { auth: { governance_note: ctx.input.note } },
  }),
})

export const suspendAuthority = Norn.action(authority, {
  id: "suspend_authority",
  pins: { auth: Authorization },
  refusal: [invalidAuthority],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalidAuthority)],
    write: { auth: { status: "suspended" } },
  }),
})

export const revokeAuthority = Norn.action(authority, {
  id: "revoke_authority",
  pins: { auth: Authorization },
  refusal: [invalidAuthority],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalidAuthority)],
    write: { auth: { status: "revoked" } },
  }),
})

export const openVisit = Norn.action(survey, {
  id: "open_visit",
  pins: { drawer: Drawer },
  produces: { visit: Visit },
  input: { visit_ref: Visit.properties.visit_ref },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.visit_ref)) === 0, invalid)],
    write: {
      visit: {
        company: ctx.drawer.company,
        branch: ctx.drawer.branch,
        drawer_code: ctx.drawer.code,
        visit_ref: ctx.input.visit_ref,
        counted_by: "",
        status: "open",
      },
    },
  }),
})

export const beginCount = Norn.action(survey, {
  id: "begin_count",
  pins: { visit: Visit },
  decisionBasis: {
    kind: "beginCount",
    subject: "visit",
    authority: "mandate",
    eligibility: Authorization,
  },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.visit.status !== "open", invalid),
      Norn.refuseIf(
        E.len(E.trim(ctx.visit.company)) === 0 || E.len(E.trim(ctx.visit.branch)) === 0,
        invalid,
      ),
    ],
    write: { visit: { status: "counting", counted_by: ctx.actor.id } },
  }),
})

export const recordCount = Norn.action(survey, {
  id: "record_count",
  consumes: { visit: Visit },
  pins: { drawer: Drawer },
  produces: { reading: Reading },
  input: { amount: Reading.properties.amount, payload_digest: Reading.properties.payload_digest },
  decisionBasis: {
    kind: "recordCount",
    subject: "visit",
    authority: "mandate",
    eligibility: Authorization,
    source: { binding: "drawer", key: { company: "company", branch: "branch", code: "drawer_code" }, measurementField: "amount" },
  },
  refusal: [invalid, duplicate],
  decide: ctx => {
    const difference = E.round(ctx.input.amount - ctx.drawer.expected, 2, "half_even")
    const band = Norn.declassify(
      E.abs(difference) === E.dec("0.00") ? "exact" : E.abs(difference) <= E.dec("5.00") ? "minor" : "major",
      "survey.private",
      "band",
    )
    return {
      refuse: [
        Norn.refuseIf(ctx.visit.status !== "counting", invalid),
        Norn.refuseIf(
          ctx.visit.counted_by !== ctx.actor.id ||
            ctx.drawer.company !== ctx.visit.company ||
            ctx.drawer.branch !== ctx.visit.branch ||
            ctx.drawer.code !== ctx.visit.drawer_code ||
            E.len(E.trim(ctx.visit.company)) === 0 ||
            E.len(E.trim(ctx.visit.branch)) === 0 ||
            E.len(ctx.input.payload_digest) !== 64 ||
            band === "major",
          invalid,
        ),
      ],
      write: {
        visit: { status: "closed" },
        reading: {
          visit: ctx.visit,
          observation_id: ctx.visit.visit_ref,
          source_record: ctx.visit.visit_ref,
          occurred_at: ctx.now,
          observed_at: ctx.now,
          source_system: "survey.counter",
          observable_property: "drawer.count",
          payload_digest: ctx.input.payload_digest,
          amount: ctx.input.amount,
          difference,
          band,
        },
      },
    }
  },
})

export const mandates = Norn.view(authority, {
  id: "mandates", from: Authorization,
  select: { principal: row => row.principal, company: row => row.company, note: row => row.governance_note },
  orderBy: [{ column: "company" }, { column: "principal" }],
  limit: { default: 10, max: 10 },
})

export const governance = Norn.access(authority, {
  id: "governance",
  separationOfDuties: [
    { kind: "emergencyStop", action: suspendAuthority },
    { kind: "emergencyStop", action: revokeAuthority },
  ],
  grants: {
    registrar: [grantAuthority, reviseNote, suspendAuthority, revokeAuthority],
    owner: [grantAuthority, suspendAuthority, revokeAuthority],
  },
})

export const desk = Norn.access(survey, {
  id: "desk",
  declassify: {
    cashier: ["survey.private"],
    supervisor: ["survey.private"],
    owner: ["survey.private"],
  },
  grants: {
    registrar: [registerDrawer],
    cashier: [openVisit, beginCount, recordCount],
    supervisor: [openVisit, beginCount, recordCount],
    owner: [registerDrawer, openVisit, beginCount, recordCount],
  },
})
