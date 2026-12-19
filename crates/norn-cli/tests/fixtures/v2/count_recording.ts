import { E, marking, Norn, T } from "@norn/authoring/v2"

export const survey = Norn.domain({ namespace: "survey", version: "1.0.0", scope: ["org", "environment"], access: "survey.desk", timezone: "UTC" })
const text96 = T.text({ maxBytes: 96 })
const amount = T.decimal({ scale: 2, lo: "0.00", hi: "10000.00" })

export const Visit = Norn.object(survey, {
  name: "Visit",
  implements: ["core.Process"],
  consumption: "affine",
  unique: [["visit_ref"]],
  properties: { company: text96, site: text96, visit_ref: text96, counted_by: T.text({ maxBytes: 256 }) },
  lifecycle: { states: ["open", "counting", "closed"], initial: "open", endings: { closed: "completed" } },
})

export const Site = Norn.object(survey, {
  name: "Site",
  implements: ["canon.Catalog"],
  unique: [["code"]],
  properties: {
    id: text96,
    code: T.named("core.code", T.text({ maxBytes: 32 })),
    label: text96,
    company: text96,
    expected: marking("survey.private", amount),
  },
})

export const Authorization = Norn.object(survey, {
  name: "Authorization",
  implements: ["core.Process"],
  unique: [["principal", "site"]],
  properties: { principal: T.text({ maxBytes: 256 }), issued_by: T.text({ maxBytes: 256 }), company: text96, site: text96 },
  lifecycle: { states: ["active", "suspended", "revoked"], initial: "active", endings: { suspended: "cancelled", revoked: "cancelled" } },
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
    observed: amount,
    band: T.enum(["exact", "minor", "major"]),
    difference: marking("survey.private", T.decimal({ scale: 2, lo: "-10000.00", hi: "10000.00" })),
  },
  links: { visit: T.link(Visit, "one") },
})

export const invalid = Norn.refusal(survey, { code: "invalid", status: "precondition" })
export const duplicate = Norn.refusal(survey, { code: "duplicate", status: "conflict" })

export const registerSite = Norn.action(survey, {
  id: "register_site",
  produces: { site: Site },
  input: { code: Site.properties.code, label: Site.properties.label, company: Site.properties.company },
  decide: ctx => ({ write: { site: { id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, company: ctx.input.company, expected: E.dec("100.00") } } }),
})

export const grantAuthority = Norn.action(survey, {
  id: "grant_authority",
  produces: { auth: Authorization },
  input: { principal: Authorization.properties.principal, company: Authorization.properties.company, site: Authorization.properties.site },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.principal === ctx.actor.id, invalid)],
    write: { auth: { principal: ctx.input.principal, issued_by: ctx.actor.id, company: ctx.input.company, site: ctx.input.site, status: "active" } },
  }),
})

export const suspendAuthority = Norn.action(survey, {
  id: "suspend_authority",
  pins: { auth: Authorization },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalid)],
    write: { auth: { status: "suspended" } },
  }),
})

export const revokeAuthority = Norn.action(survey, {
  id: "revoke_authority",
  pins: { auth: Authorization },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalid)],
    write: { auth: { status: "revoked" } },
  }),
})

export const openVisit = Norn.action(survey, {
  id: "open_visit",
  pins: { site: Site },
  produces: { visit: Visit },
  input: { visit_ref: Visit.properties.visit_ref },
  refusal: [invalid],
  decide: ctx => ({ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.visit_ref)) === 0, invalid)], write: { visit: { company: ctx.site.company, site: ctx.site.code, visit_ref: ctx.input.visit_ref, counted_by: "", status: "open" } } }),
})

export const beginCount = Norn.action(survey, {
  id: "begin_count",
  pins: { visit: Visit, auth: Authorization },
  decisionBasis: {
    kind: "beginCount",
    issuerField: "issued_by",
    subject: "visit",
    actorField: "counted_by",
    authority: "auth",
    principalField: "principal",
    activeField: "status",
    scopeField: "site",
    authorityScopeField: "site",
  },
  refusal: [invalid],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalid), Norn.refuseIf(ctx.visit.status !== "open" || ctx.auth.principal !== ctx.actor.id || ctx.auth.company !== ctx.visit.company || ctx.auth.site !== ctx.visit.site, invalid)],
    write: { visit: { status: "counting", counted_by: ctx.actor.id } },
  }),
})

export const recordCount = Norn.action(survey, {
  id: "record_count",
  consumes: { visit: Visit },
  pins: { auth: Authorization, site: Site },
  produces: { reading: Reading },
  input: { observed: Reading.properties.observed, payload_digest: Reading.properties.payload_digest },
  decisionBasis: {
    kind: "recordCount",
    issuerField: "issued_by",
    subject: "visit",
    actorField: "counted_by",
    authority: "auth",
    principalField: "principal",
    activeField: "status",
    scopeField: "site",
    authorityScopeField: "site",
    source: { binding: "site", key: { code: "site" }, measurementField: "observed" },
  },
  refusal: [invalid, duplicate],
  decide: ctx => {
    const difference = E.round(ctx.input.observed - ctx.site.expected, 2, "half_even")
    const band = Norn.declassify(E.abs(difference) === E.dec("0.00") ? "exact" : E.abs(difference) <= E.dec("5.00") ? "minor" : "major", "survey.private", "band")
    return {
      refuse: [Norn.refuseIf(ctx.auth.status !== "active", invalid), Norn.refuseIf(ctx.visit.status !== "counting" || ctx.auth.principal !== ctx.actor.id || ctx.auth.company !== ctx.site.company || ctx.auth.site !== ctx.visit.site || ctx.site.code !== ctx.visit.site || ctx.visit.counted_by !== ctx.actor.id || E.len(ctx.input.payload_digest) !== 64 || band === "major", invalid)],
      write: {
        visit: { status: "closed" },
        reading: { visit: ctx.visit, observation_id: ctx.visit.visit_ref, source_record: ctx.visit.visit_ref, occurred_at: ctx.now, observed_at: ctx.now, source_system: "survey.counter", observable_property: "item.count", payload_digest: ctx.input.payload_digest, observed: ctx.input.observed, difference, band },
      },
    }
  },
})

export const desk = Norn.access(survey, {
  id: "desk",
  separationOfDuties: [
    { kind: "emergencyStop", action: suspendAuthority },
    { kind: "emergencyStop", action: revokeAuthority },
  ],
  declassify: { lead: ["survey.private"], owner: ["survey.private"] },
  grants: {
    registrar: [registerSite, grantAuthority, revokeAuthority],
    lead: [openVisit, beginCount, recordCount],
    owner: [registerSite, grantAuthority, revokeAuthority, suspendAuthority, openVisit, beginCount, recordCount],
  },
})
